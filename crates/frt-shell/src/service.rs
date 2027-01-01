//! Connects the apps, the desktop and the broker. All of it happens on one thread, in one loop.
//!
//! Whatever happens changes the [`Layout`] or a pane. Afterwards, [`crate::screen`] brings the desktop
//! to what they say, all at once.

use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::io;
use std::os::fd::RawFd;
use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};

use frt_ipc::handle::{Handle, MAX_REGION_BYTES};
use frt_ipc::{
    AppChannel, ChannelId, ChannelMode, Error, IncomingCall, ServiceContext, ServiceHandle,
    ServiceHandler, Socket, Wait,
};
use frt_ui::paint::MarkPainter;

use crate::access::Access;
use crate::ask::{Answer, Broker, Question};
use crate::asking::Asked;
use crate::chrome::{Line, clean};
use crate::desk::{BufferKey, Desk, DeskError, DeskEvent, WindowId};
use crate::elements::{self, Elements};
use crate::fonts::Fonts;
use crate::layout::{Layout, Node, PaneNo, Place, WindowNo};
use crate::newest::Newest;
use crate::pane::{Outcome, Pane, Size};
use crate::place::Shown;
use crate::popup::{Popup, cut_anchor};
use crate::proto::pane::{self as wire, Event, Server};
use crate::proto::{
    Content, Cursor, FontInfo, Layer, PaneAccessTreeReply, PaneCommitReply, PaneCopyReply,
    PaneDragReply, PaneFontReply, PaneNewBufferReply, PanePopupReply, PixelRect, PointerKind,
    Purpose, Rect,
};
use crate::screen::Screen;
use crate::scroll::{Scroller, Wanted};
use crate::settings::{Act, Paths, View};
use crate::sharing::{Shared, Visit};
use crate::shell_proto::shell::{Call, Event as BrokerEvent};
use crate::shell_proto::{AppInfo, GrantInfo};
use crate::stored::{MAX_CLOSED, Slot, Stored, StoredWindow};
use crate::typing::{Input, Typing, Why as Reason};

/// Of both interfaces.
pub const VERSION: u16 = 1;
/// Until the user has chosen another one.
pub(crate) const FIRST_SIZE: (i32, i32) = (960, 640);
/// The layout is stored at most this often.
const SAVE_EVERY: Duration = Duration::from_secs(1);
/// Then the large buffers of a pane that nobody sees are given back.
const HIDDEN_LONG: Duration = Duration::from_secs(5 * 60);
/// Panes of our own, above all numbers that the broker uses.
pub(crate) const FIRST_PAGE: u64 = 1 << 32;

/// The size of a pane in points, and how many pixels a point has.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Shape {
    pub size: (i32, i32),
    pub scale: f64,
}

/// The last picture of a pane, while its buffers are empty.
pub(crate) struct Still {
    pub key: BufferKey,
    pub size: Size,
    pub points: (i32, i32),
    /// An app that was asked for a later frame than this has drawn everything again.
    pub asked: u64,
}

/// What the user saw of a pane at some time.
#[derive(Debug, Clone, PartialEq, Default)]
pub(crate) struct Seen {
    pub frame: u64,
    /// How far the content of each layer was moved.
    pub offsets: Vec<(u32, f64)>,
}

/// A pane that shows an app.
pub(crate) struct Open {
    pub channel: ChannelId,
    pub launch: u64,
    pub slot: Slot,
    pub pane: Pane,
    pub shape: Option<Shape>,
    pub configure: Newest<Shape>,
    pub frame: Newest<(u64, u64)>,
    pub shown: Newest<(u64, u64)>,
    /// The last frame that the app has drawn.
    pub last_frame: u64,
    /// The app wants to draw.
    pub wants_frame: bool,
    /// It has drawn already, or does so now, for the picture that the desktop puts together next.
    pub has_frame: bool,
    /// Commits of its window that are not on the screen yet, with what the user will see then.
    pub on_the_way: Vec<(u64, Seen)>,
    /// What is on the screen, and what the desktop was given last.
    pub seen: Seen,
    pub given: Seen,
    /// The last frame that the app has drawn, if its window has not committed it yet.
    pub to_show: Option<u64>,
    /// Buffers that the app has shown and not got back. When a pane moves, we show its buffers again,
    /// and the app must not hear of that.
    pub waits_for: HashSet<u32>,
    /// Buffers that go back to the app now.
    pub released: Vec<u32>,
    /// Layers that the app has changed, and where.
    pub changed: HashMap<u32, Vec<PixelRect>>,
    /// Layers whose content the user moves.
    pub scrolls: HashMap<u32, Scrolled>,
    /// How far the app itself has moved the content of a layer, if that does not count yet.
    pub moved: HashMap<u32, f64>,
    /// What the desktop has of each layer, from behind to the front.
    pub layers: Vec<(u32, Option<Shown>)>,
    /// From the first one, which others were opened from.
    pub popups: Vec<Popup>,
    /// The window in which the desktop has it.
    pub window: Option<WindowId>,
    pub hidden_since: Option<Instant>,
    pub still: Option<Still>,
    /// The app has to draw everything again.
    pub redraw: bool,
    /// The app was stopped.
    pub is_closed: bool,
    /// What the user has done here, as long as the app has not been told.
    pub input: VecDeque<Input>,
    pub last_input: Option<Instant>,
    /// The buttons that went down here, and are not up again.
    pub buttons: u8,
    pub cursor: Cursor,
    /// Where the user writes.
    pub text: Option<(Rect, Purpose)>,
    /// The input method shows something here that is not finished.
    pub composes: bool,
    /// What the app says to screen readers, if there is one.
    pub elements: Option<Elements>,
    /// About its spaces, for the title, and whether the user has to know it.
    pub status: (String, bool),
}

/// The content of a layer that the user moves.
pub(crate) struct Scrolled {
    pub scroller: Scroller,
    /// The first point that is visible in the last picture.
    pub offset: f64,
    /// It has moved in the last picture.
    pub has_moved: bool,
    /// What the app should draw next.
    pub wanted: Newest<(u64, Wanted)>,
    pub lines: Option<Lines>,
    /// Where the desktop shows the lines and the bar.
    pub gap: Option<Shown>,
    pub bar: Option<Shown>,
}

/// A picture of the grey lines, one pixel wide. The desktop stretches it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Lines {
    pub buffer: u64,
    /// The distance of the lines in points, the height of the picture in pixels, and how many of these a
    /// point has.
    pub row: f64,
    pub height: u32,
    pub scale: f64,
}

/// A pane that we draw ourselves.
pub(crate) struct Page {
    pub name: String,
    /// The app that was here, and is not running.
    pub slot: Option<Slot>,
    pub view: View,
    /// Of its pane.
    pub width: i32,
    /// Of the app that the page is about, if the broker has said.
    pub grants: Option<Vec<GrantInfo>>,
    /// The user has pressed once to take this one away.
    pub revokes: Option<u64>,
    pub paths: Option<Paths>,
    /// What the pages about sharing know.
    pub visit: Visit,
    /// The app that the user has started here.
    pub starts: Option<u64>,
    /// Why the app is not running, if there is something to say.
    pub message: Option<String>,
    pub lines: Vec<Line>,
    pub acts: Vec<Act>,
    /// The first line that is visible, and what the wheel has moved beyond it, in lines.
    pub first: usize,
    pub wheel: f64,
}

pub struct Service {
    pub(crate) desk: Desk,
    fonts: Fonts,
    events: AppChannel,
    pub(crate) broker: Broker,
    pub(crate) handle: ServiceHandle,
    /// Why the loop has ended, if it was not the broker.
    ended: std::sync::mpsc::Sender<DeskError>,
    pub(crate) painter: MarkPainter,
    pub(crate) layout: Layout,
    pub(crate) screens: HashMap<WindowNo, Screen>,
    pub(crate) panes: HashMap<PaneNo, Open>,
    pub(crate) pages: HashMap<PaneNo, Page>,
    channels: HashMap<ChannelId, PaneNo>,
    next_page: u64,
    pub(crate) next_buffer: u64,
    pub(crate) apps: Vec<AppInfo>,
    pub(crate) shared: Shared,
    /// How many of our pages the user has gone to.
    pub(crate) visits: u64,
    /// The question of the broker.
    pub(crate) asked: Option<Asked>,
    /// The last one that the user has answered.
    pub(crate) answered: Option<u64>,
    /// When we have last looked for something from the desktop.
    pub(crate) looked_at: Instant,
    /// Whatever the user does in this turn, they did not do it before this. If this program or the whole
    /// computer hangs for a moment, that is long before we hear of it.
    pub(crate) heard_since: Instant,
    /// Windows from before that nobody has opened again yet. `None` until the broker has said.
    waiting: Option<Vec<StoredWindow>>,
    pub(crate) closed: Vec<StoredWindow>,
    saved: Vec<u8>,
    can_save: bool,
    save_at: Option<Instant>,
    last_save: Option<Instant>,
    /// What the broker knows.
    visible: BTreeSet<u64>,
    focus: Option<u64>,
    pub(crate) drag: Option<crate::input::Dragged>,
    pub(crate) typing: Typing,
    /// Only while there is a screen reader.
    pub(crate) access: Option<Access>,
    rest_after: Duration,
}

impl Service {
    pub fn new(
        desk: Desk,
        fonts: Fonts,
        events: AppChannel,
        handle: ServiceHandle,
        ended: std::sync::mpsc::Sender<DeskError>,
    ) -> io::Result<Self> {
        let broker = Broker::new(events.clone(), handle.clone())?;
        broker.ask(Question::Layout);
        // There may be one from before.
        broker.ask(Question::Prompt);
        broker.ask(Question::Spaces);
        Ok(Self {
            painter: MarkPainter::new(fonts.own()),
            desk,
            fonts,
            events,
            broker,
            typing: Typing::new(handle.clone()),
            handle,
            ended,
            layout: Layout::default(),
            screens: HashMap::new(),
            panes: HashMap::new(),
            pages: HashMap::new(),
            channels: HashMap::new(),
            next_page: FIRST_PAGE,
            next_buffer: 0,
            apps: Vec::new(),
            shared: Shared {
                asks: true,
                ..Shared::default()
            },
            visits: 0,
            asked: None,
            answered: None,
            looked_at: Instant::now(),
            heard_since: Instant::now(),
            waiting: None,
            closed: Vec::new(),
            saved: Vec::new(),
            can_save: false,
            save_at: None,
            last_save: None,
            visible: BTreeSet::new(),
            focus: None,
            drag: None,
            access: None,
            rest_after: HIDDEN_LONG,
        })
    }

    /// Give the buffers of a pane back when nobody has seen it for this long. Five minutes otherwise.
    pub fn rest_after(&mut self, hidden: Duration) {
        self.rest_after = hidden;
    }

    fn end(&mut self, why: DeskError) {
        _ = self.ended.send(why);
        self.handle.stop();
    }

    // --- What the broker says

    fn on_broker(&mut self, event: BrokerEvent, ctx: &mut ServiceContext<'_>) {
        match event {
            BrokerEvent::PaneWanted {
                pane,
                launch,
                app,
                kind,
                channel,
            } => {
                let Ok(socket) = Socket::from_owned_fd(channel.into_owned_fd(), true) else {
                    return;
                };
                if pane >= FIRST_PAGE || self.panes.contains_key(&PaneNo(pane)) {
                    return;
                }
                let number = PaneNo(pane);
                let slot = Slot {
                    app: app.id,
                    kind,
                    name: clean(&app.text),
                };
                self.place(number, &slot);
                let id = ctx.add_channel(socket, ChannelMode::ServiceToApp);
                self.channels.insert(id, number);
                let mut open = Open::new(id, launch, slot);
                if self.access.is_some() {
                    open.describe(true);
                }
                self.panes.insert(number, open);
                self.write_pages();
            }
            BrokerEvent::PaneGone { pane } => {
                if let Some(open) = self.panes.get(&PaneNo(pane)) {
                    ctx.close_channel(open.channel);
                }
            }
            BrokerEvent::Opened => self.show_all(),
            BrokerEvent::PromptsChanged => self.broker.ask(Question::Prompt),
            BrokerEvent::StatusChanged => self.read_pages_again(),
            BrokerEvent::ReaderHere { bus, user } => {
                self.on_reader(UnixStream::from(bus.into_owned_fd()), user);
            }
            BrokerEvent::ReaderGone => self.no_reader(),
        }
    }

    /// Find the place for a pane: where the user has started it, where it was before, or a new window.
    fn place(&mut self, pane: PaneNo, slot: &Slot) {
        let is_it = |page: &Page| {
            page.starts == Some(slot.app)
                || page
                    .slot
                    .as_ref()
                    .is_some_and(|it| it.app == slot.app && it.kind == slot.kind)
        };
        let has = |window: &StoredWindow| {
            let mut slots = window.slots().into_iter();
            slots.any(|it| it.app == slot.app && it.kind == slot.kind)
        };
        if !self.pages.values().any(is_it)
            && let Some(waiting) = &mut self.waiting
            && let Some(at) = waiting.iter().position(has)
        {
            let window = waiting.remove(at);
            self.restore(&window);
        }
        let mut pages: Vec<_> = self.pages.iter().filter(|(_, page)| is_it(page)).collect();
        // The one that was started now, before one that has waited since the last time.
        pages.sort_unstable_by_key(|(number, page)| (page.starts.is_none(), *number));
        if let Some(page) = pages.first().map(|(page, _)| **page)
            && self.layout.exchange(page, pane)
        {
            self.pages.remove(&page);
            return;
        }
        let only = |window: &StoredWindow| window.slots().len() == 1 && has(window);
        let size = match self.closed.iter().position(only) {
            Some(at) => self.closed.remove(at).size,
            None => FIRST_SIZE,
        };
        _ = self.layout.open(pane, Place::NewWindow, size);
    }

    /// Open a window as it was. Its apps wait until the user starts them, or they come by themselves.
    fn restore(&mut self, window: &StoredWindow) {
        let mut tabs = Vec::new();
        for tab in &window.tabs {
            tabs.extend(tab.filter_map(&mut |slot| Some(self.add_page(Some(slot.clone())))));
        }
        self.layout.restore(window.size, tabs, window.active);
    }

    /// The user has opened FRT again.
    fn show_all(&mut self) {
        for window in self.waiting.take().unwrap_or_default() {
            self.restore(&window);
        }
        self.waiting = Some(Vec::new());
        if self.layout.windows().is_empty() {
            self.open_page(Place::NewWindow);
        }
    }

    fn on_answer(&mut self, answer: Answer) {
        match answer {
            Answer::Layout(bytes) => {
                // What cannot be read must not be replaced either.
                self.can_save = bytes.is_some();
                let bytes = bytes.unwrap_or_default();
                let stored = Stored::decode(&bytes);
                self.saved = bytes;
                self.waiting = Some(stored.open);
                self.closed = stored.closed;
            }
            Answer::Apps(apps) => {
                self.apps = apps;
                self.write_pages();
            }
            Answer::Refused(app, reason) => {
                for page in self.pages.values_mut() {
                    if page.starts == Some(app) {
                        page.starts = None;
                        page.message = Some(format!("It did not start: {}", clean(&reason)));
                    }
                }
                self.write_pages();
            }
            Answer::Prompt(prompt) => self.on_prompt(prompt.map(|prompt| *prompt)),
            Answer::Said(said) => self.on_said(said),
            Answer::Grants(app, grants) => {
                self.on_grants(app, grants);
                self.write_pages();
            }
            Answer::Paths(paths, is_complete) => {
                self.on_paths(&paths, is_complete);
                self.write_pages();
            }
            Answer::Spaces(spaces) => {
                self.shared.asks = false;
                self.shared.spaces = Some(spaces);
                self.write_pages();
            }
            Answer::Places(places) => {
                self.shared.places = Some(places);
                self.write_pages();
            }
            Answer::Computers(computers) => {
                self.shared.computers = Some(computers);
                self.write_pages();
            }
            Answer::Members(pane, visit, members) => {
                self.on_members(pane, visit, members);
                self.write_pages();
            }
            Answer::Reply(pane, visit, reply) => {
                self.on_reply(pane, visit, reply.map(|reply| *reply));
                self.write_pages();
            }
        }
    }

    // --- Pages

    fn add_page(&mut self, slot: Option<Slot>) -> PaneNo {
        let number = PaneNo(self.next_page);
        self.next_page += 1;
        let page = Page {
            name: slot
                .as_ref()
                .map_or("New tab".into(), |slot| slot.name.clone()),
            slot,
            view: View::Start,
            width: 0,
            grants: None,
            revokes: None,
            paths: None,
            visit: Visit::default(),
            starts: None,
            message: None,
            lines: Vec::new(),
            acts: Vec::new(),
            first: 0,
            wheel: 0.0,
        };
        self.pages.insert(number, page);
        self.write_pages();
        number
    }

    /// A page on which the user chooses an app.
    pub(crate) fn open_page(&mut self, place: Place) -> Option<PaneNo> {
        let page = self.add_page(None);
        let opened = self.layout.open(page, place, FIRST_SIZE);
        if opened.is_err() {
            self.pages.remove(&page);
            return None;
        }
        self.broker.ask(Question::Apps);
        Some(page)
    }

    pub(crate) fn click_line(&mut self, pane: PaneNo, line: usize) {
        let Some(page) = self.pages.get_mut(&pane) else {
            return;
        };
        match page.acts.get(line).cloned() {
            Some(Act::Start(app)) if page.starts.is_none() => {
                page.starts = Some(app.id);
                page.message = None;
                if page.slot.is_none() {
                    page.name = clean(&app.text);
                }
                self.broker.ask(Question::Start(app.id));
            }
            Some(Act::Go(other)) => {
                self.close_pane(pane);
                self.layout.focus_pane(other);
            }
            Some(Act::Reopen(at)) if at < self.closed.len() => {
                let window = self.closed.remove(at);
                self.close_pane(pane);
                self.restore(&window);
            }
            Some(act) => self.act_in_settings(pane, act),
            None => {}
        }
        self.write_pages();
    }

    pub(crate) fn tell_broker(&self, call: Call) {
        self.broker.tell(call);
    }

    // --- Closing

    /// The user has closed a pane.
    pub(crate) fn close_pane(&mut self, pane: PaneNo) {
        self.end_visit(pane);
        self.layout.close(pane);
        self.pages.remove(&pane);
        if let Some(open) = self.panes.get_mut(&pane)
            && !open.is_closed
        {
            open.is_closed = true;
            self.broker.tell(Call::PaneClosed { pane: pane.0 });
        }
    }

    pub(crate) fn close_window(&mut self, window: WindowNo) {
        let Some(old) = self.layout.window(window) else {
            return;
        };
        let old = old.clone();
        self.close_prompt_in(window);
        let panes: Vec<_> = old.tabs.iter().flat_map(|tab| tab.root.panes()).collect();
        if let Some(stored) = self.stored(window) {
            self.closed.insert(0, stored);
            self.closed.truncate(MAX_CLOSED);
        }
        for pane in panes {
            self.close_pane(pane);
        }
        self.write_pages();
    }

    // --- The layout, for the next time

    fn stored(&self, window: WindowNo) -> Option<StoredWindow> {
        let old = self.layout.window(window)?;
        let mut slot = |pane: &PaneNo| match self.panes.get(pane) {
            Some(open) => Some(open.slot.clone()),
            None => self.pages.get(pane)?.slot.clone(),
        };
        let mut tabs: Vec<Node<Slot>> = Vec::new();
        let mut active = 0;
        for (at, tab) in old.tabs.iter().enumerate() {
            if at == old.active {
                active = tabs.len();
            }
            tabs.extend(tab.root.filter_map(&mut slot));
        }
        let size = self.screens.get(&window).map_or(old.size, |it| it.floating);
        (!tabs.is_empty()).then(|| StoredWindow {
            size,
            active: active.min(tabs.len() - 1),
            tabs,
        })
    }

    fn save(&mut self, now: Instant) {
        // Nothing is stored before it is known what was there.
        let Some(waiting) = self.waiting.as_ref().filter(|_| self.can_save) else {
            return;
        };
        let open = self.layout.windows().keys();
        let open = open.filter_map(|&window| self.stored(window));
        let bytes = Stored {
            open: open.chain(waiting.iter().cloned()).collect(),
            closed: self.closed.clone(),
        }
        .encode();
        if bytes == self.saved {
            self.save_at = None;
            return;
        }
        let at = *self.save_at.get_or_insert_with(|| {
            let next = self.last_save.map(|last| last + SAVE_EVERY);
            next.map_or(now, |next| next.max(now))
        });
        if at <= now {
            self.save_at = None;
            self.last_save = Some(now);
            self.saved.clone_from(&bytes);
            self.broker.tell(Call::SetLayout { layout: bytes });
        }
    }

    // --- The loop

    fn on_desk(&mut self, event: DeskEvent) {
        let window = match event {
            DeskEvent::Configure { window, .. }
            | DeskEvent::Scale { window, .. }
            | DeskEvent::Close(window)
            | DeskEvent::Keys(window)
            | DeskEvent::Frame(window)
            | DeskEvent::Shown { window, .. }
            | DeskEvent::Pointer(window, _) => window,
            DeskEvent::Released(key) => return self.released(key),
            DeskEvent::Drag(event) => return self.on_drag(event),
            DeskEvent::Carry(event) => return self.on_carry(event),
            DeskEvent::Key {
                code,
                key,
                is_down,
                repeats,
            } => return self.on_key(code, key, is_down, repeats),
            DeskEvent::Modifiers(modifiers) => return self.on_modifiers(modifiers),
            DeskEvent::NoKeys => return self.no_keys(),
            DeskEvent::Compose(steps) => return self.on_compose(steps),
            DeskEvent::Wanted { content, to } => return self.wanted(content, to),
            DeskEvent::Unused(content) => return self.unused(content),
        };
        let mut screens = self.screens.iter_mut();
        let Some((&number, screen)) = screens.find(|(_, screen)| screen.id == window) else {
            return self.on_popup(window, event);
        };
        match event {
            DeskEvent::Configure { size, state, .. } => {
                if screen.state.is_active != state.is_active
                    && let Some(asked) = self.asked.as_mut().filter(|it| it.window == Some(number))
                {
                    asked.question.begin_again();
                }
                screen.on_configure(state);
                if let Some((width, height)) = size {
                    let size = (width as i32, height as i32);
                    self.layout.resize(number, size);
                    if state.has_edges() {
                        screen.floating = size;
                    }
                } else if state.has_edges() {
                    self.layout.resize(number, screen.floating);
                }
                if screen.has_left_fullscreen() {
                    self.layout.leave_fullscreen(number);
                }
                if state.is_active {
                    self.layout.activate(number);
                }
            }
            DeskEvent::Scale { scale, .. } => screen.scale = scale,
            DeskEvent::Frame(_) => {
                self.desk.frame_came(window);
                if screen.state.is_active
                    && screen.shows_prompt()
                    && let Some(asked) = self.asked.as_mut().filter(|it| it.window == Some(number))
                {
                    asked.question.shown(Instant::now());
                }
                let here = self
                    .panes
                    .values_mut()
                    .filter(|it| it.window == Some(window));
                for open in here {
                    open.has_frame = false;
                }
            }
            DeskEvent::Shown {
                commit,
                at_ns,
                refresh_ns,
                ..
            } => {
                screen.clock.seen(at_ns, refresh_ns);
                let here = self
                    .panes
                    .values_mut()
                    .filter(|it| it.window == Some(window));
                for open in here {
                    // Those before it were replaced before anybody saw them.
                    let later = open.on_the_way.iter().position(|(at, _)| *at > commit);
                    let count = later.unwrap_or(open.on_the_way.len());
                    if let Some((_, seen)) = open.on_the_way.drain(..count).next_back() {
                        if seen.frame != open.seen.frame {
                            open.shown.set((seen.frame, at_ns));
                        }
                        open.seen = seen;
                    }
                }
            }
            DeskEvent::Close(_) => self.close_window(number),
            DeskEvent::Pointer(_, event) => self.on_pointer(number, event),
            DeskEvent::Keys(_) => self.layout.activate(number),
            _ => {}
        }
    }

    fn released(&mut self, key: BufferKey) {
        match key {
            BufferKey::Layer(pane, buffer) => {
                if let Some(open) = self.panes.get_mut(&pane) {
                    open.release(buffer);
                }
            }
            BufferKey::Own(number) => {
                for screen in self.screens.values_mut() {
                    screen.drawn.released(number);
                    screen.asks.released(number);
                }
                let popups = self.panes.values_mut().flat_map(|open| &mut open.popups);
                popups.for_each(|popup| popup.released(number));
                // One that was replaced is not needed anymore.
                let mut popups = self.panes.values().flat_map(|open| &open.popups);
                let is_shown = self
                    .screens
                    .values()
                    .any(|screen| screen.drawn.shows(number) || screen.asks.shows(number))
                    || popups.any(|popup| popup.shows(number))
                    || self
                        .panes
                        .values()
                        .any(|open| open.still.as_ref().is_some_and(|it| it.key == key))
                    || self.panes.values().any(|open| open.has_lines(number));
                if !is_shown {
                    self.desk.remove_buffer(key);
                }
            }
            BufferKey::Color => {}
        }
    }

    /// Tell the broker which apps are visible, and which one has the focus.
    fn tell_who_is_seen(&mut self, now: Instant) {
        let mut visible = BTreeSet::new();
        // The layout decides, and not what the desktop shows already. A tab that moves to a new window
        // is nowhere until that one has its size, and its app must not hear of it.
        let mut seen = HashSet::new();
        for (number, window) in self.layout.windows() {
            let screen = self.screens.get(number);
            if !screen.is_some_and(|screen| screen.state.is_hidden) {
                seen.extend(window.arrange().panes.into_iter().map(|it| it.pane));
            }
        }
        for (number, open) in &mut self.panes {
            if seen.contains(number) {
                open.hidden_since = None;
                visible.insert(open.launch);
            } else {
                open.hidden_since.get_or_insert(now);
            }
        }
        let launches: BTreeSet<_> = self.panes.values().map(|open| open.launch).collect();
        for &launch in visible.difference(&self.visible) {
            self.broker.tell(Call::SetVisible {
                launch,
                visible: true,
            });
        }
        for &launch in self.visible.difference(&visible) {
            if launches.contains(&launch) {
                self.broker.tell(Call::SetVisible {
                    launch,
                    visible: false,
                });
            }
        }
        self.visible = visible;
        let focus = self.focused();
        self.follow_focus(focus);
        let focus = focus.and_then(|pane| Some(self.panes.get(&pane)?.launch));
        if focus != self.focus {
            self.focus = focus;
            self.broker.tell(Call::SetFocus { launch: focus });
        }
    }

    /// Everything that can be done now. Returns whether the desktop has to take more later.
    fn work(&mut self, ctx: &mut ServiceContext<'_>) -> Result<bool, DeskError> {
        let lost = |err: io::Error| DeskError::Lost(err.to_string());
        while let Some(answer) = self.broker.answer() {
            self.on_answer(answer);
        }
        // Without the layout, it is not known where a pane belongs.
        while self.waiting.is_some()
            && let Some(event) = self.events.try_recv_event()
        {
            let event = BrokerEvent::decode(VERSION, event.event_id, &event.payload, event.handles);
            if let Ok(event) = event {
                self.on_broker(event, ctx);
            }
        }
        self.heard_since = std::mem::replace(&mut self.looked_at, Instant::now());
        self.desk.read()?;
        while let Some(event) = self.desk.next_event() {
            self.on_desk(event);
        }
        self.on_arrived();
        self.hear_reader();
        let now = Instant::now();
        self.repeat(now);
        // Without the layout, it is not known whether there will be a window.
        if self.waiting.is_some() {
            self.place_prompt();
        }
        // Before anything is drawn, because whoever loses the focus loses its popups as well.
        self.follow_focus(self.focused());
        self.measure_pages();
        self.update(now).map_err(lost)?;
        self.tell_who_is_seen(now);
        self.follow_pointer();
        self.follow_text();
        self.tell_reader();
        self.rest(now).map_err(lost)?;
        self.save(now);
        let closed: Vec<_> = self.panes.values().filter(|open| open.is_closed).collect();
        for open in closed {
            ctx.close_channel(open.channel);
        }
        for open in self.panes.values_mut() {
            open.say(ctx);
        }
        self.desk.flush()
    }

    /// Reduce the pictures of panes that were hidden for long.
    fn rest(&mut self, now: Instant) -> io::Result<()> {
        let rests = self.rest_after;
        let is_long = |open: &Open| open.rests_at(rests).is_some_and(|at| at <= now);
        let long = self.panes.iter().filter(|(_, open)| is_long(open));
        let long: Vec<_> = long.map(|(&pane, _)| pane).collect();
        long.into_iter().try_for_each(|pane| self.reduce(pane))
    }

    /// When something has to be done, even if nothing happens.
    fn next_time(&self) -> Option<Instant> {
        let rests = self.panes.values();
        let rests = rests.filter_map(|open| open.rests_at(self.rest_after));
        let screens = self.screens.values().filter_map(Screen::next_time);
        let asked = self.asked.as_ref();
        // Before we have looked after this time, no click counts.
        let asked = asked.and_then(|it| it.question.next_time(self.looked_at));
        let rests = rests.chain(screens).chain(self.save_at).chain(asked);
        rests.chain(self.typing.next_time()).min()
    }
}

impl Open {
    fn new(channel: ChannelId, launch: u64, slot: Slot) -> Self {
        Self {
            channel,
            launch,
            slot,
            pane: Pane::default(),
            shape: None,
            configure: Newest::default(),
            frame: Newest::default(),
            shown: Newest::default(),
            last_frame: 0,
            wants_frame: false,
            has_frame: false,
            on_the_way: Vec::new(),
            seen: Seen::default(),
            given: Seen::default(),
            to_show: None,
            waits_for: HashSet::new(),
            released: Vec::new(),
            changed: HashMap::new(),
            scrolls: HashMap::new(),
            moved: HashMap::new(),
            layers: Vec::new(),
            popups: Vec::new(),
            window: None,
            hidden_since: None,
            still: None,
            redraw: false,
            is_closed: false,
            input: VecDeque::new(),
            last_input: None,
            buttons: 0,
            cursor: Cursor::Arrow,
            text: None,
            composes: false,
            elements: None,
            status: Default::default(),
        }
    }

    fn has_lines(&self, buffer: u64) -> bool {
        let mut lines = self.scrolls.values().filter_map(|it| it.lines);
        lines.any(|it| it.buffer == buffer)
    }

    /// Nobody reads this buffer anymore.
    pub fn release(&mut self, buffer: u32) {
        if self.waits_for.remove(&buffer) {
            self.released.push(buffer);
        }
    }

    /// Of what the app has drawn until now, the desktop gets nothing anymore. So it will not give these
    /// buffers back either, and an app waits for them before it draws again.
    pub fn release_all(&mut self) {
        self.released.extend(self.waits_for.drain());
        self.changed.clear();
    }

    fn rests_at(&self, after: Duration) -> Option<Instant> {
        let is_empty = self.still.is_some() || self.pane.layers().is_empty();
        let since = self.hidden_since.filter(|_| !is_empty)?;
        Some(since + after)
    }

    /// Send the app whatever is new for it.
    fn say(&mut self, ctx: &mut ServiceContext<'_>) {
        let id = self.channel;
        if let Some(shape) = self.configure.take() {
            let event = Event::Configure {
                width: shape.size.0 as f32,
                height: shape.size.1 as f32,
                scale: shape.scale as f32,
                dark: true,
            };
            send(ctx, id, event);
        }
        if std::mem::take(&mut self.redraw) {
            send(ctx, id, Event::Redraw);
        }
        // Before the frame, so that the app draws what is needed in this one already.
        for (&layer, scroll) in &mut self.scrolls {
            if let Some((frame, wanted)) = scroll.wanted.take() {
                let event = Event::Scrolled {
                    frame,
                    layer,
                    offset: wanted.offset,
                    wanted_from: wanted.from,
                    wanted_to: wanted.to,
                };
                send(ctx, id, event);
            }
        }
        if let Some((number, shown_at_ns)) = self.frame.take() {
            let event = Event::Frame {
                number,
                shown_at_ns,
            };
            send(ctx, id, event);
        }
        for buffer in self.released.drain(..) {
            send(ctx, id, Event::Released { buffer });
        }
        if let Some((number, at_ns)) = self.shown.take() {
            send(ctx, id, Event::Shown { number, at_ns });
        }
        // An app that does not listen at all must not be buried in what does not matter later.
        let is_behind = ctx.is_behind(id);
        while let Some(input) = self.input.pop_front() {
            match input {
                Input::Awaits(number) => {
                    self.input.push_front(Input::Awaits(number));
                    break;
                }
                Input::Event(event) if is_behind && is_optional(&event) => {}
                Input::Event(event) => send(ctx, id, event),
            }
        }
    }
}

/// The app misses nothing without it, because there will be another one.
fn is_optional(event: &Event) -> bool {
    match event {
        Event::Pointer { kind, .. } => *kind == PointerKind::Move,
        Event::Key { repeated, .. } => *repeated,
        _ => false,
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
        let number = self.channels.get(&channel).copied();
        let Some((number, open)) = number.and_then(|it| Some((it, self.panes.get_mut(&it)?)))
        else {
            ctx.close_channel(channel);
            return;
        };
        open.configure.reacted();
        open.frame.reacted();
        open.shown.reacted();
        for scroll in open.scrolls.values_mut() {
            scroll.wanted.reacted();
        }
        let mut app = App {
            number,
            open,
            desk: &mut self.desk,
            fonts: &self.fonts,
            typing: &mut self.typing,
        };
        let done = wire::dispatch_call(
            &mut app,
            VERSION,
            call.method,
            &call.payload,
            call.handles,
            &mut |_, _| Err(Error::Internal),
        );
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
    }

    fn on_closed(&mut self, channel: ChannelId, _: &mut ServiceContext<'_>) {
        let Some(number) = self.channels.remove(&channel) else {
            return;
        };
        if let Some(mut open) = self.panes.remove(&number) {
            if self.layout.find(number).is_some() {
                // The user has not closed it, so it keeps its place, and the app comes back to it.
                let page = self.add_page(Some(open.slot.clone()));
                self.layout.exchange(number, page);
                if open.is_closed
                    && let Some(page) = self.pages.get_mut(&page)
                {
                    page.message = Some("It was stopped, because it did what no app may do".into());
                }
            }
            self.detach(number, &mut open);
            for buffer in open.pane.buffers() {
                self.desk.remove_buffer(BufferKey::Layer(number, buffer));
            }
            if let Some(still) = &open.still {
                self.desk.remove_buffer(still.key);
            }
            for lines in open.scrolls.values().filter_map(|it| it.lines) {
                self.desk.remove_buffer(BufferKey::Own(lines.buffer));
            }
        }
        self.write_pages();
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
        if self.events.is_closed() {
            // Without the broker, no app is left either.
            self.handle.stop();
        }
        match self.work(ctx) {
            Ok(to_write) => Wait {
                until: self.next_time(),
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
    number: PaneNo,
    open: &'a mut Open,
    desk: &'a mut Desk,
    fonts: &'a Fonts,
    typing: &'a mut Typing,
}

/// More kinds than any app needs, and the length of their names.
const MAX_KINDS: usize = 16;
const MAX_KIND: usize = 200;
/// Of an update of the elements for screen readers.
const MAX_TREE: usize = 16 * 1024 * 1024;

/// So many parts of a layer may change until the desktop gets it. With more, all of it has.
const MAX_AREAS: usize = 256;

fn add_areas(areas: &mut Vec<PixelRect>, more: Vec<PixelRect>, whole: PixelRect) {
    if areas.len() + more.len() > MAX_AREAS {
        *areas = vec![whole];
    } else {
        areas.extend(more);
    }
}

impl App<'_> {
    /// Copy a content out of a buffer. Returns false if the app may not do that now.
    fn take(&mut self, why: Reason, kinds: Vec<String>, buffer: u32, length: u32) -> bool {
        let is_kind = |kind: &String| {
            (1..=MAX_KIND).contains(&kind.len()) && kind.bytes().all(|it| it.is_ascii_graphic())
        };
        // An empty content is none, and must not replace what the user has copied before.
        let is_fine = self.open.was_used_just_now()
            && (1..=MAX_KINDS).contains(&kinds.len())
            && kinds.iter().all(is_kind)
            && (1..=MAX_REGION_BYTES).contains(&length.into());
        if !is_fine {
            return false;
        }
        let Some(memory) = self.desk.memory(BufferKey::Layer(self.number, buffer)) else {
            return false;
        };
        if memory.len() < length as usize {
            return false;
        }
        let kinds = crate::carry::names(&kinds);
        let done = self.typing.carrier.copy(why, kinds, memory, length.into());
        self.typing.ready.extend(done);
        true
    }
}

impl Server for App<'_> {
    fn request_frame(&mut self) -> Result<(), Error> {
        // A pane that nobody sees gets its frame when it is visible again.
        self.open.wants_frame = true;
        Ok(())
    }

    fn new_buffer(&mut self, width: u32, height: u32) -> Result<PaneNewBufferReply, Error> {
        let size = Size { width, height };
        let Some(id) = self.open.pane.add_buffer(size) else {
            return Ok(PaneNewBufferReply::TooLarge);
        };
        let area = self
            .desk
            .add_buffer(BufferKey::Layer(self.number, id), size);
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
        self.open.waits_for.remove(&id);
        self.desk.remove_buffer(BufferKey::Layer(self.number, id));
        Ok(())
    }

    fn commit(
        &mut self,
        frame: u64,
        changed: Vec<Layer>,
        removed: Vec<u32>,
    ) -> Result<PaneCommitReply, Error> {
        let open = &mut *self.open;
        let changes = match open.pane.commit(frame, changed, removed, Instant::now()) {
            Outcome::Shown(changes) => changes,
            Outcome::Refused(why) => return Ok(PaneCommitReply::Refused { why }),
            Outcome::Stop => {
                open.is_closed = true;
                return Err(Error::Closed);
            }
        };
        for layer in changes.changed {
            if let Some(scroll) = &layer.scroll {
                *open.moved.entry(layer.id).or_default() += scroll.moved;
            }
            let areas = open.changed.entry(layer.id).or_default();
            if let Content::Pixels {
                buffer,
                source,
                changed,
                ..
            } = layer.content
            {
                add_areas(areas, changed, source);
                open.waits_for.insert(buffer);
            }
        }
        // Nobody may ever look, so this must not grow with each commit.
        let layers = open.pane.layers();
        open.changed.retain(|id, _| layers.contains_key(id));
        open.moved.retain(|id, _| layers.contains_key(id));
        // It was drawn before the app heard that it has to begin again.
        if open.still.as_ref().is_some_and(|it| frame <= it.asked) {
            open.release_all();
        }
        open.to_show = Some(frame);
        open.last_frame = open.last_frame.max(frame);
        Ok(PaneCommitReply::Ok)
    }

    fn set_cursor(&mut self, cursor: Cursor) -> Result<(), Error> {
        self.open.cursor = cursor;
        Ok(())
    }

    fn set_text_area(&mut self, area: Option<Rect>, purpose: Purpose) -> Result<(), Error> {
        let is_number = |it: &Rect| {
            [it.x, it.y, it.width, it.height]
                .iter()
                .all(|it| it.is_finite())
        };
        if !area.as_ref().is_none_or(is_number) {
            return Err(Error::Invalid);
        }
        self.open.text = area.map(|area| (area, purpose));
        Ok(())
    }

    fn copy(
        &mut self,
        kinds: Vec<String>,
        buffer: u32,
        length: u32,
    ) -> Result<PaneCopyReply, Error> {
        Ok(
            match self.take(Reason::Copy(self.number), kinds, buffer, length) {
                true => PaneCopyReply::Ok,
                false => PaneCopyReply::NotAllowed,
            },
        )
    }

    fn drag(
        &mut self,
        kinds: Vec<String>,
        buffer: u32,
        length: u32,
    ) -> Result<PaneDragReply, Error> {
        let is_held = self.open.buttons != 0;
        let why = Reason::Carry(self.number);
        Ok(match is_held && self.take(why, kinds, buffer, length) {
            true => PaneDragReply::Ok,
            false => PaneDragReply::NotAllowed,
        })
    }

    fn popup(
        &mut self,
        parent: Option<u32>,
        anchor: Rect,
        width: f32,
        height: f32,
        pastes: bool,
    ) -> Result<PanePopupReply, Error> {
        let numbers = [anchor.x, anchor.y, anchor.width, anchor.height];
        let is_length = |it: f64| it.is_finite() && it >= 0.0;
        let lengths = [anchor.width, anchor.height, width.into(), height.into()];
        if !numbers.iter().all(|it| it.is_finite()) || !lengths.into_iter().all(is_length) {
            return Err(Error::Invalid);
        }
        let open = &mut *self.open;
        let is_allowed = open.was_used_just_now() && self.typing.has_focus(self.number);
        let around = match parent {
            None => open.shape.map(|shape| shape.size),
            Some(id) => {
                let parent = open.popup(id).filter(|popup| !popup.is_closed);
                parent.map(|popup| popup.size)
            }
        };
        let (Some(around), Some(shape), true) = (around, open.shape, is_allowed) else {
            return Ok(PanePopupReply::NotAllowed);
        };
        let Some(id) = open.pane.add_popup() else {
            return Ok(PanePopupReply::NotAllowed);
        };
        open.close_other_popups(self.desk, parent);
        // No app gets something that is larger than its own place.
        let side = |wanted: f32, all: i32| (wanted.ceil() as i32).clamp(1, all.max(1));
        let size = (side(width, shape.size.0), side(height, shape.size.1));
        let anchor = cut_anchor(&anchor, around);
        open.popups
            .push(Popup::new(id, parent, anchor, size, pastes));
        Ok(PanePopupReply::Opened {
            id,
            width: size.0 as f32,
            height: size.1 as f32,
        })
    }

    fn close_popup(&mut self, id: u32) -> Result<(), Error> {
        match self.open.forget_popup(self.desk, id) {
            true => Ok(()),
            false => Err(Error::NotFound),
        }
    }

    fn fonts(&mut self) -> Result<Vec<FontInfo>, Error> {
        Ok(self.fonts.list())
    }

    fn font(&mut self, id: u32) -> Result<PaneFontReply, Error> {
        let file = self.fonts.file(id);
        Ok(file.map_or(PaneFontReply::NotFound, |file| PaneFontReply::Font { file }))
    }

    fn access_tree(&mut self, buffer: u32, length: u32) -> Result<PaneAccessTreeReply, Error> {
        let refused = |why: &str| Ok(PaneAccessTreeReply::Refused { why: why.into() });
        let Some(elements) = &mut self.open.elements else {
            return refused("there is no screen reader");
        };
        if !elements.has_time(Instant::now()) {
            return refused("it changes too often");
        }
        let memory = self.desk.memory(BufferKey::Layer(self.number, buffer));
        let length = length as usize;
        let Some(memory) = memory.filter(|it| (1..=it.len().min(MAX_TREE)).contains(&length))
        else {
            return refused("it is not in this buffer");
        };
        // A copy, which the app cannot change anymore.
        let bytes = memory.as_slice()[..length].to_vec();
        let done = elements::read(&bytes).and_then(|update| elements.apply(update));
        match done {
            Ok(()) => Ok(PaneAccessTreeReply::Ok),
            Err(why) => refused(why),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_has_changed_does_not_grow_without_end() {
        let area = |x| PixelRect {
            x,
            y: 0,
            width: 1,
            height: 1,
        };
        let whole = PixelRect {
            width: 5_000,
            ..area(0)
        };
        let mut areas = Vec::new();
        for at in 0..MAX_AREAS as u32 {
            add_areas(&mut areas, vec![area(at)], whole.clone());
        }
        assert_eq!(areas.len(), MAX_AREAS);
        add_areas(&mut areas, vec![area(4_000)], whole.clone());
        assert_eq!(areas, std::slice::from_ref(&whole));
        // A single commit can have more than that.
        for _ in 0..1_000 {
            add_areas(&mut areas, (0..2_000).map(area).collect(), whole.clone());
            assert_eq!(areas, std::slice::from_ref(&whole));
        }
    }
}
