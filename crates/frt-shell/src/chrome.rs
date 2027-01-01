//! What the UI service draws itself: tabs, titles, the line at the bottom, and its own pages.
//!
//! Pure: a window gives a list of strips with marks in them, and a place gives what is there. Only
//! strips that have changed are painted again.

use frt_ui::paint::{Color, Mark, Point, Rect as Exact};

use std::sync::Arc;

use crate::desk::Edge;
use crate::layout::{Arranged, BUTTON, Direction, PaneNo, Rect, Tab, TabNo, Window};
use crate::qr::Qr;

const BAR_COLOR: Color = Color::from_rgb8(0x18, 0x18, 0x1a);
pub(crate) const FRONT_COLOR: Color = Color::from_rgb8(0x34, 0x34, 0x3a);
pub(crate) const HOVER_COLOR: Color = Color::from_rgb8(0x45, 0x45, 0x4c);
pub(crate) const PAGE_COLOR: Color = Color::from_rgb8(0x20, 0x20, 0x22);
pub(crate) const TEXT_COLOR: Color = Color::from_rgb8(0xf0, 0xf0, 0xf0);
pub(crate) const QUIET_COLOR: Color = Color::from_rgb8(0xa8, 0xa8, 0xb0);
const BAD_COLOR: Color = Color::from_rgb8(0xff, 0xa3, 0x48);
pub(crate) const ACCENT: Color = Color::from_rgb8(0x62, 0xa0, 0xea);
/// The frame of a pane. The lowest byte is red.
pub const FRAME_COLOR: u32 = 0xff3a_3434;
pub const FOCUS_COLOR: u32 = 0xffea_a062;
/// Between the panes, and wherever nothing else is.
pub const BACKGROUND: u32 = 0xff22_2020;

pub(crate) const TEXT: f32 = 13.0;
const LARGE_TEXT: f32 = 24.0;
/// The part of a tab or title with the cross.
const CROSS: i32 = 26;
pub(crate) const ROW: i32 = 34;
const PAGE_WIDTH: i32 = 480;
/// The part of a line that the name of a field needs.
const LABEL: f64 = 0.35;
/// Between the edge of a field and its text.
const FIELD_INSET: f64 = 8.0;
/// Between the text of a line and the edges of the page.
const PAGE_INSET: i32 = 14;
const PAGE_TOP: i32 = 24;

/// What can be at a place in a window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Spot {
    Tab(TabNo),
    CloseTab(TabNo),
    NewTab,
    Minimize,
    Maximize,
    Close,
    /// The rest of the bar, by which the window is moved.
    Bar,
    Title(PaneNo),
    /// What the title says about the spaces of the app.
    Status(PaneNo),
    FullPane(PaneNo),
    ClosePane(PaneNo),
    Border(Vec<bool>, Direction),
    /// Around the window.
    Edge(Edge),
    /// Over a pane that covers the screen.
    Banner,
    /// What the pane itself shows, or a line of our own page.
    Pane(PaneNo),
    Line(PaneNo, usize),
    /// The page with a question of the broker, or everything that is dark around it.
    Prompt(Option<crate::prompt::Control>),
    Nothing,
}

/// What is special about a line.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Look {
    #[default]
    Text,
    /// The user writes here. The note is what they have written, and the cursor is so many points after
    /// its beginning.
    Field { cursor: i32 },
    /// One of the lines that a picture goes over.
    Picture { qr: Arc<Qr>, line: u32 },
    /// So many percent are done.
    Bar(u8),
    /// The note is what matters, and people read it to each other.
    Large,
}

/// A line of a page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    pub text: String,
    /// At the right, for example "is running".
    pub note: String,
    /// A line that does nothing is a heading.
    pub is_button: bool,
    pub look: Look,
}

/// What a pane shows, as far as we draw it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Named<'a> {
    pub name: &'a str,
    /// Something about the spaces of an app, and whether the user has to know it.
    pub status: (&'a str, bool),
    /// Only for our own pages: what is on it, and the first line that is visible.
    pub page: Option<(&'a [Line], usize)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Part {
    Bar,
    Status,
    Title(PaneNo),
    Page(PaneNo),
    Banner,
    /// The page with a question of the broker.
    Prompt,
    /// The first line of a popup.
    Paste,
}

/// A picture of ours, and where it is in the window.
#[derive(Debug, Clone, PartialEq)]
pub struct Strip {
    pub part: Part,
    pub place: Rect,
    pub marks: Vec<Mark>,
}

/// Where the lines of a page are, in the coordinates of the pane.
fn lines(size: (i32, i32), count: usize, first: usize) -> impl Iterator<Item = (usize, Rect)> {
    let width = PAGE_WIDTH.min(size.0 - 16).max(0);
    let x = (size.0 - width) / 2;
    let visible = ((size.1 - PAGE_TOP) / ROW).max(0) as usize;
    (first..count)
        .take(visible)
        .enumerate()
        .map(move |(at, line)| (line, Rect::new(x, PAGE_TOP + ROW * at as i32, width, ROW)))
}

/// The place of a line in its pane, even if it is scrolled away.
pub(crate) fn line_place(size: (i32, i32), first: usize, line: usize) -> Rect {
    let width = PAGE_WIDTH.min(size.0 - 16).max(0);
    let y = PAGE_TOP + ROW * (line as i32 - first as i32);
    Rect::new((size.0 - width) / 2, y, width, ROW)
}

/// The space for the text of a line, in a pane with this width.
pub fn text_width(pane: i32) -> f64 {
    f64::from((PAGE_WIDTH.min(pane - 16) - 2 * PAGE_INSET).max(40))
}

/// The space for what the user writes, in a pane with this width.
pub(crate) fn field_width(pane: i32) -> f64 {
    text_width(pane) * (1.0 - LABEL) - 2.0 * FIELD_INSET
}

/// The place of a field in its line.
pub(crate) fn field_place(line: &Rect) -> Exact {
    let whole = exact(line);
    let inset = f64::from(PAGE_INSET);
    let (left, right) = (whole.x0 + inset, whole.x1 - inset);
    Exact::new(
        left + (right - left) * LABEL,
        whole.y0 + 4.0,
        right,
        whole.y1 - 4.0,
    )
}

/// The part of a title in which the status of the spaces is, if there is enough space.
pub(crate) fn status_area(title: &Rect) -> Option<Rect> {
    let end = cross(title, 1)?.x;
    let width = (end - title.x) / 2;
    (width >= 90).then(|| Rect::new(end - width, title.y, width, title.height))
}

/// How far a page can be scrolled.
pub fn last_first_line(height: i32, count: usize) -> usize {
    count.saturating_sub(((height - PAGE_TOP) / ROW).max(1) as usize)
}

/// The cross at the right end, if there is enough space for more than that.
pub(crate) fn cross(area: &Rect, from_right: i32) -> Option<Rect> {
    let x = area.x + area.width - CROSS * (from_right + 1);
    (area.width >= CROSS * (from_right + 3)).then(|| Rect::new(x, area.y, CROSS, area.height))
}

pub fn spot<'a>(
    places: &Arranged,
    named: impl Fn(PaneNo) -> Named<'a>,
    (x, y): (f64, f64),
) -> Spot {
    let is_at = |area: &Rect| area.contains(x, y);
    for (tab, area) in &places.tabs {
        if is_at(area) {
            let is_cross = cross(area, 0).is_some_and(|cross| is_at(&cross));
            return if is_cross {
                Spot::CloseTab(*tab)
            } else {
                Spot::Tab(*tab)
            };
        }
    }
    let buttons = [Spot::Minimize, Spot::Maximize, Spot::Close];
    for (area, spot) in places.buttons.iter().zip(buttons) {
        if is_at(area) {
            return spot;
        }
    }
    if is_at(&places.new_tab) {
        return Spot::NewTab;
    }
    for border in &places.borders {
        if is_at(&border.area) {
            return Spot::Border(border.way.clone(), border.direction);
        }
    }
    for it in &places.panes {
        if is_at(&it.title) {
            let is_button = |at| cross(&it.title, at).is_some_and(|area| is_at(&area));
            return if is_button(0) {
                Spot::ClosePane(it.pane)
            } else if is_button(1) {
                Spot::FullPane(it.pane)
            } else if !named(it.pane).status.0.is_empty()
                && status_area(&it.title).is_some_and(|area| is_at(&area))
            {
                Spot::Status(it.pane)
            } else {
                Spot::Title(it.pane)
            };
        }
        if is_at(&it.content) {
            let Some((page, first)) = named(it.pane).page else {
                return Spot::Pane(it.pane);
            };
            let (x, y) = (x - f64::from(it.content.x), y - f64::from(it.content.y));
            let size = (it.content.width, it.content.height);
            let mut lines = lines(size, page.len(), first);
            let line = lines.find(|(line, area)| page[*line].is_button && area.contains(x, y));
            return line.map_or(Spot::Pane(it.pane), |(line, _)| Spot::Line(it.pane, line));
        }
    }
    let has_bar = places
        .tabs
        .first()
        .is_some_and(|(_, first)| y < f64::from(first.y + first.height));
    if has_bar && y >= 0.0 {
        Spot::Bar
    } else {
        Spot::Nothing
    }
}

pub(crate) fn exact(area: &Rect) -> Exact {
    let [x, y, width, height] = [area.x, area.y, area.width, area.height].map(f64::from);
    Exact::new(x, y, x + width, y + height)
}

fn area(place: Exact, color: Color, radius: f64) -> Mark {
    Mark::Area {
        place,
        color,
        radius,
    }
}

fn text(place: Exact, text: &str, bold: bool, color: Color) -> Mark {
    Mark::Text {
        place,
        text: text.into(),
        size: TEXT,
        bold,
        color,
    }
}

/// Lines between points that are counted from the middle of an area.
fn icon(marks: &mut Vec<Mark>, place: &Rect, color: Color, lines: &[[f64; 4]]) {
    let middle = exact(place).center();
    marks.extend(lines.iter().map(|&[x0, y0, x1, y1]| Mark::Line {
        from: Point::new(middle.x + x0, middle.y + y0),
        to: Point::new(middle.x + x1, middle.y + y1),
        color,
        width: 1.25,
    }));
}

const CROSS_LINES: [[f64; 4]; 2] = [[-4.0, -4.0, 4.0, 4.0], [-4.0, 4.0, 4.0, -4.0]];
const PLUS_LINES: [[f64; 4]; 2] = [[-5.0, 0.0, 5.0, 0.0], [0.0, -5.0, 0.0, 5.0]];
const LOW_LINES: [[f64; 4]; 1] = [[-5.0, 4.0, 5.0, 4.0]];
const FRAME_LINES: [[f64; 4]; 4] = [
    [-5.0, -5.0, 5.0, -5.0],
    [5.0, -5.0, 5.0, 5.0],
    [5.0, 5.0, -5.0, 5.0],
    [-5.0, 5.0, -5.0, -5.0],
];

/// Everything that we draw in this window.
pub fn strips<'a>(
    window: &Window,
    places: &Arranged,
    named: impl Fn(PaneNo) -> Named<'a>,
    status: &str,
    is_active: bool,
    hover: &Spot,
) -> Vec<Strip> {
    let mut strips = Vec::new();
    if window.fullscreen.is_none() {
        strips.push(bar(window, places, &named, is_active, hover));
        let place = places.status;
        let inner = Exact::new(
            10.0,
            0.0,
            f64::from(place.width - 10),
            f64::from(place.height),
        );
        let all = Exact::new(0.0, 0.0, place.width.into(), place.height.into());
        strips.push(Strip {
            part: Part::Status,
            place,
            marks: vec![
                area(all, BAR_COLOR, 0.0),
                text(inner, status, false, QUIET_COLOR),
            ],
        });
    }
    let focus = window.active_tab().focus;
    for it in &places.panes {
        let name = named(it.pane);
        if window.fullscreen.is_none() {
            let has_focus = is_active && it.pane == focus;
            strips.push(title(it.pane, it.title, &name, has_focus, hover));
        }
        if let Some((lines, first)) = name.page {
            strips.push(page(it.pane, it.content, lines, first, hover));
        }
    }
    strips.retain(|strip| strip.place.width > 0 && strip.place.height > 0);
    strips
}

/// The app that is in front in a tab, and how many others it has.
pub(crate) fn tab_name<'a>(tab: &Tab, named: &impl Fn(PaneNo) -> Named<'a>) -> String {
    let name = named(tab.focus).name;
    match tab.root.panes().len() - 1 {
        0 => name.to_owned(),
        more => format!("{name} +{more}"),
    }
}

fn bar<'a>(
    window: &Window,
    places: &Arranged,
    named: &impl Fn(PaneNo) -> Named<'a>,
    is_active: bool,
    hover: &Spot,
) -> Strip {
    let height = places.new_tab.height;
    let place = Rect::new(0, 0, window.size.0, height);
    let mut marks = vec![area(exact(&place), BAR_COLOR, 0.0)];
    for (at, (number, tab_area)) in places.tabs.iter().enumerate() {
        let is_front = at == window.active;
        let whole = exact(tab_area).inset((-2.0, -5.0, -2.0, -3.0));
        if whole.width() <= 0.0 || whole.height() <= 0.0 {
            continue;
        }
        let is_hovered = matches!(hover, Spot::Tab(it) | Spot::CloseTab(it) if it == number);
        if is_front || is_hovered {
            let color = if is_front { FRONT_COLOR } else { HOVER_COLOR };
            marks.push(area(whole, color, 6.0));
        }
        let name = tab_name(&window.tabs[at], named);
        let cross = cross(tab_area, 0);
        let end = cross.map_or(whole.x1 - 4.0, |cross| f64::from(cross.x));
        let place = Exact::new(whole.x0 + 10.0, whole.y0, end, whole.y1);
        let color = if is_front && is_active {
            TEXT_COLOR
        } else {
            QUIET_COLOR
        };
        marks.push(text(place, &name, is_front, color));
        if let Some(cross) = cross {
            let is_hovered = *hover == Spot::CloseTab(*number);
            let color = if is_hovered { TEXT_COLOR } else { QUIET_COLOR };
            icon(&mut marks, &cross, color, &CROSS_LINES);
        }
    }
    let [low, large, close] = &places.buttons;
    for (area_of, spot, lines) in [
        (&places.new_tab, Spot::NewTab, &PLUS_LINES[..]),
        (low, Spot::Minimize, &LOW_LINES),
        (large, Spot::Maximize, &FRAME_LINES),
        (close, Spot::Close, &CROSS_LINES),
    ] {
        if area_of.width < BUTTON {
            continue;
        }
        if *hover == spot {
            let whole = exact(area_of).inset((-4.0, -5.0, -4.0, -3.0));
            marks.push(area(whole, HOVER_COLOR, 6.0));
        }
        icon(&mut marks, area_of, TEXT_COLOR, lines);
    }
    Strip {
        part: Part::Bar,
        place,
        marks,
    }
}

fn title(pane: PaneNo, place: Rect, named: &Named<'_>, has_focus: bool, hover: &Spot) -> Strip {
    let all = Rect::new(0, 0, place.width, place.height);
    let color = if has_focus { FRONT_COLOR } else { BAR_COLOR };
    let mut marks = vec![area(exact(&all), color, 0.0)];
    let mut start = 10.0;
    if has_focus {
        // Not only another colour: a mark, and bold letters.
        let middle = f64::from(place.height) / 2.0;
        let mark = Exact::new(8.0, middle - 4.0, 16.0, middle + 4.0);
        marks.push(area(mark, ACCENT, 4.0));
        start = 24.0;
    }
    let crosses = [cross(&all, 0), cross(&all, 1)];
    let (status, is_bad) = named.status;
    let status_area = status_area(&all).filter(|_| !status.is_empty());
    let end = status_area.or(crosses[1]).or(crosses[0]);
    let end = end.map_or(all.width, |area| area.x);
    let space = Exact::new(start, 0.0, f64::from(end).max(start), all.height.into());
    let color = if has_focus { TEXT_COLOR } else { QUIET_COLOR };
    marks.push(text(space, named.name, has_focus, color));
    if let Some(area_of) = status_area {
        let whole = exact(&area_of);
        if *hover == Spot::Status(pane) {
            marks.push(area(whole.inset((0.0, -3.0)), HOVER_COLOR, 6.0));
        }
        let mut start = whole.x0 + 8.0;
        if is_bad {
            // Not only another colour.
            let mark = Exact::new(start, whole.y0, start + 10.0, whole.y1);
            marks.push(text(mark, "!", true, BAD_COLOR));
            start += 12.0;
        }
        let color = if is_bad { TEXT_COLOR } else { QUIET_COLOR };
        let place = Exact::new(start, whole.y0, (whole.x1 - 8.0).max(start), whole.y1);
        marks.push(text(place, status, false, color));
    }
    let small: Vec<_> = FRAME_LINES
        .iter()
        .map(|line| line.map(|at| at * 0.8))
        .collect();
    for (area_of, spot, lines) in [
        (crosses[0], Spot::ClosePane(pane), &CROSS_LINES[..]),
        (crosses[1], Spot::FullPane(pane), &small),
    ] {
        if let Some(area_of) = area_of {
            let color = if *hover == spot {
                TEXT_COLOR
            } else {
                QUIET_COLOR
            };
            icon(&mut marks, &area_of, color, lines);
        }
    }
    Strip {
        part: Part::Title(pane),
        place,
        marks,
    }
}

fn page(pane: PaneNo, place: Rect, page: &[Line], first: usize, hover: &Spot) -> Strip {
    let all = Exact::new(0.0, 0.0, place.width.into(), place.height.into());
    let mut marks = vec![area(all, PAGE_COLOR, 0.0)];
    let size = (place.width, place.height);
    for (at, line_area) in lines(size, page.len(), first) {
        // A square can begin in one line and end in the next one.
        if let Look::Picture { qr, line } = &page[at].look {
            marks.push(qr.ground(*line, &exact(&line_area)));
        }
    }
    for (at, line_area) in lines(size, page.len(), first) {
        let line = &page[at];
        let whole = exact(&line_area).inset(-2.0);
        match &line.look {
            Look::Text => {}
            Look::Large => {
                let field = field_place(&line_area);
                let left = whole.x0 + 12.0;
                let label = Exact::new(left, whole.y0, (field.x0 - 8.0).max(left), whole.y1);
                marks.push(text(label, &line.text, true, QUIET_COLOR));
                marks.push(Mark::Text {
                    place: Exact::new(field.x0, whole.y0, whole.x1, whole.y1),
                    text: line.note.clone(),
                    size: LARGE_TEXT,
                    bold: true,
                    color: TEXT_COLOR,
                });
                continue;
            }
            Look::Picture { qr, line } => {
                marks.extend(qr.marks(*line, &exact(&line_area)));
                continue;
            }
            Look::Bar(percent) => {
                let whole = exact(&line_area).inset((-f64::from(PAGE_INSET), -13.0));
                let share = f64::from(*percent) / 100.0;
                let done = Exact::new(
                    whole.x0,
                    whole.y0,
                    whole.x0 + whole.width() * share,
                    whole.y1,
                );
                marks.push(area(whole, HOVER_COLOR, 4.0));
                marks.push(area(done, ACCENT, 4.0));
                continue;
            }
            Look::Field { cursor } => {
                let field = field_place(&line_area);
                let left = whole.x0 + 12.0;
                let label = Exact::new(left, whole.y0, (field.x0 - 8.0).max(left), whole.y1);
                marks.push(text(label, &line.text, false, QUIET_COLOR));
                marks.push(area(field, ACCENT, 6.0));
                marks.push(area(field.inset(-1.0), BAR_COLOR, 5.0));
                let inner = field.inset((-FIELD_INSET, 0.0));
                // The text was cut already, and must not be cut again because of a part of a point.
                let inner = Exact::new(inner.x0, inner.y0, inner.x1 + FIELD_INSET, inner.y1);
                marks.push(text(inner, &line.note, false, TEXT_COLOR));
                let x = inner.x0 + f64::from(*cursor);
                marks.push(Mark::Line {
                    from: Point::new(x, inner.y0 + 5.0),
                    to: Point::new(x, inner.y1 - 5.0),
                    color: TEXT_COLOR,
                    width: 1.0,
                });
                continue;
            }
        }
        if *hover == Spot::Line(pane, at) {
            marks.push(area(whole, HOVER_COLOR, 6.0));
        }
        let (left, right) = (whole.x0 + 12.0, whole.x1 - 12.0);
        let middle = if line.note.is_empty() {
            right
        } else {
            left + (right - left) * 0.65
        };
        let color = if line.is_button {
            TEXT_COLOR
        } else {
            QUIET_COLOR
        };
        let place = Exact::new(left, whole.y0, middle.max(left), whole.y1);
        marks.push(text(place, &line.text, !line.is_button, color));
        if !line.note.is_empty() {
            let place = Exact::new(middle, whole.y0, right.max(middle), whole.y1);
            marks.push(text(place, &line.note, false, QUIET_COLOR));
        }
    }
    Strip {
        part: Part::Page(pane),
        place,
        marks,
    }
}

const BANNER: (i32, i32) = (420, 40);

pub(crate) fn banner_area(window: (i32, i32)) -> Rect {
    let width = BANNER.0.min(window.0);
    Rect::new((window.0 - width) / 2, 0, width, BANNER.1.min(window.1))
}

pub fn is_on_banner(window: (i32, i32), (x, y): (f64, f64)) -> bool {
    banner_area(window).contains(x, y)
}

/// Whose pane covers the screen, and the way back.
pub fn banner(window: (i32, i32), name: &str, hover: &Spot) -> Strip {
    let place = banner_area(window);
    let (width, height) = (f64::from(place.width), f64::from(place.height));
    let is_hovered = *hover == Spot::Banner;
    let color = if is_hovered { HOVER_COLOR } else { FRONT_COLOR };
    // It hangs at the upper edge, so only its lower corners are round.
    let all = Exact::new(0.0, -10.0, width, height);
    let middle = width * 0.55;
    Strip {
        part: Part::Banner,
        place,
        marks: vec![
            area(all, color, 10.0),
            text(
                Exact::new(16.0, 0.0, middle, height),
                name,
                true,
                TEXT_COLOR,
            ),
            text(
                Exact::new(middle + 8.0, 0.0, width - 16.0, height),
                "Leave fullscreen",
                false,
                TEXT_COLOR,
            ),
        ],
    }
}

/// The first line of a popup that lets the user paste.
pub fn paste_line((width, height): (i32, i32), is_hovered: bool) -> Strip {
    let all = Exact::new(0.0, 0.0, width.into(), height.into());
    let inner = Exact::new(12.0, 0.0, f64::from(width) - 8.0, height.into());
    let color = if is_hovered { HOVER_COLOR } else { FRONT_COLOR };
    Strip {
        part: Part::Paste,
        place: Rect::new(0, 0, width, height),
        marks: vec![
            area(all, color, 0.0),
            text(inner, "Paste", false, TEXT_COLOR),
        ],
    }
}

/// What hangs at the pointer when something is dragged out of an app.
pub fn carried(name: &str) -> Strip {
    let (width, height) = (180, 32);
    let place = Rect::new(0, 0, width, height);
    let all = Exact::new(0.0, 0.0, width.into(), height.into());
    let inner = Exact::new(12.0, 0.0, f64::from(width) - 12.0, height.into());
    Strip {
        part: Part::Banner,
        place,
        marks: vec![
            area(all, FRONT_COLOR, 8.0),
            text(inner, &format!("From {name}"), false, TEXT_COLOR),
        ],
    }
}

/// Where something that is dragged over a window would go.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    /// Before the tab at this position.
    Tab(usize),
    Beside(PaneNo, crate::layout::Side),
}

pub fn target(places: &Arranged, (x, y): (f64, f64)) -> Option<Target> {
    use crate::layout::Side;
    if y < f64::from(places.new_tab.y + places.new_tab.height) {
        let middle = |area: &Rect| f64::from(area.x) + f64::from(area.width) / 2.0;
        let before = places.tabs.iter().filter(|(_, area)| middle(area) < x);
        return Some(Target::Tab(before.count()));
    }
    let it = places.panes.iter().find(|it| it.area.contains(x, y))?;
    let across = (x - f64::from(it.area.x)) / f64::from(it.area.width);
    let down = (y - f64::from(it.area.y)) / f64::from(it.area.height);
    let sides = [
        (across, Side::Left),
        (1.0 - across, Side::Right),
        (down, Side::Top),
        (1.0 - down, Side::Bottom),
    ];
    let nearest = sides.into_iter().min_by(|a, b| a.0.total_cmp(&b.0))?;
    Some(Target::Beside(it.pane, nearest.1))
}

/// The half of a pane, or the edge of a tab, that shows where it would go.
pub fn target_area(places: &Arranged, target: Target) -> Option<Rect> {
    use crate::layout::Side;
    match target {
        Target::Tab(at) => {
            let end = places
                .tabs
                .last()
                .map_or(0, |(_, last)| last.x + last.width);
            let x = places.tabs.get(at).map_or(end, |(_, area)| area.x);
            Some(Rect::new((x - 2).max(0), 0, 4, places.new_tab.height))
        }
        Target::Beside(pane, side) => {
            let area = places.panes.iter().find(|it| it.pane == pane)?.area;
            let (width, height) = (area.width / 2, area.height / 2);
            Some(match side {
                Side::Left => Rect::new(area.x, area.y, width, area.height),
                Side::Right => Rect::new(area.x + area.width - width, area.y, width, area.height),
                Side::Top => Rect::new(area.x, area.y, area.width, height),
                Side::Bottom => {
                    Rect::new(area.x, area.y + area.height - height, area.width, height)
                }
            })
        }
    }
}

fn is_fine(c: char) -> bool {
    !c.is_control()
        && !matches!(c as u32, 0x061c | 0x200b..=0x200f | 0x2028..=0x202e | 0x2060..=0x206f | 0xfeff)
}

/// The same for a longer text. Its lines become one.
pub fn clean_text(text: &str) -> String {
    let words = text.split(|c: char| c.is_control() || c.is_whitespace());
    let words = words.map(|word| word.chars().filter(|c| is_fine(*c)).collect::<String>());
    let words: Vec<_> = words.filter(|word| !word.is_empty()).collect();
    words.join(" ")
}

/// A name as others have chosen it: without anything that changes the direction or place of the text
/// around it, and not longer than anybody reads.
pub fn clean(name: &str) -> String {
    let name: String = name.chars().filter(|c| is_fine(*c)).take(64).collect();
    let name = name.trim();
    if name.is_empty() {
        "?".into()
    } else {
        name.into()
    }
}
