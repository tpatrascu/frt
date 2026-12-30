//! The keyboard, an input method, and other programs that copy and paste.

use std::ffi::{CStr, CString};
use std::fs::File;
use std::io::Write;
use std::os::fd::{AsFd, OwnedFd};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;

use wayland_protocols::wp::primary_selection::zv1::server::{
    zwp_primary_selection_device_manager_v1::{self, ZwpPrimarySelectionDeviceManagerV1},
    zwp_primary_selection_device_v1::ZwpPrimarySelectionDeviceV1,
    zwp_primary_selection_offer_v1::{self, ZwpPrimarySelectionOfferV1},
    zwp_primary_selection_source_v1::ZwpPrimarySelectionSourceV1,
};
use wayland_protocols::wp::text_input::zv3::server::{
    zwp_text_input_manager_v3::{self, ZwpTextInputManagerV3},
    zwp_text_input_v3::{self, ContentPurpose, ZwpTextInputV3},
};
use wayland_protocols::xdg::shell::server::xdg_toplevel;
use wayland_server::protocol::wl_data_offer::WlDataOffer;
use wayland_server::protocol::wl_data_source::WlDataSource;
use wayland_server::protocol::wl_keyboard::{KeyState, KeymapFormat, WlKeyboard};
use wayland_server::protocol::wl_surface::WlSurface;
use wayland_server::{Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch, New, Resource};
use xkbcommon_dl as xkb;

use super::{Desktop, Seen};

// As Linux counts them.
pub const KEY_E: u32 = 18;
pub const KEY_T: u32 = 20;
pub const KEY_A: u32 = 30;
pub const KEY_C: u32 = 46;
pub const KEY_V: u32 = 47;
pub const KEY_ESCAPE: u32 = 1;
pub const KEY_TAB: u32 = 15;
pub const KEY_ENTER: u32 = 28;
pub const KEY_SPACE: u32 = 57;
pub const KEY_DOWN: u32 = 108;
pub const KEY_ACCENT: u32 = 13;
pub const KEY_CONTROL: u32 = 29;
/// Bits of modifiers.
pub const CONTROL: u32 = 4;

#[derive(Default)]
pub struct Writer {
    pub keyboard: Option<WlKeyboard>,
    /// The window that has the keyboard.
    has_keys: Option<usize>,
    text: Option<ZwpTextInputV3>,
    marks: Option<ZwpPrimarySelectionDeviceV1>,
    commits: u32,
    next: Field,
    /// Where the user writes, as the client has said.
    pub field: Field,
    /// How often the client has said something about it.
    pub told: u32,
    /// What the client has copied.
    pub copied: Option<WlDataSource>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Field {
    pub is_on: bool,
    pub place: (i32, i32, i32, i32),
    pub purpose: Option<ContentPurpose>,
}

/// What another program has copied, or drags.
#[derive(Debug)]
pub struct Other {
    pub kinds: Vec<String>,
    pub content: Vec<u8>,
    /// It writes the first half and then nothing, and does not close the pipe either.
    pub hangs: bool,
    /// How often somebody wanted it.
    pub wanted: AtomicUsize,
}

impl Other {
    pub fn new(kinds: &[&str], content: impl Into<Vec<u8>>) -> Arc<Self> {
        Arc::new(Self {
            kinds: kinds.iter().map(|kind| (*kind).to_owned()).collect(),
            content: content.into(),
            hangs: false,
            wanted: AtomicUsize::new(0),
        })
    }

    pub fn write(self: &Arc<Self>, to: OwnedFd) {
        self.wanted.fetch_add(1, Ordering::SeqCst);
        let own = Arc::clone(self);
        thread::spawn(move || {
            let mut to = File::from(to);
            if own.hangs {
                _ = to.write_all(&own.content[..own.content.len() / 2]);
                std::mem::forget(to);
            } else {
                _ = to.write_all(&own.content);
            }
        });
    }
}

/// From whom an offer is.
#[derive(Debug, Clone)]
pub enum From {
    Client(WlDataSource),
    Other(Arc<Other>),
}

impl From {
    pub fn write(&self, kind: String, to: OwnedFd) {
        match self {
            Self::Client(source) => source.send(kind, to.as_fd()),
            Self::Other(other) => other.write(to),
        }
    }
}

/// The map of a keyboard, as the desktop sends it.
pub fn keymap(layouts: &str) -> Vec<u8> {
    let library = xkb::xkbcommon_option().expect("libxkbcommon is installed");
    let layouts = CString::new(layouts).unwrap();
    let names = xkb::xkb_rule_names {
        rules: c"evdev".as_ptr(),
        model: c"pc105".as_ptr(),
        layout: layouts.as_ptr(),
        variant: c"".as_ptr(),
        options: c"".as_ptr(),
    };
    // SAFETY: each result is used only as long as what it belongs to exists.
    unsafe {
        let context = (library.xkb_context_new)(xkb::xkb_context_flags::XKB_CONTEXT_NO_FLAGS);
        let flags = xkb::xkb_keymap_compile_flags::XKB_KEYMAP_COMPILE_NO_FLAGS;
        let map = (library.xkb_keymap_new_from_names)(context, &names, flags);
        assert!(!map.is_null(), "there is no such layout");
        let format = xkb::xkb_keymap_format::XKB_KEYMAP_FORMAT_TEXT_V1;
        let text = (library.xkb_keymap_get_as_string)(map, format);
        let copy = CStr::from_ptr(text).to_bytes_with_nul().to_vec();
        libc::free(text.cast_mut().cast());
        (library.xkb_keymap_unref)(map);
        (library.xkb_context_unref)(context);
        copy
    }
}

pub fn create_globals(display: &DisplayHandle) {
    display.create_global::<Seen, ZwpTextInputManagerV3, ()>(1, ());
    display.create_global::<Seen, ZwpPrimarySelectionDeviceManagerV1, ()>(1, ());
}

impl Desktop {
    /// The user has a keyboard with these layouts, and the first one is active.
    pub fn plug_in(&mut self, layouts: &str) {
        let text = keymap(layouts);
        let mut file = File::from(frt_ipc::handle::create_memfd(c"keys", 0).unwrap());
        file.write_all(&text).unwrap();
        let keyboard = self
            .writer
            .keyboard
            .as_ref()
            .expect("the client asks for it");
        keyboard.keymap(KeymapFormat::XkbV1, file.as_fd(), text.len() as u32);
        keyboard.repeat_info(50, 200);
    }

    fn surface_of(&self, window: usize) -> WlSurface {
        let surface = self.windows[&window].surface.clone().unwrap();
        self.surfaces[&surface].resource.clone().unwrap()
    }

    /// Whoever has the keyboard also looks like it.
    fn set_active(&mut self, window: usize, is_active: bool) {
        let [_, _, width, height] = self.inside(window);
        let state = is_active.then_some(xdg_toplevel::State::Activated);
        self.set_state(window, state.into_iter().collect(), Some((width, height)));
    }

    pub fn give_keys(&mut self, window: usize) {
        self.take_keys();
        self.set_active(window, true);
        let surface = self.surface_of(window);
        let serial = self.next_serial();
        self.writer.has_keys = Some(window);
        let keyboard = self.writer.keyboard.as_ref().unwrap();
        keyboard.enter(serial, &surface, Vec::new());
        keyboard.modifiers(serial, 0, 0, 0, 0);
        if let Some(text) = &self.writer.text {
            text.enter(&surface);
        }
    }

    pub fn take_keys(&mut self) {
        let Some(window) = self.writer.has_keys.take() else {
            return;
        };
        // Whoever has a popup in front looks as if it had the keyboard.
        let mut whole = window;
        while let Some(popup) = self.popup(whole) {
            whole = popup.parent;
        }
        self.set_active(whole, false);
        let surface = self.surface_of(window);
        let serial = self.next_serial();
        self.writer
            .keyboard
            .as_ref()
            .unwrap()
            .leave(serial, &surface);
        if let Some(text) = &self.writer.text {
            text.leave(&surface);
        }
    }

    /// The keyboard goes to a popup, whose window still looks as if it had it.
    pub fn move_keys(&mut self, window: usize) {
        let Some(old) = self.writer.has_keys.replace(window) else {
            self.writer.has_keys = None;
            return;
        };
        let (old, new) = (self.surface_of(old), self.surface_of(window));
        let serial = self.next_serial();
        let keyboard = self.writer.keyboard.as_ref().unwrap();
        keyboard.leave(serial, &old);
        keyboard.enter(serial, &new, Vec::new());
        keyboard.modifiers(serial, 0, 0, 0, 0);
        if let Some(text) = &self.writer.text {
            text.leave(&old);
            text.enter(&new);
        }
    }

    /// The popup that has it is gone.
    pub fn take_keys_back(&mut self, popup: usize, parent: usize) {
        if self.writer.has_keys == Some(popup) {
            self.move_keys(parent);
        }
    }

    pub fn key(&mut self, code: u32, is_down: bool) {
        let serial = self.next_serial();
        if is_down {
            self.user.acted = serial;
        }
        let state = if is_down {
            KeyState::Pressed
        } else {
            KeyState::Released
        };
        self.writer
            .keyboard
            .as_ref()
            .unwrap()
            .key(serial, 0, code, state);
    }

    pub fn strike(&mut self, code: u32) {
        self.key(code, true);
        self.key(code, false);
    }

    pub fn hold_modifiers(&mut self, down: u32, layout: u32) {
        let serial = self.next_serial();
        let keyboard = self.writer.keyboard.as_ref().unwrap();
        keyboard.modifiers(serial, down, 0, 0, layout);
    }

    /// Control and a letter.
    pub fn strike_with_control(&mut self, code: u32) {
        self.key(KEY_CONTROL, true);
        self.hold_modifiers(CONTROL, 0);
        self.strike(code);
        self.key(KEY_CONTROL, false);
        self.hold_modifiers(0, 0);
    }

    /// The input method shows something unfinished, or writes something.
    pub fn compose(&mut self, unfinished: Option<&str>, done: Option<&str>) {
        let text = self.writer.text.as_ref().unwrap();
        if let Some(text_now) = unfinished {
            let end = text_now.len() as i32;
            text.preedit_string(Some(text_now.into()), end, end);
        }
        if let Some(done) = done {
            text.commit_string(Some(done.into()));
        }
        text.done(self.writer.commits);
    }

    fn offer(&mut self, kinds: &[String], from: From) -> WlDataOffer {
        let (user, client) = (&self.user, self.client.clone().unwrap());
        let display = user.display.as_ref().unwrap();
        let offer = client.create_resource::<WlDataOffer, _, Seen>(display, 3, from);
        let offer = offer.unwrap();
        user.device.as_ref().unwrap().data_offer(&offer);
        for kind in kinds {
            offer.offer(kind.clone());
        }
        offer
    }

    /// Another program has copied something.
    pub fn copied_elsewhere(&mut self, other: &Arc<Other>) {
        if let Some(old) = self.writer.copied.take() {
            old.cancelled();
        }
        let offer = self.offer(&other.kinds, From::Other(Arc::clone(other)));
        let device = self.user.device.as_ref().unwrap();
        device.selection(Some(&offer));
    }

    /// Something is marked in another program.
    pub fn marked_elsewhere(&mut self, other: &Arc<Other>) {
        let client = self.client.clone().unwrap();
        let display = self.user.display.as_ref().unwrap();
        let from = From::Other(Arc::clone(other));
        let offer = client.create_resource::<ZwpPrimarySelectionOfferV1, _, Seen>(display, 1, from);
        let offer = offer.unwrap();
        let device = self.writer.marks.as_ref().unwrap();
        device.data_offer(&offer);
        for kind in &other.kinds {
            offer.offer(kind.clone());
        }
        device.selection(Some(&offer));
    }

    /// The client has copied something, and every program is told.
    pub fn copied_by_client(&mut self, source: Option<WlDataSource>) {
        if let Some(old) = std::mem::replace(&mut self.writer.copied, source.clone()) {
            old.cancelled();
        }
        if let Some(source) = source {
            let kinds = self.user.kinds_of(&source);
            let offer = self.offer(&kinds, From::Client(source));
            self.user.device.as_ref().unwrap().selection(Some(&offer));
        }
    }

    /// Another program pastes what the client has copied. It arrives at the other end of the pipe.
    pub fn paste_elsewhere(&mut self, kind: &str) -> File {
        let (from, to) = std::io::pipe().unwrap();
        let source = self.writer.copied.as_ref().expect("something is copied");
        source.send(kind.into(), to.as_fd());
        File::from(OwnedFd::from(from))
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

globals!(ZwpTextInputManagerV3, ZwpPrimarySelectionDeviceManagerV1);

asked!(WlKeyboard, (), |seen, it, request, known, init| {});

asked!(
    ZwpTextInputManagerV3,
    (),
    |seen, it, request, known, init| {
        if let zwp_text_input_manager_v3::Request::GetTextInput { id, .. } = request {
            seen.desktop().writer.text = Some(init.init(id, ()));
        }
    }
);

asked!(ZwpTextInputV3, (), |seen, it, request, known, init| {
    let mut desktop = seen.desktop();
    let writer = &mut desktop.writer;
    match request {
        zwp_text_input_v3::Request::Enable => {
            writer.next = Field {
                is_on: true,
                ..Field::default()
            }
        }
        zwp_text_input_v3::Request::Disable => writer.next = Field::default(),
        zwp_text_input_v3::Request::SetContentType { purpose, .. } => {
            writer.next.purpose = purpose.into_result().ok();
        }
        zwp_text_input_v3::Request::SetCursorRectangle {
            x,
            y,
            width,
            height,
        } => writer.next.place = (x, y, width, height),
        zwp_text_input_v3::Request::Commit => {
            writer.commits += 1;
            writer.told += 1;
            writer.field = writer.next.clone();
            if writer.has_keys.is_none() && writer.field.is_on {
                desktop.mistake("text is written without the keyboard");
            }
        }
        _ => {}
    }
});

asked!(
    ZwpPrimarySelectionDeviceManagerV1,
    (),
    |seen, it, request, known, init| {
        match request {
            zwp_primary_selection_device_manager_v1::Request::GetDevice { id, .. } => {
                seen.desktop().writer.marks = Some(init.init(id, ()));
            }
            zwp_primary_selection_device_manager_v1::Request::CreateSource { id } => {
                init.init(id, ());
            }
            _ => {}
        }
    }
);

asked!(
    ZwpPrimarySelectionDeviceV1,
    (),
    |seen, it, request, known, init| {}
);
asked!(
    ZwpPrimarySelectionSourceV1,
    (),
    |seen, it, request, known, init| {}
);

asked!(
    ZwpPrimarySelectionOfferV1,
    From,
    |seen, it, request, known, init| {
        if let zwp_primary_selection_offer_v1::Request::Receive { mime_type, fd } = request {
            known.write(mime_type, fd);
        }
    }
);
