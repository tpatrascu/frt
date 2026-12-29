//! The connection to the desktop: windows, the surfaces in them, and shared buffers.
//!
//! This is the only file that knows Wayland. Everything that the desktop says is collected as a
//! [`DeskEvent`], and the service takes them when it is ready for them.

use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::io;
use std::os::fd::{AsFd, AsRawFd, OwnedFd, RawFd};

use frt_ipc::handle::{Handle, STAGING_REQUIRED_SEALS, add_seals, create_memfd};
use frt_ipc::{HandleError, StagingFd};
use wayland_client::backend::WaylandError;
use wayland_client::globals::{BindError, GlobalList, GlobalListContents, registry_queue_init};
use wayland_client::protocol::{
    wl_buffer::{self, WlBuffer},
    wl_callback::{self, WlCallback},
    wl_compositor::WlCompositor,
    wl_region::WlRegion,
    wl_registry::WlRegistry,
    wl_shm::{self, WlShm},
    wl_shm_pool::WlShmPool,
    wl_subcompositor::WlSubcompositor,
    wl_subsurface::WlSubsurface,
    wl_surface::WlSurface,
};
use wayland_client::{Connection, Dispatch, EventQueue, QueueHandle, WEnum, delegate_noop};
use wayland_protocols::wp::fractional_scale::v1::client::{
    wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1,
    wp_fractional_scale_v1::{self, WpFractionalScaleV1},
};
use wayland_protocols::wp::presentation_time::client::{
    wp_presentation::{self, WpPresentation},
    wp_presentation_feedback::{self, WpPresentationFeedback},
};
use wayland_protocols::wp::viewporter::client::{
    wp_viewport::WpViewport, wp_viewporter::WpViewporter,
};
use wayland_protocols::xdg::shell::client::{
    xdg_surface::{self, XdgSurface},
    xdg_toplevel::{self, XdgToplevel},
    xdg_wm_base::{self, XdgWmBase},
};

use crate::pane::Size;
use crate::place::{Area, Shown};

/// What the desktop scales are counted in.
const SCALE_STEPS: f64 = 120.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct WindowId(pub u32);

/// A surface within a window. The service chooses the numbers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SurfaceId(pub u64);

/// A buffer. The service chooses the numbers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct BufferKey(pub u64);

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum DeskEvent {
    /// The window has this size in points, unless the desktop leaves it to us.
    Configure {
        window: WindowId,
        size: Option<(u32, u32)>,
        active: bool,
        hidden: bool,
    },
    Scale {
        window: WindowId,
        scale: f64,
    },
    /// The user wants to close it.
    Close(WindowId),
    /// It is a good time to draw the next frame.
    Frame(WindowId),
    /// The commit with this number was on the screen at this time.
    Shown {
        window: WindowId,
        commit: u64,
        at_ns: u64,
    },
    /// The desktop does not read the buffer anymore.
    Released(BufferKey),
}

/// Why there is no desktop, or no longer.
#[derive(Debug)]
pub enum DeskError {
    /// There is none at all. Trying again does not help.
    NoDesktop(String),
    /// It cannot do something that is needed.
    TooOld(String),
    /// It has ended, or has refused what we did.
    Lost(String),
}

impl fmt::Display for DeskError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoDesktop(why) => write!(f, "there is no Wayland desktop: {why}"),
            Self::TooOld(what) => write!(f, "the desktop does not offer {what}"),
            Self::Lost(why) => write!(f, "the connection to the desktop is lost: {why}"),
        }
    }
}

impl std::error::Error for DeskError {}

fn lost(err: impl fmt::Display) -> DeskError {
    DeskError::Lost(err.to_string())
}

/// What a surface shows.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Picture {
    Buffer {
        key: BufferKey,
        opaque: bool,
    },
    /// Red, green, blue and opacity. The lowest byte is red.
    Color(u32),
}

struct Globals {
    compositor: WlCompositor,
    subcompositor: WlSubcompositor,
    shm: WlShm,
    shell: XdgWmBase,
    viewporter: WpViewporter,
    presentation: Option<WpPresentation>,
    scales: Option<WpFractionalScaleManagerV1>,
}

struct Window {
    surface: WlSurface,
    shell: XdgSurface,
    toplevel: XdgToplevel,
    viewport: WpViewport,
    scale: Option<WpFractionalScaleV1>,
    background: Option<WlBuffer>,
    front: Front,
    commits: u64,
    waits_for_frame: bool,
}

/// One transparent pixel in front of everything else in a window.
///
/// GNOME does not draw a surface that is covered, and then never tells when its frame was shown. An
/// app that fills its pane covers the window, but nothing covers this.
struct Front {
    surface: WlSurface,
    place: WlSubsurface,
    pixel: WlBuffer,
}

struct Surface {
    window: WindowId,
    parent: Option<SurfaceId>,
    order: i32,
    surface: WlSurface,
    place: WlSubsurface,
    viewport: WpViewport,
    /// Of a single colour. Buffers of apps are in [`Desk::buffers`].
    color: Option<(u32, WlBuffer)>,
}

/// The size in points, whether the window is active, and whether it is hidden.
type Next = (Option<(u32, u32)>, bool, bool);

/// Collects what the desktop says.
#[derive(Default)]
struct Heard {
    events: VecDeque<DeskEvent>,
    /// The next `configure` of each window, which is complete with the one of its `xdg_surface`.
    next: HashMap<WindowId, Next>,
    has_rgba: bool,
    clock: Option<u32>,
}

pub struct Desk {
    connection: Connection,
    queue: EventQueue<Heard>,
    ask: QueueHandle<Heard>,
    globals: Globals,
    heard: Heard,
    windows: HashMap<WindowId, Window>,
    surfaces: HashMap<SurfaceId, Surface>,
    buffers: HashMap<BufferKey, WlBuffer>,
    next_window: u32,
}

impl Desk {
    /// Connect to the desktop of `WAYLAND_DISPLAY`. Call it before the service locks itself.
    pub fn connect() -> Result<Self, DeskError> {
        let connection = Connection::connect_to_env();
        Self::new(connection.map_err(|err| DeskError::NoDesktop(err.to_string()))?)
    }

    pub fn new(connection: Connection) -> Result<Self, DeskError> {
        let (list, mut queue) = registry_queue_init::<Heard>(&connection).map_err(lost)?;
        let ask = queue.handle();
        let globals = Globals::bind(&list, &ask)?;
        let mut heard = Heard::default();
        // The formats of buffers come now.
        queue.roundtrip(&mut heard).map_err(lost)?;
        if !heard.has_rgba {
            return Err(DeskError::TooOld(
                "buffers with red as the first byte".into(),
            ));
        }
        Ok(Self {
            connection,
            queue,
            ask,
            globals,
            heard,
            windows: HashMap::new(),
            surfaces: HashMap::new(),
            buffers: HashMap::new(),
            next_window: 1,
        })
    }

    /// Readable when the desktop has said something.
    pub fn fd(&self) -> RawFd {
        self.connection.as_fd().as_raw_fd()
    }

    /// Read whatever is there, without waiting for more.
    pub fn read(&mut self) -> Result<(), DeskError> {
        self.queue.dispatch_pending(&mut self.heard).map_err(lost)?;
        if let Some(guard) = self.queue.prepare_read() {
            match guard.read() {
                Ok(_) => {}
                Err(WaylandError::Io(err)) if err.kind() == io::ErrorKind::WouldBlock => {}
                Err(err) => return Err(lost(err)),
            }
        }
        self.queue.dispatch_pending(&mut self.heard).map_err(lost)?;
        Ok(())
    }

    /// Send what has been collected. Returns true if the desktop does not take all of it yet.
    pub fn flush(&mut self) -> Result<bool, DeskError> {
        match self.connection.flush() {
            Ok(()) => Ok(false),
            Err(WaylandError::Io(err)) if err.kind() == io::ErrorKind::WouldBlock => Ok(true),
            Err(err) => Err(lost(err)),
        }
    }

    pub fn next_event(&mut self) -> Option<DeskEvent> {
        self.heard.events.pop_front()
    }

    /// The clock that the times of [`DeskEvent::Shown`] belong to, as for `clock_gettime`.
    pub fn clock(&self) -> Option<u32> {
        self.heard.clock
    }

    // --- Windows

    /// The first [`DeskEvent::Configure`] follows. Nothing can be shown before.
    pub fn open_window(&mut self, title: &str) -> io::Result<WindowId> {
        let pixel = self.color_buffer(0)?;
        let id = WindowId(self.next_window);
        self.next_window += 1;
        let (all, ask) = (&self.globals, &self.ask);
        let surface = all.compositor.create_surface(ask, ());
        let shell = all.shell.get_xdg_surface(&surface, ask, id);
        let toplevel = shell.get_toplevel(ask, id);
        toplevel.set_title(title.into());
        toplevel.set_app_id("frt".into());
        toplevel.set_min_size(200, 120);
        let front = all.compositor.create_surface(ask, ());
        let nowhere = all.compositor.create_region(ask, ());
        front.set_input_region(Some(&nowhere));
        nowhere.destroy();
        let front = Front {
            place: all.subcompositor.get_subsurface(&front, &surface, ask, ()),
            surface: front,
            pixel,
        };
        front.surface.attach(Some(&front.pixel), 0, 0);
        front.surface.damage_buffer(0, 0, 1, 1);
        front.surface.commit();
        let scales = all.scales.as_ref();
        let window = Window {
            viewport: all.viewporter.get_viewport(&surface, ask, ()),
            scale: scales.map(|scales| scales.get_fractional_scale(&surface, ask, id)),
            surface,
            shell,
            toplevel,
            background: None,
            front,
            commits: 0,
            waits_for_frame: false,
        };
        window.surface.commit();
        self.windows.insert(id, window);
        Ok(id)
    }

    pub fn set_title(&mut self, id: WindowId, title: &str) {
        if let Some(window) = self.windows.get(&id) {
            window.toplevel.set_title(title.into());
        }
    }

    /// Its size in points, and the colour wherever no surface is.
    pub fn set_window(&mut self, id: WindowId, size: (u32, u32), color: u32) -> io::Result<()> {
        let buffer = self.color_buffer(color)?;
        let Some(window) = self.windows.get_mut(&id) else {
            buffer.destroy();
            return Ok(());
        };
        let (width, height) = (size.0.max(1) as i32, size.1.max(1) as i32);
        window.viewport.set_destination(width, height);
        window.shell.set_window_geometry(0, 0, width, height);
        window.surface.attach(Some(&buffer), 0, 0);
        window.surface.damage_buffer(0, 0, 1, 1);
        if let Some(old) = window.background.replace(buffer) {
            old.destroy();
        }
        Ok(())
    }

    /// Ask for one [`DeskEvent::Frame`]. It counts with the next [`commit`](Self::commit).
    pub fn want_frame(&mut self, id: WindowId) {
        if let Some(window) = self.windows.get_mut(&id)
            && !window.waits_for_frame
        {
            window.front.surface.frame(&self.ask, id);
            window.waits_for_frame = true;
        }
    }

    /// [`DeskEvent::Frame`] has come, so another one can be asked for.
    pub fn frame_came(&mut self, id: WindowId) {
        if let Some(window) = self.windows.get_mut(&id) {
            window.waits_for_frame = false;
        }
    }

    /// Show everything that has changed in this window, all at once. Returns its number, which
    /// [`DeskEvent::Shown`] has as well.
    pub fn commit(&mut self, id: WindowId) -> Option<u64> {
        let window = self.windows.get_mut(&id)?;
        window.commits += 1;
        if let Some(presentation) = &self.globals.presentation {
            presentation.feedback(&window.front.surface, &self.ask, (id, window.commits));
        }
        // On a quiet screen, GNOME answers only if something has changed (D3).
        window.front.surface.damage_buffer(0, 0, 1, 1);
        window.front.surface.commit();
        window.surface.commit();
        Some(window.commits)
    }

    pub fn close_window(&mut self, id: WindowId) {
        let inside = self.surfaces.iter().filter(|(_, at)| at.window == id);
        let inside: Vec<_> = inside.map(|(&id, _)| id).collect();
        for surface in inside {
            self.remove_surface(surface);
        }
        if let Some(window) = self.windows.remove(&id) {
            window.scale.iter().for_each(WpFractionalScaleV1::destroy);
            window.front.place.destroy();
            window.front.surface.destroy();
            window.front.pixel.destroy();
            window.viewport.destroy();
            window.toplevel.destroy();
            window.shell.destroy();
            window.surface.destroy();
            window.background.iter().for_each(WlBuffer::destroy);
        }
        self.heard.next.remove(&id);
    }

    // --- Surfaces

    /// Put a new surface into a window, or into another surface of the same window.
    pub fn add_surface(&mut self, id: SurfaceId, window: WindowId, parent: Option<SurfaceId>) {
        self.remove_surface(id);
        let above = match parent {
            Some(parent) => self.surfaces.get(&parent).map(|parent| &parent.surface),
            None => self.windows.get(&window).map(|window| &window.surface),
        };
        let Some(above) = above else { return };
        let (all, ask) = (&self.globals, &self.ask);
        let surface = all.compositor.create_surface(ask, ());
        // Without a region for input, everything goes to the window, and we find the pane ourselves.
        let nowhere = all.compositor.create_region(ask, ());
        surface.set_input_region(Some(&nowhere));
        nowhere.destroy();
        let new = Surface {
            window,
            parent,
            order: 0,
            place: all.subcompositor.get_subsurface(&surface, above, ask, ()),
            viewport: all.viewporter.get_viewport(&surface, ask, ()),
            surface,
            color: None,
        };
        self.surfaces.insert(id, new);
    }

    pub fn remove_surface(&mut self, id: SurfaceId) {
        if let Some(old) = self.surfaces.remove(&id) {
            old.viewport.destroy();
            old.place.destroy();
            old.surface.destroy();
            old.color.iter().for_each(|(_, buffer)| buffer.destroy());
        }
    }

    /// Show a part of a picture somewhere, or nothing. `changed` is in the pixels of the buffer.
    pub fn show(
        &mut self,
        id: SurfaceId,
        shown: Option<Shown>,
        picture: Picture,
        changed: &[Area<u32>],
    ) -> io::Result<()> {
        let new_color = match picture {
            Picture::Color(color) => {
                let has = self.surfaces.get(&id).and_then(|at| at.color.as_ref());
                let is_new = has.is_none_or(|(old, _)| *old != color);
                is_new.then(|| self.color_buffer(color)).transpose()?
            }
            Picture::Buffer { .. } => None,
        };
        let Some(at) = self.surfaces.get_mut(&id) else {
            return Ok(());
        };
        let Some(shown) = shown else {
            at.surface.attach(None, 0, 0);
            at.surface.commit();
            return Ok(());
        };
        let (place, source) = (shown.place, shown.source);
        at.place.set_position(place.x, place.y);
        at.viewport.set_destination(place.width, place.height);
        let is_opaque = match picture {
            Picture::Color(color) => {
                if let Some(buffer) = new_color
                    && let Some((_, old)) = at.color.replace((color, buffer))
                {
                    old.destroy();
                }
                at.viewport.set_source(0.0, 0.0, 1.0, 1.0);
                at.surface
                    .attach(at.color.as_ref().map(|(_, buffer)| buffer), 0, 0);
                at.surface.damage_buffer(0, 0, 1, 1);
                color >> 24 == 0xff
            }
            Picture::Buffer { key, opaque } => {
                let Some(buffer) = self.buffers.get(&key) else {
                    return Err(io::ErrorKind::NotFound.into());
                };
                at.viewport
                    .set_source(source.x, source.y, source.width, source.height);
                at.surface.attach(Some(buffer), 0, 0);
                for area in changed {
                    let [x, y, width, height] =
                        [area.x, area.y, area.width, area.height].map(|at| at as i32);
                    at.surface.damage_buffer(x, y, width, height);
                }
                if changed.is_empty() {
                    // GNOME does not draw a moved surface that reports no change (D3).
                    at.surface
                        .damage_buffer(source.x as i32, source.y as i32, 1, 1);
                }
                if let Some((_, old)) = at.color.take() {
                    old.destroy();
                }
                opaque
            }
        };
        if is_opaque {
            let region = self.globals.compositor.create_region(&self.ask, ());
            region.add(0, 0, place.width, place.height);
            at.surface.set_opaque_region(Some(&region));
            region.destroy();
        } else {
            at.surface.set_opaque_region(None);
        }
        // It appears with the next commit of the window, because it is a synchronized subsurface.
        at.surface.commit();
        Ok(())
    }

    /// Put the surfaces with the same parent into this order, the last one in front.
    pub fn stack(&mut self, from_behind: &[SurfaceId]) {
        for (order, pair) in from_behind.windows(2).enumerate() {
            let (Some(below), Some(above)) =
                (self.surfaces.get(&pair[0]), self.surfaces.get(&pair[1]))
            else {
                continue;
            };
            if below.window == above.window && below.parent == above.parent {
                above.place.place_above(&below.surface);
            }
            if let Some(above) = self.surfaces.get_mut(&pair[1]) {
                above.order = order as i32 + 1;
            }
        }
        if let Some(top) = from_behind.last().and_then(|id| self.surfaces.get(id))
            && top.parent.is_none()
            && let Some(window) = self.windows.get(&top.window)
        {
            window.front.place.place_above(&top.surface);
        }
    }

    // --- Buffers

    /// Memory that the app draws into and the desktop reads. Nobody can change its size, but it can
    /// always be written to, which the desktop knows of every buffer.
    pub fn add_buffer(&mut self, key: BufferKey, size: Size) -> io::Result<StagingFd> {
        let file = create_memfd(c"frt-pixels", size.bytes())?;
        add_seals(file.as_fd(), STAGING_REQUIRED_SEALS)?;
        let buffer = self.make_buffer(&file, size, key)?;
        if let Some(old) = self.buffers.insert(key, buffer) {
            old.destroy();
        }
        StagingFd::from_received(file).map_err(|err| match err {
            HandleError::Io(err) => err,
            other => io::Error::other(other.to_string()),
        })
    }

    pub fn remove_buffer(&mut self, key: BufferKey) {
        if let Some(buffer) = self.buffers.remove(&key) {
            buffer.destroy();
        }
    }

    fn make_buffer(&self, file: &OwnedFd, size: Size, key: BufferKey) -> io::Result<WlBuffer> {
        let too_large = |_| io::Error::from(io::ErrorKind::InvalidInput);
        let bytes = i32::try_from(size.bytes()).map_err(too_large)?;
        let (width, height) = (size.width as i32, size.height as i32);
        let pool = self
            .globals
            .shm
            .create_pool(file.as_fd(), bytes, &self.ask, ());
        let format = wl_shm::Format::Abgr8888;
        let buffer = pool.create_buffer(0, width, height, width * 4, format, &self.ask, key);
        pool.destroy();
        Ok(buffer)
    }

    /// One pixel, which the desktop stretches.
    fn color_buffer(&self, color: u32) -> io::Result<WlBuffer> {
        let file = create_memfd(c"frt-color", 4)?;
        let pixel = color.to_le_bytes();
        // SAFETY: `pixel` has four bytes, and the file is open.
        let written = unsafe { libc::write(file.as_raw_fd(), pixel.as_ptr().cast(), 4) };
        if written != 4 {
            return Err(io::Error::last_os_error());
        }
        let size = Size {
            width: 1,
            height: 1,
        };
        self.make_buffer(&file, size, COLOR)
    }
}

/// Buffers that are never used again after they were replaced.
const COLOR: BufferKey = BufferKey(u64::MAX);

impl Globals {
    fn bind(list: &GlobalList, ask: &QueueHandle<Heard>) -> Result<Self, DeskError> {
        let missing = |what: &str| {
            let what = what.to_owned();
            move |_: BindError| DeskError::TooOld(what)
        };
        Ok(Self {
            // From version 4 on, damage can be given in the pixels of the buffer.
            compositor: list
                .bind(ask, 4..=6, ())
                .map_err(missing("wl_compositor"))?,
            subcompositor: list
                .bind(ask, 1..=1, ())
                .map_err(missing("wl_subcompositor"))?,
            shm: list.bind(ask, 1..=1, ()).map_err(missing("wl_shm"))?,
            shell: list.bind(ask, 2..=6, ()).map_err(missing("xdg_wm_base"))?,
            viewporter: list
                .bind(ask, 1..=1, ())
                .map_err(missing("wp_viewporter"))?,
            presentation: list.bind(ask, 1..=1, ()).ok(),
            scales: list.bind(ask, 1..=1, ()).ok(),
        })
    }
}

// --- What the desktop says

impl Dispatch<WlRegistry, GlobalListContents> for Heard {
    fn event(
        _: &mut Self,
        _: &WlRegistry,
        _: <WlRegistry as wayland_client::Proxy>::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WlShm, ()> for Heard {
    fn event(
        heard: &mut Self,
        _: &WlShm,
        event: wl_shm::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_shm::Event::Format {
            format: WEnum::Value(wl_shm::Format::Abgr8888),
        } = event
        {
            heard.has_rgba = true;
        }
    }
}

impl Dispatch<WlBuffer, BufferKey> for Heard {
    fn event(
        heard: &mut Self,
        _: &WlBuffer,
        event: wl_buffer::Event,
        &key: &BufferKey,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if matches!(event, wl_buffer::Event::Release) && key != COLOR {
            heard.events.push_back(DeskEvent::Released(key));
        }
    }
}

impl Dispatch<WlCallback, WindowId> for Heard {
    fn event(
        heard: &mut Self,
        _: &WlCallback,
        event: wl_callback::Event,
        &window: &WindowId,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_callback::Event::Done { .. } = event {
            heard.events.push_back(DeskEvent::Frame(window));
        }
    }
}

impl Dispatch<XdgWmBase, ()> for Heard {
    fn event(
        _: &mut Self,
        shell: &XdgWmBase,
        event: xdg_wm_base::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_wm_base::Event::Ping { serial } = event {
            shell.pong(serial);
        }
    }
}

impl Dispatch<XdgToplevel, WindowId> for Heard {
    fn event(
        heard: &mut Self,
        _: &XdgToplevel,
        event: xdg_toplevel::Event,
        &window: &WindowId,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            xdg_toplevel::Event::Configure {
                width,
                height,
                states,
            } => {
                let has = |state: xdg_toplevel::State| {
                    let numbers = states.as_chunks::<4>().0.iter();
                    let mut states = numbers.map(|&bytes| u32::from_ne_bytes(bytes));
                    states.any(|number| number == state as u32)
                };
                let size = (width > 0 && height > 0).then_some((width as u32, height as u32));
                let is_active = has(xdg_toplevel::State::Activated);
                let is_hidden = has(xdg_toplevel::State::Suspended);
                heard.next.insert(window, (size, is_active, is_hidden));
            }
            xdg_toplevel::Event::Close => heard.events.push_back(DeskEvent::Close(window)),
            _ => {}
        }
    }
}

impl Dispatch<XdgSurface, WindowId> for Heard {
    fn event(
        heard: &mut Self,
        surface: &XdgSurface,
        event: xdg_surface::Event,
        &window: &WindowId,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let xdg_surface::Event::Configure { serial } = event {
            surface.ack_configure(serial);
            let (size, active, hidden) = heard.next.get(&window).copied().unwrap_or_default();
            heard.events.push_back(DeskEvent::Configure {
                window,
                size,
                active,
                hidden,
            });
        }
    }
}

impl Dispatch<WpFractionalScaleV1, WindowId> for Heard {
    fn event(
        heard: &mut Self,
        _: &WpFractionalScaleV1,
        event: wp_fractional_scale_v1::Event,
        &window: &WindowId,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wp_fractional_scale_v1::Event::PreferredScale { scale } = event {
            let scale = f64::from(scale) / SCALE_STEPS;
            heard.events.push_back(DeskEvent::Scale { window, scale });
        }
    }
}

impl Dispatch<WpPresentation, ()> for Heard {
    fn event(
        heard: &mut Self,
        _: &WpPresentation,
        event: wp_presentation::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wp_presentation::Event::ClockId { clk_id } = event {
            heard.clock = Some(clk_id);
        }
    }
}

impl Dispatch<WpPresentationFeedback, (WindowId, u64)> for Heard {
    fn event(
        heard: &mut Self,
        _: &WpPresentationFeedback,
        event: wp_presentation_feedback::Event,
        &(window, commit): &(WindowId, u64),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wp_presentation_feedback::Event::Presented {
            tv_sec_hi,
            tv_sec_lo,
            tv_nsec,
            ..
        } = event
        {
            let seconds = u64::from(tv_sec_hi) << 32 | u64::from(tv_sec_lo);
            let at_ns = seconds
                .saturating_mul(1_000_000_000)
                .saturating_add(tv_nsec.into());
            heard.events.push_back(DeskEvent::Shown {
                window,
                commit,
                at_ns,
            });
        }
    }
}

delegate_noop!(Heard: WlCompositor);
delegate_noop!(Heard: WlSubcompositor);
delegate_noop!(Heard: WlSubsurface);
delegate_noop!(Heard: WlRegion);
delegate_noop!(Heard: WlShmPool);
delegate_noop!(Heard: ignore WlSurface);
delegate_noop!(Heard: WpViewporter);
delegate_noop!(Heard: WpViewport);
delegate_noop!(Heard: WpFractionalScaleManagerV1);
