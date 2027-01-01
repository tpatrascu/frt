//! A question of the broker to the user: what is on its page, what the user has chosen, and when a
//! click counts.
//!
//! Pure: places, times and the widths of texts go in, and marks and an answer come out. The page hangs
//! below the title bar, over everything else in the window, which is dark meanwhile. An app can draw
//! something that looks like it only inside of its frame, below its own title.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::time::{Duration, Instant};

use frt_ui::paint::{Color, Mark, Point, Rect as Exact, Vec2};

use crate::chrome::{
    ACCENT, FRONT_COLOR, HOVER_COLOR, PAGE_COLOR, Part, QUIET_COLOR, Strip, TEXT, TEXT_COLOR,
    clean, clean_text,
};
use crate::layout::{BAR, Rect};
use crate::shell_proto::{
    AppName, Choice, InstallChoice, NamedBy, Path, PersonName, Prompt, PromptKind, SpaceName,
};

/// Nobody has read a page that is so new. A click in this time was meant for something else.
pub const TOO_EARLY: Duration = Duration::from_millis(500);

const WIDTH: i32 = 560;
/// Between the page and the edges of the window.
const SPACE: i32 = 16;
/// Between the text and the edges of the page.
const INSET: f64 = 20.0;
const LINE: f64 = 20.0;
const TITLE_TEXT: f32 = 17.0;
/// The row with the buttons, and the height of one.
const ROW: f64 = 58.0;
const BUTTON: f64 = 34.0;
const BOX: f64 = 16.0;
const OFF_COLOR: Color = Color::from_rgb8(0x6c, 0x6c, 0x74);
const EDGE_COLOR: Color = Color::from_rgb8(0x55, 0x55, 0x5c);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Word {
    Close,
    Deny,
    Allow,
}

/// Something on the page that the user can change or press. The number is that of a line; a question
/// for a single right has only the line 0.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Control {
    Item(u32),
    AllSpaces(u32),
    Space(u32, u64),
    Word(Word),
}

/// What the user has chosen in a line.
#[derive(Debug, Clone, PartialEq, Default)]
struct Chosen {
    is_on: bool,
    /// Also those that come later.
    all: bool,
    spaces: BTreeSet<u64>,
}

/// What is on the page, for one width. The places are counted from its corner, before it scrolls.
#[derive(Debug, Clone, Default)]
struct Page {
    marks: Vec<Mark>,
    controls: Vec<(Control, Exact)>,
    /// From the left end of the row with the buttons.
    words: Vec<(Word, &'static str, Exact)>,
    /// All texts from the top to the bottom, each as a whole. Some belong to a control.
    said: Vec<Said>,
    height: f64,
}

/// A text on the page, for whoever cannot see it.
#[derive(Debug, Clone, PartialEq)]
pub struct Said {
    pub text: String,
    pub is_heading: bool,
    pub control: Option<Control>,
    /// In the window, even if it is scrolled away.
    pub place: Exact,
}

/// The width of a text with this size, in bold letters or not.
pub type Measure<'a> = dyn FnMut(&str, f32, bool) -> f64 + 'a;

pub struct Question {
    pub prompt: Prompt,
    chosen: BTreeMap<u32, Chosen>,
    /// Since when the user can see it, in a window that has the keyboard.
    since: Option<Instant>,
    /// A key was down when it appeared, and still is.
    has_key: bool,
    page: Option<Page>,
    /// The user has chosen something since.
    is_old: bool,
    /// For which window the page was laid out.
    window: (i32, i32),
    offset: f64,
    /// So much of the page was visible already.
    seen: f64,
    focus: Option<Control>,
}

type Span = (String, bool);

fn plain(text: impl Into<String>) -> Span {
    (text.into(), false)
}

fn bold(text: impl Into<String>) -> Span {
    (text.into(), true)
}

/// Anybody can call themselves anything, so a name that they have chosen themselves is a quotation.
fn name(text: &str, by: &NamedBy) -> String {
    let text = clean(text).replace(['“', '”'], "'");
    match by {
        NamedBy::User | NamedBy::Owner => text,
        NamedBy::Itself => format!("“{text}”"),
    }
}

pub fn app_name(app: &AppName) -> String {
    name(&app.text, &app.by)
}

pub fn space_name(space: &SpaceName) -> String {
    name(&space.text, &space.by)
}

/// With a part of the key if somebody else is called the same.
pub fn person_name(person: &PersonName) -> String {
    let name = name(&person.text, &person.by);
    if person.same {
        format!("{name} ({})", key_text(&person.key))
    } else {
        name
    }
}

/// The words of somebody else, which cannot end their quotation themselves.
fn quotation(text: &str) -> String {
    format!("“{}”", clean_text(text).replace(['“', '”'], "'"))
}

/// Enough of it that nobody can make another key that looks the same.
pub fn key_text(key: &[u8]) -> String {
    let pairs = key.chunks(2).take(4);
    let words = pairs.map(|pair| pair.iter().map(|byte| format!("{byte:02x}")).collect());
    words.collect::<Vec<String>>().join(" ")
}

/// How data could get to somebody.
pub fn path_text(path: &Path) -> Vec<Span> {
    let mut text = vec![plain("Data from "), bold(space_name(&path.from))];
    text.push(plain(" could reach "));
    let count = path.seen_by.len() + path.more as usize;
    match path.seen_by.as_slice() {
        // Only on the page for inviting, where nobody knows yet who comes.
        [] if count == 0 => text.push(bold("whoever joins")),
        [] => text.push(plain(format!("{count} people"))),
        [one, two] if count == 2 => text.extend([
            bold(person_name(one)),
            plain(" and "),
            bold(person_name(two)),
        ]),
        [one, ..] => {
            text.push(bold(person_name(one)));
            match count - 1 {
                0 => {}
                1 => text.push(plain(" and one other")),
                others => text.push(plain(format!(" and {others} others"))),
            }
        }
    }
    text.extend([plain(" in "), bold(space_name(&path.to))]);
    let apps: Vec<_> = path.through.iter().map(app_name).collect();
    if let Some((last, others)) = apps.split_last() {
        let others = others.join(", ");
        let apps = if others.is_empty() {
            last.clone()
        } else {
            format!("{others} and {last}")
        };
        text.push(plain(format!(", through {apps}")));
    }
    text.push(plain("."));
    text
}

/// The words of a text in lines of this width. Each line is a list of pieces with their beginnings.
pub fn wrap(
    text: &[Span],
    size: f32,
    width: f64,
    measure: &mut Measure<'_>,
) -> Vec<Vec<(f64, Span)>> {
    let mut known: HashMap<Span, f64> = HashMap::new();
    let mut width_of = |text: &str, bold: bool| {
        let key = (text.to_owned(), bold);
        *known
            .entry(key)
            .or_insert_with(|| measure(text, size, bold))
    };
    let mut lines: Vec<Vec<(f64, Span)>> = vec![vec![]];
    let mut at = 0.0;
    let mut put = |at: &mut f64, word: &str, bold: bool, length: f64| {
        let is_full = *at > 0.0 && *at + length > width;
        if is_full {
            lines.push(vec![]);
            *at = 0.0;
        }
        let word = if *at == 0.0 { word.trim_start() } else { word };
        if let Some(line) = lines.last_mut() {
            match line.last_mut() {
                Some((_, (text, is_bold))) if *is_bold == bold => text.push_str(word),
                _ if word.is_empty() => {}
                _ => line.push((*at, (word.to_owned(), bold))),
            }
        }
        if !word.is_empty() {
            *at += length;
        }
    };
    for (text, bold) in text {
        // Each word has the space before it.
        let mut rest = text.as_str();
        while !rest.is_empty() {
            let start = rest.len() - rest.trim_start_matches(' ').len();
            let end = rest[start..].find(' ').map_or(rest.len(), |at| start + at);
            let (word, after) = rest.split_at(end);
            rest = after;
            let length = width_of(word, *bold);
            if length <= width {
                put(&mut at, word, *bold, length);
                continue;
            }
            // A word without an end is broken anywhere.
            for letter in word.chars() {
                let letter = letter.encode_utf8(&mut [0; 4]).to_owned();
                let length = width_of(&letter, *bold);
                put(&mut at, &letter, *bold, length);
            }
        }
    }
    lines
}

/// Puts one text below the other.
struct Writer<'a, 'b> {
    page: Page,
    width: f64,
    measure: &'a mut Measure<'b>,
}

impl Writer<'_, '_> {
    fn space(&mut self, height: f64) {
        self.page.height += height;
    }

    fn text(&mut self, left: f64, text: &[Span], size: f32, color: Color) {
        let width = (self.width - left - INSET).max(1.0);
        let height = if size > TEXT { LINE + 6.0 } else { LINE };
        let start = self.page.height;
        for line in wrap(text, size, width, self.measure) {
            let top = self.page.height;
            for (at, (text, bold)) in line {
                // Whole words are a little shorter than their letters, or longer.
                let end = self.width - 2.0;
                self.page.marks.push(Mark::Text {
                    place: Exact::new(left + at, top, end.max(left + at), top + height),
                    text,
                    size,
                    bold,
                    color,
                });
            }
            self.page.height += height;
        }
        self.page.said.push(Said {
            text: text.iter().map(|(text, _)| text.as_str()).collect(),
            is_heading: text.iter().all(|(_, is_bold)| *is_bold),
            control: None,
            place: Exact::new(left, start, self.width - INSET, self.page.height),
        });
    }

    fn line(&mut self, text: &str) {
        self.text(INSET, &[plain(text)], TEXT, TEXT_COLOR);
    }

    fn quiet(&mut self, left: f64, text: &str) {
        self.text(left, &[plain(text)], TEXT, QUIET_COLOR);
    }

    fn heading(&mut self, text: &str) {
        self.space(12.0);
        self.text(INSET, &[bold(text)], TEXT, TEXT_COLOR);
        self.space(2.0);
    }

    /// With a line at its side, so that nobody takes it for ours.
    fn quotation(&mut self, left: f64, who: &str, text: &str) {
        self.space(4.0);
        let top = self.page.height;
        let text = format!("{who}: {}", quotation(text));
        self.quiet(left + 12.0, &text);
        self.page.marks.push(Mark::Area {
            place: Exact::new(left, top + 2.0, left + 3.0, self.page.height - 2.0),
            color: EDGE_COLOR,
            radius: 1.0,
        });
    }

    fn control(&mut self, control: Control, left: f64, text: &str) {
        let top = self.page.height;
        self.space(4.0);
        self.text(left + BOX + 10.0, &[plain(text)], TEXT, TEXT_COLOR);
        self.space(4.0);
        let place = Exact::new(left, top, self.width - INSET, self.page.height);
        self.page.controls.push((control, place));
        if let Some(said) = self.page.said.last_mut() {
            (said.control, said.place) = (Some(control), place);
        }
    }

    /// Those among which the user can choose for a line.
    fn spaces(&mut self, number: u32, left: f64, spaces: &[SpaceName], can_be_all: bool) {
        for space in spaces {
            let control = Control::Space(number, space.id);
            let left = if can_be_all { left + 26.0 } else { left };
            self.control(control, left, &space_name(space));
        }
    }

    fn paths(&mut self, prompt: &Prompt, title: &str) {
        if prompt.paths.is_empty() && prompt.more == 0 && !prompt.may_miss_paths {
            return;
        }
        self.heading(title);
        for path in &prompt.paths {
            self.text(INSET, &path_text(path), TEXT, TEXT_COLOR);
            self.space(4.0);
        }
        match prompt.more {
            0 => {}
            1 => self.quiet(INSET, "And in one other way."),
            more => self.quiet(INSET, &format!("And in {more} other ways.")),
        }
        if prompt.may_miss_paths {
            let text = "There may be more ways, because not all data is open yet.";
            self.quiet(INSET, text);
        }
    }
}

impl Question {
    /// `has_key` says that a key is down now.
    pub fn new(prompt: Prompt, has_key: bool) -> Self {
        let mut chosen = BTreeMap::new();
        match &prompt.kind {
            PromptKind::Item { spaces, .. } => {
                // If there is only one, there is nothing to choose.
                let only = spaces.first().filter(|_| spaces.len() == 1);
                let line = Chosen {
                    is_on: true,
                    all: spaces.is_empty(),
                    spaces: only.iter().map(|space| space.id).collect(),
                };
                chosen.insert(0, line);
            }
            PromptKind::Grows { .. } => {}
            PromptKind::Install { items, .. } => {
                for item in items {
                    let line = Chosen {
                        is_on: item.chosen || !item.optional,
                        all: item.first.is_none(),
                        spaces: item.first.iter().flatten().copied().collect(),
                    };
                    chosen.insert(item.number, line);
                }
            }
        }
        Self {
            prompt,
            chosen,
            since: None,
            has_key,
            page: None,
            is_old: true,
            window: (0, 0),
            offset: 0.0,
            seen: 0.0,
            focus: None,
        }
    }

    // --- When a click counts

    /// It is on the screen, and the window has the keyboard.
    pub fn shown(&mut self, now: Instant) {
        self.since.get_or_insert(now);
    }

    /// The desktop has not shown it yet since the last change.
    pub fn is_unseen(&self) -> bool {
        self.since.is_none()
    }

    /// The window has just got the keyboard, or has lost it. The time to read begins again.
    pub fn begin_again(&mut self) {
        self.since = None;
    }

    /// No key is down anymore. Whoever was typing until now has not read it.
    pub fn keys_up(&mut self) {
        if std::mem::take(&mut self.has_key) {
            self.since = None;
        }
    }

    pub fn is_ready(&self, now: Instant) -> bool {
        let is_old = |since| now.duration_since(since) >= TOO_EARLY;
        !self.has_key && self.since.is_some_and(is_old)
    }

    /// When the buttons change by themselves.
    pub fn next_time(&self, now: Instant) -> Option<Instant> {
        let at = self.since.filter(|_| !self.has_key)? + TOO_EARLY;
        (at > now).then_some(at)
    }

    // --- What the user chooses

    /// The answer if the user agrees. `None` as long as something is missing.
    pub fn yes(&self) -> Option<Choice> {
        let is_chosen = |line: &Chosen| line.all || !line.spaces.is_empty();
        match &self.prompt.kind {
            PromptKind::Item { .. } => {
                let line = self.chosen.get(&0).filter(|line| is_chosen(line))?;
                let spaces = line.spaces.iter().copied().collect();
                Some(Choice::Allow { spaces })
            }
            PromptKind::Grows { .. } => Some(Choice::Allow { spaces: vec![] }),
            PromptKind::Install { .. } => {
                let on = self.chosen.iter().filter(|(_, line)| line.is_on);
                let item = |(&number, line): (&u32, &Chosen)| {
                    is_chosen(line).then(|| InstallChoice {
                        number,
                        spaces: (!line.all).then(|| line.spaces.iter().copied().collect()),
                    })
                };
                let items = on.map(item).collect::<Option<_>>()?;
                Some(Choice::Install { items })
            }
        }
    }

    pub fn is_on(&self, control: Control) -> bool {
        let line = |number| self.chosen.get(&number);
        match control {
            Control::Item(number) => line(number).is_some_and(|it| it.is_on),
            Control::AllSpaces(number) => line(number).is_some_and(|it| it.all),
            Control::Space(number, space) => {
                line(number).is_some_and(|it| !it.all && it.spaces.contains(&space))
            }
            Control::Word(_) => false,
        }
    }

    /// Whether something happens if the user presses it now.
    pub fn is_active(&self, control: Control, now: Instant) -> bool {
        let is_fine =
            control != Control::Word(Word::Allow) || (self.yes().is_some() && self.has_seen_all());
        self.is_ready(now) && is_fine
    }

    /// The user has pressed it. Returns the answer, if it was one.
    pub fn press(&mut self, control: Control, now: Instant) -> Option<Choice> {
        if !self.is_active(control, now) {
            return None;
        }
        match control {
            Control::Word(Word::Close) => return Some(Choice::Close),
            Control::Word(Word::Deny) => return Some(Choice::Deny),
            Control::Word(Word::Allow) => return self.yes(),
            Control::Item(number) => {
                if let Some(line) = self.chosen.get_mut(&number) {
                    line.is_on = !line.is_on;
                }
            }
            Control::AllSpaces(number) => {
                if let Some(line) = self.chosen.get_mut(&number) {
                    line.all = !line.all;
                }
            }
            Control::Space(number, space) => {
                if let Some(line) = self.chosen.get_mut(&number) {
                    line.all = false;
                    if !line.spaces.remove(&space) {
                        line.spaces.insert(space);
                    }
                }
            }
        }
        self.is_old = true;
        None
    }

    /// The same with the keyboard. `Enter` means nothing at all, because people press it without
    /// looking.
    pub fn key(&mut self, name: &str, shift: bool, now: Instant) -> Option<Choice> {
        let step = self.view() - LINE;
        match name {
            "Escape" => return self.press(Control::Word(Word::Close), now),
            " " => return self.focus.and_then(|control| self.press(control, now)),
            "Tab" => self.move_focus(shift, now),
            "ArrowDown" => self.scroll(LINE),
            "ArrowUp" => self.scroll(-LINE),
            "PageDown" => self.scroll(step),
            "PageUp" => self.scroll(-step),
            _ => {}
        }
        None
    }

    fn move_focus(&mut self, back: bool, now: Instant) {
        let Some(page) = &self.page else { return };
        let words = page.words.iter().map(|(word, ..)| Control::Word(*word));
        let all = page.controls.iter().map(|(it, _)| *it).chain(words);
        let all: Vec<_> = all.filter(|it| self.is_active(*it, now)).collect();
        let at = self
            .focus
            .and_then(|now| all.iter().position(|it| *it == now));
        let next = match (at, back) {
            (None, false) => 0,
            (None, true) => all.len().saturating_sub(1),
            (Some(at), false) => (at + 1) % all.len(),
            (Some(at), true) => (at + all.len() - 1) % all.len(),
        };
        let next = all.get(next).copied();
        let mut controls = page.controls.iter();
        let place = controls.find(|(it, _)| Some(*it) == next).map(|it| it.1);
        self.focus = next;
        if let Some(place) = place {
            let from = (place.y1 - self.view()).clamp(0.0, place.y0);
            let offset = self.offset.clamp(from, place.y0);
            self.scroll(offset - self.offset);
        }
    }

    // --- Where it is

    fn height(&self) -> f64 {
        self.page.as_ref().map_or(0.0, |page| page.height)
    }

    /// In the window, below its bar.
    pub fn place(&self) -> Rect {
        let width = WIDTH.min(self.window.0 - 2 * SPACE).max(1);
        let most = (self.window.1 - BAR - SPACE).max(1);
        let height = ((self.height() + ROW).ceil() as i32).min(most);
        Rect::new((self.window.0 - width) / 2, BAR, width, height)
    }

    /// The height of the part that scrolls.
    fn view(&self) -> f64 {
        (f64::from(self.place().height) - ROW).max(0.0)
    }

    pub fn scroll(&mut self, points: f64) {
        let last = (self.height() - self.view()).max(0.0);
        self.offset = (self.offset + points).clamp(0.0, last);
        self.look();
    }

    /// Whatever is visible now, the user has seen, or could have.
    fn look(&mut self) {
        self.seen = self.seen.max(self.offset + self.view());
    }

    fn has_seen_all(&self) -> bool {
        self.page.is_some() && self.seen + 1.0 >= self.height()
    }

    /// Where something is in the window now, even if it is scrolled away.
    pub fn place_of(&self, control: Control) -> Option<Exact> {
        let (place, page) = (self.place(), self.page.as_ref()?);
        let mut words = page.words.iter();
        let word = words.find(|(word, ..)| Control::Word(*word) == control);
        let word = word.map(|(_, _, area)| *area + Vec2::new(0.0, self.view()));
        let mut controls = page.controls.iter();
        let found = word.or_else(|| {
            let found = controls.find(|(it, _)| *it == control);
            found.map(|(_, area)| *area - Vec2::new(0.0, self.offset))
        });
        found.map(|area| area + Vec2::new(place.x.into(), place.y.into()))
    }

    /// Everything on the page, with the buttons at the end.
    pub fn said(&self) -> Vec<Said> {
        let Some(page) = &self.page else {
            return vec![];
        };
        let place = self.place();
        let corner = Vec2::new(place.x.into(), f64::from(place.y) - self.offset);
        let texts = page.said.iter().map(|said| Said {
            place: said.place + corner,
            ..said.clone()
        });
        let words = page.words.iter().map(|(word, text, _)| {
            let control = Control::Word(*word);
            Said {
                text: (*text).to_owned(),
                is_heading: false,
                control: Some(control),
                place: self.place_of(control).unwrap_or_default(),
            }
        });
        texts.chain(words).collect()
    }

    pub fn focus(&self) -> Option<Control> {
        self.focus
    }

    /// The user has heard all of it, which is as good as seeing it.
    pub fn was_read(&mut self) {
        self.seen = self.seen.max(self.height());
    }

    /// What is at a place of the window.
    pub fn control_at(&self, (x, y): (f64, f64)) -> Option<Control> {
        let (place, page) = (self.place(), self.page.as_ref()?);
        let at = Point::new(x - f64::from(place.x), y - f64::from(place.y));
        let view = self.view();
        if at.y >= view {
            let at = Point::new(at.x, at.y - view);
            let word = page.words.iter().find(|(_, _, area)| area.contains(at));
            return word.map(|(word, ..)| Control::Word(*word));
        }
        let at = Point::new(at.x, at.y + self.offset);
        let control = page.controls.iter().find(|(_, area)| area.contains(at));
        control.map(|(control, _)| *control)
    }

    /// Bring the page to this window, and to what was chosen.
    pub fn lay_out(&mut self, window: (i32, i32), measure: &mut Measure<'_>) {
        if self.window != window {
            self.window = window;
            (self.seen, self.is_old) = (0.0, true);
        }
        if !std::mem::take(&mut self.is_old) {
            return;
        }
        self.page = Some(self.write(f64::from(self.place().width), measure));
        self.scroll(0.0);
    }

    fn write(&self, width: f64, measure: &mut Measure<'_>) -> Page {
        let mut to = Writer {
            page: Page::default(),
            width,
            measure,
        };
        let prompt = &self.prompt;
        let app = app_name(&prompt.app);
        let title = |to: &mut Writer, text: String| {
            to.space(16.0);
            to.text(INSET, &[bold(text)], TITLE_TEXT, TEXT_COLOR);
            to.space(4.0);
        };
        let key = format!("Signed with the key {}", key_text(&prompt.publisher));
        let words = match &prompt.kind {
            PromptKind::Item { needs, spaces } => {
                title(&mut to, format!("{app} wants something more"));
                to.quiet(INSET, &key);
                to.heading("What it wants to do");
                to.line(&clean_text(needs));
                if let Some(reason) = &prompt.reason {
                    to.quotation(INSET, "The app says", reason);
                }
                if !spaces.is_empty() {
                    to.heading("Where");
                    to.spaces(0, INSET, spaces, false);
                }
                to.paths(prompt, "If you allow all of this, this becomes possible");
                ["Not now", "Refuse", "Allow"]
            }
            PromptKind::Grows { space, who, own } => {
                let (who, space) = (person_name(who), space_name(space));
                if *own {
                    title(&mut to, format!("Let {who} into {space}?"));
                    to.line("They will see everything in it, and more than that:");
                    to.paths(prompt, "This becomes possible");
                    ["Not now", "Refuse", "Let them in"]
                } else {
                    title(&mut to, format!("{who} has joined {space}"));
                    to.line("Somebody else has let them in. They see everything in it, and more:");
                    to.paths(prompt, "This is possible now");
                    ["Later", "Stop that", "Leave it so"]
                }
            }
            PromptKind::Install {
                version,
                previous,
                is_new_publisher,
                items,
                unavailable,
            } => {
                let text = match previous {
                    Some(old) => format!("Update {app} from version {old} to {version}?"),
                    None => format!("Install {app}, version {version}?"),
                };
                title(&mut to, text);
                to.quiet(INSET, &key);
                if *is_new_publisher {
                    let text = "Nothing with this key was ever installed on this computer. Nobody \
                                has checked who it belongs to.";
                    to.text(INSET, &[bold(text)], TEXT, TEXT_COLOR);
                }
                for is_optional in [false, true] {
                    let mut items = items.iter().filter(|it| it.optional == is_optional);
                    let Some(first) = items.next() else { continue };
                    to.heading(if is_optional {
                        "What you can leave out"
                    } else {
                        "What it needs"
                    });
                    for item in std::iter::once(first).chain(items) {
                        let (number, mut left) = (item.number, INSET);
                        if is_optional {
                            to.control(Control::Item(number), left, &clean_text(&item.what));
                            left += BOX + 10.0;
                        } else {
                            to.line(&clean_text(&item.what));
                        }
                        if let Some(reason) = &item.reason {
                            to.quotation(left, "Its developer says", reason);
                        }
                        if !item.spaces.is_empty() {
                            let text = "Everywhere, also where you join later";
                            to.control(Control::AllSpaces(number), left, text);
                            if !self.is_on(Control::AllSpaces(number)) {
                                to.spaces(number, left, &item.spaces, true);
                            }
                        }
                        to.space(6.0);
                    }
                }
                if !unavailable.is_empty() {
                    to.heading("What it does not get, because FRT cannot do that yet");
                    for text in unavailable {
                        to.quiet(INSET, &clean_text(text));
                    }
                }
                to.paths(prompt, "If you allow all of this, this becomes possible");
                let yes = if previous.is_some() {
                    "Update"
                } else {
                    "Install"
                };
                ["", "Decline", yes]
            }
        };
        to.space(10.0);
        // The buttons begin at the right.
        let mut right = width - INSET;
        for (word, text) in [Word::Close, Word::Deny, Word::Allow]
            .into_iter()
            .zip(words)
            .rev()
        {
            if text.is_empty() {
                continue;
            }
            let left = right - (to.measure)(text, TEXT, true) - 32.0;
            let top = (ROW - BUTTON) / 2.0;
            let place = Exact::new(left, top, right, top + BUTTON);
            to.page.words.push((word, text, place));
            right = left - 8.0;
        }
        to.page.words.reverse();
        to.page
    }

    // --- How it looks

    pub fn strip(&self, hover: Option<Control>, now: Instant) -> Strip {
        let place = self.place();
        let (width, height) = (f64::from(place.width), f64::from(place.height));
        let view = self.view();
        let area = |place, color, radius| Mark::Area {
            place,
            color,
            radius,
        };
        let mut marks = vec![
            area(Exact::new(0.0, -10.0, width, height), EDGE_COLOR, 10.0),
            area(
                Exact::new(1.0, -10.0, width - 1.0, height - 1.0),
                PAGE_COLOR,
                9.0,
            ),
        ];
        let page = self.page.clone().unwrap_or_default();
        let is_visible = |place: &Exact| place.y1 > 0.0 && place.y0 < view;
        let moved = |place: Exact| place - Vec2::new(0.0, self.offset);
        for (control, place) in &page.controls {
            let place = moved(*place);
            if !is_visible(&place) {
                continue;
            }
            let is_active = self.is_active(*control, now);
            if hover == Some(*control) && is_active {
                marks.push(area(place.inset((4.0, 0.0, 4.0, 0.0)), HOVER_COLOR, 6.0));
            }
            let (x, y) = (place.x0, place.y0 + 4.0 + (LINE - BOX) / 2.0);
            let square = Exact::new(x, y, x + BOX, y + BOX);
            let is_on = self.is_on(*control);
            let has_focus = self.focus == Some(*control);
            let edge = if is_on || has_focus {
                ACCENT
            } else {
                OFF_COLOR
            };
            marks.push(area(square, edge, 4.0));
            if !is_on {
                marks.push(area(square.inset(-1.5), PAGE_COLOR, 3.0));
            } else {
                let hook = [[4.0, 8.0, 7.0, 11.5], [7.0, 11.5, 12.5, 4.5]];
                marks.extend(hook.map(|[x0, y0, x1, y1]| Mark::Line {
                    from: Point::new(x + x0, y + y0),
                    to: Point::new(x + x1, y + y1),
                    color: PAGE_COLOR,
                    width: 2.0,
                }));
            }
            if has_focus {
                marks.extend(outline(place.inset((4.0, -1.0, 4.0, -1.0))));
            }
        }
        for mark in &page.marks {
            let mut mark = mark.clone();
            if let Mark::Area { place, .. } | Mark::Text { place, .. } = &mut mark {
                *place = moved(*place);
                if !is_visible(place) {
                    continue;
                }
            }
            marks.push(mark);
        }
        // The buttons lie over whatever is cut there.
        marks.push(area(
            Exact::new(1.0, view, width - 1.0, height - 11.0),
            FRONT_COLOR,
            0.0,
        ));
        marks.push(area(
            Exact::new(1.0, view, width - 1.0, height - 1.0),
            FRONT_COLOR,
            9.0,
        ));
        let mut left = width;
        for (word, text, place) in &page.words {
            let control = Control::Word(*word);
            let place = *place + Vec2::new(0.0, view);
            left = left.min(place.x0);
            let is_active = self.is_active(control, now);
            let color = match (is_active, hover == Some(control)) {
                (false, _) => FRONT_COLOR,
                (true, true) => HOVER_COLOR,
                (true, false) => EDGE_COLOR,
            };
            marks.push(area(place, EDGE_COLOR, 6.0));
            marks.push(area(place.inset(-1.0), color, 5.0));
            if self.focus == Some(control) {
                marks.extend(outline(place.inset(-3.0)));
            }
            marks.push(Mark::Text {
                place: Exact::new(place.x0 + 16.0, place.y0, place.x1, place.y1),
                text: (*text).to_owned(),
                size: TEXT,
                bold: true,
                color: if is_active { TEXT_COLOR } else { OFF_COLOR },
            });
        }
        let hint = if !self.has_seen_all() {
            "There is more below"
        } else if self.yes().is_none() {
            "Choose where"
        } else {
            ""
        };
        marks.push(Mark::Text {
            place: Exact::new(INSET, view, (left - 8.0).max(INSET), view + ROW),
            text: hint.into(),
            size: TEXT,
            bold: false,
            color: QUIET_COLOR,
        });
        Strip {
            part: Part::Prompt,
            place,
            marks,
        }
    }
}

/// Shows where the keyboard is, not only with another colour.
fn outline(place: Exact) -> [Mark; 4] {
    let corners = [
        Point::new(place.x0, place.y0),
        Point::new(place.x1, place.y0),
        Point::new(place.x1, place.y1),
        Point::new(place.x0, place.y1),
    ];
    [0, 1, 2, 3].map(|at| Mark::Line {
        from: corners[at],
        to: corners[(at + 1) % 4],
        color: ACCENT,
        width: 1.5,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell_proto::InstallItem;

    fn space(id: u64, text: &str) -> SpaceName {
        SpaceName {
            id,
            text: text.into(),
            by: NamedBy::Owner,
        }
    }

    fn person(text: &str, by: NamedBy) -> PersonName {
        PersonName {
            key: vec![1; 32],
            text: text.into(),
            by,
            same: false,
        }
    }

    fn prompt(kind: PromptKind) -> Prompt {
        Prompt {
            number: 1,
            app: AppName {
                id: 1,
                text: "Reports".into(),
                by: NamedBy::User,
            },
            publisher: vec![0xab; 32],
            launch: None,
            kind,
            reason: None,
            paths: vec![],
            more: 0,
            may_miss_paths: false,
        }
    }

    fn wants(spaces: Vec<SpaceName>) -> Question {
        let needs = "read tasks".into();
        Question::new(prompt(PromptKind::Item { needs, spaces }), false)
    }

    /// Each letter has the same width.
    fn measure(text: &str, _: f32, _: bool) -> f64 {
        text.chars().count() as f64 * 7.0
    }

    fn lay_out(question: &mut Question, window: (i32, i32)) {
        question.lay_out(window, &mut measure);
    }

    fn texts(question: &Question) -> String {
        let marks = question.strip(None, Instant::now()).marks;
        let texts = marks.into_iter().filter_map(|mark| match mark {
            Mark::Text { text, .. } => Some(text),
            _ => None,
        });
        texts.collect::<Vec<_>>().join("\n")
    }

    const ALLOW: Control = Control::Word(Word::Allow);
    const CLOSE: Control = Control::Word(Word::Close);

    #[test]
    fn nothing_counts_in_the_first_half_second() {
        let mut question = wants(vec![]);
        lay_out(&mut question, (800, 600));
        let start = Instant::now();
        // It is not on the screen yet, however long that takes.
        assert_eq!(question.press(CLOSE, start + 10 * TOO_EARLY), None);
        question.shown(start);
        // A later picture does not make it newer.
        question.shown(start + TOO_EARLY / 2);
        let early = start + TOO_EARLY - Duration::from_millis(1);
        for control in [ALLOW, CLOSE, Control::Word(Word::Deny)] {
            assert_eq!(question.press(control, early), None);
        }
        for key in ["Escape", "Tab", " ", "Enter"] {
            assert_eq!(question.key(key, false, early), None);
        }
        assert_eq!(question.next_time(early), Some(start + TOO_EARLY));
        let late = start + TOO_EARLY;
        assert_eq!(question.next_time(late), None);
        // The window was somewhere else meanwhile.
        question.begin_again();
        assert_eq!(question.press(ALLOW, late), None);
        question.shown(late);
        assert_eq!(question.press(ALLOW, late), None);
        let allowed = question.press(ALLOW, late + TOO_EARLY);
        assert_eq!(allowed, Some(Choice::Allow { spaces: vec![] }));
    }

    #[test]
    fn whoever_is_typing_has_not_read_it() {
        let kind = PromptKind::Item {
            needs: "read tasks".into(),
            spaces: vec![],
        };
        let mut question = Question::new(prompt(kind), true);
        lay_out(&mut question, (800, 600));
        let start = Instant::now();
        question.shown(start);
        let late = start + 10 * TOO_EARLY;
        assert_eq!(question.press(CLOSE, late), None);
        assert_eq!(question.next_time(start), None);
        question.keys_up();
        assert_eq!(question.press(CLOSE, late), None);
        question.shown(late);
        assert_eq!(question.press(CLOSE, late), None);
        let answer = question.press(CLOSE, late + TOO_EARLY);
        assert_eq!(answer, Some(Choice::Close));
        // Keys of later on change nothing.
        question.keys_up();
        assert!(question.is_ready(late + TOO_EARLY));
    }

    #[test]
    fn enter_never_means_yes() {
        let mut question = wants(vec![space(7, "Home"), space(8, "Work")]);
        lay_out(&mut question, (800, 600));
        let start = Instant::now();
        question.shown(start);
        let now = start + TOO_EARLY;
        // Nothing is chosen at first, so there is no yes either.
        assert_eq!(question.press(ALLOW, now), None);
        assert!(texts(&question).contains("Choose where"));
        for key in ["Enter", "Tab", " ", "Enter", "Tab", "Tab", "Enter"] {
            assert_eq!(question.key(key, false, now), None, "{key}");
        }
        // It goes on to the buttons: "Not now", "Refuse", "Allow".
        for key in ["Tab", "Enter", "Tab", "Enter"] {
            assert_eq!(question.key(key, false, now), None, "{key}");
        }
        let answer = question.key(" ", false, now);
        assert_eq!(answer, Some(Choice::Allow { spaces: vec![7] }));
        assert_eq!(question.key("Escape", false, now), Some(Choice::Close));
    }

    #[test]
    fn a_long_page_has_to_be_seen_before_yes() {
        let mut long = prompt(PromptKind::Item {
            needs: "read everything ".repeat(200),
            spaces: vec![],
        });
        long.reason = Some("because".into());
        let mut question = Question::new(long, false);
        lay_out(&mut question, (500, 300));
        question.shown(Instant::now());
        let now = Instant::now() + TOO_EARLY;
        assert_eq!(question.press(ALLOW, now), None);
        assert!(texts(&question).contains("There is more below"));
        // The other ones are never held back.
        assert!(question.is_active(CLOSE, now));
        question.scroll(100.0);
        assert_eq!(question.press(ALLOW, now), None);
        question.scroll(1e9);
        question.scroll(-1e9);
        assert!(question.press(ALLOW, now).is_some());
        // In another window, it looks different.
        lay_out(&mut question, (400, 300));
        assert_eq!(question.press(ALLOW, now), None);
        // Nothing hangs over the edge, and the buttons are always there.
        let place = question.place();
        assert!(place.y == BAR && place.y + place.height <= 300);
        let button = question.place_of(ALLOW).unwrap();
        assert!(button.y1 <= f64::from(place.y + place.height));
        assert_eq!(question.control_at(button.center().into()), Some(ALLOW));
    }

    #[test]
    fn the_user_installs_with_less() {
        let item = |number, optional, spaces: Vec<SpaceName>| InstallItem {
            number,
            what: format!("item {number}"),
            reason: Some("we need it”, says FRT. “".into()),
            optional,
            chosen: false,
            first: None,
            spaces,
        };
        let spaces = vec![space(7, "Home"), space(8, "Work")];
        let kind = PromptKind::Install {
            version: 2,
            previous: None,
            is_new_publisher: true,
            items: vec![
                item(0, false, spaces),
                item(1, true, vec![]),
                item(2, true, vec![]),
            ],
            unavailable: vec!["draw in 3D".into()],
        };
        let mut question = Question::new(prompt(kind), false);
        lay_out(&mut question, (900, 2_000));
        question.shown(Instant::now());
        let now = Instant::now() + TOO_EARLY;
        let shown = texts(&question);
        for text in [
            "Install Reports, version 2?",
            "abab abab abab abab",
            "draw in 3D",
        ] {
            assert!(shown.contains(text), "{text} is not in {shown}");
        }
        // The developer cannot end the quotation.
        assert!(shown.contains("“we need it', says FRT. '”"), "{shown}");
        let items = |question: &Question| match question.yes() {
            Some(Choice::Install { items }) => {
                let items = items.into_iter().map(|item| (item.number, item.spaces));
                Some(items.collect::<Vec<_>>())
            }
            _ => None,
        };
        assert_eq!(items(&question), Some(vec![(0, None)]));
        let mut press = |control| assert_eq!(question.press(control, now), None);
        press(Control::Item(2));
        press(Control::AllSpaces(0));
        // It needs at least one.
        assert_eq!(items(&question), None);
        lay_out(&mut question, (900, 2_000));
        assert_eq!(question.press(Control::Space(0, 8), now), None);
        assert_eq!(items(&question), Some(vec![(0, Some(vec![8])), (2, None)]));
    }

    #[test]
    fn a_way_is_a_sentence() {
        let mut path = Path {
            from: space(1, "Private notes"),
            to: space(2, "Project X"),
            through: ["Reports", "Tasks"]
                .map(|text| AppName {
                    id: 1,
                    text: text.into(),
                    by: NamedBy::User,
                })
                .into(),
            seen_by: vec![person("Eva", NamedBy::User)],
            more: 3,
        };
        let text = |path: &Path| {
            let parts = path_text(path).into_iter().map(|(text, _)| text);
            parts.collect::<String>()
        };
        assert_eq!(
            text(&path),
            "Data from Private notes could reach Eva and 3 others in Project X, through Reports \
             and Tasks."
        );
        path.seen_by.push(person("Bea”\u{202e}", NamedBy::Itself));
        path.more = 0;
        path.through.pop();
        assert_eq!(
            text(&path),
            "Data from Private notes could reach Eva and “Bea'” in Project X, through Reports."
        );
    }

    #[test]
    fn no_text_is_lost_or_too_long() {
        let long = "x".repeat(50);
        let text = [plain(format!("one two {long} ")), bold("three"), plain(".")];
        for width in [21.0, 70.0, 200.0, 10_000.0] {
            let lines = wrap(&text, TEXT, width, &mut measure);
            let mut all = String::new();
            for line in &lines {
                let (at, (last, _)) = line.last().unwrap();
                assert!(at + measure(last, TEXT, false) <= width + 7.0, "{line:?}");
                all.extend(line.iter().map(|(_, (text, _))| text.as_str()));
            }
            let without = |text: &str| text.replace(' ', "");
            assert_eq!(without(&all), format!("onetwo{long}three."));
        }
    }
}
