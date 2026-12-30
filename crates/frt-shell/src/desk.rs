//! The connection to the desktop: windows, the surfaces in them, and shared buffers.
//!
//! This is the only file that knows Wayland. Everything that the desktop says is collected as a
//! [`DeskEvent`], and the service takes them when it is ready for them.

use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt;
use std::io;
use std::os::fd::{AsFd, AsRawFd, OwnedFd, RawFd};

use frt_ipc::handle::{Handle, STAGING_REQUIRED_SEALS, add_seals, create_memfd};
use frt_ipc::{HandleError, StagingFd, WritableStaging};
use wayland_client::backend::{ObjectId, WaylandError};
use wayland_client::globals::{BindError, GlobalList, GlobalListContents, registry_queue_init};
use wayland_client::protocol::{
    wl_buffer::{self, WlBuffer},
    wl_callback::{self, WlCallback},
    wl_compositor::WlCompositor,
    wl_data_device::{self, WlDataDevice},
    wl_data_device_manager::{DndAction, WlDataDeviceManager},
    wl_data_offer::{self, WlDataOffer},
    wl_data_source::{self, WlDataSource},
    wl_pointer::{self, WlPointer},
    wl_region::WlRegion,
    wl_registry::WlRegistry,
    wl_seat::{self, WlSeat},
    wl_shm::{self, WlShm},
    wl_shm_pool::WlShmPool,
    wl_subcompositor::WlSubcompositor,
    wl_subsurface::WlSubsurface,
    wl_surface::WlSurface,
};
use wayland_client::{
    Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum, delegate_noop, event_created_child,
};
use wayland_protocols::wp::cursor_shape::v1::client::{
    wp_cursor_shape_device_v1::{Shape, WpCursorShapeDeviceV1},
    wp_cursor_shape_manager_v1::WpCursorShapeManagerV1,
};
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
use wayland_protocols::xdg::toplevel_drag::v1::client::{
    xdg_toplevel_drag_manager_v1::XdgToplevelDragManagerV1, xdg_toplevel_drag_v1::XdgToplevelDragV1,
};

use crate::layout::PaneNo;
use crate::pane::Size;
use crate::place::{Area, Shown};

/// What the desktop scales are counted in.
const SCALE_STEPS: f64 = 120.0;
/// Around a window, transparent. There the user can take its edges.
pub const MARGIN: i32 = 8;
/// What is dragged when a tab leaves its window. No other program knows it.
const TAB_KIND: &str = "application/x-frt-tab";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct WindowId(pub u32);

/// A surface within a window.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum SurfaceId {
    /// Below all layers of a pane, and as large as the pane.
    Pane(PaneNo),
    Layer(PaneNo, u32),
    /// Grey lines behind the pages of a list, where one of them is missing.
    Gap(PaneNo, u32),
    /// Shows how far the content of a layer has moved.
    Bar(PaneNo, u32),
    /// The last picture of a pane whose buffers are empty.
    Still(PaneNo),
    /// The frame of a pane, behind everything else in it.
    Frame(PaneNo),
    /// What we have drawn.
    Own(WindowId, crate::chrome::Part),
    /// Where something would go that is dragged now.
    Target(WindowId),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum BufferKey {
    /// The pane, and the number that the app knows it by.
    Layer(PaneNo, u32),
    Own(u64),
    /// Of a single colour, and never used again after it was replaced.
    Color,
}

/// How the desktop shows a window.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct WindowState {
    /// It has the keyboard.
    pub is_active: bool,
    /// Nobody can see it.
    pub is_hidden: bool,
    pub is_maximized: bool,
    pub is_fullscreen: bool,
    /// At an edge of the screen, or next to others.
    pub is_tiled: bool,
}

impl WindowState {
    /// The user can take its edges.
    pub fn has_edges(&self) -> bool {
        !(self.is_maximized || self.is_fullscreen || self.is_tiled)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Edge {
    Top,
    Bottom,
    Left,
    Right,
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

/// The shapes of the pointer that we need ourselves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pointer {
    Arrow,
    Edge(Edge),
    /// Between two panes that are next to each other.
    Across,
    /// Between two panes that are below each other.
    Down,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PointerEvent {
    /// In points, from the corner of the window. In its margin, that is outside.
    At(f64, f64),
    Left,
    /// With the number of the button, as Linux counts them, and the time in milliseconds.
    Down(u32, u32),
    Up(u32),
    Wheel(Turn),
}

/// How far the user scrolls.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Turn {
    /// To the right and down. In points, and for a wheel [`Turn::STEP`] for each of its steps.
    pub x: f64,
    pub y: f64,
    /// Fingers move the content directly. A wheel says only how far it should go.
    pub has_fingers: bool,
    /// The fingers have left the touchpad.
    pub is_over: bool,
}

impl Turn {
    /// Desktops have agreed on this number.
    pub const STEP: f64 = 10.0;
}

/// While a window hangs at the pointer.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum DragEvent {
    /// Over another window of ours, in points from its corner.
    Over(WindowId, f64, f64),
    /// Over none anymore.
    Out,
    /// Released over the last window.
    Dropped,
    /// It is over, with or without `Dropped`.
    Ended,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum DeskEvent {
    /// The window has this size in points, unless the desktop leaves it to us.
    Configure {
        window: WindowId,
        size: Option<(u32, u32)>,
        state: WindowState,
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
        /// From one picture to the next. Zero if the desktop does not say.
        refresh_ns: u32,
    },
    /// The desktop does not read the buffer anymore.
    Released(BufferKey),
    Pointer(WindowId, PointerEvent),
    Drag(DragEvent),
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
    seat: Option<WlSeat>,
    shapes: Option<WpCursorShapeManagerV1>,
    drags: Option<(WlDataDeviceManager, WlDataDevice)>,
    window_drags: Option<XdgToplevelDragManagerV1>,
}

struct Window {
    surface: WlSurface,
    shell: XdgSurface,
    toplevel: XdgToplevel,
    viewport: WpViewport,
    scale: Option<WpFractionalScaleV1>,
    /// Behind the body and larger than it, so that the user can take the edges.
    around: WlBuffer,
    body: Body,
    front: Front,
    margin: i32,
    /// Those that have changed since the last commit.
    dirty: HashSet<SurfaceId>,
    is_body_dirty: bool,
    /// Removed, but still visible until the next commit.
    gone: Vec<Surface>,
    commits: u64,
    waits_for_frame: bool,
}

/// Everything that the user sees of a window is in it, so only one position depends on the margin.
struct Body {
    surface: WlSurface,
    place: WlSubsurface,
    viewport: WpViewport,
    color: Option<(u32, WlBuffer)>,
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
    surface: WlSurface,
    place: WlSubsurface,
    viewport: WpViewport,
    /// Of a single colour. Buffers of apps are in [`Desk::buffers`].
    color: Option<(u32, WlBuffer)>,
}

/// A buffer with its memory. Writing to it is always possible, so nobody else gets it.
struct Buffer {
    buffer: WlBuffer,
    memory: WritableStaging,
    size: Size,
}

type Next = (Option<(u32, u32)>, WindowState);

/// A window that hangs at the pointer.
struct Drag {
    source: WlDataSource,
    window: XdgToplevelDragV1,
}

/// Collects what the desktop says.
#[derive(Default)]
struct Heard {
    events: VecDeque<DeskEvent>,
    /// The next `configure` of each window, which is complete with the one of its `xdg_surface`.
    next: HashMap<WindowId, Next>,
    has_rgba: bool,
    clock: Option<u32>,
    /// Which window a surface of the desktop belongs to, and its margin.
    whose: HashMap<ObjectId, (WindowId, i32)>,
    pointer: Option<WlPointer>,
    shape: Option<WpCursorShapeDeviceV1>,
    /// Needs to be named when the shape is chosen.
    entered: u32,
    /// The last input, by which the desktop knows that the user wants something.
    serial: u32,
    /// The window below the pointer, and its margin.
    below: Option<(WindowId, i32)>,
    /// What the user has scrolled since the last complete event.
    turn: Option<Turn>,
    /// Whether an offer from the desktop is a tab of ours.
    offers: HashMap<ObjectId, bool>,
    /// What is dragged over a window of ours now.
    offer: Option<WlDataOffer>,
    over: Option<(WindowId, i32)>,
    drag: Option<Drag>,
}

pub struct Desk {
    connection: Connection,
    queue: EventQueue<Heard>,
    ask: QueueHandle<Heard>,
    globals: Globals,
    heard: Heard,
    windows: HashMap<WindowId, Window>,
    surfaces: HashMap<SurfaceId, Surface>,
    buffers: HashMap<BufferKey, Buffer>,
    next_window: u32,
    pointer: Option<(u32, Pointer)>,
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
            pointer: None,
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

    /// The time in nanoseconds, by the clock that the times of [`DeskEvent::Shown`] belong to.
    pub fn now(&self) -> Option<u64> {
        let mut now = libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        // SAFETY: it writes only into `now`, and refuses a clock that does not exist.
        let done = unsafe { libc::clock_gettime(self.heard.clock? as i32, &mut now) };
        (done == 0).then(|| now.tv_sec as u64 * 1_000_000_000 + now.tv_nsec as u64)
    }

    // --- Windows

    /// The first [`DeskEvent::Configure`] follows. Nothing can be shown before.
    pub fn open_window(&mut self, title: &str) -> io::Result<WindowId> {
        let (around, pixel) = (self.color_buffer(0)?, self.color_buffer(0)?);
        let id = WindowId(self.next_window);
        self.next_window += 1;
        let (all, ask) = (&self.globals, &self.ask);
        let surface = all.compositor.create_surface(ask, ());
        let shell = all.shell.get_xdg_surface(&surface, ask, id);
        let toplevel = shell.get_toplevel(ask, id);
        toplevel.set_title(title.into());
        toplevel.set_app_id("frt".into());
        let body = self.silent_surface();
        let body = Body {
            place: all.subcompositor.get_subsurface(&body, &surface, ask, ()),
            viewport: all.viewporter.get_viewport(&body, ask, ()),
            surface: body,
            color: None,
        };
        let front = self.silent_surface();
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
            around,
            body,
            front,
            margin: 0,
            dirty: HashSet::new(),
            is_body_dirty: false,
            gone: Vec::new(),
            commits: 0,
            waits_for_frame: false,
        };
        window.surface.commit();
        self.heard.whose.insert(window.surface.id(), (id, 0));
        self.windows.insert(id, window);
        Ok(id)
    }

    /// Without a region for input, everything goes to the window, and we find out ourselves what is
    /// below the pointer.
    fn silent_surface(&self) -> WlSurface {
        let surface = self.globals.compositor.create_surface(&self.ask, ());
        let nowhere = self.globals.compositor.create_region(&self.ask, ());
        surface.set_input_region(Some(&nowhere));
        nowhere.destroy();
        surface
    }

    pub fn set_title(&mut self, id: WindowId, title: &str) {
        if let Some(window) = self.windows.get(&id) {
            window.toplevel.set_title(title.into());
        }
    }

    /// The desktop does not make it smaller than this.
    pub fn set_min_size(&mut self, id: WindowId, size: (i32, i32)) {
        if let Some(window) = self.windows.get(&id) {
            window.toplevel.set_min_size(size.0, size.1);
        }
    }

    /// Its size in points, whether the user can take its edges, and the colour wherever no surface is.
    pub fn set_window(
        &mut self,
        id: WindowId,
        size: (i32, i32),
        has_edges: bool,
        color: u32,
    ) -> io::Result<()> {
        let old = self.windows.get(&id).and_then(|it| it.body.color.as_ref());
        let is_new = old.is_none_or(|(old, _)| *old != color);
        let new = is_new.then(|| self.color_buffer(color)).transpose()?;
        let Some(window) = self.windows.get_mut(&id) else {
            new.iter().for_each(WlBuffer::destroy);
            return Ok(());
        };
        let (width, height) = (size.0.max(1), size.1.max(1));
        let margin = if has_edges { MARGIN } else { 0 };
        window.margin = margin;
        self.heard.whose.insert(window.surface.id(), (id, margin));
        for at in [&mut self.heard.below, &mut self.heard.over] {
            if let Some((below, old)) = at
                && *below == id
            {
                *old = margin;
            }
        }
        window
            .viewport
            .set_destination(width + 2 * margin, height + 2 * margin);
        window
            .shell
            .set_window_geometry(margin, margin, width, height);
        window.surface.attach(Some(&window.around), 0, 0);
        window.surface.damage_buffer(0, 0, 1, 1);
        window.body.place.set_position(margin, margin);
        window.body.viewport.set_destination(width, height);
        if let Some(new) = new
            && let Some((_, old)) = window.body.color.replace((color, new))
        {
            old.destroy();
        }
        let buffer = window.body.color.as_ref().map(|(_, buffer)| buffer);
        window.body.surface.attach(buffer, 0, 0);
        window.body.surface.damage_buffer(0, 0, 1, 1);
        let region = self.globals.compositor.create_region(&self.ask, ());
        region.add(0, 0, width, height);
        window.body.surface.set_opaque_region(Some(&region));
        region.destroy();
        window.is_body_dirty = true;
        Ok(())
    }

    /// Ask for one [`DeskEvent::Frame`]. It counts with the next [`commit`](Self::commit). Returns false
    /// if it was asked for already.
    pub fn want_frame(&mut self, id: WindowId) -> bool {
        match self.windows.get_mut(&id) {
            Some(window) if !window.waits_for_frame => {
                window.front.surface.frame(&self.ask, id);
                window.waits_for_frame = true;
                true
            }
            _ => false,
        }
    }

    /// Whether the desktop has not taken the last picture of this window yet.
    pub fn waits_for_frame(&self, id: WindowId) -> bool {
        self.windows.get(&id).is_some_and(|it| it.waits_for_frame)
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
        // What a surface shows counts when the one that it is in is committed. So those inside go
        // first, and each one that has something new inside is committed as well.
        let mut above = HashSet::new();
        for &changed in &window.dirty {
            let mut at = Some(changed);
            while let Some(surface) = at.and_then(|at| self.surfaces.get(&at)) {
                at = surface.parent;
                above.extend(at);
            }
        }
        let depth = |mut at: SurfaceId| {
            let mut depth = 0;
            while let Some(parent) = self.surfaces.get(&at).and_then(|it| it.parent) {
                (at, depth) = (parent, depth + 1);
            }
            depth
        };
        let all = window.dirty.union(&above);
        let mut all: Vec<_> = all.map(|&id| (depth(id), id)).collect();
        all.sort_unstable_by(|a, b| b.cmp(a));
        for gone in &window.gone {
            gone.surface.commit();
        }
        for (_, id) in &all {
            if let Some(surface) = self.surfaces.get(id) {
                surface.surface.commit();
            }
        }
        if window.is_body_dirty || !all.is_empty() || !window.gone.is_empty() {
            window.body.surface.commit();
        }
        window.dirty.clear();
        window.is_body_dirty = false;
        window.commits += 1;
        if let Some(presentation) = &self.globals.presentation {
            presentation.feedback(&window.front.surface, &self.ask, (id, window.commits));
        }
        // On a quiet screen, GNOME answers only if something has changed (D3).
        window.front.surface.damage_buffer(0, 0, 1, 1);
        window.front.surface.commit();
        window.surface.commit();
        window.gone.drain(..).for_each(Surface::destroy);
        Some(window.commits)
    }

    pub fn close_window(&mut self, id: WindowId) {
        let inside = self.surfaces.iter().filter(|(_, at)| at.window == id);
        let inside: Vec<_> = inside.map(|(&id, _)| id).collect();
        for surface in inside {
            if let Some(surface) = self.surfaces.remove(&surface) {
                surface.destroy();
            }
        }
        if let Some(window) = self.windows.remove(&id) {
            self.heard.whose.remove(&window.surface.id());
            window.gone.into_iter().for_each(Surface::destroy);
            window.scale.iter().for_each(WpFractionalScaleV1::destroy);
            window.front.place.destroy();
            window.front.surface.destroy();
            window.front.pixel.destroy();
            window.body.viewport.destroy();
            window.body.place.destroy();
            window.body.surface.destroy();
            window
                .body
                .color
                .iter()
                .for_each(|(_, buffer)| buffer.destroy());
            window.viewport.destroy();
            window.toplevel.destroy();
            window.shell.destroy();
            window.surface.destroy();
            window.around.destroy();
        }
        for at in [&mut self.heard.below, &mut self.heard.over] {
            if at.is_some_and(|(below, _)| below == id) {
                *at = None;
            }
        }
        self.heard.next.remove(&id);
    }

    // --- What the user does with a window

    fn with_seat(&self, id: WindowId, act: impl FnOnce(&XdgToplevel, &WlSeat, u32)) {
        if let (Some(window), Some(seat)) = (self.windows.get(&id), &self.globals.seat) {
            act(&window.toplevel, seat, self.heard.serial);
        }
    }

    /// The pointer moves the window until its button is released.
    pub fn move_window(&self, id: WindowId) {
        self.with_seat(id, |window, seat, serial| window._move(seat, serial));
    }

    pub fn resize_window(&self, id: WindowId, edge: Edge) {
        use xdg_toplevel::ResizeEdge as To;
        let to = match edge {
            Edge::Top => To::Top,
            Edge::Bottom => To::Bottom,
            Edge::Left => To::Left,
            Edge::Right => To::Right,
            Edge::TopLeft => To::TopLeft,
            Edge::TopRight => To::TopRight,
            Edge::BottomLeft => To::BottomLeft,
            Edge::BottomRight => To::BottomRight,
        };
        self.with_seat(id, |window, seat, serial| window.resize(seat, serial, to));
    }

    /// The menu of the desktop for this window, at a place in it.
    pub fn show_menu(&self, id: WindowId, (x, y): (f64, f64)) {
        let margin = self.windows.get(&id).map_or(0, |window| window.margin);
        self.with_seat(id, |window, seat, serial| {
            window.show_window_menu(seat, serial, x as i32 + margin, y as i32 + margin);
        });
    }

    pub fn minimize(&self, id: WindowId) {
        if let Some(window) = self.windows.get(&id) {
            window.toplevel.set_minimized();
        }
    }

    pub fn set_maximized(&self, id: WindowId, is_maximized: bool) {
        match self.windows.get(&id) {
            Some(window) if is_maximized => window.toplevel.set_maximized(),
            Some(window) => window.toplevel.unset_maximized(),
            None => {}
        }
    }

    pub fn set_fullscreen(&self, id: WindowId, is_fullscreen: bool) {
        match self.windows.get(&id) {
            Some(window) if is_fullscreen => window.toplevel.set_fullscreen(None),
            Some(window) => window.toplevel.unset_fullscreen(),
            None => {}
        }
    }

    /// The shape counts until the pointer enters the next window.
    pub fn set_pointer(&mut self, pointer: Pointer) {
        let entered = self.heard.entered;
        if self.pointer == Some((entered, pointer)) {
            return;
        }
        if self.heard.shape.is_none()
            && let (Some(shapes), Some(pointer)) = (&self.globals.shapes, &self.heard.pointer)
        {
            self.heard.shape = Some(shapes.get_pointer(pointer, &self.ask, ()));
        }
        let Some(device) = &self.heard.shape else {
            return;
        };
        self.pointer = Some((entered, pointer));
        device.set_shape(
            entered,
            match pointer {
                Pointer::Arrow => Shape::Default,
                Pointer::Across => Shape::ColResize,
                Pointer::Down => Shape::RowResize,
                Pointer::Edge(edge) => match edge {
                    Edge::Top => Shape::NResize,
                    Edge::Bottom => Shape::SResize,
                    Edge::Left => Shape::WResize,
                    Edge::Right => Shape::EResize,
                    Edge::TopLeft => Shape::NwResize,
                    Edge::TopRight => Shape::NeResize,
                    Edge::BottomLeft => Shape::SwResize,
                    Edge::BottomRight => Shape::SeResize,
                },
            },
        );
    }

    /// Hang a window at the pointer, whose button is down in `from`. The place in the window stays below
    /// the pointer. Returns false if the desktop cannot do that.
    pub fn drag_window(&mut self, from: WindowId, window: WindowId, at: (i32, i32)) -> bool {
        let all = &self.globals;
        let (Some((manager, device)), Some(drags)) = (&all.drags, &all.window_drags) else {
            return false;
        };
        let (Some(from), Some(window)) = (self.windows.get(&from), self.windows.get(&window))
        else {
            return false;
        };
        if self.heard.drag.is_some() {
            return false;
        }
        let source = manager.create_data_source(&self.ask, ());
        source.offer(TAB_KIND.into());
        source.set_actions(DndAction::Move);
        let hangs = drags.get_xdg_toplevel_drag(&source, &self.ask, ());
        device.start_drag(Some(&source), &from.surface, None, self.heard.serial);
        hangs.attach(&window.toplevel, at.0, at.1);
        self.heard.drag = Some(Drag {
            source,
            window: hangs,
        });
        true
    }

    // --- Surfaces

    /// Put a new surface into a window, or into another surface of the same window. If it exists, it
    /// begins again, and is the last one.
    pub fn add_surface(&mut self, id: SurfaceId, window: WindowId, parent: Option<SurfaceId>) {
        self.remove_surface(id);
        let Some(at) = self.windows.get(&window) else {
            return;
        };
        let above = match parent {
            Some(parent) => self.surfaces.get(&parent).map(|parent| &parent.surface),
            None => Some(&at.body.surface),
        };
        let Some(above) = above else { return };
        let surface = self.silent_surface();
        let (all, ask) = (&self.globals, &self.ask);
        let new = Surface {
            window,
            parent,
            place: all.subcompositor.get_subsurface(&surface, above, ask, ()),
            viewport: all.viewporter.get_viewport(&surface, ask, ()),
            surface,
            color: None,
        };
        self.surfaces.insert(id, new);
        self.changed(id);
    }

    /// Show a colour at a place of a window, or nothing.
    pub fn fill(
        &mut self,
        id: SurfaceId,
        window: WindowId,
        shown: Option<Shown>,
        color: u32,
    ) -> io::Result<()> {
        self.fill_in(id, window, None, shown, color)
    }

    /// The same within another surface.
    pub fn fill_in(
        &mut self,
        id: SurfaceId,
        window: WindowId,
        parent: Option<SurfaceId>,
        shown: Option<Shown>,
        color: u32,
    ) -> io::Result<()> {
        if shown.is_none() {
            self.remove_surface(id);
            return Ok(());
        }
        if !self.has_surface(id) {
            self.add_surface(id, window, parent);
        }
        self.show(id, shown, Picture::Color(color), &[])
    }

    /// It counts with the next commit of its window.
    fn changed(&mut self, id: SurfaceId) {
        if let Some(surface) = self.surfaces.get(&id)
            && let Some(window) = self.windows.get_mut(&surface.window)
        {
            window.dirty.insert(id);
        }
    }

    pub fn has_surface(&self, id: SurfaceId) -> bool {
        self.surfaces.contains_key(&id)
    }

    /// It disappears with the next commit of its window. Those in it have to be removed as well.
    pub fn remove_surface(&mut self, id: SurfaceId) {
        if let Some(old) = self.surfaces.remove(&id) {
            old.surface.attach(None, 0, 0);
            match self.windows.get_mut(&old.window) {
                Some(window) => {
                    window.dirty.remove(&id);
                    window.dirty.extend(old.parent);
                    window.gone.push(old);
                }
                None => old.destroy(),
            }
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
            self.changed(id);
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
                at.surface.attach(Some(&buffer.buffer), 0, 0);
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
        self.changed(id);
        Ok(())
    }

    /// Put the surfaces with the same parent into this order, the last one in front.
    pub fn stack(&mut self, from_behind: &[SurfaceId]) {
        for pair in from_behind.windows(2) {
            if let (Some(below), Some(above)) =
                (self.surfaces.get(&pair[0]), self.surfaces.get(&pair[1]))
                && below.window == above.window
                && below.parent == above.parent
            {
                above.place.place_above(&below.surface);
            }
        }
        // The order belongs to the one that they are in.
        if let Some(first) = from_behind.first()
            && let Some(surface) = self.surfaces.get(first)
        {
            match surface.parent {
                Some(parent) => self.changed(parent),
                None => {
                    if let Some(window) = self.windows.get_mut(&surface.window) {
                        window.is_body_dirty = true;
                    }
                }
            }
        }
    }

    // --- Buffers

    /// Memory that the app draws into and the desktop reads. Nobody can change its size, but it can
    /// always be written to, which the desktop knows of every buffer.
    pub fn add_buffer(&mut self, key: BufferKey, size: Size) -> io::Result<StagingFd> {
        let file = create_memfd(c"frt-pixels", size.bytes())?;
        add_seals(file.as_fd(), STAGING_REQUIRED_SEALS)?;
        let io = |err: HandleError| match err {
            HandleError::Io(err) => err,
            other => io::Error::other(other.to_string()),
        };
        let own = StagingFd::from_received(file.try_clone()?).map_err(io)?;
        let memory = WritableStaging::from_fd(own, size.bytes());
        let memory = memory.map_err(|_| io::Error::from(io::ErrorKind::OutOfMemory))?;
        let buffer = self.make_buffer(&file, size, key)?;
        let new = Buffer {
            buffer,
            memory,
            size,
        };
        if let Some(old) = self.buffers.insert(key, new) {
            old.buffer.destroy();
        }
        StagingFd::from_received(file).map_err(io)
    }

    pub fn remove_buffer(&mut self, key: BufferKey) {
        if let Some(old) = self.buffers.remove(&key) {
            old.buffer.destroy();
        }
    }

    /// What is in a buffer now.
    pub fn pixels(&self, key: BufferKey) -> Option<(&[u8], Size)> {
        let buffer = self.buffers.get(&key)?;
        Some((buffer.memory.as_slice(), buffer.size))
    }

    /// Change it. Only while the desktop does not read it.
    pub fn pixels_mut(&mut self, key: BufferKey) -> Option<&mut [u8]> {
        Some(self.buffers.get_mut(&key)?.memory.as_mut_slice())
    }

    /// Give its memory back. The buffer remains, but everything in it is 0.
    pub fn empty_buffer(&mut self, key: BufferKey) -> io::Result<()> {
        let Some(buffer) = self.buffers.get_mut(&key) else {
            return Ok(());
        };
        let memory = buffer.memory.as_mut_slice();
        // SAFETY: the memory is ours and shared, and any value is fine for a byte.
        let done =
            unsafe { libc::madvise(memory.as_mut_ptr().cast(), memory.len(), libc::MADV_REMOVE) };
        if done == 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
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
        self.make_buffer(&file, size, BufferKey::Color)
    }
}

impl Surface {
    fn destroy(self) {
        self.viewport.destroy();
        self.place.destroy();
        self.surface.destroy();
        self.color.iter().for_each(|(_, buffer)| buffer.destroy());
    }
}

impl Globals {
    fn bind(list: &GlobalList, ask: &QueueHandle<Heard>) -> Result<Self, DeskError> {
        let missing = |what: &str| {
            let what = what.to_owned();
            move |_: BindError| DeskError::TooOld(what)
        };
        // From version 5 on, events of the pointer come in groups.
        let seat: Option<WlSeat> = list.bind(ask, 5..=8, ()).ok();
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
            shapes: list.bind(ask, 1..=1, ()).ok(),
            drags: list
                .bind::<WlDataDeviceManager, _, _>(ask, 3..=3, ())
                .ok()
                .zip(seat.as_ref())
                .map(|(manager, seat)| {
                    let device = manager.get_data_device(seat, ask, ());
                    (manager, device)
                }),
            window_drags: list.bind(ask, 1..=1, ()).ok(),
            seat,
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
        if matches!(event, wl_buffer::Event::Release) && key != BufferKey::Color {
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
                use xdg_toplevel::State;
                let tiled = [
                    State::TiledLeft,
                    State::TiledRight,
                    State::TiledTop,
                    State::TiledBottom,
                ];
                let state = WindowState {
                    is_active: has(State::Activated),
                    is_hidden: has(State::Suspended),
                    is_maximized: has(State::Maximized),
                    is_fullscreen: has(State::Fullscreen),
                    is_tiled: tiled.into_iter().any(has),
                };
                heard.next.insert(window, (size, state));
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
            let (size, state) = heard.next.get(&window).copied().unwrap_or_default();
            heard.events.push_back(DeskEvent::Configure {
                window,
                size,
                state,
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
            refresh,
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
                refresh_ns: refresh,
            });
        }
    }
}

impl Dispatch<WlSeat, ()> for Heard {
    fn event(
        heard: &mut Self,
        seat: &WlSeat,
        event: wl_seat::Event,
        _: &(),
        _: &Connection,
        ask: &QueueHandle<Self>,
    ) {
        if let wl_seat::Event::Capabilities {
            capabilities: WEnum::Value(has),
        } = event
        {
            let has_pointer = has.contains(wl_seat::Capability::Pointer);
            if has_pointer && heard.pointer.is_none() {
                heard.pointer = Some(seat.get_pointer(ask, ()));
            } else if !has_pointer && let Some(pointer) = heard.pointer.take() {
                heard
                    .shape
                    .take()
                    .iter()
                    .for_each(WpCursorShapeDeviceV1::destroy);
                pointer.release();
                if let Some((window, _)) = heard.below.take() {
                    let event = DeskEvent::Pointer(window, PointerEvent::Left);
                    heard.events.push_back(event);
                }
            }
        }
    }
}

impl Heard {
    fn pointer(&mut self, event: impl FnOnce(i32) -> PointerEvent) {
        if let Some((window, margin)) = self.below {
            let event = DeskEvent::Pointer(window, event(margin));
            self.events.push_back(event);
        }
    }
}

impl Dispatch<WlPointer, ()> for Heard {
    fn event(
        heard: &mut Self,
        _: &WlPointer,
        event: wl_pointer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let at = |x: f64, y: f64| {
            move |margin| PointerEvent::At(x - f64::from(margin), y - f64::from(margin))
        };
        match event {
            wl_pointer::Event::Enter {
                serial,
                surface,
                surface_x,
                surface_y,
            } => {
                heard.entered = serial;
                heard.below = heard.whose.get(&surface.id()).copied();
                heard.pointer(at(surface_x, surface_y));
            }
            wl_pointer::Event::Leave { .. } => {
                heard.pointer(|_| PointerEvent::Left);
                heard.below = None;
            }
            wl_pointer::Event::Motion {
                surface_x,
                surface_y,
                ..
            } => heard.pointer(at(surface_x, surface_y)),
            wl_pointer::Event::Button {
                serial,
                time,
                button,
                state: WEnum::Value(state),
            } => {
                if state == wl_pointer::ButtonState::Pressed {
                    heard.serial = serial;
                    heard.pointer(|_| PointerEvent::Down(button, time));
                } else {
                    heard.pointer(|_| PointerEvent::Up(button));
                }
            }
            wl_pointer::Event::Axis {
                axis: WEnum::Value(axis),
                value,
                ..
            } => {
                let turn = heard.turn.get_or_insert_default();
                match axis {
                    wl_pointer::Axis::HorizontalScroll => turn.x += value,
                    _ => turn.y += value,
                }
            }
            wl_pointer::Event::AxisSource {
                axis_source: WEnum::Value(source),
            } => {
                use wl_pointer::AxisSource::{Continuous, Finger};
                let turn = heard.turn.get_or_insert_default();
                turn.has_fingers = matches!(source, Finger | Continuous);
            }
            wl_pointer::Event::AxisStop { .. } => {
                heard.turn.get_or_insert_default().is_over = true;
            }
            // Only now is it complete.
            wl_pointer::Event::Frame => {
                if let Some(turn) = heard.turn.take() {
                    heard.pointer(|_| PointerEvent::Wheel(turn));
                }
            }
            _ => {}
        }
    }
}

impl Dispatch<WlDataDevice, ()> for Heard {
    fn event(
        heard: &mut Self,
        _: &WlDataDevice,
        event: wl_data_device::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let over = |heard: &mut Self, x: f64, y: f64| {
            if let Some((window, margin)) = heard.over {
                let margin = f64::from(margin);
                let event = DragEvent::Over(window, x - margin, y - margin);
                heard.events.push_back(DeskEvent::Drag(event));
            }
        };
        match event {
            wl_data_device::Event::DataOffer { id } => {
                heard.offers.insert(id.id(), false);
            }
            wl_data_device::Event::Enter {
                serial,
                surface,
                x,
                y,
                id: Some(offer),
            } => {
                // Another program could use the same name, so it only counts while we drag.
                let is_tab = heard.offers.remove(&offer.id()) == Some(true);
                if is_tab && heard.drag.is_some() {
                    offer.accept(serial, Some(TAB_KIND.into()));
                    offer.set_actions(DndAction::Move, DndAction::Move);
                    heard.over = heard.whose.get(&surface.id()).copied();
                    heard.offer = Some(offer);
                    over(heard, x, y);
                } else {
                    offer.destroy();
                }
            }
            wl_data_device::Event::Motion { x, y, .. } => over(heard, x, y),
            wl_data_device::Event::Leave => {
                heard.over = None;
                if let Some(offer) = heard.offer.take() {
                    offer.destroy();
                    heard.events.push_back(DeskEvent::Drag(DragEvent::Out));
                }
            }
            wl_data_device::Event::Drop => {
                heard.over = None;
                if let Some(offer) = heard.offer.take() {
                    offer.finish();
                    offer.destroy();
                    heard.events.push_back(DeskEvent::Drag(DragEvent::Dropped));
                }
            }
            // The clipboard, which we do not use yet.
            wl_data_device::Event::Selection { id: Some(offer) } => {
                heard.offers.remove(&offer.id());
                offer.destroy();
            }
            _ => {}
        }
    }

    event_created_child!(Heard, WlDataDevice, [
        wl_data_device::EVT_DATA_OFFER_OPCODE => (WlDataOffer, ()),
    ]);
}

impl Dispatch<WlDataOffer, ()> for Heard {
    fn event(
        heard: &mut Self,
        offer: &WlDataOffer,
        event: wl_data_offer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let wl_data_offer::Event::Offer { mime_type } = event
            && mime_type == TAB_KIND
            && let Some(is_tab) = heard.offers.get_mut(&offer.id())
        {
            *is_tab = true;
        }
    }
}

impl Dispatch<WlDataSource, ()> for Heard {
    fn event(
        heard: &mut Self,
        source: &WlDataSource,
        event: wl_data_source::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let is_over = matches!(
            event,
            wl_data_source::Event::Cancelled | wl_data_source::Event::DndFinished
        );
        if is_over
            && heard
                .drag
                .as_ref()
                .is_some_and(|drag| drag.source == *source)
            && let Some(drag) = heard.drag.take()
        {
            drag.window.destroy();
            drag.source.destroy();
            heard.events.push_back(DeskEvent::Drag(DragEvent::Ended));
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
delegate_noop!(Heard: WpCursorShapeManagerV1);
delegate_noop!(Heard: WpCursorShapeDeviceV1);
delegate_noop!(Heard: WlDataDeviceManager);
delegate_noop!(Heard: XdgToplevelDragManagerV1);
delegate_noop!(Heard: XdgToplevelDragV1);
