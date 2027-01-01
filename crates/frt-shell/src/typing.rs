//! Keys, text, the clipboard, and what is dragged between programs.
//!
//! Only the pane with the focus hears of the keyboard. What was copied somewhere is not mentioned to
//! any app until the user pastes.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use frt_ipc::ServiceHandle;

use crate::carry::{self, Arrived, Carrier, Content};
use crate::chrome::{self, Spot};
use crate::desk::{BufferKey, CarryEvent, CarryNo, Kept, TextPlace, WindowId};
use crate::keys::{Key, NONE};
use crate::layout::{PaneNo, Place, Side, WindowNo};
use crate::place::Area;
use crate::proto::pane::Event;
use crate::proto::{ComposeStep, Modifiers, PointerKind, Purpose};
use crate::service::{Open, Service};
use crate::shell_proto::shell::Call;

/// For so long after an input, an app may copy something.
pub(crate) const JUST_NOW: Duration = Duration::from_secs(5);
/// Files that are dropped at once, and the length of all addresses together. They have to fit into one
/// message to the broker.
const MAX_FILES: usize = 200;
const MAX_ADDRESSES: usize = 48 * 1024;

/// What an app gets next, in this order.
pub(crate) enum Input {
    Event(Event),
    /// Something that was pasted is on its way. Whatever the user has typed since then comes after it.
    Awaits(u64),
}

/// Why a content was copied or read.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Why {
    Paste(PaneNo, u64),
    Drop(CarryNo, PaneNo, u64, (f64, f64)),
    Files(CarryNo, PaneNo),
    /// The user has copied it in an app.
    Copy(PaneNo),
    /// The user drags it out of an app.
    Carry(PaneNo),
    /// The user has pasted it into one of our own pages.
    Write(PaneNo),
}

impl Why {
    /// Which one was dropped, if it was.
    fn dropped(self) -> Option<CarryNo> {
        match self {
            Self::Drop(number, ..) | Self::Files(number, _) => Some(number),
            _ => None,
        }
    }
}

struct Repeat {
    code: u32,
    pane: PaneNo,
    key: Key,
    next: Instant,
    every: Duration,
}

pub(crate) struct Typing {
    modifiers: Modifiers,
    /// The pane that knows it has the focus.
    focus: Option<PaneNo>,
    /// Keys that are down, and the pane that has heard of it.
    held: HashMap<u32, PaneNo>,
    /// All keys that are down.
    down: HashSet<u32>,
    repeat: Option<Repeat>,
    /// The pane in which the input method writes.
    writes_in: Option<PaneNo>,
    /// What apps have copied, as long as somebody can paste it.
    contents: HashMap<u64, Content>,
    next: u64,
    pub carrier: Carrier<Why>,
    /// Copies that were made at once.
    pub ready: Vec<Arrived<Why>>,
    /// Where something would be dropped, and as which kind.
    over: Option<(CarryNo, PaneNo, (f64, f64), String)>,
}

impl Typing {
    pub fn new(wake: ServiceHandle) -> Self {
        Self {
            modifiers: NONE,
            focus: None,
            held: HashMap::new(),
            down: HashSet::new(),
            repeat: None,
            writes_in: None,
            contents: HashMap::new(),
            next: 0,
            carrier: Carrier::new(wake),
            ready: Vec::new(),
            over: None,
        }
    }

    /// The modifiers, as far as this pane may know them.
    pub fn modifiers(&self, pane: PaneNo) -> Modifiers {
        if self.focus == Some(pane) {
            self.modifiers.clone()
        } else {
            NONE
        }
    }

    /// For our own pages.
    pub fn all_modifiers(&self) -> Modifiers {
        self.modifiers.clone()
    }

    /// This pane has the keyboard, and knows it.
    pub fn has_focus(&self, pane: PaneNo) -> bool {
        self.focus == Some(pane)
    }

    /// Whether any key is down.
    pub fn has_keys(&self) -> bool {
        !self.down.is_empty()
    }

    pub fn next_time(&self) -> Option<Instant> {
        self.repeat.as_ref().map(|it| it.next)
    }

    fn number(&mut self) -> u64 {
        self.next += 1;
        self.next
    }
}

/// What we do ourselves with a key.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Shortcut {
    NewTab,
    CloseTab,
    /// So many tabs further.
    Tab(i32),
    TabAt(usize),
    NewWindow,
    ClosePane,
    Fullscreen,
    Split(Side),
    Focus(Side),
    /// Starts like one of ours, so no app gets it.
    Nothing,
}

/// These begin with `Ctrl+Alt`, which apps never get, except the three that everybody knows from their
/// browser.
fn shortcut(key: &Key, modifiers: &Modifiers) -> Option<Shortcut> {
    if !modifiers.control || modifiers.logo {
        return None;
    }
    let letter = key.letter;
    if modifiers.alt {
        return Some(match (key.name.as_str(), letter) {
            ("ArrowLeft", _) | (_, Some('h')) => Shortcut::Focus(Side::Left),
            ("ArrowDown", _) | (_, Some('j')) => Shortcut::Focus(Side::Bottom),
            ("ArrowUp", _) | (_, Some('k')) => Shortcut::Focus(Side::Top),
            ("ArrowRight", _) | (_, Some('l')) => Shortcut::Focus(Side::Right),
            (_, Some('n')) => Shortcut::NewWindow,
            (_, Some('w')) => Shortcut::ClosePane,
            (_, Some('f')) => Shortcut::Fullscreen,
            (_, Some('r')) => Shortcut::Split(Side::Right),
            (_, Some('b')) => Shortcut::Split(Side::Bottom),
            (_, Some(digit @ '1'..='9')) => Shortcut::TabAt(digit as usize - '1' as usize),
            _ => Shortcut::Nothing,
        });
    }
    match (key.name.as_str(), letter, modifiers.shift) {
        ("Tab", _, false) => Some(Shortcut::Tab(1)),
        ("Tab", _, true) => Some(Shortcut::Tab(-1)),
        (_, Some('t'), false) => Some(Shortcut::NewTab),
        (_, Some('w'), false) => Some(Shortcut::CloseTab),
        _ => None,
    }
}

/// Whether this key pastes, in every program of the desktop.
fn pastes(key: &Key, modifiers: &Modifiers) -> bool {
    if modifiers.alt || modifiers.logo {
        return false;
    }
    let is_v = modifiers.control && key.letter == Some('v');
    is_v || (modifiers.shift && !modifiers.control && key.name == "Insert")
}

impl Open {
    pub(crate) fn hears(&mut self, event: Event) {
        // Of the movements, only the last one counts.
        let is_move = |it: &Event| {
            matches!(
                it,
                Event::Pointer {
                    kind: PointerKind::Move,
                    ..
                }
            )
        };
        if is_move(&event) && matches!(self.input.back(), Some(Input::Event(last)) if is_move(last))
        {
            self.input.pop_back();
        }
        self.input.push_back(Input::Event(event));
    }

    /// The user has done something here, and not only moved the pointer.
    pub(crate) fn acted(&mut self) {
        self.last_input = Some(Instant::now());
    }

    pub(crate) fn was_used_just_now(&self) -> bool {
        self.last_input.is_some_and(|at| at.elapsed() <= JUST_NOW)
    }
}

impl Service {
    /// The pane that has the keyboard. It can be one of our own pages.
    pub(crate) fn focused(&self) -> Option<PaneNo> {
        let window = self.layout.current()?;
        let is_asked = self.asks_in() == Some(window);
        let screen = self.screens.get(&window)?;
        let has_keys = screen.state.is_active && !is_asked;
        self.layout.focus().filter(|_| has_keys)
    }

    /// Tell the panes who has the focus. Always before the input that belongs to it.
    pub(crate) fn follow_focus(&mut self, focus: Option<PaneNo>) {
        let focus = focus.filter(|pane| self.panes.contains_key(pane));
        if focus == self.typing.focus {
            return;
        }
        let old = std::mem::replace(&mut self.typing.focus, focus);
        self.let_keys_go();
        self.desk.forget_accent();
        if let Some(open) = old.and_then(|pane| self.panes.get_mut(&pane)) {
            open.close_all_popups(&mut self.desk);
            if std::mem::take(&mut open.composes) {
                let step = ComposeStep::Preedit {
                    text: String::new(),
                    cursor: None,
                };
                open.hears(Event::Compose { step });
            }
            open.hears(Event::Focus { focused: false });
        }
        if let Some(open) = focus.and_then(|pane| self.panes.get_mut(&pane)) {
            open.hears(Event::Focus { focused: true });
        }
    }

    /// Nobody will tell when a key goes up.
    pub(crate) fn let_keys_go(&mut self) {
        self.typing.held.clear();
        self.typing.repeat = None;
    }

    /// The keyboard is somewhere else, so nobody knows which keys are down.
    pub(crate) fn no_keys(&mut self) {
        self.let_keys_go();
        self.typing.down.clear();
        self.after_keys();
    }

    fn after_keys(&mut self) {
        if !self.typing.has_keys()
            && let Some(asked) = &mut self.asked
        {
            asked.question.keys_up();
        }
    }

    pub(crate) fn on_modifiers(&mut self, modifiers: Modifiers) {
        self.typing.modifiers = modifiers;
    }

    pub(crate) fn on_key(&mut self, code: u32, key: Key, is_down: bool, repeats: bool) {
        if self
            .typing
            .repeat
            .as_ref()
            .is_some_and(|it| it.code == code)
            || is_down
        {
            self.typing.repeat = None;
        }
        if is_down {
            self.typing.down.insert(code);
        } else {
            self.typing.down.remove(&code);
            self.after_keys();
        }
        if !is_down {
            // Whoever does not know that it was down does not hear that it goes up either.
            if let Some(pane) = self.typing.held.remove(&code) {
                self.tell_key(pane, key, false, false);
            }
            return;
        }
        if let Some(shortcut) = shortcut(&key, &self.typing.modifiers) {
            return self.on_shortcut(shortcut);
        }
        if self.asks_in().is_some() && self.asks_in() == self.layout.current() {
            let shift = self.typing.modifiers.shift;
            return self.key_in_prompt(&key, shift);
        }
        let focus = self.layout.focus();
        self.follow_focus(focus);
        let page = focus.filter(|pane| self.pages.contains_key(pane));
        let Some(pane) = self.typing.focus.or(page) else {
            return;
        };
        let pastes = pastes(&key, &self.typing.modifiers);
        if page.is_some() {
            if pastes {
                return self.paste_in_page(pane);
            }
            self.key_in_page(pane, &key);
        } else {
            self.typing.held.insert(code, pane);
            if let Some(open) = self.panes.get_mut(&pane) {
                open.acted();
            }
            self.tell_key(pane, key.clone(), true, false);
        }
        if pastes {
            self.paste(pane, Kept::Clipboard);
        } else if repeats && let Some((delay, every)) = self.desk.repeats() {
            self.typing.repeat = Some(Repeat {
                code,
                pane,
                key,
                next: Instant::now() + delay,
                every,
            });
        }
    }

    fn tell_key(&mut self, pane: PaneNo, key: Key, down: bool, repeated: bool) {
        let modifiers = self.typing.modifiers(pane);
        if let Some(open) = self.panes.get_mut(&pane) {
            open.hears(Event::Key {
                frame: open.seen.frame,
                key: key.name,
                text: key.text,
                modifiers,
                down,
                repeated,
            });
        }
    }

    /// A key that stays down comes again and again.
    pub(crate) fn repeat(&mut self, now: Instant) {
        let Some(repeat) = &mut self.typing.repeat else {
            return;
        };
        if repeat.next > now {
            return;
        }
        // After a pause of ours, it does not catch up.
        repeat.next = (repeat.next + repeat.every).max(now);
        let (pane, key) = (repeat.pane, repeat.key.clone());
        if let Some(open) = self.panes.get_mut(&pane) {
            open.acted();
            self.tell_key(pane, key, true, true);
        } else if self.focused() != Some(pane) {
            self.typing.repeat = None;
        } else if key.name != "Enter" {
            self.key_in_page(pane, &key);
        }
    }

    fn on_shortcut(&mut self, shortcut: Shortcut) {
        let Some(window) = self.layout.current() else {
            return;
        };
        let Some(it) = self.layout.window(window) else {
            return;
        };
        let (tab, pane) = (it.active_tab().number, it.active_tab().focus);
        let (next, numbers) = (it.active + 1, it.tabs.iter().map(|tab| tab.number));
        let numbers: Vec<_> = numbers.collect();
        match shortcut {
            Shortcut::NewTab => _ = self.open_page(Place::Tab(window, next)),
            Shortcut::CloseTab => self.close_tab(tab),
            Shortcut::Tab(step) => self.layout.next_tab(step),
            Shortcut::TabAt(at) => {
                if let Some(tab) = numbers.get(at) {
                    self.layout.show_tab(*tab);
                }
            }
            Shortcut::NewWindow => _ = self.open_page(Place::NewWindow),
            Shortcut::ClosePane => self.close_pane(pane),
            Shortcut::Fullscreen => self.toggle_fullscreen(pane),
            Shortcut::Split(side) => _ = self.open_page(Place::Beside(pane, side)),
            Shortcut::Focus(side) => _ = self.layout.focus_side(side),
            Shortcut::Nothing => {}
        }
    }

    // --- Input methods

    /// Tell the desktop where the user writes, if it is another place than before.
    pub(crate) fn follow_text(&mut self) {
        let pane = self.typing.focus;
        let place = pane.and_then(|pane| {
            let open = self.panes.get(&pane)?;
            let (area, purpose) = open.text.as_ref()?;
            let screen = self.screens.get(&self.layout.find(pane)?.0)?;
            let mut panes = screen.places.panes.iter();
            let content = panes.find(|it| it.pane == pane)?.content;
            // The windows of the input method must not go where the app has nothing.
            let within = |at: f64, length: i32| (at.round() as i32).clamp(0, length.max(1) - 1);
            let (x, y) = (
                within(area.x, content.width),
                within(area.y, content.height),
            );
            let length = |all: f64, rest: i32| (all.round() as i32).clamp(1, rest.max(1));
            Some(TextPlace {
                window: screen.id,
                area: Area {
                    x: content.x + x,
                    y: content.y + y,
                    width: length(area.width, content.width - x),
                    height: length(area.height, content.height - y),
                },
                purpose: purpose.clone(),
            })
        });
        let (pane, place) = match place {
            Some(_) => (pane, place),
            None => self.field_place().unzip(),
        };
        let writes_in = pane.filter(|_| place.is_some());
        let is_same = writes_in == self.typing.writes_in;
        self.typing.writes_in = writes_in;
        self.desk.set_text_place(place, is_same);
    }

    /// Where the user writes on one of our own pages.
    fn field_place(&self) -> Option<(PaneNo, TextPlace)> {
        let pane = self.focused()?;
        let page = self.pages.get(&pane)?;
        let is_field = |line: &chrome::Line| matches!(line.look, chrome::Look::Field { .. });
        let line = page.lines.iter().position(is_field)?;
        let screen = self.screens.get(&self.layout.find(pane)?.0)?;
        let mut panes = screen.places.panes.iter();
        let content = panes.find(|it| it.pane == pane)?.content;
        let line = chrome::line_place((content.width, content.height), page.first, line);
        let field = chrome::field_place(&line);
        let is_visible = line.y >= 0 && line.y + line.height <= content.height;
        let place = TextPlace {
            window: screen.id,
            area: Area {
                x: content.x + field.x0 as i32,
                y: content.y + field.y0 as i32,
                width: (field.width() as i32).max(1),
                height: (field.height() as i32).max(1),
            },
            purpose: Purpose::Text,
        };
        is_visible.then_some((pane, place))
    }

    fn compose_page(&mut self, pane: PaneNo, steps: Vec<ComposeStep>) {
        for step in steps {
            match step {
                ComposeStep::Preedit { text, .. } => self.compose_in_page(pane, &text),
                ComposeStep::Commit { text } => self.write_in_page(pane, &text),
            }
        }
    }

    pub(crate) fn on_compose(&mut self, steps: Vec<ComposeStep>) {
        if let Some(pane) = self.typing.writes_in
            && self.pages.contains_key(&pane)
        {
            if self.focused() == Some(pane) {
                self.compose_page(pane, steps);
            }
            return;
        }
        let pane = self
            .typing
            .writes_in
            .filter(|it| self.typing.focus == Some(*it));
        let Some(open) = pane.and_then(|pane| self.panes.get_mut(&pane)) else {
            return;
        };
        open.acted();
        for step in steps {
            if let ComposeStep::Preedit { text, .. } = &step {
                open.composes = !text.is_empty();
            }
            open.hears(Event::Compose { step });
        }
    }

    // --- Copying and pasting

    /// The user has pasted into this pane. Only now it gets to know what there is.
    pub(crate) fn paste(&mut self, pane: PaneNo, from: Kept) {
        let number = self.typing.number();
        if from == Kept::Clipboard
            && let Some(own) = self.desk.own_content()
        {
            if let Some(event) = self.typing.contents.get(&own).and_then(pasted)
                && let Some(open) = self.panes.get_mut(&pane)
            {
                open.hears(event);
            }
            return;
        }
        let kinds = self.desk.kept(from);
        let Some(kind) = carry::best(kinds).map(|at| kinds[at].clone()) else {
            return;
        };
        let (Some(open), Ok((read, write))) = (self.panes.get_mut(&pane), carry::pipe()) else {
            return;
        };
        self.desk.receive(from, &kind, &write);
        open.input.push_back(Input::Awaits(number));
        let why = Why::Paste(pane, number);
        let name = carry::name(&kind).to_owned();
        if !self.typing.carrier.receive(why, name, read) {
            self.arrived(Arrived { why, content: None });
        }
    }

    /// Only text goes into our own pages.
    fn paste_in_page(&mut self, pane: PaneNo) {
        if let Some(own) = self.desk.own_content() {
            let own = self.typing.contents.get(&own);
            if let Some(text) = own.and_then(text_of) {
                self.write_in_page(pane, &text);
            }
            return;
        }
        let kinds = self.desk.kept(Kept::Clipboard);
        let best = carry::best(kinds).map(|at| kinds[at].clone());
        let (Some(kind), Ok((read, write))) =
            (best.filter(|kind| carry::is_text(kind)), carry::pipe())
        else {
            return;
        };
        self.desk.receive(Kept::Clipboard, &kind, &write);
        let name = carry::name(&kind).to_owned();
        self.typing.carrier.receive(Why::Write(pane), name, read);
    }

    /// From now on, other programs can paste this.
    pub(crate) fn copy_content(&mut self, content: Content) {
        let number = self.typing.number();
        self.desk.copy(number, &content.kinds);
        self.typing.contents.insert(number, content);
    }

    /// Something was read or copied, or could not be.
    pub(crate) fn on_arrived(&mut self) {
        for ready in std::mem::take(&mut self.typing.ready) {
            self.arrived(ready);
        }
        while let Some(done) = self.typing.carrier.take() {
            self.arrived(done);
        }
    }

    fn arrived(&mut self, Arrived { why, content }: Arrived<Why>) {
        if let Some(number) = why.dropped() {
            self.desk.end_drop(number);
        }
        match why {
            Why::Paste(pane, number) => {
                self.fill_in(pane, number, content.as_ref().and_then(pasted));
            }
            Why::Drop(_, pane, number, at) => {
                let event = content.as_ref().and_then(|it| dropped(it, at));
                self.fill_in(pane, number, event);
            }
            Why::Files(_, pane) => {
                let list = content.and_then(|it| carry::bytes(&it, 1024 * 1024).ok());
                let mut files = carry::files(&list.unwrap_or_default(), MAX_FILES);
                let mut length = 0;
                files.retain(|file| {
                    length += file.len();
                    length <= MAX_ADDRESSES
                });
                if let Some(open) = self.panes.get(&pane)
                    && !files.is_empty()
                {
                    let launch = open.launch;
                    self.tell_broker(Call::Dropped { launch, files });
                }
            }
            Why::Copy(_) => {
                if let Some(content) = content {
                    self.copy_content(content);
                }
            }
            Why::Write(pane) => {
                if let Some(text) = content.as_ref().and_then(text_of) {
                    self.write_in_page(pane, &text);
                }
            }
            Why::Carry(pane) => {
                if let Some(content) = content {
                    self.carry(pane, content);
                }
            }
        }
    }

    /// Replace the place that was kept for something by what has arrived.
    fn fill_in(&mut self, pane: PaneNo, number: u64, event: Option<Event>) {
        let Some(open) = self.panes.get_mut(&pane) else {
            return;
        };
        let is_it = |it: &Input| matches!(it, Input::Awaits(waits) if *waits == number);
        if let Some(at) = open.input.iter().position(is_it) {
            match event {
                Some(event) => open.input[at] = Input::Event(event),
                None => _ = open.input.remove(at),
            }
        }
    }

    pub(crate) fn wanted(&mut self, content: u64, to: std::os::fd::OwnedFd) {
        if let Some(content) = self.typing.contents.get(&content) {
            self.typing.carrier.send(content, to);
        }
    }

    pub(crate) fn unused(&mut self, content: u64) {
        self.typing.contents.remove(&content);
    }

    // --- Dragging

    /// Hang something of an app at the pointer. The picture is ours, so it says whose it is.
    fn carry(&mut self, pane: PaneNo, content: Content) {
        let window = self.window_that_holds(pane);
        let (Some((window, id, scale)), Some(open)) = (window, self.panes.get(&pane)) else {
            // The button is up again.
            return;
        };
        let strip = chrome::carried(&open.slot.name);
        let size = (strip.place.width, strip.place.height);
        let Ok(picture) = self.paint(&strip, scale, &mut HashMap::new(), &HashSet::new()) else {
            return;
        };
        let number = self.typing.number();
        let key = BufferKey::Own(picture);
        self.desk.carry(id, number, &content.kinds, key, size);
        self.typing.contents.insert(number, content);
        // From here on, the desktop has the pointer.
        self.let_buttons_go(window);
    }

    /// The window in which a button is down over this pane, and its scale.
    fn window_that_holds(&self, pane: PaneNo) -> Option<(WindowNo, WindowId, f64)> {
        let mut screens = self.screens.iter();
        let found = screens.find(|(_, screen)| screen.holds == Some(pane));
        found.map(|(&number, screen)| (number, screen.id, screen.scale))
    }

    pub(crate) fn on_carry(&mut self, event: CarryEvent) {
        match event {
            CarryEvent::Over(carry, id, x, y) => {
                let screen = self.screens.iter().find(|(_, screen)| screen.id == id);
                let window = screen.map(|(&window, _)| window);
                let spot = window.map(|window| (window, self.spot(window, (x, y))));
                self.typing.over = match spot {
                    Some((window, Spot::Pane(pane))) if self.panes.contains_key(&pane) => {
                        let kinds = self.desk.offered(carry);
                        let files = kinds.iter().find(|kind| *kind == carry::FILES);
                        let best = || carry::best(kinds).map(|at| &kinds[at]);
                        let place = self.place_in(window, pane, (x, y));
                        place
                            .zip(files.or_else(best))
                            .map(|(place, kind)| (carry, pane, place, kind.clone()))
                    }
                    _ => None,
                };
                let over = self.typing.over.as_ref();
                self.desk
                    .accept(carry, over.map(|(.., kind)| kind.as_str()));
            }
            CarryEvent::Out => self.typing.over = None,
            CarryEvent::Dropped(carry) => self.on_dropped(carry),
        }
    }

    /// What is dragged now does not go to the pane that it is over, wherever the pointer stays.
    pub(crate) fn stop_carrying(&mut self) {
        if let Some((carry, ..)) = self.typing.over.take() {
            self.desk.accept(carry, None);
        }
    }

    fn on_dropped(&mut self, carry: CarryNo) {
        let Some((_, pane, at, kind)) = self.typing.over.take() else {
            return self.desk.end_drop(carry);
        };
        self.layout.focus_pane(pane);
        if let Some(own) = self.desk.carried() {
            let content = self.typing.contents.get(&own);
            let event = content.and_then(|it| dropped(it, at));
            if let (Some(event), Some(open)) = (event, self.panes.get_mut(&pane)) {
                open.acted();
                open.hears(event);
            }
            return self.desk.end_drop(carry);
        }
        let number = self.typing.number();
        let (Some(open), Ok((read, write))) = (self.panes.get_mut(&pane), carry::pipe()) else {
            return self.desk.end_drop(carry);
        };
        open.acted();
        self.desk.receive_dropped(carry, &kind, &write);
        let why = if kind == carry::FILES {
            Why::Files(carry, pane)
        } else {
            open.input.push_back(Input::Awaits(number));
            Why::Drop(carry, pane, number, at)
        };
        let name = carry::name(&kind).to_owned();
        if !self.typing.carrier.receive(why, name, read) {
            self.arrived(Arrived { why, content: None });
        }
    }
}

/// Links and names are short.
fn text_of(content: &Content) -> Option<String> {
    let is_text = content.kinds.iter().any(|kind| carry::is_text(kind));
    let bytes = carry::bytes(content, 64 * 1024).ok()?;
    is_text.then(|| String::from_utf8_lossy(&bytes).into_owned())
}

fn pasted(content: &Content) -> Option<Event> {
    let kind = carry::best(&content.kinds).map(|at| carry::name(&content.kinds[at]));
    Some(Event::Paste {
        kind: kind?.to_owned(),
        length: content.length(),
        content: content.memory().ok()?,
    })
}

fn dropped(content: &Content, (x, y): (f64, f64)) -> Option<Event> {
    let Some(Event::Paste {
        kind,
        length,
        content,
    }) = pasted(content)
    else {
        return None;
    };
    Some(Event::Drop {
        x: x as f32,
        y: y as f32,
        kind,
        length,
        content,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(name: &str) -> Key {
        let mut letters = name.chars();
        let letter = letters.next().filter(|_| letters.next().is_none());
        Key {
            name: name.into(),
            text: None,
            letter,
        }
    }

    fn with(control: bool, alt: bool, shift: bool) -> Modifiers {
        Modifiers {
            shift,
            control,
            alt,
            logo: false,
        }
    }

    #[test]
    fn only_a_few_keys_never_reach_an_app() {
        let control = with(true, false, false);
        assert_eq!(shortcut(&key("t"), &control), Some(Shortcut::NewTab));
        assert_eq!(shortcut(&key("w"), &control), Some(Shortcut::CloseTab));
        assert_eq!(shortcut(&key("Tab"), &control), Some(Shortcut::Tab(1)));
        let back = with(true, false, true);
        assert_eq!(shortcut(&key("Tab"), &back), Some(Shortcut::Tab(-1)));
        for free in ["c", "v", "s", "Enter", "ArrowLeft"] {
            assert_eq!(shortcut(&key(free), &control), None, "{free}");
        }
        for free in ["t", "w", "Tab"] {
            assert_eq!(shortcut(&key(free), &NONE), None, "{free}");
        }
        // Whatever begins like this is ours, also if it does nothing.
        let ours = with(true, true, false);
        assert_eq!(shortcut(&key("x"), &ours), Some(Shortcut::Nothing));
        assert_eq!(shortcut(&key("3"), &ours), Some(Shortcut::TabAt(2)));
    }

    #[test]
    fn two_keys_paste() {
        assert!(pastes(&key("v"), &with(true, false, false)));
        assert!(pastes(&key("v"), &with(true, false, true)));
        assert!(pastes(&key("Insert"), &with(false, false, true)));
        assert!(!pastes(&key("v"), &NONE));
        assert!(!pastes(&key("Insert"), &NONE));
    }
}
