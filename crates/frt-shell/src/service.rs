//! Connects the apps, the desktop and the broker. All of it happens on one thread, in one loop.

use std::collections::{HashMap, HashSet};
use std::io;
use std::os::fd::RawFd;
use std::time::Instant;

use frt_ipc::handle::Handle;
use frt_ipc::{
    AppChannel, ChannelId, ChannelMode, Error, HandleSet, IncomingCall, ServiceContext,
    ServiceHandle, ServiceHandler, Socket, Wait,
};

use crate::desk::{BufferKey, Desk, DeskError, DeskEvent, Picture, SurfaceId, WindowId};
use crate::fonts::Fonts;
use crate::newest::Newest;
use crate::pane::{Changes, Outcome, Pane, Size};
use crate::place::{Area, cut};
use crate::proto::pane::{self as wire, Event, Server};
use crate::proto::{
    Content, Cursor, FontInfo, Layer, PaneCommitReply, PaneCopyReply, PaneFontReply,
    PaneNewBufferReply, PanePopupReply, PixelRect, Purpose, Rect,
};
use crate::shell_proto::shell::Event as BrokerEvent;

/// Of both interfaces.
pub const VERSION: u16 = 1;
/// Until the user has moved or resized the window, and the desktop does not care.
const FIRST_SIZE: (u32, u32) = (960, 640);
/// Behind everything that the app shows.
const BACKGROUND: u32 = 0xff20_2020;

/// The size of a pane in points, and how many pixels a point has.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Shape {
    size: (u32, u32),
    scale: f64,
}

struct Open {
    /// The number that the broker knows it by, and that all of its surfaces and buffers begin with.
    number: u64,
    /// The app that it belongs to, for `SetVisible` and `SetFocus`.
    #[expect(dead_code, reason = "phase B")]
    launch: u64,
    pane: Pane,
    window: WindowId,
    shape: Shape,
    is_configured: bool,
    configure: Newest<Shape>,
    frame: Newest<(u64, u64)>,
    shown: Newest<(u64, u64)>,
    /// The app wants to draw.
    wants_frame: bool,
    /// Commits of the window that are not on the screen yet, with the frame of the app in them.
    on_the_way: Vec<(u64, u64)>,
    /// Buffers of the last commit that the desktop will not release, because it never got them.
    unseen: Vec<u32>,
    /// The app was stopped.
    is_closed: bool,
}

/// Numbers of the app are its own, so those for the desktop also contain the pane.
fn for_desk(pane: u64, id: u32) -> u64 {
    pane << 32 | u64::from(id)
}

impl Open {
    fn surface(&self, layer: u32) -> SurfaceId {
        SurfaceId(for_desk(self.number, layer))
    }

    fn buffer(&self, id: u32) -> BufferKey {
        BufferKey(for_desk(self.number, id))
    }

    /// Bring the surfaces to what the app has just described. Returns the buffers that the desktop
    /// does not get, because nothing of them is visible.
    fn draw(
        &self,
        desk: &mut Desk,
        before: &HashMap<u32, Layer>,
        changes: &Changes,
    ) -> io::Result<Vec<u32>> {
        let layers = self.pane.layers();
        for id in &changes.removed {
            if !layers.contains_key(id) {
                desk.remove_surface(self.surface(*id));
            }
        }
        // A surface cannot get another parent, so it begins again, with everything in it.
        let mut again = HashSet::new();
        let mut changed_areas: HashMap<u32, &[PixelRect]> = HashMap::new();
        let mut to_stack = HashSet::new();
        for layer in &changes.changed {
            let old = before.get(&layer.id);
            if old.is_none_or(|old| old.parent != layer.parent) {
                again.insert(layer.id);
            }
            if old.is_none_or(|old| old.order != layer.order) || again.contains(&layer.id) {
                to_stack.insert(layer.parent);
            }
            if let Content::Pixels { changed, .. } = &layer.content {
                changed_areas.insert(layer.id, changed);
            }
        }
        let from_above = from_above(layers);
        for id in &from_above {
            let parent = layers[id].parent;
            if parent.is_some_and(|parent| again.contains(&parent)) {
                again.insert(*id);
                to_stack.insert(parent);
            }
            if again.contains(id) {
                let above = parent.map(|parent| self.surface(parent));
                desk.add_surface(self.surface(*id), self.window, above);
            }
        }
        for parent in to_stack {
            let children = layers.values().filter(|layer| layer.parent == parent);
            let mut children: Vec<_> = children.map(|layer| (layer.order, layer.id)).collect();
            children.sort_unstable();
            let children: Vec<_> = children.iter().map(|&(_, id)| self.surface(id)).collect();
            desk.stack(&children);
        }
        // From the inside out: what a surface shows counts when the one above it is committed.
        let changed: HashSet<_> = changes.changed.iter().map(|layer| layer.id).collect();
        let mut unseen = Vec::new();
        for id in from_above.iter().rev() {
            if changed.contains(id) || again.contains(id) {
                let areas = changed_areas.get(id).copied().unwrap_or_default();
                let is_visible = self.show(desk, &layers[id], areas)?;
                if !is_visible && let Content::Pixels { buffer, .. } = &layers[id].content {
                    unseen.push(*buffer);
                }
            }
        }
        Ok(unseen)
    }

    fn show(&self, desk: &mut Desk, layer: &Layer, changed: &[PixelRect]) -> io::Result<bool> {
        const ONE: PixelRect = PixelRect {
            x: 0,
            y: 0,
            width: 1,
            height: 1,
        };
        let (source, picture) = match &layer.content {
            Content::Color { rgba } => (&ONE, Picture::Color(*rgba)),
            Content::Pixels {
                buffer,
                source,
                opaque,
                ..
            } => {
                let key = self.buffer(*buffer);
                let opaque = *opaque;
                (source, Picture::Buffer { key, opaque })
            }
        };
        let areas = changed.iter().map(|area| Area {
            x: area.x,
            y: area.y,
            width: area.width,
            height: area.height,
        });
        let areas: Vec<_> = areas.collect();
        let shown = cut(&layer.position, layer.clip.as_ref(), source);
        desk.show(self.surface(layer.id), shown, picture, &areas)?;
        Ok(shown.is_some())
    }
}

/// Each layer after its parent.
fn from_above(layers: &HashMap<u32, Layer>) -> Vec<u32> {
    let depth = |layer: &Layer| {
        let mut depth = 0;
        let mut at = layer.parent;
        while let Some(parent) = at {
            depth += 1;
            at = layers[&parent].parent;
        }
        depth
    };
    let mut all: Vec<_> = layers.values().map(|at| (depth(at), at.id)).collect();
    all.sort_unstable();
    all.into_iter().map(|(_, id)| id).collect()
}

pub struct Service {
    desk: Desk,
    fonts: Fonts,
    broker: AppChannel,
    handle: ServiceHandle,
    panes: HashMap<ChannelId, Open>,
    /// Why the loop has ended, if it was not the broker.
    ended: std::sync::mpsc::Sender<DeskError>,
}

impl Service {
    pub fn new(
        desk: Desk,
        fonts: Fonts,
        broker: AppChannel,
        handle: ServiceHandle,
        ended: std::sync::mpsc::Sender<DeskError>,
    ) -> Self {
        Self {
            desk,
            fonts,
            broker,
            handle,
            panes: HashMap::new(),
            ended,
        }
    }

    fn end(&mut self, why: DeskError) {
        _ = self.ended.send(why);
        self.handle.stop();
    }

    /// Calls to the broker have no result that matters here, and must not make the user wait.
    fn tell_broker(&self, method: u16, payload: Vec<u8>) {
        _ = self.broker.start_unary(method, payload, HandleSet::new());
    }

    fn on_broker(&mut self, event: BrokerEvent, ctx: &mut ServiceContext<'_>) {
        match event {
            BrokerEvent::PaneWanted {
                pane,
                launch,
                app,
                channel,
                ..
            } => {
                // Its numbers and ours share 64 bits.
                let Ok(socket) = Socket::from_owned_fd(channel.into_owned_fd(), true) else {
                    return;
                };
                if pane > u64::from(u32::MAX) {
                    return;
                }
                let Ok(window) = self.desk.open_window(&app.text) else {
                    // The app sees that its channel is closed.
                    return;
                };
                let id = ctx.add_channel(socket, ChannelMode::ServiceToApp);
                let open = Open {
                    number: pane,
                    launch,
                    pane: Pane::default(),
                    window,
                    shape: Shape {
                        size: FIRST_SIZE,
                        scale: 1.0,
                    },
                    is_configured: false,
                    configure: Newest::default(),
                    frame: Newest::default(),
                    shown: Newest::default(),
                    wants_frame: false,
                    on_the_way: Vec::new(),
                    unseen: Vec::new(),
                    is_closed: false,
                };
                self.panes.insert(id, open);
            }
            BrokerEvent::PaneGone { pane } => {
                let gone = self.panes.iter().find(|(_, open)| open.number == pane);
                if let Some((&id, _)) = gone {
                    ctx.close_channel(id);
                }
            }
            BrokerEvent::PromptsChanged | BrokerEvent::StatusChanged => {}
        }
    }

    fn on_desk(&mut self, event: DeskEvent, ctx: &mut ServiceContext<'_>) -> io::Result<()> {
        let window = match event {
            DeskEvent::Configure { window, .. }
            | DeskEvent::Scale { window, .. }
            | DeskEvent::Close(window)
            | DeskEvent::Frame(window)
            | DeskEvent::Shown { window, .. } => window,
            DeskEvent::Released(key) => {
                let (pane, buffer) = (key.0 >> 32, key.0 as u32);
                let mut panes = self.panes.iter();
                let found = panes.find(|(_, open)| open.number == pane);
                if let Some((&id, open)) = found
                    && open.pane.buffer(buffer).is_some()
                {
                    send(ctx, id, Event::Released { buffer });
                }
                return Ok(());
            }
        };
        let mut panes = self.panes.iter_mut();
        let Some((&id, open)) = panes.find(|(_, open)| open.window == window) else {
            return Ok(());
        };
        match event {
            DeskEvent::Configure { size, .. } => {
                let shape = Shape {
                    size: size.unwrap_or(open.shape.size),
                    ..open.shape
                };
                if !open.is_configured || shape != open.shape {
                    open.is_configured = true;
                    open.shape = shape;
                    open.configure.set(shape);
                    self.desk.set_window(window, shape.size, BACKGROUND)?;
                }
                // The desktop waits for an answer to each of them.
                self.desk.commit(window);
            }
            DeskEvent::Scale { scale, .. } => {
                if scale != open.shape.scale {
                    open.shape.scale = scale;
                    if open.is_configured {
                        open.configure.set(open.shape);
                    }
                }
            }
            DeskEvent::Frame(_) => {
                self.desk.frame_came(window);
                if open.wants_frame {
                    open.wants_frame = false;
                    let number = open.pane.ask();
                    open.frame.set((number, 0));
                }
            }
            DeskEvent::Shown { commit, at_ns, .. } => {
                // Those before it were replaced before anybody saw them.
                let seen = open
                    .on_the_way
                    .iter()
                    .filter(|(number, _)| *number <= commit);
                if let Some(frame) = seen.map(|(_, frame)| *frame).max() {
                    open.shown.set((frame, at_ns));
                }
                open.on_the_way.retain(|(number, _)| *number > commit);
            }
            DeskEvent::Close(_) => {
                let payload = crate::shell_proto::shell::Call::PaneClosed { pane: open.number };
                if let Ok((method, payload, _)) = payload.encode(VERSION) {
                    self.tell_broker(method, payload);
                }
                ctx.close_channel(id);
            }
            DeskEvent::Released(_) => {}
        }
        Ok(())
    }

    /// Everything that can be done now. Returns whether the desktop has to take more later.
    fn work(&mut self, ctx: &mut ServiceContext<'_>) -> Result<bool, DeskError> {
        while let Some(event) = self.broker.try_recv_event() {
            let event = BrokerEvent::decode(VERSION, event.event_id, &event.payload, event.handles);
            if let Ok(event) = event {
                self.on_broker(event, ctx);
            }
        }
        while let Some(event) = self.desk.next_event() {
            let done = self.on_desk(event, ctx);
            done.map_err(|err| DeskError::Lost(err.to_string()))?;
        }
        for (&id, open) in &mut self.panes {
            if let Some(shape) = open.configure.take() {
                let event = Event::Configure {
                    width: shape.size.0 as f32,
                    height: shape.size.1 as f32,
                    scale: shape.scale as f32,
                    dark: true,
                };
                send(ctx, id, event);
            }
            if let Some((number, shown_at_ns)) = open.frame.take() {
                let event = Event::Frame {
                    number,
                    shown_at_ns,
                };
                send(ctx, id, event);
            }
            for buffer in open.unseen.drain(..) {
                send(ctx, id, Event::Released { buffer });
            }
            if let Some((number, at_ns)) = open.shown.take() {
                send(ctx, id, Event::Shown { number, at_ns });
            }
        }
        self.desk.flush()
    }
}

/// The newest value is chosen before, so the channel never has to drop one.
fn send(ctx: &mut ServiceContext<'_>, id: ChannelId, event: Event) {
    if let Ok((event, payload, handles)) = event.encode(VERSION) {
        // If it does not get through, the channel closes, and the pane with it.
        _ = ctx.send_event(id, event, &payload, handles, false);
    }
}

impl ServiceHandler for Service {
    fn on_call(&mut self, channel: ChannelId, call: IncomingCall, ctx: &mut ServiceContext<'_>) {
        let Some(open) = self.panes.get_mut(&channel) else {
            ctx.close_channel(channel);
            return;
        };
        open.configure.reacted();
        open.frame.reacted();
        open.shown.reacted();
        let mut app = App {
            open,
            desk: &mut self.desk,
            fonts: &self.fonts,
        };
        let done = wire::dispatch_call(
            &mut app,
            VERSION,
            call.method,
            &call.payload,
            call.handles,
            &mut |_, _| Err(Error::Internal),
        );
        let is_closed = open.is_closed;
        _ = match done {
            Ok(Ok((payload, handles))) => ctx
                .reply_final(channel, call.call_id, &payload, handles)
                .map(drop),
            Ok(Err(err)) => ctx.reply_error(channel, call.call_id, err).map(drop),
            Err(_) => {
                ctx.close_channel(channel);
                Ok(())
            }
        };
        if is_closed {
            ctx.close_channel(channel);
        }
    }

    fn on_closed(&mut self, channel: ChannelId, _: &mut ServiceContext<'_>) {
        if let Some(open) = self.panes.remove(&channel) {
            self.desk.close_window(open.window);
            for buffer in open.pane.buffers() {
                self.desk.remove_buffer(open.buffer(buffer));
            }
        }
    }

    fn watched(&self) -> Option<RawFd> {
        Some(self.desk.fd())
    }

    fn on_watched(&mut self, _: &mut ServiceContext<'_>) {
        if let Err(why) = self.desk.read() {
            self.end(why);
        }
    }

    fn before_wait(&mut self, ctx: &mut ServiceContext<'_>) -> Wait {
        if self.broker.is_closed() {
            // Without the broker, no app is left either.
            self.handle.stop();
        }
        match self.work(ctx) {
            Ok(to_write) => Wait {
                until: None,
                to_write,
            },
            Err(why) => {
                self.end(why);
                Wait::default()
            }
        }
    }
}

/// One app that calls.
struct App<'a> {
    open: &'a mut Open,
    desk: &'a mut Desk,
    fonts: &'a Fonts,
}

impl Server for App<'_> {
    fn request_frame(&mut self) -> Result<(), Error> {
        self.open.wants_frame = true;
        self.desk.want_frame(self.open.window);
        // The desktop answers only to a commit.
        self.desk.commit(self.open.window);
        Ok(())
    }

    fn new_buffer(&mut self, width: u32, height: u32) -> Result<PaneNewBufferReply, Error> {
        let size = Size { width, height };
        let Some(id) = self.open.pane.add_buffer(size) else {
            return Ok(PaneNewBufferReply::TooLarge);
        };
        let area = self.desk.add_buffer(self.open.buffer(id), size);
        let area = area.map_err(|_| {
            self.open.pane.free_buffer(id);
            Error::Internal
        })?;
        Ok(PaneNewBufferReply::Buffer { id, area })
    }

    fn free_buffer(&mut self, id: u32) -> Result<(), Error> {
        if !self.open.pane.free_buffer(id) {
            return Err(Error::Invalid);
        }
        self.desk.remove_buffer(self.open.buffer(id));
        Ok(())
    }

    fn commit(
        &mut self,
        frame: u64,
        changed: Vec<Layer>,
        removed: Vec<u32>,
    ) -> Result<PaneCommitReply, Error> {
        let open = &mut *self.open;
        let before = open.pane.layers().clone();
        let changes = match open.pane.commit(frame, changed, removed, Instant::now()) {
            Outcome::Shown(changes) => changes,
            Outcome::Refused(why) => return Ok(PaneCommitReply::Refused { why }),
            Outcome::Stop => {
                open.is_closed = true;
                return Err(Error::Closed);
            }
        };
        let drawn = open.draw(self.desk, &before, &changes);
        open.unseen.extend(drawn.map_err(|_| Error::Internal)?);
        if let Some(number) = self.desk.commit(open.window) {
            open.on_the_way.push((number, frame));
        }
        Ok(PaneCommitReply::Ok)
    }

    // These come with phase E, and until then an app gets a clear answer.

    fn set_cursor(&mut self, _: Cursor) -> Result<(), Error> {
        Ok(())
    }

    fn set_text_area(&mut self, _: Option<Rect>, _: Purpose) -> Result<(), Error> {
        Ok(())
    }

    fn copy(&mut self, _: Vec<String>, _: u32, _: u32) -> Result<PaneCopyReply, Error> {
        Ok(PaneCopyReply::NotAllowed)
    }

    fn popup(&mut self, _: Rect, _: f32, _: f32) -> Result<PanePopupReply, Error> {
        Ok(PanePopupReply::NotAllowed)
    }

    fn close_popup(&mut self, _: u32) -> Result<(), Error> {
        Err(Error::NotFound)
    }

    fn fonts(&mut self) -> Result<Vec<FontInfo>, Error> {
        Ok(self.fonts.list())
    }

    fn font(&mut self, id: u32) -> Result<PaneFontReply, Error> {
        let file = self.fonts.file(id);
        Ok(file.map_or(PaneFontReply::NotFound, |file| PaneFontReply::Font { file }))
    }

    fn access_tree(&mut self, _: u32, _: u32) -> Result<(), Error> {
        Ok(())
    }
}
