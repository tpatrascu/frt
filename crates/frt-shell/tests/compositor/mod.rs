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
use std::time::Duration;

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
    xdg_popup::XdgPopup,
    xdg_positioner::XdgPositioner,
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

#[derive(Debug, Clone, Default)]
struct State {
    /// `None` shows nothing.
    buffer: Option<WlBuffer>,
    source: Option<[f64; 4]>,
    destination: Option<(i32, i32)>,
    is_opaque: bool,
}

#[derive(Default)]
struct Surface {
    resource: Option<WlSurface>,
    parent: Option<ObjectId>,
    position: (i32, i32),
    /// From behind to the front.
    children: Vec<ObjectId>,
    /// What the client has asked for since its last commit.
    pending: State,
    has_new_buffer: bool,
    has_damage: bool,
    /// Committed, but the parent has not.
    cached: State,
    has_cached_buffer: bool,
    /// Whether something of it is new in the next picture, so that a desktop draws it.
    is_new: bool,
    shown: State,
    callbacks: Vec<WlCallback>,
    feedback: Vec<WpPresentationFeedback>,
}

#[derive(Default)]
struct Window {
    surface: Option<ObjectId>,
    shell: Option<XdgSurface>,
    toplevel: Option<XdgToplevel>,
    title: String,
    sent: Vec<u32>,
    is_acked: bool,
    has_first_commit: bool,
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
    pub parts: Vec<Part>,
}

#[derive(Default)]
pub struct Desktop {
    pub mistakes: Vec<String>,
    pub pictures: Vec<Picture>,
    /// How often the client has said that something has changed.
    pub commits: u64,
    surfaces: HashMap<ObjectId, Surface>,
    windows: BTreeMap<usize, Window>,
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
    ticks: u64,
    client: Option<ClientId>,
}

impl Desktop {
    /// Its windows begin with this size.
    pub fn with_size(size: (i32, i32)) -> Self {
        Self {
            size: Some(size),
            ..Self::default()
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
            let active = (xdg_toplevel::State::Activated as u32).to_ne_bytes();
            toplevel.configure(width, height, active.to_vec());
            shell.configure(serial);
            window.sent.push(serial);
        }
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
        for child in &surface.children {
            if let Some(inner) = self.surfaces.get(child) {
                let (x, y) = inner.position;
                self.parts(child, (at.0 + x, at.1 + y), parts);
            }
        }
    }

    fn check_state(&mut self, id: &ObjectId) {
        let Some(surface) = self.surfaces.get(id) else {
            return;
        };
        let (state, is_new) = (surface.pending.clone(), surface.has_new_buffer);
        let has_damage = surface.has_damage;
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
        surface.has_cached_buffer |= surface.has_new_buffer;
        surface.is_new |= surface.has_new_buffer || surface.has_damage;
        surface.cached = surface.pending.clone();
        (surface.has_new_buffer, surface.has_damage) = (false, false);
        let is_inside = surface.parent.is_some();
        if is_inside {
            return;
        }
        let Some(number) = window else {
            if has_buffer {
                self.mistake("a surface that is not in a window shows something");
            }
            return;
        };
        let entry = self.windows.get_mut(&number).expect("it was found");
        if !entry.has_first_commit {
            entry.has_first_commit = true;
            let size = self.size;
            if has_buffer {
                self.mistake("a window shows something in its first commit");
            }
            self.configure(number, size);
            return;
        }
        if has_buffer && !entry.is_acked {
            self.mistake("a window shows something before it knows its size");
        }
        self.apply(id);
        let mut parts = Vec::new();
        self.parts(id, (0, 0), &mut parts);
        self.pictures.push(Picture {
            window: number,
            parts,
        });
    }

    /// Everything that was committed below a window counts from now on.
    fn apply(&mut self, id: &ObjectId) {
        let Some(surface) = self.surfaces.get_mut(id) else {
            return;
        };
        let old = std::mem::replace(&mut surface.shown, surface.cached.clone());
        let is_new = std::mem::take(&mut surface.has_cached_buffer);
        let new = surface.shown.buffer.clone();
        let children = surface.children.clone();
        if is_new && let Some(new) = new {
            if self.keeps_buffers {
                if let Some(old) = old.buffer.filter(|old| *old != new) {
                    old.release();
                }
                self.kept.insert(id.clone(), new);
            } else {
                new.release();
            }
        }
        for child in children {
            self.apply(&child);
        }
    }

    /// The screen shows the next picture.
    fn tick(&mut self) {
        self.ticks += 1;
        let nanoseconds = self.ticks * 16_666_667;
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
                    feedback.presented(high, low, rest, 16_666_667, 0, 0, kind);
                }
            }
        }
        for callback in changed {
            callback.done((nanoseconds / 1_000_000) as u32);
        }
    }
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
struct Seen(Arc<Mutex<Desktop>>);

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
        if desktop.scale.is_some() {
            handle.create_global::<Seen, WpFractionalScaleManagerV1, ()>(1, ());
        }
        let desktop = Arc::new(Mutex::new(desktop));
        let is_over = Arc::new(AtomicBool::new(false));
        let mut seen = Seen(Arc::clone(&desktop));
        let end = Arc::clone(&is_over);
        let thread = thread::spawn(move || {
            let client = display.handle().insert_client(own, Arc::new(Nothing));
            seen.desktop().client = Some(client.unwrap().id());
            while !end.load(Ordering::SeqCst) {
                let mut wait = libc::pollfd {
                    fd: display.as_fd().as_raw_fd(),
                    events: libc::POLLIN,
                    revents: 0,
                };
                // SAFETY: there is one entry, and it lives until the call returns.
                unsafe { libc::poll(&mut wait, 1, 2) };
                display.dispatch_clients(&mut seen).unwrap();
                seen.desktop().tick();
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
        for surface in desktop.surfaces.values_mut() {
            surface.children.retain(|child| *child != id);
        }
        return;
    }
    let surface = desktop.surfaces.get_mut(&id).expect("it exists");
    match request {
        wl_surface::Request::Attach { buffer, x, y } => {
            surface.pending.buffer = buffer;
            surface.has_new_buffer = true;
            if (x, y) != (0, 0) {
                desktop.mistake("a buffer is shown at a place");
            }
        }
        wl_surface::Request::Damage { width, height, .. }
        | wl_surface::Request::DamageBuffer { width, height, .. } => {
            surface.has_damage = true;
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
        above.children.push(surface.id());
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
        // This counts with the next commit of the parent as well. Nothing here looks before.
        wl_subsurface::Request::SetPosition { x, y } => {
            if let Some(surface) = desktop.surfaces.get_mut(&id) {
                surface.position = (x, y);
            }
        }
        wl_subsurface::Request::PlaceAbove { ref sibling }
        | wl_subsurface::Request::PlaceBelow { ref sibling } => {
            let is_above = matches!(request, wl_subsurface::Request::PlaceAbove { .. });
            let children = parent.and_then(|parent| desktop.surfaces.get_mut(&parent));
            let Some(children) = children.map(|parent| &mut parent.children) else {
                return;
            };
            children.retain(|child| *child != id);
            match children.iter().position(|child| *child == sibling.id()) {
                Some(at) => children.insert(at + usize::from(is_above), id),
                None => desktop.mistake("a surface is placed next to one from elsewhere"),
            }
        }
        wl_subsurface::Request::SetDesync => {
            desktop.mistake("a layer appears without its window");
        }
        wl_subsurface::Request::Destroy => {
            desktop.subsurfaces.remove(&it.id());
            if let Some(parent) = parent.and_then(|parent| desktop.surfaces.get_mut(&parent)) {
                parent.children.retain(|child| *child != id);
            }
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
        let shows = |state: &State| state.buffer.as_ref() == Some(it);
        let is_waiting = |surface: &Surface| {
            surface.has_new_buffer && shows(&surface.pending)
                || surface.has_cached_buffer && shows(&surface.cached)
        };
        if desktop.surfaces.values().any(is_waiting) {
            desktop.mistake("a buffer goes before it was shown");
        }
        desktop.buffers.remove(&it.id());
        desktop.kept.retain(|_, kept| kept != it);
    }
});

asked!(XdgWmBase, (), |seen, it, request, known, init| {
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
        xdg_surface::Request::SetWindowGeometry { width, height, .. } => {
            if width <= 0 || height <= 0 {
                desktop.mistake("a window without a size");
            }
        }
        xdg_surface::Request::Destroy => {
            let window = desktop.windows.remove(known);
            if window.is_some_and(|window| window.toplevel.is_some()) {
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
        xdg_toplevel::Request::Destroy => window.toplevel = None,
        _ => {}
    }
});

asked!(XdgPopup, (), |seen, it, request, known, init| {});
asked!(XdgPositioner, (), |seen, it, request, known, init| {});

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
