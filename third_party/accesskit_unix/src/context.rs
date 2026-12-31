// Copyright 2023 The AccessKit Authors. All rights reserved.
// Licensed under the Apache License, Version 2.0 (found in
// the LICENSE-APACHE file) or the MIT license (found in
// the LICENSE-MIT file), at your option.

use accesskit::{ActivationHandler, DeactivationHandler};
use accesskit_atspi_common::{Adapter as AdapterImpl, AppContext, Event};
use async_channel::{Receiver, Sender};
use std::{
    os::unix::net::UnixStream,
    sync::{Arc, Mutex, OnceLock, RwLock},
    thread,
};

use crate::{
    adapter::{AdapterState, Callback, Message},
    atspi::{Bus, interfaces::Places},
    executor::Executor,
    util::block_on,
};

static APP_CONTEXT: OnceLock<Arc<RwLock<AppContext>>> = OnceLock::new();
static MESSAGES: OnceLock<Sender<Message>> = OnceLock::new();

pub(crate) fn get_or_init_app_context<'a>() -> &'a Arc<RwLock<AppContext>> {
    APP_CONTEXT.get_or_init(|| AppContext::new(None))
}

pub(crate) fn get_or_init_messages() -> Sender<Message> {
    MESSAGES
        .get_or_init(|| {
            let (tx, rx) = async_channel::unbounded();
            thread::spawn(|| {
                let executor = Executor::new();
                block_on(executor.run(run_event_loop(&executor, rx)))
            });
            tx
        })
        .clone()
}

/// Show all adapters on this connection to the bus of the screen readers, under this name. Nobody has
/// said anything on it yet, and it does not block. `user` is the number of the user, for whoever cannot ask
/// the system for it.
pub fn connect(stream: UnixStream, user: u32, name: &str) {
    APP_CONTEXT.get_or_init(|| AppContext::new(Some(name.into())));
    let _ = get_or_init_messages().try_send(Message::Connect(stream, user));
}

/// There is no screen reader anymore. All adapters become inactive.
pub fn disconnect() {
    if let Some(messages) = MESSAGES.get() {
        let _ = messages.try_send(Message::Disconnect);
    }
}

struct AdapterEntry {
    id: usize,
    activation_handler: Box<dyn ActivationHandler>,
    deactivation_handler: Box<dyn DeactivationHandler>,
    state: Arc<Mutex<AdapterState>>,
}

fn activate_adapter(entry: &mut AdapterEntry) {
    let mut state = entry.state.lock().unwrap();
    if let AdapterState::Inactive {
        is_window_focused,
        root_window_bounds,
        action_handler,
    } = &*state
    {
        *state = match entry.activation_handler.request_initial_tree() {
            Some(initial_state) => {
                let r#impl = AdapterImpl::with_wrapped_action_handler(
                    entry.id,
                    get_or_init_app_context(),
                    Callback::new(),
                    initial_state,
                    *is_window_focused,
                    *root_window_bounds,
                    Arc::clone(action_handler),
                );
                AdapterState::Active(r#impl)
            }
            None => AdapterState::Pending {
                is_window_focused: *is_window_focused,
                root_window_bounds: *root_window_bounds,
                action_handler: Arc::clone(action_handler),
            },
        };
    }
}

fn deactivate_adapter(entry: &mut AdapterEntry) {
    let mut state = entry.state.lock().unwrap();
    match &*state {
        AdapterState::Inactive { .. } => (),
        AdapterState::Pending {
            is_window_focused,
            root_window_bounds,
            action_handler,
        } => {
            *state = AdapterState::Inactive {
                is_window_focused: *is_window_focused,
                root_window_bounds: *root_window_bounds,
                action_handler: Arc::clone(action_handler),
            };
            drop(state);
            entry.deactivation_handler.deactivate_accessibility();
        }
        AdapterState::Active(r#impl) => {
            *state = AdapterState::Inactive {
                is_window_focused: r#impl.is_window_focused(),
                root_window_bounds: r#impl.root_window_bounds(),
                action_handler: r#impl.wrapped_action_handler(),
            };
            drop(state);
            entry.deactivation_handler.deactivate_accessibility();
        }
    }
}

fn sync_adapters(adapters: &mut [AdapterEntry], atspi_bus: &Option<Bus>) {
    let active = atspi_bus.is_some();
    for entry in adapters {
        if active {
            activate_adapter(entry);
        } else {
            deactivate_adapter(entry);
        }
    }
}

async fn run_event_loop(executor: &Executor<'_>, messages: Receiver<Message>) {
    let mut atspi_bus = None;
    let mut adapters: Vec<AdapterEntry> = Vec::new();
    let mut places = Places::default();
    while let Ok(message) = messages.recv().await {
        // Only while new elements come, one after the other.
        if !matches!(
            message,
            Message::EmitCacheAdd { .. } | Message::RegisterInterfaces { .. }
        ) {
            places = Places::default();
        }
        let done = match message {
            Message::Connect(stream, user) => match Bus::new(stream, user, executor).await {
                Ok(bus) => {
                    // Whatever is known belongs to the old connection.
                    sync_adapters(&mut adapters, &None);
                    atspi_bus = Some(bus);
                    Ok(())
                }
                Err(error) => Err(error),
            },
            Message::Disconnect => {
                atspi_bus = None;
                Ok(())
            }
            message => {
                process_adapter_message(&atspi_bus, &mut adapters, &mut places, message).await
            }
        };
        if let Err(error) = done {
            eprintln!("the connection to the screen reader is lost: {error}");
            atspi_bus = None;
        }
        sync_adapters(&mut adapters, &atspi_bus);
    }
}

async fn process_adapter_message(
    atspi_bus: &Option<Bus>,
    adapters: &mut Vec<AdapterEntry>,
    places: &mut Places,
    message: Message,
) -> zbus::Result<()> {
    match message {
        Message::Connect(..) | Message::Disconnect => {}
        Message::AddAdapter {
            id,
            activation_handler,
            deactivation_handler,
            state,
        } => {
            let index = adapters
                .binary_search_by(|entry| entry.id.cmp(&id))
                .unwrap_or_else(|index| index);
            adapters.insert(
                index,
                AdapterEntry {
                    id,
                    activation_handler,
                    deactivation_handler,
                    state,
                },
            );
        }
        Message::RemoveAdapter { id } => {
            if let Ok(index) = adapters.binary_search_by(|entry| entry.id.cmp(&id)) {
                adapters.remove(index);
            }
        }
        Message::RegisterInterfaces { node, interfaces } => {
            if let Some(bus) = atspi_bus {
                bus.register_interfaces(node, interfaces).await?
            }
        }
        Message::UnregisterInterfaces {
            adapter_id,
            node_id,
            interfaces,
        } => {
            if let Some(bus) = atspi_bus {
                bus.unregister_interfaces(adapter_id, node_id, interfaces)
                    .await?
            }
        }
        Message::EmitEvent {
            adapter_id,
            event: Event::Object { target, event },
        } => {
            if let Some(bus) = atspi_bus {
                bus.emit_object_event(adapter_id, target, event).await?
            }
        }
        Message::EmitEvent {
            adapter_id,
            event:
                Event::Window {
                    target,
                    name,
                    event,
                },
        } => {
            if let Some(bus) = atspi_bus {
                bus.emit_window_event(adapter_id, target, name, event)
                    .await?;
            }
        }
        Message::EmitEvent {
            adapter_id,
            event: Event::Document { target, event },
        } => {
            if let Some(bus) = atspi_bus {
                bus.emit_document_event(adapter_id, target, event).await?;
            }
        }
        Message::EmitEvent {
            event: Event::Cache(_),
            ..
        } => unreachable!("cache events are sent as EmitCacheAdd/EmitCacheRemove"),
        Message::EmitCacheAdd { node } => {
            if let Some(bus) = atspi_bus {
                bus.emit_cache_add(node, places).await?;
            }
        }
        Message::EmitCacheRemove {
            adapter_id,
            node_id,
        } => {
            if let Some(bus) = atspi_bus {
                bus.emit_cache_remove(adapter_id, node_id).await?;
            }
        }
    }

    Ok(())
}
