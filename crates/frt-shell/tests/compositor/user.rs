//! What a user does with the pointer, and what the client may ask for because of that.

use std::collections::HashMap;
use std::sync::Arc;

use wayland_protocols::wp::cursor_shape::v1::server::{
    wp_cursor_shape_device_v1::{self, Shape, WpCursorShapeDeviceV1},
    wp_cursor_shape_manager_v1::{self, WpCursorShapeManagerV1},
};
use wayland_protocols::xdg::toplevel_drag::v1::server::{
    xdg_toplevel_drag_manager_v1::{self, XdgToplevelDragManagerV1},
    xdg_toplevel_drag_v1::{self, XdgToplevelDragV1},
};
use wayland_server::backend::ObjectId;
use wayland_server::protocol::{
    wl_data_device::{self, WlDataDevice},
    wl_data_device_manager::{self, DndAction, WlDataDeviceManager},
    wl_data_offer::{self, WlDataOffer},
    wl_data_source::{self, WlDataSource},
    wl_pointer::{self, Axis, AxisSource, ButtonState, WlPointer},
    wl_seat::{self, WlSeat},
};
use wayland_server::{Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch, New, Resource};

use super::writer::{From, Other};
use super::{Desktop, Seen};

pub const LEFT: u32 = 0x110;
pub const RIGHT: u32 = 0x111;
pub const MIDDLE: u32 = 0x112;

#[derive(Default)]
pub struct User {
    pub display: Option<DisplayHandle>,
    pointer: Option<WlPointer>,
    pub device: Option<WlDataDevice>,
    /// The window below the pointer.
    below: Option<usize>,
    /// With which number the pointer came to it, and the last button went down.
    entered: u32,
    pressed: Option<u32>,
    /// The number of the last button or key that went down.
    pub acted: u32,
    time: u32,
    pub shape: Option<Shape>,
    /// The client has hidden the pointer.
    pub is_hidden: bool,
    kinds: HashMap<ObjectId, Vec<String>>,
    drag: Option<Drag>,
    /// What was dropped, as long as the client has not finished it.
    dropped: Vec<Drag>,
    /// Something hangs at the pointer while the client drags.
    pub icon: Option<ObjectId>,
}

impl User {
    pub fn kinds_of(&self, source: &WlDataSource) -> Vec<String> {
        self.kinds.get(&source.id()).cloned().unwrap_or_default()
    }
}

struct Drag {
    from: From,
    kinds: Vec<String>,
    /// Over which window it is, and what the client was offered there.
    over: Option<(usize, WlDataOffer)>,
    is_accepted: bool,
}

impl Drag {
    fn is(&self, offer: &WlDataOffer) -> bool {
        self.over.as_ref().is_some_and(|(_, it)| it == offer)
    }
}

pub fn create_globals(display: &DisplayHandle) {
    display.create_global::<Seen, WlSeat, ()>(8, ());
    display.create_global::<Seen, WlDataDeviceManager, ()>(3, ());
    display.create_global::<Seen, WpCursorShapeManagerV1, ()>(1, ());
    display.create_global::<Seen, XdgToplevelDragManagerV1, ()>(1, ());
}

impl Desktop {
    pub fn next_serial(&mut self) -> u32 {
        self.serial += 1;
        self.serial
    }

    /// Move the pointer to a place of a window, counted without its margin. While something is
    /// dragged, that is what moves.
    pub fn point(&mut self, window: usize, (x, y): (f64, f64)) {
        self.user.time += 10;
        let time = self.user.time;
        let found = &self.windows[&window];
        let (left, top) = (f64::from(found.inside[0]), f64::from(found.inside[1]));
        let (x, y) = (x + left, y + top);
        let surface = found.surface.clone().expect("the window has one");
        let surface = self.surfaces[&surface].resource.clone().unwrap();
        if self.user.drag.is_some() {
            return self.drag_over(window, &surface, (x, y));
        }
        if self.user.below != Some(window) {
            self.leave();
            let serial = self.next_serial();
            (self.user.below, self.user.entered) = (Some(window), serial);
            self.user.shape = None;
            if let Some(pointer) = &self.user.pointer {
                pointer.enter(serial, &surface, x, y);
                pointer.frame();
            }
        } else if let Some(pointer) = &self.user.pointer {
            pointer.motion(time, x, y);
            pointer.frame();
        }
    }

    /// The pointer goes to another program, or to nothing.
    pub fn leave(&mut self) {
        if let Some(drag) = &mut self.user.drag {
            if drag.over.take().is_some()
                && let Some(device) = &self.user.device
            {
                device.leave();
            }
            return;
        }
        let serial = self.next_serial();
        let Some(old) = self.user.below.take() else {
            return;
        };
        let surface = self.windows.get(&old).and_then(|it| it.surface.as_ref());
        let surface = surface.and_then(|id| self.surfaces.get(id)?.resource.as_ref());
        if let (Some(pointer), Some(surface)) = (&self.user.pointer, surface) {
            pointer.leave(serial, surface);
            pointer.frame();
        }
    }

    pub fn press(&mut self, button: u32) {
        let serial = self.next_serial();
        self.user.time += 10;
        (self.user.pressed, self.user.acted) = (Some(serial), serial);
        if let Some(pointer) = &self.user.pointer {
            pointer.button(serial, self.user.time, button, ButtonState::Pressed);
            pointer.frame();
        }
    }

    pub fn release(&mut self, button: u32) {
        let serial = self.next_serial();
        self.user.time += 10;
        self.user.pressed = None;
        if let Some(drag) = &self.user.drag {
            // Without `finish`, it is not over yet.
            if drag.over.is_some() && drag.is_accepted {
                self.user.device.as_ref().unwrap().drop();
                self.user.dropped.extend(self.user.drag.take());
            } else {
                if let From::Client(source) = &drag.from {
                    source.cancelled();
                }
                if drag.over.is_some() {
                    self.user.device.as_ref().unwrap().leave();
                }
                self.user.drag = None;
            }
            return;
        }
        if let Some(pointer) = &self.user.pointer {
            pointer.button(serial, self.user.time, button, ButtonState::Released);
            pointer.frame();
        }
    }

    pub fn click(&mut self, window: usize, at: (f64, f64)) {
        self.point(window, at);
        self.press(LEFT);
        self.release(LEFT);
        // The next click does not make this a double one.
        self.user.time += 1_000;
    }

    pub fn wheel(&mut self, y: f64) {
        if let Some(pointer) = &self.user.pointer {
            pointer.axis(self.user.time, Axis::VerticalScroll, y);
            pointer.frame();
        }
    }

    /// Two fingers on a touchpad.
    pub fn fingers(&mut self, y: f64) {
        self.user.time += 8;
        if let Some(pointer) = &self.user.pointer {
            pointer.axis_source(AxisSource::Finger);
            pointer.axis(self.user.time, Axis::VerticalScroll, y);
            pointer.frame();
        }
    }

    pub fn lift_fingers(&mut self) {
        if let Some(pointer) = &self.user.pointer {
            pointer.axis_source(AxisSource::Finger);
            pointer.axis_stop(self.user.time, Axis::VerticalScroll);
            pointer.frame();
        }
    }

    /// Another program drags something, and the pointer is still outside of our windows.
    pub fn drag_elsewhere(&mut self, other: &Arc<Other>) {
        self.leave();
        self.user.drag = Some(Drag {
            from: From::Other(Arc::clone(other)),
            kinds: other.kinds.clone(),
            over: None,
            is_accepted: false,
        });
    }

    pub fn is_accepted(&self) -> bool {
        self.user.drag.as_ref().is_some_and(|drag| drag.is_accepted)
    }

    pub fn is_dragging(&self) -> bool {
        self.user.drag.is_some() || !self.user.dropped.is_empty()
    }

    fn drag_over(
        &mut self,
        window: usize,
        surface: &wayland_server::protocol::wl_surface::WlSurface,
        (x, y): (f64, f64),
    ) {
        let serial = self.next_serial();
        let (user, client) = (&mut self.user, self.client.clone().unwrap());
        let device = user.device.as_ref().unwrap();
        let drag = user.drag.as_mut().unwrap();
        if drag.over.as_ref().is_some_and(|(over, _)| *over == window) {
            return device.motion(user.time, x, y);
        }
        if drag.over.take().is_some() {
            device.leave();
        }
        let display = user.display.as_ref().unwrap();
        let from = drag.from.clone();
        let offer = client.create_resource::<WlDataOffer, _, Seen>(display, 3, from);
        let offer = offer.unwrap();
        device.data_offer(&offer);
        for kind in &drag.kinds {
            offer.offer(kind.clone());
        }
        offer.source_actions(DndAction::Move);
        device.enter(serial, surface, x, y, Some(&offer));
        drag.over = Some((window, offer));
        drag.is_accepted = false;
    }
}

macro_rules! globals {
    ($($name:ty),*) => {$(
        impl GlobalDispatch<$name, ()> for Seen {
            fn bind(
                _: &mut Self,
                _: &DisplayHandle,
                _: &Client,
                new: New<$name>,
                _: &(),
                init: &mut DataInit<'_, Self>,
            ) {
                init.init(new, ());
            }
        }
    )*};
}

globals!(
    WlDataDeviceManager,
    WpCursorShapeManagerV1,
    XdgToplevelDragManagerV1
);

impl GlobalDispatch<WlSeat, ()> for Seen {
    fn bind(
        seen: &mut Self,
        display: &DisplayHandle,
        _: &Client,
        new: New<WlSeat>,
        _: &(),
        init: &mut DataInit<'_, Self>,
    ) {
        seen.desktop().user.display = Some(display.clone());
        init.init(new, ())
            .capabilities(wl_seat::Capability::Pointer | wl_seat::Capability::Keyboard);
    }
}

asked!(WlSeat, (), |seen, it, request, known, init| {
    match request {
        wl_seat::Request::GetPointer { id } => {
            seen.desktop().user.pointer = Some(init.init(id, ()));
        }
        wl_seat::Request::GetKeyboard { id } => {
            seen.desktop().writer.keyboard = Some(init.init(id, ()));
        }
        _ => {}
    }
});
asked!(WlPointer, (), |seen, it, request, known, init| {
    if let wl_pointer::Request::SetCursor { surface, .. } = request {
        seen.desktop().user.is_hidden = surface.is_none();
    }
});

asked!(WlDataDeviceManager, (), |seen, it, request, known, init| {
    match request {
        wl_data_device_manager::Request::CreateDataSource { id } => _ = init.init(id, ()),
        wl_data_device_manager::Request::GetDataDevice { id, .. } => {
            seen.desktop().user.device = Some(init.init(id, ()));
        }
        _ => {}
    }
});

asked!(WlDataSource, (), |seen, it, request, known, init| {
    if let wl_data_source::Request::Offer { mime_type } = request {
        let mut desktop = seen.desktop();
        desktop
            .user
            .kinds
            .entry(it.id())
            .or_default()
            .push(mime_type);
    }
});

asked!(WlDataDevice, (), |seen, it, request, known, init| {
    if let wl_data_device::Request::SetSelection { source, .. } = &request {
        seen.desktop().copied_by_client(source.clone());
    }
    if let wl_data_device::Request::StartDrag {
        source,
        serial,
        icon,
        ..
    } = request
    {
        let mut desktop = seen.desktop();
        if desktop.user.pressed != Some(serial) {
            desktop.mistake("something is dragged without a button");
            return;
        }
        desktop.leave();
        desktop.user.icon = icon.map(|it| it.id());
        let kinds = source.as_ref().map(|it| desktop.user.kinds_of(it));
        desktop.user.drag = source.map(|source| Drag {
            from: From::Client(source),
            kinds: kinds.unwrap_or_default(),
            over: None,
            is_accepted: false,
        });
    }
});

asked!(WlDataOffer, From, |seen, it, request, known, init| {
    let mut desktop = seen.desktop();
    match request {
        wl_data_offer::Request::Receive { mime_type, fd } => known.write(mime_type, fd),
        wl_data_offer::Request::Accept { mime_type, .. } => {
            if let Some(drag) = desktop.user.drag.as_mut().filter(|drag| drag.is(it)) {
                drag.is_accepted = mime_type.is_some();
            }
        }
        wl_data_offer::Request::Finish => {
            let dropped = &mut desktop.user.dropped;
            match dropped.iter().position(|drag| drag.is(it)) {
                Some(at) => {
                    if let From::Client(source) = dropped.remove(at).from {
                        source.dnd_finished();
                    }
                }
                None => desktop.mistake("a drag is finished twice, or before it is dropped"),
            }
        }
        _ => {}
    }
});

asked!(
    WpCursorShapeManagerV1,
    (),
    |seen, it, request, known, init| {
        if let wp_cursor_shape_manager_v1::Request::GetPointer {
            cursor_shape_device,
            ..
        } = request
        {
            init.init(cursor_shape_device, ());
        }
    }
);

asked!(
    WpCursorShapeDeviceV1,
    (),
    |seen, it, request, known, init| {
        if let wp_cursor_shape_device_v1::Request::SetShape { serial, shape } = request {
            let mut desktop = seen.desktop();
            if serial == desktop.user.entered {
                desktop.user.shape = shape.into_result().ok();
                desktop.user.is_hidden = false;
            }
        }
    }
);

asked!(
    XdgToplevelDragManagerV1,
    (),
    |seen, it, request, known, init| {
        if let xdg_toplevel_drag_manager_v1::Request::GetXdgToplevelDrag { id, .. } = request {
            init.init(id, ());
        }
    }
);

asked!(XdgToplevelDragV1, (), |seen, it, request, known, init| {
    let mut desktop = seen.desktop();
    match request {
        xdg_toplevel_drag_v1::Request::Attach { toplevel, .. } => {
            let window: usize = *toplevel.data().unwrap();
            desktop.ask(window, "hang at the pointer");
        }
        xdg_toplevel_drag_v1::Request::Destroy if desktop.user.drag.is_some() => {
            desktop.mistake("a window is let go before the button");
        }
        _ => {}
    }
});
