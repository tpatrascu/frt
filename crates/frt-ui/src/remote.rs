//! A pane whose window belongs to the UI service. The app draws into buffers that the UI service has
//! made, and tells it what has changed.

use std::cell::RefCell;
use std::collections::HashSet;
use std::fmt;
use std::io;
use std::ops::Deref;
use std::os::fd::{AsFd, AsRawFd};
use std::ptr::NonNull;
use std::rc::Rc;

use frt_ipc::staging::WritableStaging;
use frt_ipc::{AppChannel, CallError, Error, FileFd};
use masonry_core::core::WindowEvent;
use masonry_core::dpi::PhysicalSize;

use crate::frame::{FrameDriver, FrameError, FrameSource};
use crate::host::Font;
use crate::layer::{self, BufferSource, LayerCommit, LayerContent, RgbaBufferId};
use crate::render::{LayerBuffer, PixelRect, RenderError};
use proto::pane::{Client, Event};
use proto::{
    Content, FontPurpose, Layer, PaneCommitReply, PaneFontReply, PaneNewBufferReply, Rect,
    ScrollRange, Why,
};

/// From `crates/frt-shell/interfaces/pane.frt`.
#[allow(clippy::all, dead_code, unreachable_pub)]
mod proto {
    include!(concat!(env!("OUT_DIR"), "/ipc_pane.rs"));
}

/// The version of `Pane` that the app speaks.
pub const PANE_VERSION: u16 = 1;

/// Where there will be a picture from the graphics card.
const NO_IMAGE_YET: u32 = 0xff30_3030;

/// Why a pane cannot go on.
#[derive(Debug)]
pub enum PaneError {
    /// The UI service has closed the channel. It may come back with a new one.
    Closed,
    Frame(FrameError),
    /// The UI service did not accept a picture, which is a mistake in this library.
    Refused(String),
}

impl fmt::Display for PaneError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Closed => f.write_str("the window is gone"),
            Self::Frame(err) => err.fmt(f),
            Self::Refused(why) => write!(f, "the UI service has refused a picture: {why}"),
        }
    }
}

impl std::error::Error for PaneError {}

impl From<FrameError> for PaneError {
    fn from(err: FrameError) -> Self {
        Self::Frame(err)
    }
}

/// Buffers that the UI service has made for this pane.
struct SharedBuffers {
    channel: AppChannel,
    /// No longer in the next commit, so they can be given back after it.
    unused: Rc<RefCell<Vec<u32>>>,
}

impl BufferSource for SharedBuffers {
    fn add(&mut self, width: u32, height: u32) -> Result<(RgbaBufferId, LayerBuffer), RenderError> {
        let made = Client::new(self.channel.clone()).new_buffer(width, height);
        let Ok(PaneNewBufferReply::Buffer { id, area }) = made else {
            return Err(RenderError::NoBuffer);
        };
        let bytes = area.size();
        let memory = WritableStaging::from_fd(area, bytes).map_err(|_| RenderError::NoBuffer)?;
        let buffer = LayerBuffer::shared(width, height, Box::new(memory));
        Ok((
            RgbaBufferId(id.into()),
            buffer.ok_or(RenderError::NoBuffer)?,
        ))
    }

    fn remove(&mut self, id: RgbaBufferId) {
        self.unused.borrow_mut().push(id.0 as u32);
    }
}

/// Draws the elements of a pane whenever its window needs it, and only then.
pub struct RemotePane<C: 'static> {
    driver: FrameDriver<C>,
    channel: AppChannel,
    unused: Rc<RefCell<Vec<u32>>>,
    /// Nothing is drawn before the window has a size.
    has_size: bool,
    /// A frame that was asked for and has not come.
    is_asked: bool,
    /// The number of a frame that is to be drawn, and when it will be seen.
    due: Option<(u64, u64)>,
    /// Buffers that the desktop may still read.
    in_use: HashSet<u32>,
}

impl<C: 'static> RemotePane<C> {
    pub fn new(driver: FrameDriver<C>, channel: AppChannel) -> Self {
        let mut pane = Self {
            driver,
            channel: channel.clone(),
            unused: Rc::default(),
            has_size: false,
            is_asked: false,
            due: None,
            in_use: HashSet::new(),
        };
        pane.reconnect(channel);
        pane
    }

    /// Show the same pane in another window. The app keeps everything else, and draws it again.
    pub fn reconnect(&mut self, channel: AppChannel) {
        self.unused = Rc::default();
        self.driver.use_buffers(Box::new(SharedBuffers {
            channel: channel.clone(),
            unused: Rc::clone(&self.unused),
        }));
        self.channel = channel;
        (self.has_size, self.is_asked) = (false, false);
        self.due = None;
        self.in_use.clear();
    }

    pub fn driver(&self) -> &FrameDriver<C> {
        &self.driver
    }

    pub fn driver_mut(&mut self) -> &mut FrameDriver<C> {
        &mut self.driver
    }

    /// Do whatever is to be done now. Call it when the channel has woken the app, or its rows have
    /// changed. It never waits for a frame.
    pub fn turn(&mut self, source: &mut impl FrameSource) -> Result<(), PaneError> {
        while let Some(event) = self.channel.try_recv_event() {
            let event = Event::decode(PANE_VERSION, event.event_id, &event.payload, event.handles);
            // One that this library does not know is from a newer UI service.
            if let Ok(event) = event {
                self.on_event(event);
            }
        }
        if self.channel.is_closed() {
            return Err(PaneError::Closed);
        }
        // Writing into a buffer that the desktop still reads would tear the picture.
        if self.in_use.is_empty()
            && let Some((number, shown_at_ns)) = self.due.take()
        {
            self.is_asked = false;
            if let Some(output) = self.driver.on_frame(number, shown_at_ns, source)? {
                self.commit(output.commit)?;
            }
        }
        if self.has_size && !self.is_asked && self.driver.frame_requested() {
            let asked = Client::new(self.channel.clone()).request_frame();
            asked.map_err(|err| self.failed(err))?;
            self.is_asked = true;
        }
        Ok(())
    }

    fn failed(&self, err: CallError) -> PaneError {
        match err {
            CallError::Service(Error::Closed) => PaneError::Closed,
            _ if self.channel.is_closed() => PaneError::Closed,
            other => PaneError::Refused(format!("{other:?}")),
        }
    }

    fn on_event(&mut self, event: Event) {
        match event {
            Event::Configure {
                width,
                height,
                scale,
                ..
            } => {
                let scale = f64::from(scale);
                let pixels = |points: f32| (f64::from(points) * scale).round().max(1.0) as u32;
                let size = PhysicalSize::new(pixels(width), pixels(height));
                let host = self.driver.host();
                if host.scale_factor() != scale {
                    self.driver.on_window_event(WindowEvent::Rescale(scale));
                }
                if self.driver.host().size() != size {
                    self.driver.on_window_event(WindowEvent::Resize(size));
                }
                self.has_size = true;
            }
            Event::Frame {
                number,
                shown_at_ns,
            } => self.due = Some((number, shown_at_ns)),
            Event::Released { buffer } => {
                self.in_use.remove(&buffer);
            }
            // Input comes with phase E.
            _ => {}
        }
    }

    fn commit(&mut self, commit: LayerCommit) -> Result<(), PaneError> {
        let changed: Vec<_> = commit.changed.iter().map(to_wire).collect();
        let removed = commit.removed.iter().map(|id| id.0 as u32).collect();
        let shown = changed.iter().filter_map(|layer| match layer.content {
            Content::Pixels { buffer, .. } => Some(buffer),
            Content::Color { .. } => None,
        });
        self.in_use.extend(shown);
        let client = Client::new(self.channel.clone());
        let done = client.commit(commit.frame, changed, removed);
        match done.map_err(|err| self.failed(err))? {
            PaneCommitReply::Ok => {}
            // It is shown with a later one, because nothing of it was accepted.
            PaneCommitReply::Refused { why: Why::TooOften } => {
                self.in_use.clear();
                self.driver.draw_again();
                return Ok(());
            }
            PaneCommitReply::Refused { why } => {
                return Err(PaneError::Refused(format!("{why:?}")));
            }
        }
        for id in self.unused.take() {
            self.in_use.remove(&id);
            client.free_buffer(id).map_err(|err| self.failed(err))?;
        }
        Ok(())
    }
}

fn to_wire(layer: &layer::Layer) -> Layer {
    let rect = |rect: masonry_core::kurbo::Rect| Rect {
        x: rect.x0 as f32,
        y: rect.y0 as f32,
        width: rect.width() as f32,
        height: rect.height() as f32,
    };
    let scroll = layer.scroll_range.map(|range| {
        let (min, max) = (range.min_y as f32, range.max_y.max(range.min_y) as f32);
        ScrollRange {
            min,
            max,
            current: (range.current_y as f32).clamp(min, max),
        }
    });
    let content = match &layer.content {
        LayerContent::Pixels {
            size,
            rgba_buffer_id,
            source,
            opaque,
            changed_areas,
        } => {
            let whole = |area: &masonry_core::kurbo::Rect| PixelRect {
                x0: area.x0.floor().max(0.0) as u32,
                y0: area.y0.floor().max(0.0) as u32,
                x1: (area.x1.ceil().max(0.0) as u32).min(size.0),
                y1: (area.y1.ceil().max(0.0) as u32).min(size.1),
            };
            let changed = changed_areas.iter().map(whole);
            Content::Pixels {
                buffer: rgba_buffer_id.0 as u32,
                source: pixels(*source),
                opaque: *opaque,
                changed: changed
                    .filter(|area| !area.is_empty())
                    .map(pixels)
                    .collect(),
            }
        }
        LayerContent::Image { .. } => Content::Color { rgba: NO_IMAGE_YET },
        LayerContent::Color { rgba } => Content::Color {
            rgba: u32::from_le_bytes(*rgba),
        },
    };
    Layer {
        id: layer.id.0 as u32,
        parent: layer.parent.map(|id| id.0 as u32),
        order: layer.order,
        position: rect(layer.position),
        clip: layer.clip.map(rect),
        scroll,
        content,
    }
}

fn pixels(area: PixelRect) -> proto::PixelRect {
    proto::PixelRect {
        x: area.x0,
        y: area.y0,
        width: area.width(),
        height: area.height(),
    }
}

/// The fonts that every pane needs: for text first, then for code and emoji.
pub fn fonts(channel: &AppChannel) -> Result<Vec<Font>, PaneError> {
    let client = Client::new(channel.clone());
    let closed = |_| PaneError::Closed;
    let mut all = client.fonts().map_err(closed)?;
    all.retain(|font| font.purpose != FontPurpose::Other);
    all.sort_by_key(|font| match font.purpose {
        FontPurpose::Text => 0,
        FontPurpose::Code => 1,
        FontPurpose::Emoji => 2,
        FontPurpose::Other => 3,
    });
    let mut fonts = Vec::new();
    for font in all {
        if let PaneFontReply::Font { file } = client.font(font.id).map_err(closed)? {
            match Mapped::new(&file) {
                Ok(file) => fonts.push(Font::new(file)),
                Err(err) => eprintln!("the font {} cannot be used: {err}", font.family),
            }
        }
    }
    Ok(fonts)
}

/// A file that is read like memory. All apps with the same one share it.
struct Mapped {
    start: NonNull<u8>,
    length: usize,
}

// SAFETY: nobody writes to it, and it stays until it is dropped.
unsafe impl Send for Mapped {}
unsafe impl Sync for Mapped {}

impl Mapped {
    fn new(file: &FileFd) -> io::Result<Self> {
        let length = usize::try_from(file.size()).map_err(io::Error::other)?;
        // SAFETY: a new mapping for reading only, which changes nothing else.
        let start = unsafe {
            libc::mmap(
                std::ptr::null_mut(),
                length,
                libc::PROT_READ,
                libc::MAP_SHARED,
                file.as_fd().as_raw_fd(),
                0,
            )
        };
        if start == libc::MAP_FAILED {
            return Err(io::Error::last_os_error());
        }
        let start = NonNull::new(start.cast()).ok_or(io::ErrorKind::InvalidData)?;
        Ok(Self { start, length })
    }
}

impl Deref for Mapped {
    type Target = [u8];

    fn deref(&self) -> &[u8] {
        // SAFETY: `new` has mapped so many bytes. Fonts are replaced by new files, never shortened.
        unsafe { std::slice::from_raw_parts(self.start.as_ptr(), self.length) }
    }
}

impl AsRef<[u8]> for Mapped {
    fn as_ref(&self) -> &[u8] {
        self
    }
}

impl Drop for Mapped {
    fn drop(&mut self) {
        // SAFETY: `new` has made it, and nobody uses it anymore.
        unsafe { libc::munmap(self.start.as_ptr().cast(), self.length) };
    }
}
