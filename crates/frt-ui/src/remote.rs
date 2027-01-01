//! A pane whose window belongs to the UI service. The app draws into buffers that the UI service has
//! made, and tells it what has changed.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::rc::Rc;
use std::time::Instant;

use frt_ipc::staging::WritableStaging;
use frt_ipc::{AppChannel, CallError, Error};
use masonry_core::accesskit::{NodeId, TreeUpdate};
use masonry_core::core::{KeyboardEvent, SubwindowId, TextEvent, WidgetId, WindowEvent};
use masonry_core::dpi::PhysicalSize;
use masonry_core::kurbo::{Point, Size};

use crate::access;
use crate::binding::CommandOutbox;
use crate::frame::{FrameDriver, FrameError, FrameSource};
use crate::heard::{self, Received};
use crate::host::Font;
use crate::layer::{self, BufferSource, InPopup, LayerCommit, LayerContent, RgbaBufferId};
use crate::render::{LayerBuffer, PixelRect, RenderError};
use proto::PaneAccessTreeReply;
use proto::pane::{Client, Event};
use proto::{
    Content, Cursor, FontPurpose, Layer, PaneCommitReply, PaneCopyReply, PaneDragReply,
    PaneFontReply, PaneNewBufferReply, PanePopupReply, PointerKind, Rect, Scroll, Why,
};

pub use proto::Purpose;

/// From `crates/frt-shell/interfaces/pane.frt`.
#[allow(clippy::all, dead_code, unreachable_pub)]
pub(crate) mod proto {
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

/// More than any pane needs to describe itself.
pub(crate) const MAX_CONTENT: usize = 16 * 1024 * 1024;

/// A menu that the UI service shows in a window of its own.
struct Popup {
    id: u32,
    overlay: SubwindowId,
    /// The element that everything in it belongs to.
    root: WidgetId,
    /// How far the user has moved what is in it.
    offset: f64,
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
    /// The UI service has said something of which only the newest counts. It says no more of it until
    /// the app has called.
    has_to_answer: bool,
    /// The number of a frame that is to be drawn, and when it will be seen.
    due: Option<(u64, u64)>,
    /// Buffers that the desktop may still read.
    in_use: HashSet<u32>,
    /// What the user wants, from the elements that they have used.
    outbox: CommandOutbox<C>,
    received: Vec<Received>,
    keys: Vec<KeyboardEvent>,
    purposes: HashMap<WidgetId, Purpose>,
    popups: Vec<Popup>,
    /// Overlays that have a popup, or did not get one and are drawn in the pane.
    placed: HashSet<SubwindowId>,
    /// There is a screen reader.
    is_described: bool,
    /// What the UI service knows.
    cursor: Cursor,
    text: Option<(masonry_core::kurbo::Rect, Purpose)>,
    started: Instant,
}

impl<C: 'static> RemotePane<C> {
    pub fn new(driver: FrameDriver<C>, channel: AppChannel) -> Self {
        let mut pane = Self {
            driver,
            channel: channel.clone(),
            unused: Rc::default(),
            has_size: false,
            is_asked: false,
            has_to_answer: false,
            due: None,
            in_use: HashSet::new(),
            outbox: CommandOutbox::new(),
            received: Vec::new(),
            keys: Vec::new(),
            purposes: HashMap::new(),
            popups: Vec::new(),
            placed: HashSet::new(),
            is_described: false,
            cursor: Cursor::Arrow,
            text: None,
            started: Instant::now(),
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
        self.has_to_answer = false;
        self.due = None;
        self.in_use.clear();
        self.popups.clear();
        self.placed.clear();
        self.describe(false);
        (self.cursor, self.text) = (Cursor::Arrow, None);
    }

    pub fn driver(&self) -> &FrameDriver<C> {
        &self.driver
    }

    pub fn driver_mut(&mut self) -> &mut FrameDriver<C> {
        &mut self.driver
    }

    /// What the user has done with the elements of the pane since the last call.
    pub fn take_commands(&mut self) -> Vec<C> {
        self.outbox.take_all()
    }

    /// What the user has pasted or dropped since the last call. Text that was pasted while an element
    /// had the focus is in there already.
    pub fn take_received(&mut self) -> Vec<Received> {
        std::mem::take(&mut self.received)
    }

    /// Keys of the last [`turn`](Self::turn) that no element wanted. For shortcuts of the app.
    pub fn keys(&self) -> &[KeyboardEvent] {
        &self.keys
    }

    /// What is written into this element. A password is never given to an input method that learns.
    pub fn set_purpose(&mut self, element: WidgetId, purpose: Purpose) {
        self.purposes.insert(element, purpose);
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
        self.tell()?;
        self.open_popups()?;
        // Writing into a buffer that the desktop still reads would tear the picture.
        if self.in_use.is_empty()
            && let Some((number, shown_at_ns)) = self.due.take()
        {
            self.is_asked = false;
            if let Some(output) = self.driver.on_frame(number, shown_at_ns, source)? {
                self.commit(output.commit)?;
                if let Some(update) = output.a11y {
                    self.say(&update)?;
                }
            }
        }
        self.forget_popups()?;
        // Before the frame is asked for, so that both answers are on their way at the same time.
        self.driver.ask(source);
        // There may be nothing to draw, for example if a list has moved by less than a point. Then this
        // is only the answer. While a frame is on its way, the next turn answers.
        let wants_frame = self.has_size && self.driver.frame_requested();
        if !self.is_asked && (wants_frame || self.has_to_answer) {
            let asked = Client::new(self.channel.clone()).request_frame();
            asked.map_err(|err| self.failed(err))?;
            self.is_asked = true;
            self.has_to_answer = false;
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
                self.has_to_answer = true;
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
            // Nobody has seen the pane for long, so its buffers have been emptied.
            Event::Redraw => self.driver.draw_again(),
            Event::Scrolled {
                frame,
                layer,
                offset,
                ..
            } => {
                self.has_to_answer = true;
                self.driver
                    .follow(frame, layer::LayerId(layer.into()), offset);
            }
            Event::Pointer {
                frame,
                kind,
                popup,
                x,
                y,
                within,
                buttons,
                modifiers,
            } => {
                let scale = self.driver.host().scale_factor();
                let time = self.started.elapsed().as_nanos() as u64;
                let mut at = Point::new(x.into(), y.into());
                let mut kind = kind;
                if let Some(id) = popup {
                    let host = self.driver.host();
                    let popup = self.popups.iter_mut().find(|popup| popup.id == id);
                    // It may have closed in the meantime.
                    let popup =
                        popup.and_then(|popup| Some((host.widget_window_rect(popup.root)?, popup)));
                    let Some((area, popup)) = popup else {
                        return;
                    };
                    if let Some(within) = &within {
                        popup.offset = within.offset;
                    }
                    at += area.origin().to_vec2();
                    at.y += popup.offset;
                } else if matches!(kind, PointerKind::Enter | PointerKind::Move)
                    && self.is_in_popup(at)
                {
                    // The elements do not know that the menu is somewhere else than in the pane.
                    kind = PointerKind::Leave;
                }
                let within = within.map(|it| (layer::LayerId(it.layer.into()), it.offset));
                let place = (at.x as f32, at.y as f32);
                for event in heard::pointer(kind, place, buttons, &modifiers, scale, time) {
                    let outbox = &mut self.outbox;
                    if popup.is_some() {
                        self.driver.on_overlay_event(event, outbox);
                    } else {
                        self.driver.on_pointer_event(frame, event, within, outbox);
                    }
                }
            }
            Event::PopupClosed { id } => {
                let popup = self.popups.iter().find(|popup| popup.id == id);
                if let Some(overlay) = popup.map(|popup| popup.overlay) {
                    self.driver.close_overlay(overlay, &mut self.outbox);
                }
            }
            Event::Key {
                key,
                text,
                modifiers,
                down,
                repeated,
                ..
            } => self.write(heard::key(&key, text, &modifiers, down, repeated)),
            Event::Compose { step } => self.write(heard::compose(step)),
            Event::Focus { focused } => self.write(TextEvent::WindowFocusChange(focused)),
            Event::Paste { kind, content, .. } => {
                let Some(new) = Received::new(kind, None, content) else {
                    return;
                };
                if new.is_text() && self.driver.host().text_area().is_some() {
                    self.write(TextEvent::ClipboardPaste(new.text()));
                } else {
                    self.received.push(new);
                }
            }
            Event::Drop {
                x,
                y,
                kind,
                content,
                ..
            } => {
                let at = Point::new(x.into(), y.into());
                self.received.extend(Received::new(kind, Some(at), content));
            }
            Event::Shown { .. } => {}
            Event::AccessWanted { wanted } => self.describe(wanted),
            Event::AccessAction {
                node,
                act,
                text,
                number,
                selection,
            } => {
                if let Some(request) = access::request(node, &act, text, number, selection) {
                    self.driver.on_access_event(request, &mut self.outbox);
                }
            }
        }
    }

    fn write(&mut self, event: TextEvent) {
        self.driver.on_text_event(event, &mut self.outbox);
    }

    /// Whether a menu that has a window of its own would be here, if it was in the pane.
    fn is_in_popup(&self, at: Point) -> bool {
        let overlay = self.driver.host().overlay_at(at);
        overlay.is_some_and(|overlay| self.popups.iter().any(|it| it.overlay == overlay.id))
    }

    /// Menus get a window of their own, so that they can leave this one. If the UI service does not want
    /// that, for example because the user has done nothing, they are drawn in the pane.
    fn open_popups(&mut self) -> Result<(), PaneError> {
        let host = self.driver.host();
        let new: Vec<_> = (host.overlays().iter())
            .filter(|overlay| !overlay.is_tooltip && !self.placed.contains(&overlay.id))
            .copied()
            .collect();
        if new.is_empty() || !self.has_size {
            return Ok(());
        }
        let client = Client::new(self.channel.clone());
        for overlay in new {
            let host = self.driver.host();
            let Some(area) = host.widget_window_rect(overlay.root) else {
                continue;
            };
            self.placed.insert(overlay.id);
            // A menu that was opened from another one hangs from that.
            let above = self.popups.iter().rev().find_map(|popup| {
                let area = host.widget_window_rect(popup.root)?;
                area.contains(overlay.anchor.center())
                    .then_some((popup, area))
            });
            let mut anchor = overlay.anchor;
            if let Some((popup, area)) = above {
                anchor = anchor - area.origin().to_vec2();
                (anchor.y0, anchor.y1) = (anchor.y0 - popup.offset, anchor.y1 - popup.offset);
            }
            let parent = above.map(|(popup, _)| popup.id);
            let (width, height) = (area.width() as f32, area.height() as f32);
            let opened = client.popup(parent, rect(anchor), width, height, false);
            if let PanePopupReply::Opened { id, width, height } =
                opened.map_err(|err| self.failed(err))?
            {
                self.popups.push(Popup {
                    id,
                    overlay: overlay.id,
                    root: overlay.root,
                    offset: 0.0,
                });
                let popup = InPopup {
                    popup: layer::LayerId(id.into()),
                    size: Size::new(width.into(), height.into()),
                };
                self.driver.compositor_mut().use_popup(overlay.root, popup);
            }
        }
        Ok(())
    }

    /// Close the popups whose menus are gone, as soon as no layer is in them anymore.
    fn forget_popups(&mut self) -> Result<(), PaneError> {
        if self.placed.is_empty() && self.popups.is_empty() {
            return Ok(());
        }
        let (host, compositor) = (self.driver.host(), self.driver.compositor());
        let is_open = |id| host.overlays().iter().any(|overlay| overlay.id == id);
        self.placed.retain(|id| is_open(*id));
        let gone: Vec<_> = self
            .popups
            .extract_if(.., |it| {
                !is_open(it.overlay) && !compositor.has_overlay(it.root)
            })
            .collect();
        for popup in gone {
            let closed = Client::new(self.channel.clone()).close_popup(popup.id);
            closed.map_err(|err| self.failed(err))?;
        }
        Ok(())
    }

    /// Tell the UI service what has changed because of the user.
    fn tell(&mut self) -> Result<(), PaneError> {
        self.keys = self.driver.host_mut().take_unused_keys();
        let client = Client::new(self.channel.clone());
        let cursor = heard::cursor(self.driver.host().cursor_icon());
        if cursor != self.cursor {
            self.cursor = cursor.clone();
            client.set_cursor(cursor).map_err(|err| self.failed(err))?;
        }
        let host = self.driver.host();
        let purpose = host.focused_widget().and_then(|it| self.purposes.get(&it));
        let purpose = purpose.cloned().unwrap_or(Purpose::Text);
        let text = host.text_area().map(|area| (area, purpose));
        if text != self.text {
            self.text.clone_from(&text);
            let (area, purpose) = text.unzip();
            let area = area.map(rect);
            let told = client.set_text_area(area, purpose.unwrap_or(Purpose::Text));
            told.map_err(|err| self.failed(err))?;
        }
        if let Some(text) = self.driver.host_mut().take_copied() {
            self.copy(vec!["text/plain".into()], text.as_bytes())?;
        }
        Ok(())
    }

    /// Put something on the clipboard. The UI service allows it only just after the user has done
    /// something in this pane, and returns false otherwise.
    pub fn copy(&mut self, kinds: Vec<String>, content: &[u8]) -> Result<bool, PaneError> {
        let Some((client, buffer, length)) = self.fill(content)? else {
            return Ok(false);
        };
        let done = client.copy(kinds, buffer, length);
        let done = done.map_err(|err| self.failed(err))?;
        client.free_buffer(buffer).map_err(|err| self.failed(err))?;
        Ok(done == PaneCopyReply::Ok)
    }

    /// Hang something at the pointer, whose button is down in this pane. Whatever the user drops it on
    /// gets it.
    pub fn drag(&mut self, kinds: Vec<String>, content: &[u8]) -> Result<bool, PaneError> {
        let Some((client, buffer, length)) = self.fill(content)? else {
            return Ok(false);
        };
        let done = client.drag(kinds, buffer, length);
        let done = done.map_err(|err| self.failed(err))?;
        client.free_buffer(buffer).map_err(|err| self.failed(err))?;
        Ok(done == PaneDragReply::Ok)
    }

    fn describe(&mut self, wanted: bool) {
        // Without a screen reader before and now, nothing is to be done.
        if wanted || self.is_described {
            self.is_described = wanted;
            self.driver.describe(wanted);
        }
    }

    /// Tell the UI service what a screen reader says.
    fn say(&mut self, update: &TreeUpdate) -> Result<(), PaneError> {
        let secret = (self.purposes.iter())
            .filter(|(_, purpose)| **purpose == Purpose::Password)
            .map(|(widget, _)| NodeId::from(*widget));
        let scale = self.driver.host().scale_factor();
        let bytes = access::encode(update, scale, &secret.collect());
        let why = match bytes.map(|bytes| self.fill(&bytes)).transpose()?.flatten() {
            None => "it is too large".into(),
            Some((client, buffer, length)) => {
                let said = client.access_tree(buffer, length);
                let said = said.map_err(|err| self.failed(err))?;
                client.free_buffer(buffer).map_err(|err| self.failed(err))?;
                match said {
                    PaneAccessTreeReply::Ok => return Ok(()),
                    PaneAccessTreeReply::Refused { why } => why,
                }
            }
        };
        // The pane still works for everybody else.
        eprintln!("a screen reader cannot read this pane: {why}");
        self.describe(false);
        Ok(())
    }

    /// A buffer with this content. An app cannot send a handle, so large contents go this way.
    fn fill(
        &mut self,
        content: &[u8],
    ) -> Result<Option<(Client<AppChannel>, u32, u32)>, PaneError> {
        /// In pixels of 4 bytes.
        const LINE: usize = 4096;
        let Ok(length) = u32::try_from(content.len()) else {
            return Ok(None);
        };
        if content.is_empty() {
            return Ok(None);
        }
        let pixels = content.len().div_ceil(4);
        let (width, height) = (pixels.min(LINE), pixels.div_ceil(LINE));
        let client = Client::new(self.channel.clone());
        let made = client.new_buffer(width as u32, height as u32);
        let made = made.map_err(|err| self.failed(err))?;
        let PaneNewBufferReply::Buffer { id, area } = made else {
            return Ok(None);
        };
        let bytes = area.size();
        let Ok(mut memory) = WritableStaging::from_fd(area, bytes) else {
            return Ok(None);
        };
        memory.as_mut_slice()[..content.len()].copy_from_slice(content);
        Ok(Some((client, id, length)))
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
        let done = done.map_err(|err| self.failed(err))?;
        self.has_to_answer = false;
        match done {
            PaneCommitReply::Ok => {}
            // It is shown with a later one, because nothing of it was accepted.
            PaneCommitReply::Refused { why: Why::TooOften } => {
                self.in_use.clear();
                self.driver.not_shown();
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

fn rect(rect: masonry_core::kurbo::Rect) -> Rect {
    Rect {
        x: rect.x0,
        y: rect.y0,
        width: rect.width(),
        height: rect.height(),
    }
}

fn to_wire(layer: &layer::Layer) -> Layer {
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
        scroll: layer.scroll.map(|scroll| Scroll {
            length: scroll.length,
            offset: scroll.offset,
            moved: scroll.moved,
            row: scroll.row as f32,
        }),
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
            match Font::mapped(&file, file.size()) {
                Ok(font) => fonts.push(font),
                Err(err) => eprintln!("the font {} cannot be used: {err}", font.family),
            }
        }
    }
    Ok(fonts)
}
