//! The broker's side of the UI service: starts it, hands it the panes of apps, and answers it.
//!
//! All of this is on threads of its own. The loop of the broker never waits for the UI service, and
//! neither does the worker.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::io;
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use frt_ipc::handle::{ChannelFd, Handle};
use frt_ipc::{
    ChannelId, ChannelMode, ChannelPair, Error, IncomingCall, ServiceConfig, ServiceContext,
    ServiceHandler, ServiceLoop,
};
use frt_sandbox::Limits;
use frt_sandbox::systemd::{ScopedChild, StdioMode, has_exited, spawn_in_scope, unique_unit_name};

use crate::install::{Manager, Work};
use crate::process::ExitReason;
use crate::proto::broker::Event as BrokerEvent;
use crate::serve::LoopControl;
use crate::shell_proto::shell::{self, Event, Server, VERSION};
use crate::shell_proto::{
    AppInfo, AppName, Choice, GrantInfo, NamedBy, Path as FlowPath, ShellAnswerReply,
    ShellPromptReply, ShellStartReply,
};
use crate::ui_life::UiLife;

/// The buffers of apps count for whoever writes to them first, which is mostly the app.
const LIMITS: Limits = Limits {
    memory_max_bytes: 2 * 1024 * 1024 * 1024,
    tasks_max: 64,
    cpu_weight: 400,
};
/// While the UI service is away, apps count as visible for this long.
const STILL_VISIBLE: Duration = Duration::from_secs(5);
const A_DAY: Duration = Duration::from_secs(24 * 60 * 60);
/// Leaves room for the message itself.
const MAX_LAYOUT_BYTES: usize = 63 * 1024;
const MAX_NAME: usize = 64;

/// How the UI service is started.
#[derive(Debug, Clone)]
pub struct UiPaths {
    pub shell_bin: PathBuf,
    /// The socket of the desktop, instead of the one in the environment. Tests have their own.
    pub desktop: Option<PathBuf>,
}

enum Order {
    /// An app has started, and needs its first pane.
    Open {
        launch: u64,
        app: AppName,
        shows: Shows,
    },
    /// The app has ended for good.
    Gone {
        launch: u64,
    },
    /// The user has closed a pane.
    Closed {
        pane: u64,
    },
    /// The process with this number has ended.
    Ended {
        run: u64,
    },
    /// The user wants a window, also without an app.
    Show,
    Stop,
}

/// Tells the thread what has happened. Never waits.
#[derive(Clone)]
pub(crate) struct Ui(mpsc::Sender<Order>);

impl Ui {
    pub fn open(&self, launch: u64, id: u64, name: &str, shows: Shows) {
        let app = AppName {
            id,
            text: name.chars().take(MAX_NAME).collect(),
            by: NamedBy::Itself,
        };
        _ = self.0.send(Order::Open { launch, app, shows });
    }

    pub fn show(&self) {
        _ = self.0.send(Order::Show);
    }

    pub fn gone(&self, launch: u64) {
        _ = self.0.send(Order::Gone { launch });
    }
}

pub(crate) struct UiThread {
    pub ui: Ui,
    /// Of the UI service, or 0.
    pid: Arc<AtomicU32>,
    thread: Option<JoinHandle<()>>,
}

impl UiThread {
    pub fn start(
        paths: UiPaths,
        control: LoopControl,
        worker: mpsc::Sender<Work>,
    ) -> io::Result<Self> {
        let (tx, rx) = mpsc::channel();
        let ui = Ui(tx);
        let pid = Arc::new(AtomicU32::new(0));
        let host = Host {
            pid: Arc::clone(&pid),
            paths,
            control,
            worker,
            ui: ui.clone(),
            life: UiLife::default(),
            running: None,
            panes: BTreeMap::new(),
            next: 1,
            hide_at: None,
            has_to_show: false,
        };
        let thread = thread::Builder::new().name("frt-ui-host".into());
        Ok(Self {
            ui,
            pid,
            thread: Some(thread.spawn(move || host.work(&rx))?),
        })
    }
}

impl UiThread {
    /// `None` while the UI service does not run.
    pub fn pid(&self) -> Option<u32> {
        Some(self.pid.load(Ordering::SeqCst)).filter(|&pid| pid != 0)
    }
}

impl Drop for UiThread {
    fn drop(&mut self) {
        _ = self.ui.0.send(Order::Stop);
        if let Some(thread) = self.thread.take() {
            _ = thread.join();
        }
    }
}

struct Pane {
    launch: u64,
    app: AppName,
    shows: Shows,
}

/// What an app shows in a pane, and for whom.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Shows {
    pub space: Option<u64>,
    pub me: u64,
}

struct Running {
    run: u64,
    process: ScopedChild,
    service: ServiceLoop,
    channel: ChannelId,
}

struct Host {
    pid: Arc<AtomicU32>,
    paths: UiPaths,
    control: LoopControl,
    worker: mpsc::Sender<Work>,
    ui: Ui,
    life: UiLife,
    running: Option<Running>,
    panes: BTreeMap<u64, Pane>,
    /// For panes and processes. Never used again.
    next: u64,
    /// When all apps count as hidden, because nobody shows them.
    hide_at: Option<Instant>,
    /// The UI service has not heard yet that the user wants a window.
    has_to_show: bool,
}

impl Host {
    fn work(mut self, orders: &mpsc::Receiver<Order>) {
        loop {
            let next = [self.life.next(), self.hide_at].into_iter().flatten().min();
            let order = match next {
                None => orders.recv().map_err(|_| RecvTimeoutError::Disconnected),
                Some(at) => orders.recv_timeout(at.saturating_duration_since(Instant::now())),
            };
            match order {
                Ok(Order::Stop) | Err(RecvTimeoutError::Disconnected) => break,
                Ok(order) => self.on_order(order),
                Err(RecvTimeoutError::Timeout) => {}
            }
            let now = Instant::now();
            if self.life.tick(now) {
                self.start();
            }
            if self.hide_at.is_some_and(|at| at <= now) {
                self.hide_at = None;
                for pane in self.panes.values() {
                    _ = self.control.set_visible(pane.launch, false);
                }
            }
        }
        if let Some(mut running) = self.running.take() {
            running.service.shutdown();
            _ = running.process.stop();
        }
    }

    fn number(&mut self) -> u64 {
        self.next += 1;
        self.next - 1
    }

    fn on_order(&mut self, order: Order) {
        match order {
            Order::Open { launch, app, shows } => {
                // After a crash, the app has nothing to do with its old channel anymore.
                self.forget(launch);
                let pane = self.number();
                self.panes.insert(pane, Pane { launch, app, shows });
                if self.life.wanted(Instant::now()) {
                    // It gets all panes there are.
                    self.start();
                } else {
                    self.hand_over(pane);
                }
            }
            Order::Gone { launch } => self.forget(launch),
            Order::Closed { pane } => {
                let Some(closed) = self.panes.remove(&pane) else {
                    return;
                };
                let launch = closed.launch;
                if !self.panes.values().any(|pane| pane.launch == launch) {
                    _ = self.control.stop_app(launch, ExitReason::Closed);
                }
            }
            Order::Ended { run } => self.ended(run),
            Order::Show => {
                self.has_to_show = true;
                if self.life.wanted(Instant::now()) {
                    self.start();
                } else {
                    self.show();
                }
            }
            Order::Stop => {}
        }
    }

    fn forget(&mut self, launch: u64) {
        let of_launch = self.panes.extract_if(.., |_, pane| pane.launch == launch);
        let gone: Vec<_> = of_launch.map(|(id, _)| id).collect();
        for pane in gone {
            self.tell(Event::PaneGone { pane });
        }
    }

    fn show(&mut self) {
        if self.running.is_some() && std::mem::take(&mut self.has_to_show) {
            self.tell(Event::Opened);
        }
    }

    fn tell(&self, event: Event) {
        if let Some(running) = &self.running
            && let Ok((event, payload, handles)) = event.encode(VERSION)
        {
            let service = running.service.handle();
            service.send_event(running.channel, event, payload, handles, false);
        }
    }

    /// One end of a new channel for the UI service, and the other one for the app.
    fn hand_over(&self, id: u64) {
        let Some(pane) = self.panes.get(&id).filter(|_| self.running.is_some()) else {
            return;
        };
        let ends = || -> io::Result<_> {
            let (service, app) = ChannelPair::service_to_app()?;
            let channel = |end: frt_ipc::Socket| {
                ChannelFd::from_received(end.into_owned_fd()).map_err(io::Error::other)
            };
            Ok((channel(service)?, channel(app)?))
        };
        let (service, app) = match ends() {
            Ok(ends) => ends,
            Err(err) => {
                eprintln!(
                    "frt-broker: a pane of {} gets no channel: {err}",
                    pane.launch
                );
                return;
            }
        };
        self.tell(Event::PaneWanted {
            pane: id,
            launch: pane.launch,
            app: pane.app.clone(),
            // The first pane of an app has no name. Others come with `OpenPane`.
            kind: String::new(),
            channel: service,
        });
        let event = BrokerEvent::Pane {
            pane: id,
            kind: String::new(),
            space: pane.shows.space,
            me: pane.shows.me,
            channel: app,
        };
        self.control.send_to_app(pane.launch, event);
    }

    fn start(&mut self) {
        let run = self.number();
        match self.spawn(run) {
            Ok(running) => {
                self.pid.store(running.process.pid(), Ordering::SeqCst);
                self.running = Some(running);
                self.hide_at = None;
                for &pane in self.panes.keys() {
                    self.hand_over(pane);
                }
                self.show();
            }
            Err(err) => {
                eprintln!("frt-broker: the UI service cannot start: {err}");
                self.life
                    .ended(None, !self.panes.is_empty(), Instant::now());
            }
        }
    }

    fn spawn(&self, run: u64) -> io::Result<Running> {
        let (own, other) = ChannelPair::service_to_service()?;
        // It connects to the desktop before it locks itself, so it does not begin in a sandbox.
        let mut arguments = Vec::new();
        if let Some(desktop) = &self.paths.desktop {
            let mut variable = OsString::from("WAYLAND_DISPLAY=");
            variable.push(desktop);
            arguments.push(variable);
        }
        arguments.push(self.paths.shell_bin.clone().into());
        let process = spawn_in_scope(
            &unique_unit_name("ui"),
            LIMITS,
            Path::new("/usr/bin/env"),
            &arguments,
            &[other.as_raw_fd()],
            StdioMode::Null,
        )?;
        let watched = process.pidfd().try_clone()?;
        let ui = self.ui.clone();
        thread::Builder::new()
            .name("frt-ui-end".into())
            .spawn(move || {
                while let Ok(false) = has_exited(&watched, A_DAY) {}
                _ = ui.0.send(Order::Ended { run });
            })?;
        let handler = Calls {
            control: self.control.clone(),
            worker: self.worker.clone(),
            ui: self.ui.clone(),
        };
        let service = ServiceLoop::spawn(ServiceConfig::new(VERSION), handler)?;
        let channel = service.add_channel(own, ChannelMode::ServiceToService);
        Ok(Running {
            run,
            process,
            service,
            channel,
        })
    }

    fn ended(&mut self, run: u64) {
        let Some(mut running) = self.running.take_if(|running| running.run == run) else {
            return;
        };
        self.pid.store(0, Ordering::SeqCst);
        running.service.shutdown();
        let code = running.process.wait().ok().and_then(|status| status.code());
        let now = Instant::now();
        self.life.ended(code, !self.panes.is_empty(), now);
        if self.life.has_no_desktop() {
            eprintln!("frt-broker: there is no Wayland desktop, so no window can be shown");
            self.has_to_show = false;
        }
        self.hide_at = Some(now + STILL_VISIBLE);
    }
}

/// Answers the UI service.
struct Calls {
    control: LoopControl,
    worker: mpsc::Sender<Work>,
    ui: Ui,
}

impl Calls {
    fn manage<T: Send + 'static>(
        &self,
        job: impl FnOnce(&mut Manager) -> io::Result<T> + Send + 'static,
    ) -> Result<T, Error> {
        let (tx, rx) = mpsc::channel();
        let job = Box::new(move |manager: &mut Manager| _ = tx.send(job(manager)));
        let sent = self.worker.send(Work::Run(job));
        sent.map_err(|_| Error::Closed)?;
        rx.recv()
            .map_err(|_| Error::Closed)?
            .map_err(|_| Error::Internal)
    }
}

impl Server for Calls {
    // Prompts come with B4. Until then nobody asks.

    fn prompt(&mut self) -> Result<ShellPromptReply, Error> {
        Ok(ShellPromptReply::None)
    }

    fn answer(&mut self, _: u64, _: Choice) -> Result<ShellAnswerReply, Error> {
        Ok(ShellAnswerReply::Gone)
    }

    fn paths(&mut self, _: &mut dyn FnMut(FlowPath) -> Result<(), Error>) -> Result<(), Error> {
        Ok(())
    }

    fn allow_again(&mut self, _: u64, _: String) -> Result<(), Error> {
        Err(Error::NotFound)
    }

    // Files that the user has picked come with B4 as well. Until then they reach nobody.
    fn dropped(&mut self, _: u64, _: Vec<String>) -> Result<(), Error> {
        Err(Error::NotFound)
    }

    fn window_handle(&mut self, _: String) -> Result<(), Error> {
        Ok(())
    }

    fn pane_closed(&mut self, pane: u64) -> Result<(), Error> {
        _ = self.ui.0.send(Order::Closed { pane });
        Ok(())
    }

    fn set_visible(&mut self, launch: u64, visible: bool) -> Result<(), Error> {
        let done = self.control.set_visible(launch, visible);
        done.map_err(|_| Error::NotFound)
    }

    fn set_focus(&mut self, _: Option<u64>) -> Result<(), Error> {
        Ok(())
    }

    fn apps(&mut self, sink: &mut dyn FnMut(AppInfo) -> Result<(), Error>) -> Result<(), Error> {
        let apps = self.manage(|manager| {
            let running = manager.running();
            let installed = manager.state.apps.iter().filter_map(|app| {
                let installed = app.installed.as_ref()?;
                let app = AppName {
                    id: app.id,
                    text: app.name.chars().take(MAX_NAME).collect(),
                    by: NamedBy::Itself,
                };
                Some(AppInfo {
                    launch: running.get(&app.id).copied(),
                    version: installed.version,
                    app,
                })
            });
            Ok(installed.collect::<Vec<_>>())
        })?;
        apps.into_iter().try_for_each(sink)
    }

    fn grants(
        &mut self,
        _: u64,
        _: &mut dyn FnMut(GrantInfo) -> Result<(), Error>,
    ) -> Result<(), Error> {
        // With the settings page, in phase G.
        Ok(())
    }

    fn revoke(&mut self, _: u64) -> Result<(), Error> {
        // The same. The loop has to refuse new channels before the worker does the rest.
        Err(Error::NotFound)
    }

    fn start(&mut self, app: u64) -> Result<ShellStartReply, Error> {
        let started =
            self.manage(move |manager| Ok(manager.launch(app, vec![], StdioMode::Null)))?;
        Ok(match started {
            Ok(_) => ShellStartReply::Ok,
            Err(err) => ShellStartReply::Refused {
                reason: err.to_string(),
            },
        })
    }

    fn stop(&mut self, launch: u64) -> Result<(), Error> {
        let stopped = self.control.stop_app(launch, ExitReason::Closed);
        stopped.map(drop).map_err(|_| Error::NotFound)
    }

    fn layout(&mut self) -> Result<Vec<u8>, Error> {
        self.manage(|manager| Ok(manager.state.layout.clone()))
    }

    fn set_layout(&mut self, layout: Vec<u8>) -> Result<(), Error> {
        if layout.len() > MAX_LAYOUT_BYTES {
            return Err(Error::TooLarge);
        }
        self.manage(move |manager| manager.set_layout(layout))
    }
}

impl ServiceHandler for Calls {
    fn on_call(&mut self, channel: ChannelId, call: IncomingCall, ctx: &mut ServiceContext<'_>) {
        let id = call.call_id;
        let done = shell::dispatch_call(
            self,
            VERSION,
            call.method,
            &call.payload,
            call.handles,
            &mut |item, handles| match ctx.send_stream_item(channel, id, &item, handles) {
                Ok(true) => Ok(()),
                Ok(false) => Err(Error::Busy),
                Err(err) => Err(err),
            },
        );
        match done {
            Ok(Ok((payload, handles))) => _ = ctx.reply_final(channel, id, &payload, handles),
            Ok(Err(err)) => _ = ctx.reply_error(channel, id, err),
            Err(_) => ctx.close_channel(channel),
        }
    }
}
