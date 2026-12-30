//! A compositor without a screen that knows the rules of the protocol, and notes each mistake. GNOME
//! forgives some of them, or ends the connection without saying much.
//!
//! What a surface has changed counts only when its window commits, as with every compositor. So each
//! [`Picture`] is what a user would have seen.
#![allow(dead_code)]

use std::collections::{BTreeMap, HashMap};
use std::fs::File;
use std::os::fd::{AsFd, AsRawFd};
use std::os::unix::fs::FileExt;
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use user::User;
use wayland_protocols::wp::fractional_scale::v1::server::{
    wp_fractional_scale_manager_v1::{self, WpFractionalScaleManagerV1},
    wp_fractional_scale_v1::WpFractionalScaleV1,
};
use wayland_protocols::wp::presentation_time::server::{
    wp_presentation::{self, WpPresentation},
    wp_presentation_feedback::{self, WpPresentationFeedback},
};
use wayland_protocols::wp::viewporter::server::{
    wp_viewport::{self, WpViewport},
    wp_viewporter::{self, WpViewporter},
};
use wayland_protocols::xdg::shell::server::{
    xdg_popup::{self, XdgPopup},
    xdg_positioner::{self, Anchor, Gravity, XdgPositioner},
    xdg_surface::{self, XdgSurface},
    xdg_toplevel::{self, XdgToplevel},
    xdg_wm_base::{self, XdgWmBase},
};
use wayland_server::backend::{ClientData, ClientId, DisconnectReason, ObjectId};
use wayland_server::protocol::{
    wl_buffer::{self, WlBuffer},
    wl_callback::WlCallback,
    wl_compositor::{self, WlCompositor},
    wl_region::WlRegion,
    wl_shm::{self, WlShm},
    wl_shm_pool::{self, WlShmPool},
    wl_subcompositor::{self, WlSubcompositor},
    wl_subsurface::{self, WlSubsurface},
    wl_surface::{self, WlSurface},
};
use wayland_server::{
    Client, DataInit, Dispatch, Display, DisplayHandle, GlobalDispatch, New, Resource,
};
use writer::Writer;

/// What a client asks of one kind of object.
macro_rules! asked {
    ($name:ty, $data:ty, |$seen:ident, $it:ident, $request:ident, $known:ident, $init:ident| $body:block) => {
        impl Dispatch<$name, $data> for Seen {
            #[allow(unused_variables)]
            fn request(
                $seen: &mut Self,
                _: &Client,
                $it: &$name,
                $request: <$name as Resource>::Request,
                $known: &$data,
                _: &DisplayHandle,
                $init: &mut DataInit<'_, Self>,
            ) $body
        }
    };
}

pub mod user;
pub mod writer;

#[derive(Debug, Clone, Default)]
struct State {
    /// `None` shows nothing.
    buffer: Option<WlBuffer>,
    source: Option<[f64; 4]>,
    destination: Option<(i32, i32)>,
    is_opaque: bool,
    /// From behind to the front, each with its corner.
    children: Vec<(ObjectId, (i32, i32))>,
    has_new_buffer: bool,
    has_damage: bool,
}

impl State {
    /// What the next one starts from.
    fn go_on(&mut self) -> Self {
        let next = Self {
            has_new_buffer: false,
            has_damage: false,
            ..self.clone()
        };
        std::mem::replace(self, next)
    }

    /// A newer one takes its place before anybody has seen it.
    fn follow(&mut self, newer: Self) {
        let (buffer, damage) = (self.has_new_buffer, self.has_damage);
        *self = newer;
        self.has_new_buffer |= buffer;
        self.has_damage |= damage;
    }
}

/// The state of a surface goes through four hands. The client commits it, the surface that it is in is
/// committed as well, and only the commit of the window shows it.
#[derive(Default)]
struct Surface {
    resource: Option<WlSurface>,
    parent: Option<ObjectId>,
    pending: State,
    cached: Option<State>,
    ready: Option<State>,
    shown: State,
    /// Something of it is new in the last picture, so that a desktop draws it.
    is_new: bool,
    callbacks: Vec<WlCallback>,
    feedback: Vec<WpPresentationFeedback>,
}

#[derive(Default)]
struct Window {
    surface: Option<ObjectId>,
    shell: Option<XdgSurface>,
    toplevel: Option<XdgToplevel>,
    popup: Option<Popup>,
    title: String,
    /// Left, top, width, height, without the margin.
    pub inside: [i32; 4],
    min_size: (i32, i32),
    state: Vec<xdg_toplevel::State>,
    sent: Vec<u32>,
    is_acked: bool,
    has_first_commit: bool,
}

/// What a window is if it belongs to another one.
#[derive(Debug, Clone)]
pub struct Popup {
    resource: XdgPopup,
    pub parent: usize,
    /// Counted from the corner of the parent, without its margin.
    pub place: [i32; 4],
    /// It gets the keyboard, and closes when the user does something elsewhere.
    pub has_grab: bool,
}

#[derive(Debug, Clone, Default)]
struct Positioner {
    size: (i32, i32),
    anchor_rect: [i32; 4],
    anchor: Option<Anchor>,
    gravity: Option<Gravity>,
}

impl Positioner {
    /// The screen is large enough for everything.
    fn place(&self) -> [i32; 4] {
        let [x, y, width, height] = self.anchor_rect;
        let (is_right, is_below) = match self.anchor {
            Some(Anchor::BottomLeft) => (false, true),
            Some(Anchor::TopRight) => (true, false),
            Some(Anchor::BottomRight) => (true, true),
            _ => (false, false),
        };
        let x = x + if is_right { width } else { 0 };
        let y = y + if is_below { height } else { 0 };
        [x, y, self.size.0, self.size.1]
    }
}

struct Pool {
    file: File,
    size: i32,
}

#[derive(Debug, Clone)]
struct Memory {
    pool: Arc<Mutex<Option<File>>>,
    offset: i32,
    size: (i32, i32),
    stride: i32,
    has_alpha: bool,
}

/// A rectangle with its colour or content, as it is on the screen.
#[derive(Debug, Clone, PartialEq)]
pub struct Part {
    /// In points of the window.
    pub place: [i32; 4],
    /// In pixels of the buffer.
    pub source: [f64; 4],
    pub size: (i32, i32),
    /// Of the first pixel that is shown.
    pub color: [u8; 4],
}

/// What a window showed after a commit, from behind to the front.
#[derive(Debug, Clone, PartialEq)]
pub struct Picture {
    pub window: usize,
    /// The refresh of the screen that shows it, unless a later one takes its place before.
    pub refresh: u64,
    /// Something in it was drawn again, and not only moved or filled with a colour.
    pub is_drawn: bool,
    /// Counted from the corner of the window, without its margin.
    pub parts: Vec<Part>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Screenshot {
    pub width: i32,
    pub height: i32,
    pub pixels: Vec<[u8; 4]>,
}

impl Screenshot {
    /// Left, top, width and height of whatever is different. Both have the same size.
    pub fn difference(&self, other: &Self) -> Option<[i32; 4]> {
        assert_eq!((self.width, self.height), (other.width, other.height));
        let pixels = self.pixels.iter().zip(&other.pixels).enumerate();
        let places = pixels.filter(|(_, (a, b))| a != b);
        let places = places.map(|(at, _)| (at as i32 % self.width, at as i32 / self.width));
        let edges = places.fold(None, |edges: Option<[i32; 4]>, (x, y)| {
            let [left, top, right, bottom] = edges.unwrap_or([x, y, x, y]);
            Some([left.min(x), top.min(y), right.max(x), bottom.max(y)])
        });
        edges.map(|[left, top, right, bottom]| [left, top, right - left + 1, bottom - top + 1])
    }
}

#[derive(Default)]
pub struct Desktop {
    pub mistakes: Vec<String>,
    pub pictures: Vec<Picture>,
    /// How often the client has said that something has changed.
    pub commits: u64,
    surfaces: HashMap<ObjectId, Surface>,
    windows: BTreeMap<usize, Window>,
    positioners: HashMap<ObjectId, Positioner>,
    buffers: HashMap<ObjectId, Memory>,
    subsurfaces: HashMap<ObjectId, ObjectId>,
    /// The size for new windows. The client may choose with none.
    pub size: Option<(i32, i32)>,
    /// In steps of 1/120. `None` if this compositor knows no fractions.
    pub scale: Option<u32>,
    /// Buffers are released as soon as they are shown. GNOME does that, others wait for the next one.
    pub keeps_buffers: bool,
    kept: HashMap<ObjectId, WlBuffer>,
    scales: Vec<WpFractionalScaleV1>,
    serial: u32,
    is_drawn: bool,
    pub ticks: u64,
    /// How often the screen shows a new picture. Otherwise, it does as soon as there is one.
    pub refresh: Option<Duration>,
    client: Option<Client>,
    pub user: User,
    pub writer: Writer,
    /// What the client has asked of windows, with their numbers.
    pub asked: Vec<(usize, String)>,
}

impl Desktop {
    /// Its windows begin with this size.
    pub fn with_size(size: (i32, i32)) -> Self {
        Self {
            size: Some(size),
            ..Self::default()
        }
    }

    pub fn with_refresh(size: Option<(i32, i32)>, refresh: Duration) -> Self {
        Self {
            size,
            refresh: Some(refresh),
            ..Self::default()
        }
    }

    fn ask(&mut self, window: usize, what: impl Into<String>) {
        self.asked.push((window, what.into()));
    }

    /// It has no place anymore, which counts at once.
    fn forget(&mut self, id: &ObjectId) {
        for surface in self.surfaces.values_mut() {
            let states = [
                Some(&mut surface.pending),
                surface.cached.as_mut(),
                surface.ready.as_mut(),
                Some(&mut surface.shown),
            ];
            for state in states.into_iter().flatten() {
                state.children.retain(|(child, _)| child != id);
            }
        }
    }

    fn mistake(&mut self, what: impl Into<String>) {
        self.mistakes.push(what.into());
    }

    fn configure(&mut self, number: usize, size: Option<(i32, i32)>) {
        self.serial += 1;
        let serial = self.serial;
        if let Some(window) = self.windows.get_mut(&number)
            && let (Some(shell), Some(toplevel)) = (&window.shell, &window.toplevel)
        {
            let (width, height) = size.unwrap_or((0, 0));
            let states = window.state.iter();
            let states = states.flat_map(|&state| (state as u32).to_ne_bytes());
            toplevel.configure(width, height, states.collect());
            shell.configure(serial);
            window.sent.push(serial);
        }
    }

    /// `None` for a window of its own.
    pub fn popup(&self, number: usize) -> Option<&Popup> {
        self.windows.get(&number)?.popup.as_ref()
    }

    /// From the first one, which others belong to.
    pub fn popups(&self) -> Vec<usize> {
        let popups = self.windows.iter();
        let popups = popups.filter(|(_, window)| window.popup.is_some());
        popups.map(|(number, _)| *number).collect()
    }

    /// The user does something in another program, so all popups that have the keyboard close.
    pub fn end_popups(&self) {
        for popup in self.popups().into_iter().rev() {
            let popup = self.windows[&popup].popup.as_ref().unwrap();
            if popup.has_grab {
                popup.resource.popup_done();
            }
        }
    }

    /// The desktop shows a window in another way.
    pub fn set_state(
        &mut self,
        number: usize,
        state: Vec<xdg_toplevel::State>,
        size: Option<(i32, i32)>,
    ) {
        if let Some(window) = self.windows.get_mut(&number) {
            window.state = state;
        }
        self.configure(number, size);
    }

    /// Left, top, width and height of a window without its margin.
    pub fn inside(&self, number: usize) -> [i32; 4] {
        self.windows[&number].inside
    }

    pub fn min_size(&self, number: usize) -> (i32, i32) {
        self.windows[&number].min_size
    }

    pub fn numbers(&self) -> Vec<usize> {
        self.windows.keys().copied().collect()
    }

    /// What a window shows now.
    pub fn last(&self, number: usize) -> Option<&Picture> {
        let mut pictures = self.pictures.iter().rev();
        pictures.find(|picture| picture.window == number)
    }

    /// The user changes the size of a window.
    pub fn resize(&mut self, number: usize, size: (i32, i32)) {
        self.configure(number, Some(size));
    }

    /// The window moves to a screen with other pixels.
    pub fn rescale(&mut self, scale: u32) {
        self.scale = Some(scale);
        for at in &self.scales {
            at.preferred_scale(scale);
        }
    }

    pub fn close(&mut self, number: usize) {
        if let Some(toplevel) = self
            .windows
            .get(&number)
            .and_then(|it| it.toplevel.as_ref())
        {
            toplevel.close();
        }
    }

    pub fn titles(&self) -> Vec<String> {
        self.windows.values().map(|it| it.title.clone()).collect()
    }

    /// The parts of a surface and of everything in front of it.
    fn parts(&self, id: &ObjectId, at: (i32, i32), parts: &mut Vec<Part>) {
        let Some(surface) = self.surfaces.get(id) else {
            return;
        };
        let Some(buffer) = &surface.shown.buffer else {
            // Without a buffer, those above it are not shown either.
            return;
        };
        if let Some(memory) = self.buffers.get(&buffer.id()) {
            let size = memory.size;
            let all = [0.0, 0.0, f64::from(size.0), f64::from(size.1)];
            let source = surface.shown.source.unwrap_or(all);
            let (width, height) = surface
                .shown
                .destination
                .unwrap_or((source[2] as i32, source[3] as i32));
            let start = memory.offset + source[1] as i32 * memory.stride + source[0] as i32 * 4;
            let mut color = [0; 4];
            if let Some(file) = &*memory.pool.lock().unwrap() {
                _ = file.read_exact_at(&mut color, start as u64);
            }
            parts.push(Part {
                place: [at.0, at.1, width, height],
                source,
                size,
                color,
            });
        }
        for (child, (x, y)) in &surface.shown.children {
            self.parts(child, (at.0 + x, at.1 + y), parts);
        }
    }

    /// Every pixel of a window, with one pixel for each point.
    pub fn screenshot(&self, number: usize) -> Screenshot {
        let window = &self.windows[&number];
        let [x, y, width, height] = window.inside;
        let mut picture = Screenshot {
            width,
            height,
            pixels: vec![[0; 4]; (width * height) as usize],
        };
        if let Some(surface) = &window.surface {
            self.draw(surface, (-x, -y), &mut picture);
        }
        picture
    }

    fn draw(&self, id: &ObjectId, at: (i32, i32), picture: &mut Screenshot) {
        let Some((shown, buffer)) = self
            .surfaces
            .get(id)
            .and_then(|it| Some((&it.shown, it.shown.buffer.as_ref()?)))
        else {
            return;
        };
        if let Some(memory) = self.buffers.get(&buffer.id()) {
            let mut bytes = vec![0; (memory.stride * memory.size.1) as usize];
            if let Some(file) = &*memory.pool.lock().unwrap() {
                file.read_exact_at(&mut bytes, memory.offset as u64)
                    .unwrap();
            }
            let all = [0.0, 0.0, memory.size.0.into(), memory.size.1.into()];
            let source = shown.source.unwrap_or(all);
            let (width, height) = shown
                .destination
                .unwrap_or((source[2] as i32, source[3] as i32));
            let ys = 0.max(-at.1)..height.min(picture.height - at.1);
            for y in ys {
                let from_y = source[1] + (f64::from(y) + 0.5) * source[3] / f64::from(height);
                for x in 0.max(-at.0)..width.min(picture.width - at.0) {
                    let from_x = source[0] + (f64::from(x) + 0.5) * source[2] / f64::from(width);
                    let from = from_y as usize * memory.stride as usize + from_x as usize * 4;
                    let color: [u8; 4] = bytes[from..from + 4].try_into().unwrap();
                    let to = &mut picture.pixels[((at.1 + y) * picture.width + at.0 + x) as usize];
                    let is_over = memory.has_alpha && !shown.is_opaque;
                    *to = match color[3] {
                        255 => color,
                        _ if !is_over => [color[0], color[1], color[2], 255],
                        alpha => std::array::from_fn(|i| {
                            let below = u32::from(to[i]) * (255 - u32::from(alpha)) / 255;
                            color[i].saturating_add(below as u8)
                        }),
                    };
                }
            }
        }
        for (child, (x, y)) in &shown.children {
            self.draw(child, (at.0 + x, at.1 + y), picture);
        }
    }

    fn check_state(&mut self, id: &ObjectId) {
        let Some(surface) = self.surfaces.get(id) else {
            return;
        };
        let state = surface.pending.clone();
        let (is_new, has_damage) = (state.has_new_buffer, state.has_damage);
        let mut mistakes = Vec::new();
        if let Some(buffer) = &state.buffer {
            match self.buffers.get(&buffer.id()) {
                None if is_new => mistakes.push("a buffer is shown that does not exist".into()),
                None => {}
                Some(memory) => {
                    let (width, height) = (f64::from(memory.size.0), f64::from(memory.size.1));
                    if let Some([x, y, w, h]) = state.source {
                        if x < 0.0 || y < 0.0 || x + w > width || y + h > height {
                            mistakes
                                .push(format!("{:?} is not in {width} x {height}", state.source));
                        }
                        let is_whole = w.fract() == 0.0 && h.fract() == 0.0;
                        if state.destination.is_none() && !is_whole {
                            mistakes.push("a part of a pixel has no size".into());
                        }
                    }
                    if is_new && !has_damage {
                        mistakes.push("a buffer is shown without saying what has changed".into());
                    }
                }
            }
        }
        self.mistakes.extend(mistakes);
    }

    fn commit(&mut self, id: &ObjectId) {
        self.commits += 1;
        self.check_state(id);
        let window = self
            .windows
            .iter()
            .find(|(_, it)| it.surface.as_ref() == Some(id));
        let window = window.map(|(number, _)| *number);
        let Some(surface) = self.surfaces.get_mut(id) else {
            return;
        };
        let has_buffer = surface.pending.buffer.is_some();
        let state = surface.pending.go_on();
        let children: Vec<_> = state.children.iter().map(|(id, _)| id.clone()).collect();
        match &mut surface.cached {
            Some(cached) => cached.follow(state),
            None => surface.cached = Some(state),
        }
        let is_inside = surface.parent.is_some();
        // What those in it have committed before counts with this.
        for child in children {
            if let Some(inner) = self.surfaces.get_mut(&child)
                && let Some(cached) = inner.cached.take()
            {
                match &mut inner.ready {
                    Some(ready) => ready.follow(cached),
                    None => inner.ready = Some(cached),
                }
            }
        }
        if is_inside {
            return;
        }
        let Some(number) = window else {
            if has_buffer && self.user.icon.as_ref() != Some(id) {
                self.mistake("a surface that is not in a window shows something");
            }
            return;
        };
        let entry = self.windows.get_mut(&number).expect("it was found");
        if !entry.has_first_commit {
            entry.has_first_commit = true;
            entry.state = vec![xdg_toplevel::State::Activated];
            let popup = entry.popup.clone();
            let size = self.size;
            if has_buffer {
                self.mistake("a window shows something in its first commit");
            }
            if let Some(popup) = popup {
                self.serial += 1;
                let [x, y, width, height] = popup.place;
                popup.resource.configure(x, y, width, height);
                let window = self.windows.get_mut(&number).unwrap();
                window.shell.as_ref().unwrap().configure(self.serial);
                window.sent.push(self.serial);
                if popup.has_grab {
                    self.move_keys(number);
                }
                return;
            }
            self.configure(number, size);
            return;
        }
        let ([x, y, ..], is_acked) = (entry.inside, entry.is_acked);
        if has_buffer && !is_acked {
            self.mistake("a window shows something before it knows its size");
        }
        if let Some(surface) = self.surfaces.get_mut(id) {
            surface.ready = surface.cached.take();
        }
        self.apply(id);
        let mut parts = Vec::new();
        self.parts(id, (-x, -y), &mut parts);
        self.pictures.push(Picture {
            window: number,
            refresh: self.ticks + 1,
            is_drawn: std::mem::take(&mut self.is_drawn),
            parts,
        });
    }

    /// Everything that was committed below a window counts from now on.
    fn apply(&mut self, id: &ObjectId) {
        let Some(surface) = self.surfaces.get_mut(id) else {
            return;
        };
        let mut old = None;
        let mut new = None;
        if let Some(ready) = surface.ready.take() {
            surface.is_new |= ready.has_new_buffer || ready.has_damage;
            let memory = ready.buffer.as_ref();
            let memory = memory.and_then(|it| self.buffers.get(&it.id()));
            self.is_drawn |= ready.has_damage && memory.is_some_and(|it| it.size != (1, 1));
            if ready.has_new_buffer {
                new.clone_from(&ready.buffer);
            }
            old = std::mem::replace(&mut surface.shown, ready).buffer;
        }
        let children = surface.shown.children.clone();
        if let Some(new) = new {
            if self.keeps_buffers {
                if let Some(old) = old.filter(|old| *old != new) {
                    old.release();
                }
                self.kept.insert(id.clone(), new);
            } else {
                new.release();
            }
        }
        for (child, _) in children {
            self.apply(&child);
        }
    }

    /// The screen shows the next picture.
    fn tick(&mut self) {
        self.ticks += 1;
        let nanoseconds = now_ns();
        let refresh = self.refresh.unwrap_or(Duration::from_millis(2));
        let mut changed = Vec::new();
        for surface in self.surfaces.values_mut() {
            // On a quiet screen, GNOME answers only for what has changed.
            if std::mem::take(&mut surface.is_new) {
                changed.append(&mut surface.callbacks);
                for feedback in surface.feedback.drain(..) {
                    let seconds = nanoseconds / 1_000_000_000;
                    let rest = (nanoseconds % 1_000_000_000) as u32;
                    let kind = wp_presentation_feedback::Kind::empty();
                    let (high, low) = ((seconds >> 32) as u32, seconds as u32);
                    feedback.presented(high, low, rest, refresh.as_nanos() as u32, 0, 0, kind);
                }
            }
        }
        for callback in changed {
            callback.done((nanoseconds / 1_000_000) as u32);
        }
    }
}

/// By the clock that the client is told to use.
pub fn now_ns() -> u64 {
    let mut now = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: it writes only into `now`.
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut now) };
    now.tv_sec as u64 * 1_000_000_000 + now.tv_nsec as u64
}

/// Runs on a thread of its own until it is dropped.
pub struct Compositor {
    pub desktop: Arc<Mutex<Desktop>>,
    is_over: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

struct Nothing;

impl ClientData for Nothing {
    fn initialized(&self, _: ClientId) {}
    fn disconnected(&self, _: ClientId, _: DisconnectReason) {}
}

/// Dispatching needs a type of its own, and tests look at the state meanwhile.
pub struct Seen(Arc<Mutex<Desktop>>);

impl Seen {
    fn desktop(&self) -> MutexGuard<'_, Desktop> {
        self.0.lock().unwrap()
    }
}

impl Compositor {
    /// Returns the end for the client.
    pub fn start(desktop: Desktop) -> (Self, UnixStream) {
        let (own, other) = UnixStream::pair().unwrap();
        let mut display = Display::<Seen>::new().unwrap();
        let handle = display.handle();
        handle.create_global::<Seen, WlCompositor, ()>(6, ());
        handle.create_global::<Seen, WlSubcompositor, ()>(1, ());
        handle.create_global::<Seen, WlShm, ()>(1, ());
        handle.create_global::<Seen, XdgWmBase, ()>(6, ());
        handle.create_global::<Seen, WpViewporter, ()>(1, ());
        handle.create_global::<Seen, WpPresentation, ()>(1, ());
        user::create_globals(&handle);
        writer::create_globals(&handle);
        if desktop.scale.is_some() {
            handle.create_global::<Seen, WpFractionalScaleManagerV1, ()>(1, ());
        }
        let desktop = Arc::new(Mutex::new(desktop));
        let is_over = Arc::new(AtomicBool::new(false));
        let mut seen = Seen(Arc::clone(&desktop));
        let end = Arc::clone(&is_over);
        let thread = thread::spawn(move || {
            let client = display.handle().insert_client(own, Arc::new(Nothing));
            seen.desktop().client = Some(client.unwrap());
            let refresh = seen.desktop().refresh;
            let mut next = Instant::now();
            while !end.load(Ordering::SeqCst) {
                let mut wait = libc::pollfd {
                    fd: display.as_fd().as_raw_fd(),
                    events: libc::POLLIN,
                    revents: 0,
                };
                // SAFETY: there is one entry, and it lives until the call returns.
                unsafe { libc::poll(&mut wait, 1, 1) };
                display.dispatch_clients(&mut seen).unwrap();
                if next <= Instant::now() {
                    seen.desktop().tick();
                    let now = Instant::now();
                    let refresh = refresh.unwrap_or_default();
                    // A test may have held it up. It does not catch up, so there is always a whole
                    // refresh between two pictures.
                    let is_late = now - next > refresh / 8;
                    next = if is_late { now } else { next } + refresh;
                }
                display.flush_clients().unwrap();
            }
        });
        let compositor = Self {
            desktop,
            is_over,
            thread: Some(thread),
        };
        (compositor, other)
    }

    pub fn desktop(&self) -> MutexGuard<'_, Desktop> {
        self.desktop.lock().unwrap()
    }

    /// Wait for something that a client does.
    #[track_caller]
    pub fn until(&self, what: &str, mut is_done: impl FnMut(&Desktop) -> bool) {
        for _ in 0..5_000 {
            if is_done(&self.desktop()) {
                return;
            }
            thread::sleep(Duration::from_millis(2));
        }
        panic!("{what}: {:?}", self.desktop().mistakes);
    }
}

impl Drop for Compositor {
    fn drop(&mut self) {
        self.is_over.store(true, Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            _ = thread.join();
        }
    }
}

// --- What the client asks for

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
    WlCompositor,
    WlSubcompositor,
    XdgWmBase,
    WpViewporter,
    WpFractionalScaleManagerV1
);

impl GlobalDispatch<WlShm, ()> for Seen {
    fn bind(
        _: &mut Self,
        _: &DisplayHandle,
        _: &Client,
        new: New<WlShm>,
        _: &(),
        init: &mut DataInit<'_, Self>,
    ) {
        let shm = init.init(new, ());
        shm.format(wl_shm::Format::Argb8888);
        shm.format(wl_shm::Format::Abgr8888);
    }
}

impl GlobalDispatch<WpPresentation, ()> for Seen {
    fn bind(
        _: &mut Self,
        _: &DisplayHandle,
        _: &Client,
        new: New<WpPresentation>,
        _: &(),
        init: &mut DataInit<'_, Self>,
    ) {
        init.init(new, ()).clock_id(libc::CLOCK_MONOTONIC as u32);
    }
}

asked!(WlCompositor, (), |seen, it, request, known, init| {
    match request {
        wl_compositor::Request::CreateSurface { id } => {
            let resource = init.init(id, ());
            let surface = Surface {
                resource: Some(resource.clone()),
                ..Surface::default()
            };
            seen.desktop().surfaces.insert(resource.id(), surface);
        }
        wl_compositor::Request::CreateRegion { id } => _ = init.init(id, ()),
        _ => {}
    }
});

asked!(WlRegion, (), |seen, it, request, known, init| {});

asked!(WlSurface, (), |seen, it, request, known, init| {
    let id = it.id();
    let mut desktop = seen.desktop();
    if let wl_surface::Request::Commit = request {
        desktop.commit(&id);
        return;
    }
    if let wl_surface::Request::Destroy = request {
        if desktop
            .windows
            .values()
            .any(|window| window.surface.as_ref() == Some(&id))
        {
            desktop.mistake("the surface of a window goes before the window");
        }
        if desktop.subsurfaces.values().any(|surface| *surface == id) {
            desktop.mistake("a surface goes before its place");
        }
        desktop.surfaces.remove(&id);
        desktop.forget(&id);
        return;
    }
    let surface = desktop.surfaces.get_mut(&id).expect("it exists");
    match request {
        wl_surface::Request::Attach { buffer, x, y } => {
            surface.pending.buffer = buffer;
            surface.pending.has_new_buffer = true;
            if (x, y) != (0, 0) {
                desktop.mistake("a buffer is shown at a place");
            }
        }
        wl_surface::Request::Damage { width, height, .. }
        | wl_surface::Request::DamageBuffer { width, height, .. } => {
            surface.pending.has_damage = true;
            if width <= 0 || height <= 0 {
                desktop.mistake("something without a size has changed");
            }
        }
        wl_surface::Request::Frame { callback } => {
            surface.callbacks.push(init.init(callback, ()));
        }
        wl_surface::Request::SetOpaqueRegion { region } => {
            surface.pending.is_opaque = region.is_some();
        }
        _ => {}
    }
});

asked!(WlCallback, (), |seen, it, request, known, init| {});

asked!(WlSubcompositor, (), |seen, it, request, known, init| {
    if let wl_subcompositor::Request::GetSubsurface {
        id,
        surface,
        parent,
    } = request
    {
        let place = init.init(id, ());
        let mut desktop = seen.desktop();
        if surface == parent {
            desktop.mistake("a surface is in itself");
        }
        if !desktop.surfaces.contains_key(&parent.id()) {
            desktop.mistake("the parent is gone");
            return;
        }
        let inner = desktop.surfaces.get_mut(&surface.id()).expect("it exists");
        if inner.parent.replace(parent.id()).is_some() {
            desktop.mistake("a surface has two places");
        }
        let above = desktop.surfaces.get_mut(&parent.id()).expect("it exists");
        above.pending.children.push((surface.id(), (0, 0)));
        desktop.subsurfaces.insert(place.id(), surface.id());
    }
});

asked!(WlSubsurface, (), |seen, it, request, known, init| {
    let mut desktop = seen.desktop();
    let Some(id) = desktop.subsurfaces.get(&it.id()).cloned() else {
        return;
    };
    let parent = desktop
        .surfaces
        .get(&id)
        .and_then(|surface| surface.parent.clone());
    match request {
        wl_subsurface::Request::SetPosition { x, y } => {
            let above = parent.and_then(|parent| desktop.surfaces.get_mut(&parent));
            let mut children = above.into_iter().flat_map(|it| &mut it.pending.children);
            if let Some((_, corner)) = children.find(|(child, _)| *child == id) {
                *corner = (x, y);
            }
        }
        wl_subsurface::Request::PlaceAbove { ref sibling }
        | wl_subsurface::Request::PlaceBelow { ref sibling } => {
            let is_above = matches!(request, wl_subsurface::Request::PlaceAbove { .. });
            let above = parent.and_then(|parent| desktop.surfaces.get_mut(&parent));
            let Some(children) = above.map(|parent| &mut parent.pending.children) else {
                return;
            };
            let Some(from) = children.iter().position(|(child, _)| *child == id) else {
                return;
            };
            let moved = children.remove(from);
            match children
                .iter()
                .position(|(child, _)| *child == sibling.id())
            {
                Some(at) => children.insert(at + usize::from(is_above), moved),
                None => desktop.mistake("a surface is placed next to one from elsewhere"),
            }
        }
        wl_subsurface::Request::SetDesync => {
            desktop.mistake("a layer appears without its window");
        }
        wl_subsurface::Request::Destroy => {
            desktop.subsurfaces.remove(&it.id());
            desktop.forget(&id);
            if let Some(surface) = desktop.surfaces.get_mut(&id) {
                surface.parent = None;
            }
        }
        _ => {}
    }
});

asked!(WlShm, (), |seen, it, request, known, init| {
    if let wl_shm::Request::CreatePool { id, fd, size } = request {
        let file = File::from(fd);
        if file.metadata().unwrap().len() < size as u64 {
            seen.desktop().mistake("a pool is larger than its file");
        }
        init.init(id, Arc::new(Mutex::new(Some(file))));
    }
});

type Shared = Arc<Mutex<Option<File>>>;

asked!(WlShmPool, Shared, |seen, it, request, known, init| {
    if let wl_shm_pool::Request::CreateBuffer {
        id,
        offset,
        width,
        height,
        stride,
        format,
    } = request
    {
        let buffer = init.init(id, ());
        let length = known
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .metadata()
            .unwrap()
            .len();
        let mut desktop = seen.desktop();
        let end = i64::from(offset) + i64::from(stride) * i64::from(height);
        if width <= 0 || height <= 0 || stride < width * 4 || end > length as i64 {
            desktop.mistake(format!("a buffer of {width} x {height} does not fit"));
        }
        let format = format.into_result();
        if !matches!(format, Ok(wl_shm::Format::Abgr8888)) {
            desktop.mistake(format!("the format {format:?}"));
        }
        let memory = Memory {
            pool: Arc::clone(known),
            offset,
            size: (width, height),
            stride,
            has_alpha: true,
        };
        desktop.buffers.insert(buffer.id(), memory);
    }
});

asked!(WlBuffer, (), |seen, it, request, known, init| {
    if let wl_buffer::Request::Destroy = request {
        let mut desktop = seen.desktop();
        let waits = |state: &State| state.has_new_buffer && state.buffer.as_ref() == Some(it);
        let is_waiting = |surface: &Surface| {
            let states = [
                Some(&surface.pending),
                surface.cached.as_ref(),
                surface.ready.as_ref(),
            ];
            states.into_iter().flatten().any(waits)
        };
        if desktop.surfaces.values().any(is_waiting) {
            desktop.mistake("a buffer goes before it was shown");
        }
        desktop.buffers.remove(&it.id());
        desktop.kept.retain(|_, kept| kept != it);
    }
});

asked!(XdgWmBase, (), |seen, it, request, known, init| {
    if let xdg_wm_base::Request::CreatePositioner { id } = request {
        let positioner = init.init(id, ());
        let new = Positioner::default();
        seen.desktop().positioners.insert(positioner.id(), new);
        return;
    }
    if let xdg_wm_base::Request::GetXdgSurface { id, surface } = request {
        let mut desktop = seen.desktop();
        let number = desktop.windows.keys().last().map_or(1, |last| last + 1);
        if desktop.surfaces[&surface.id()].pending.buffer.is_some() {
            desktop.mistake("a window begins with a buffer");
        }
        let shell = init.init(id, number);
        let window = Window {
            surface: Some(surface.id()),
            shell: Some(shell),
            ..Window::default()
        };
        desktop.windows.insert(number, window);
    }
});

asked!(XdgSurface, usize, |seen, it, request, known, init| {
    let mut desktop = seen.desktop();
    match request {
        xdg_surface::Request::GetToplevel { id } => {
            let toplevel = init.init(id, *known);
            if let Some(scale) = desktop.scale {
                for at in &desktop.scales {
                    at.preferred_scale(scale);
                }
            }
            desktop.windows.get_mut(known).expect("it exists").toplevel = Some(toplevel);
        }
        xdg_surface::Request::GetPopup {
            id,
            parent,
            positioner,
        } => {
            let popup = init.init(id, *known);
            let parent: usize = *parent.expect("it has a parent").data().unwrap();
            let positioner = desktop.positioners[&positioner.id()].clone();
            let place = positioner.place();
            let [x, y, width, height] = positioner.anchor_rect;
            let [_, _, all_width, all_height] = desktop.windows[&parent].inside;
            if width < 1 || height < 1 || place[2] < 1 || place[3] < 1 {
                desktop.mistake("a popup has no size or no place");
            }
            if x < 0 || y < 0 || x + width > all_width || y + height > all_height {
                desktop.mistake("a popup is not at its window");
            }
            if positioner.gravity != Some(Gravity::BottomRight) {
                desktop.mistake("this desktop does not know such a popup");
            }
            let window = desktop.windows.get_mut(known).expect("it exists");
            window.popup = Some(Popup {
                resource: popup,
                parent,
                place,
                has_grab: false,
            });
        }
        xdg_surface::Request::AckConfigure { serial } => {
            let window = desktop.windows.get_mut(known).expect("it exists");
            match window.sent.iter().position(|sent| *sent == serial) {
                Some(at) => {
                    window.sent.drain(..=at);
                    window.is_acked = true;
                }
                None => desktop.mistake("a size is confirmed that was never sent, or twice"),
            }
        }
        xdg_surface::Request::SetWindowGeometry {
            x,
            y,
            width,
            height,
        } => {
            if let Some(window) = desktop.windows.get_mut(known) {
                window.inside = [x, y, width, height];
            }
            if width <= 0 || height <= 0 {
                desktop.mistake("a window without a size");
            }
        }
        xdg_surface::Request::Destroy => {
            let window = desktop.windows.remove(known);
            let has_role = |window: Window| window.toplevel.is_some() || window.popup.is_some();
            if window.is_some_and(has_role) {
                desktop.mistake("a window goes in the wrong order");
            }
        }
        _ => {}
    }
});

asked!(XdgToplevel, usize, |seen, it, request, known, init| {
    let mut desktop = seen.desktop();
    let window = desktop.windows.get_mut(known).expect("it exists");
    match request {
        xdg_toplevel::Request::SetTitle { title } => window.title = title,
        xdg_toplevel::Request::Destroy => {
            window.toplevel = None;
            let mut popups = desktop.windows.values().filter_map(|it| it.popup.as_ref());
            if popups.any(|popup| popup.parent == *known) {
                desktop.mistake("a window goes before its popups");
            }
        }
        xdg_toplevel::Request::SetMinSize { width, height } => window.min_size = (width, height),
        xdg_toplevel::Request::SetMaximized => desktop.ask(*known, "maximize"),
        xdg_toplevel::Request::UnsetMaximized => desktop.ask(*known, "unmaximize"),
        xdg_toplevel::Request::SetFullscreen { .. } => desktop.ask(*known, "fullscreen"),
        xdg_toplevel::Request::UnsetFullscreen => desktop.ask(*known, "leave fullscreen"),
        xdg_toplevel::Request::SetMinimized => desktop.ask(*known, "minimize"),
        xdg_toplevel::Request::Move { .. } => desktop.ask(*known, "move"),
        xdg_toplevel::Request::Resize { edges, .. } => {
            desktop.ask(*known, format!("resize {:?}", edges.into_result().unwrap()));
        }
        xdg_toplevel::Request::ShowWindowMenu { .. } => desktop.ask(*known, "menu"),
        _ => {}
    }
});

asked!(XdgPopup, usize, |seen, it, request, known, init| {
    let mut desktop = seen.desktop();
    match request {
        xdg_popup::Request::Grab { serial, .. } => {
            let parent = desktop.windows[known].popup.as_ref().unwrap().parent;
            let others = desktop.popups().into_iter().filter(|other| other != known);
            // Only the one in front can have another one.
            let mut last = others.filter(|other| desktop.popup(*other).unwrap().has_grab);
            if last.next_back().is_some_and(|last| last != parent) {
                desktop.mistake("a popup is not in the one in front");
            }
            if desktop.windows[known].has_first_commit {
                desktop.mistake("a popup wants the keyboard too late");
            }
            if desktop.user.acted != serial {
                desktop.mistake("a popup opens without an input");
            }
            let window = desktop.windows.get_mut(known).unwrap();
            window.popup.as_mut().unwrap().has_grab = true;
        }
        xdg_popup::Request::Destroy => {
            let mut popups = desktop.windows.values().filter_map(|it| it.popup.as_ref());
            if popups.any(|popup| popup.parent == *known) {
                desktop.mistake("a popup goes before those in it");
            }
            let window = desktop.windows.get_mut(known).unwrap();
            let popup = window.popup.take().unwrap();
            if popup.has_grab {
                desktop.take_keys_back(*known, popup.parent);
            }
        }
        _ => {}
    }
});

asked!(XdgPositioner, (), |seen, it, request, known, init| {
    let mut desktop = seen.desktop();
    if let xdg_positioner::Request::Destroy = request {
        desktop.positioners.remove(&it.id());
        return;
    }
    let to = desktop.positioners.entry(it.id()).or_default();
    match request {
        xdg_positioner::Request::SetSize { width, height } => to.size = (width, height),
        xdg_positioner::Request::SetAnchorRect {
            x,
            y,
            width,
            height,
        } => to.anchor_rect = [x, y, width, height],
        xdg_positioner::Request::SetAnchor { anchor } => to.anchor = anchor.into_result().ok(),
        xdg_positioner::Request::SetGravity { gravity } => to.gravity = gravity.into_result().ok(),
        _ => {}
    }
});

asked!(WpViewporter, (), |seen, it, request, known, init| {
    if let wp_viewporter::Request::GetViewport { id, surface } = request {
        init.init(id, surface.id());
    }
});

asked!(WpViewport, ObjectId, |seen, it, request, known, init| {
    let mut desktop = seen.desktop();
    let Some(surface) = desktop.surfaces.get_mut(known) else {
        if !matches!(request, wp_viewport::Request::Destroy) {
            desktop.mistake("a surface that is gone gets a size");
        }
        return;
    };
    match request {
        wp_viewport::Request::SetSource {
            x,
            y,
            width,
            height,
        } => {
            surface.pending.source = Some([x, y, width, height]);
            if x < 0.0 || y < 0.0 || width <= 0.0 || height <= 0.0 {
                desktop.mistake("a part of a buffer without a size");
            }
        }
        wp_viewport::Request::SetDestination { width, height } => {
            surface.pending.destination = Some((width, height));
            if width <= 0 || height <= 0 {
                desktop.mistake("a surface without a size");
            }
        }
        _ => {}
    }
});

asked!(WpPresentation, (), |seen, it, request, known, init| {
    if let wp_presentation::Request::Feedback { surface, callback } = request {
        let feedback = init.init(callback, ());
        let mut desktop = seen.desktop();
        if let Some(surface) = desktop.surfaces.get_mut(&surface.id()) {
            surface.feedback.push(feedback);
        }
    }
});

asked!(
    WpPresentationFeedback,
    (),
    |seen, it, request, known, init| {}
);

asked!(
    WpFractionalScaleManagerV1,
    (),
    |seen, it, request, known, init| {
        if let wp_fractional_scale_manager_v1::Request::GetFractionalScale { id, .. } = request {
            let scale = init.init(id, ());
            let mut desktop = seen.desktop();
            if let Some(number) = desktop.scale {
                scale.preferred_scale(number);
            }
            desktop.scales.push(scale);
        }
    }
);

asked!(WpFractionalScaleV1, (), |seen, it, request, known, init| {
    seen.desktop().scales.retain(|scale| scale != it);
});
