//! Windows, their tabs, and the panes in them.
//!
//! Pure: it knows neither the desktop nor the apps. Each operation changes the layout as a whole or not
//! at all. The places of everything follow from it, in whole points.

use std::collections::BTreeMap;

/// The row of tabs, which is the title bar as well.
pub const BAR: i32 = 36;
/// The name of an app above its pane.
pub const TITLE: i32 = 26;
/// The line at the bottom of a window.
pub const STATUS: i32 = 22;
/// Between two panes. The user can take it and move it.
pub const GAP: i32 = 6;
/// Around a pane and its title. It shows which one has the focus.
pub const FRAME: i32 = 2;
/// The smallest pane, without its title.
pub const MIN_PANE: (i32, i32) = (200, 120);
/// A tab in the row, if there is enough space.
const TAB_WIDTH: i32 = 200;
const MIN_TAB_WIDTH: i32 = 48;
/// The button for a new tab, and those of the window.
pub const BUTTON: i32 = 40;
/// Splits within splits. Far more than anybody can use.
const MAX_DEPTH: usize = 16;
/// What the desktop may give a window at most.
const MAX_SIDE: i32 = 16_384;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct WindowNo(pub u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TabNo(pub u32);

/// Chosen by whoever opens it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PaneNo(pub u64);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Direction {
    /// Next to each other.
    Across,
    /// One below the other.
    Down,
}

/// Which half of a pane a new one gets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Side {
    Left,
    Right,
    Top,
    Bottom,
}

impl Side {
    fn direction(self) -> Direction {
        match self {
            Self::Left | Self::Right => Direction::Across,
            Self::Top | Self::Bottom => Direction::Down,
        }
    }

    fn is_first(self) -> bool {
        matches!(self, Self::Left | Self::Top)
    }
}

/// Where a pane goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Place {
    NewWindow,
    /// A new tab, before the one that is at this position now.
    Tab(WindowNo, usize),
    Beside(PaneNo, Side),
}

/// Why nothing has changed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refused {
    Unknown,
    /// A pane would be smaller than [`MIN_PANE`].
    NoSpace,
    /// It would have to be next to itself, or is there already.
    Itself,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl Rect {
    pub fn new(x: i32, y: i32, width: i32, height: i32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    pub fn contains(&self, x: f64, y: f64) -> bool {
        let within = |at: f64, from: i32, length: i32| {
            at >= f64::from(from) && at < f64::from(from) + f64::from(length)
        };
        within(x, self.x, self.width) && within(y, self.y, self.height)
    }

    pub fn overlaps(&self, other: &Self) -> bool {
        let apart = |from: i32, length: i32, other: i32, other_length: i32| {
            from + length <= other || other + other_length <= from
        };
        !apart(self.x, self.width, other.x, other.width)
            && !apart(self.y, self.height, other.y, other.height)
    }

    /// Without a border of this width.
    fn within(&self, border: i32) -> Self {
        let (x, y) = (border.min(self.width / 2), border.min(self.height / 2));
        Self::new(
            self.x + x,
            self.y + y,
            self.width - 2 * x,
            self.height - 2 * y,
        )
    }

    fn length(&self, direction: Direction) -> i32 {
        match direction {
            Direction::Across => self.width,
            Direction::Down => self.height,
        }
    }

    /// The first part with this length, the gap, and the rest.
    fn split(&self, direction: Direction, first: i32) -> [Self; 3] {
        let gap = GAP.min(self.length(direction) - first);
        let rest = self.length(direction) - first - gap;
        let part = |from: i32, length: i32| match direction {
            Direction::Across => Self::new(self.x + from, self.y, length, self.height),
            Direction::Down => Self::new(self.x, self.y + from, self.width, length),
        };
        [part(0, first), part(first, gap), part(first + gap, rest)]
    }
}

/// A pane, or two parts next to each other.
#[derive(Debug, Clone, PartialEq)]
pub enum Node<P = PaneNo> {
    Pane(P),
    Split {
        direction: Direction,
        /// The share of the first part, from 0 to 1.
        share: f32,
        parts: Box<[Node<P>; 2]>,
    },
}

impl<P> Node<P> {
    /// The same splits with something else in them. A part in which nothing is left disappears, and
    /// the other one gets its space.
    pub fn filter_map<Q>(&self, change: &mut impl FnMut(&P) -> Option<Q>) -> Option<Node<Q>> {
        match self {
            Self::Pane(pane) => change(pane).map(Node::Pane),
            Self::Split {
                direction,
                share,
                parts,
            } => {
                let first = parts[0].filter_map(change);
                match (first, parts[1].filter_map(change)) {
                    (Some(first), Some(second)) => Some(Node::Split {
                        direction: *direction,
                        share: *share,
                        parts: Box::new([first, second]),
                    }),
                    (one, other) => one.or(other),
                }
            }
        }
    }

    pub fn depth(&self) -> usize {
        match self {
            Self::Pane(_) => 0,
            Self::Split { parts, .. } => 1 + parts[0].depth().max(parts[1].depth()),
        }
    }
}

impl Node {
    pub fn panes(&self) -> Vec<PaneNo> {
        match self {
            Self::Pane(pane) => vec![*pane],
            Self::Split { parts, .. } => {
                let [first, second] = &**parts;
                let mut panes = first.panes();
                panes.extend(second.panes());
                panes
            }
        }
    }

    fn has(&self, pane: PaneNo) -> bool {
        match self {
            Self::Pane(own) => *own == pane,
            Self::Split { parts, .. } => parts.iter().any(|part| part.has(pane)),
        }
    }

    /// The smallest size in which each pane is large enough.
    fn min_size(&self) -> (i32, i32) {
        match self {
            Self::Pane(_) => (MIN_PANE.0 + 2 * FRAME, MIN_PANE.1 + TITLE + 2 * FRAME),
            Self::Split {
                direction, parts, ..
            } => {
                let (first, second) = (parts[0].min_size(), parts[1].min_size());
                match direction {
                    Direction::Across => (first.0 + GAP + second.0, first.1.max(second.1)),
                    Direction::Down => (first.0.max(second.0), first.1 + GAP + second.1),
                }
            }
        }
    }

    /// Replace a pane by something else.
    fn replace(&mut self, pane: PaneNo, new: &mut Option<Node>) {
        match self {
            Self::Pane(own) if *own == pane => {
                if let Some(new) = new.take() {
                    *self = new;
                }
            }
            Self::Pane(_) => {}
            Self::Split { parts, .. } => {
                for part in parts.iter_mut() {
                    part.replace(pane, new);
                }
            }
        }
    }

    /// How long the first part is, so that both are large enough. If there is no space for that,
    /// each gets its share.
    fn first_length(direction: Direction, share: f32, parts: &[Node; 2], length: i32) -> i32 {
        let all = (length - GAP).max(0);
        let of = |size: (i32, i32)| match direction {
            Direction::Across => size.0,
            Direction::Down => size.1,
        };
        let (first, second) = (of(parts[0].min_size()), of(parts[1].min_size()));
        if all < first + second {
            return (i64::from(all) * i64::from(first) / i64::from(first + second)) as i32;
        }
        let wanted = (f64::from(all) * f64::from(share)).round() as i32;
        wanted.clamp(first, all - second)
    }

    fn arrange(&self, area: Rect, way: &mut Vec<bool>, found: &mut Arranged) {
        match self {
            Self::Pane(pane) => {
                let inner = area.within(FRAME);
                let title = TITLE.min(inner.height);
                let height = inner.height - title;
                found.panes.push(Placed {
                    pane: *pane,
                    area,
                    title: Rect::new(inner.x, inner.y, inner.width, title),
                    content: Rect::new(inner.x, inner.y + title, inner.width, height),
                });
            }
            Self::Split {
                direction,
                share,
                parts,
            } => {
                let length = area.length(*direction);
                let first = Self::first_length(*direction, *share, parts, length);
                let [one, gap, other] = area.split(*direction, first);
                found.borders.push(Border {
                    way: way.clone(),
                    direction: *direction,
                    area: gap,
                });
                for (is_second, part) in [(false, one), (true, other)] {
                    way.push(is_second);
                    parts[usize::from(is_second)].arrange(part, way, found);
                    way.pop();
                }
            }
        }
    }

    /// The split at the end of a way, with the area that it has.
    fn at(&mut self, way: &[bool], area: Rect) -> Option<(&mut Self, Rect)> {
        let Some((&is_second, rest)) = way.split_first() else {
            return Some((self, area));
        };
        let Self::Split {
            direction,
            share,
            parts,
        } = self
        else {
            return None;
        };
        let length = area.length(*direction);
        let first = Self::first_length(*direction, *share, parts, length);
        let [one, _, other] = area.split(*direction, first);
        let area = if is_second { other } else { one };
        parts[usize::from(is_second)].at(rest, area)
    }
}

/// A pane in a window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Placed {
    pub pane: PaneNo,
    /// With its frame.
    pub area: Rect,
    pub title: Rect,
    /// What the app draws into.
    pub content: Rect,
}

/// Between the two parts of a split.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Border {
    /// From the outermost split: the second part or not.
    pub way: Vec<bool>,
    pub direction: Direction,
    pub area: Rect,
}

/// The places of everything in a window.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Arranged {
    pub tabs: Vec<(TabNo, Rect)>,
    pub new_tab: Rect,
    /// Minimize, maximize, close.
    pub buttons: [Rect; 3],
    pub status: Rect,
    /// Of the tab that is visible.
    pub panes: Vec<Placed>,
    pub borders: Vec<Border>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Tab {
    pub number: TabNo,
    pub root: Node,
    /// The pane that gets the keyboard whenever this tab is visible.
    pub focus: PaneNo,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Window {
    pub size: (i32, i32),
    /// Never empty.
    pub tabs: Vec<Tab>,
    /// The position of the visible one.
    pub active: usize,
    /// One pane covers everything else.
    pub fullscreen: Option<PaneNo>,
}

impl Window {
    pub fn active_tab(&self) -> &Tab {
        &self.tabs[self.active]
    }

    fn area(&self) -> Rect {
        let height = (self.size.1 - BAR - STATUS).max(0);
        Rect::new(0, BAR.min(self.size.1), self.size.0, height)
    }

    /// The desktop should not make it smaller.
    pub fn min_size(&self) -> (i32, i32) {
        let sizes = self.tabs.iter().map(|tab| tab.root.min_size());
        let largest = sizes.fold((0, 0), |a, b| (a.0.max(b.0), a.1.max(b.1)));
        (largest.0.max(5 * BUTTON), largest.1 + BAR + STATUS)
    }

    pub fn arrange(&self) -> Arranged {
        let mut found = Arranged::default();
        let (width, height) = self.size;
        if let Some(pane) = self.fullscreen {
            let all = Rect::new(0, 0, width, height);
            found.panes.push(Placed {
                pane,
                area: all,
                title: Rect::default(),
                content: all,
            });
            return found;
        }
        let bar = BAR.min(height);
        for (at, button) in found.buttons.iter_mut().enumerate() {
            let x = width - BUTTON * (3 - at as i32);
            *button = Rect::new(x.max(0), 0, BUTTON.min(width), bar);
        }
        let space = (width - 4 * BUTTON).max(0);
        let count = self.tabs.len() as i32;
        let each = (space / count).clamp(MIN_TAB_WIDTH.min(space), TAB_WIDTH);
        for (at, tab) in self.tabs.iter().enumerate() {
            let x = (each * at as i32).min(space);
            // Tabs without space are reached with the keyboard.
            let tab_width = each.min(space - x);
            found
                .tabs
                .push((tab.number, Rect::new(x, 0, tab_width, bar)));
        }
        let end = (each * count).min(space);
        found.new_tab = Rect::new(end, 0, BUTTON.min((width - end).max(0)), bar);
        let status = STATUS.min(height - bar);
        found.status = Rect::new(0, height - status, width, status);
        let root = &self.active_tab().root;
        root.arrange(self.area(), &mut Vec::new(), &mut found);
        found
    }

    fn fits(&self, root: &Node) -> bool {
        let (area, min) = (self.area(), root.min_size());
        min.0 <= area.width && min.1 <= area.height
    }
}

/// All windows.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Layout {
    windows: BTreeMap<WindowNo, Window>,
    /// The last one that was active. The pane with the focus is the one of its visible tab.
    current: Option<WindowNo>,
    last_window: u32,
    last_tab: u32,
}

impl Layout {
    pub fn windows(&self) -> &BTreeMap<WindowNo, Window> {
        &self.windows
    }

    pub fn window(&self, number: WindowNo) -> Option<&Window> {
        self.windows.get(&number)
    }

    pub fn current(&self) -> Option<WindowNo> {
        self.current
    }

    /// The one pane that gets the keyboard.
    pub fn focus(&self) -> Option<PaneNo> {
        let window = self.windows.get(&self.current?)?;
        Some(window.fullscreen.unwrap_or(window.active_tab().focus))
    }

    pub fn find(&self, pane: PaneNo) -> Option<(WindowNo, TabNo)> {
        self.windows.iter().find_map(|(&number, window)| {
            let tab = window.tabs.iter().find(|tab| tab.root.has(pane))?;
            Some((number, tab.number))
        })
    }

    pub fn find_tab(&self, tab: TabNo) -> Option<(WindowNo, usize)> {
        self.windows.iter().find_map(|(&number, window)| {
            let at = window.tabs.iter().position(|it| it.number == tab)?;
            Some((number, at))
        })
    }

    /// All of them, whether anybody sees them or not.
    pub fn panes(&self) -> Vec<PaneNo> {
        let tabs = self.windows.values().flat_map(|window| &window.tabs);
        tabs.flat_map(|tab| tab.root.panes()).collect()
    }

    /// Those in tabs that are in front.
    pub fn visible(&self) -> Vec<PaneNo> {
        let of_window = |window: &Window| match window.fullscreen {
            Some(pane) => vec![pane],
            None => window.active_tab().root.panes(),
        };
        self.windows.values().flat_map(of_window).collect()
    }

    fn new_tab(&mut self, root: Node, focus: PaneNo) -> Tab {
        self.last_tab += 1;
        Tab {
            number: TabNo(self.last_tab),
            root,
            focus,
        }
    }

    fn new_window(&mut self, tab: Tab, size: (i32, i32)) -> WindowNo {
        self.last_window += 1;
        let number = WindowNo(self.last_window);
        let mut window = Window {
            size,
            tabs: vec![tab],
            active: 0,
            fullscreen: None,
        };
        let min = window.min_size();
        window.size = (size.0.max(min.0), size.1.max(min.1));
        self.windows.insert(number, window);
        self.current = Some(number);
        number
    }

    /// Open a new pane, which gets the focus.
    pub fn open(&mut self, pane: PaneNo, place: Place, size: (i32, i32)) -> Result<(), Refused> {
        if self.find(pane).is_some() {
            return Err(Refused::Itself);
        }
        self.put(Node::Pane(pane), pane, place, size)
    }

    fn put(
        &mut self,
        root: Node,
        focus: PaneNo,
        place: Place,
        size: (i32, i32),
    ) -> Result<(), Refused> {
        match place {
            Place::NewWindow => {
                let tab = self.new_tab(root, focus);
                self.new_window(tab, size);
            }
            Place::Tab(number, at) => {
                let window = self.windows.get(&number).ok_or(Refused::Unknown)?;
                if !window.fits(&root) {
                    return Err(Refused::NoSpace);
                }
                let tab = self.new_tab(root, focus);
                self.insert_tab(number, at, tab);
            }
            Place::Beside(other, side) => {
                let (number, tab) = self.find(other).ok_or(Refused::Unknown)?;
                let window = self.windows.get_mut(&number).ok_or(Refused::Unknown)?;
                let at = window.tabs.iter().position(|it| it.number == tab);
                let at = at.ok_or(Refused::Unknown)?;
                let mut parts = [Node::Pane(other), root];
                if side.is_first() {
                    parts.reverse();
                }
                let mut split = Some(Node::Split {
                    direction: side.direction(),
                    share: 0.5,
                    parts: Box::new(parts),
                });
                let mut changed = window.tabs[at].root.clone();
                changed.replace(other, &mut split);
                if changed.depth() > MAX_DEPTH || !window.fits(&changed) {
                    return Err(Refused::NoSpace);
                }
                window.tabs[at].root = changed;
                window.tabs[at].focus = focus;
                window.active = at;
                window.fullscreen = None;
                self.current = Some(number);
            }
        }
        Ok(())
    }

    fn insert_tab(&mut self, number: WindowNo, at: usize, tab: Tab) {
        if let Some(window) = self.windows.get_mut(&number) {
            let at = at.min(window.tabs.len());
            window.tabs.insert(at, tab);
            window.active = at;
            window.fullscreen = None;
            self.current = Some(number);
        }
    }

    /// Take a tab out. A window without tabs is gone.
    fn take_tab(&mut self, tab: TabNo) -> Option<(WindowNo, usize, Tab)> {
        let (number, at) = self.find_tab(tab)?;
        let window = self.windows.get_mut(&number)?;
        let taken = window.tabs.remove(at);
        if window.fullscreen.is_some_and(|pane| taken.root.has(pane)) {
            window.fullscreen = None;
        }
        if window.tabs.is_empty() {
            self.windows.remove(&number);
            if self.current == Some(number) {
                self.current = self.windows.keys().next().copied();
            }
        } else if window.active > at || window.active == window.tabs.len() {
            window.active -= 1;
        }
        Some((number, at, taken))
    }

    /// Its neighbours get the space. Returns false if there is no such pane.
    pub fn close(&mut self, pane: PaneNo) -> bool {
        let Some((number, tab)) = self.find(pane) else {
            return false;
        };
        let Some(window) = self.windows.get_mut(&number) else {
            return false;
        };
        if window.fullscreen == Some(pane) {
            window.fullscreen = None;
        }
        let found = window.tabs.iter_mut().find(|it| it.number == tab);
        let Some(found) = found else { return false };
        match found
            .root
            .filter_map(&mut |it| (*it != pane).then_some(*it))
        {
            Some(rest) => {
                if found.focus == pane {
                    found.focus = rest.panes()[0];
                }
                found.root = rest;
            }
            None => _ = self.take_tab(tab),
        }
        true
    }

    /// Move a pane out of its tab, with everything in it.
    pub fn move_pane(
        &mut self,
        pane: PaneNo,
        place: Place,
        size: (i32, i32),
    ) -> Result<(), Refused> {
        if place == Place::Beside(pane, Side::Left)
            || matches!(place, Place::Beside(other, _) if other == pane)
        {
            return Err(Refused::Itself);
        }
        let (number, tab) = self.find(pane).ok_or(Refused::Unknown)?;
        let mut after = self.clone();
        let is_alone = self.windows[&number]
            .tabs
            .iter()
            .any(|it| it.number == tab && matches!(it.root, Node::Pane(_)));
        if is_alone {
            // The tab moves as a whole, and keeps its number.
            match place {
                Place::NewWindow => return self.move_tab(tab, None, size),
                Place::Tab(to, at) => return self.move_tab(tab, Some((to, at)), size),
                Place::Beside(..) => {}
            }
        }
        after.close(pane);
        after.put(Node::Pane(pane), pane, place, size)?;
        *self = after;
        Ok(())
    }

    /// Move a tab to another position or window, or into a window of its own. It is visible there.
    pub fn move_tab(
        &mut self,
        tab: TabNo,
        to: Option<(WindowNo, usize)>,
        size: (i32, i32),
    ) -> Result<(), Refused> {
        let mut after = self.clone();
        let (from, old, taken) = after.take_tab(tab).ok_or(Refused::Unknown)?;
        match to {
            None => {
                if !after.windows.contains_key(&from) {
                    // It has a window of its own already.
                    return Err(Refused::Itself);
                }
                after.new_window(taken, size);
            }
            Some((number, at)) => {
                if number == from && self.windows[&from].tabs.len() == 1 {
                    return Err(Refused::Itself);
                }
                let window = after.windows.get(&number).ok_or(Refused::Unknown)?;
                if number != from && !window.fits(&taken.root) {
                    return Err(Refused::NoSpace);
                }
                // The position was counted while it was still there.
                let is_after = number == from && at > old;
                after.insert_tab(number, at - usize::from(is_after), taken);
            }
        }
        *self = after;
        Ok(())
    }

    /// Bring a tab to the front.
    pub fn show_tab(&mut self, tab: TabNo) -> bool {
        let Some((number, at)) = self.find_tab(tab) else {
            return false;
        };
        if let Some(window) = self.windows.get_mut(&number) {
            if window.active != at {
                window.fullscreen = None;
            }
            window.active = at;
        }
        self.current = Some(number);
        true
    }

    /// The next one, or with -1 the one before. After the last one comes the first.
    pub fn next_tab(&mut self, step: i32) {
        if let Some(window) = self.current.and_then(|it| self.windows.get_mut(&it)) {
            let count = window.tabs.len() as i32;
            window.active = (window.active as i32 + step).rem_euclid(count) as usize;
            window.fullscreen = None;
        }
    }

    /// Give the keyboard to a pane, and bring it to the front.
    pub fn focus_pane(&mut self, pane: PaneNo) -> bool {
        let Some((_, tab)) = self.find(pane) else {
            return false;
        };
        self.show_tab(tab);
        if let Some(window) = self.current.and_then(|it| self.windows.get_mut(&it)) {
            let at = window.active;
            window.tabs[at].focus = pane;
            if window.fullscreen.is_some_and(|full| full != pane) {
                window.fullscreen = None;
            }
        }
        true
    }

    /// The nearest pane on this side of the one with the focus.
    pub fn focus_side(&mut self, side: Side) -> bool {
        let Some(window) = self.current.and_then(|it| self.windows.get(&it)) else {
            return false;
        };
        let places = window.arrange().panes;
        let focus = window.active_tab().focus;
        let Some(own) = places.iter().find(|it| it.pane == focus) else {
            return false;
        };
        let middle = |rect: &Rect| (rect.x + rect.width / 2, rect.y + rect.height / 2);
        let from = middle(&own.content);
        let distance = |to: &Placed| {
            let (x, y) = middle(&to.content);
            let (x, y) = (x - from.0, y - from.1);
            let (ahead, aside) = match side {
                Side::Left => (-x, y),
                Side::Right => (x, y),
                Side::Top => (-y, x),
                Side::Bottom => (y, x),
            };
            // Whatever is more to the side than ahead is on another side.
            (ahead > 0).then_some(ahead + 2 * aside.abs())
        };
        let others = places
            .iter()
            .filter_map(|it| Some((distance(it)?, it.pane)));
        match others.min() {
            Some((_, pane)) => self.focus_pane(pane),
            None => false,
        }
    }

    /// The desktop has made this window the active one.
    pub fn activate(&mut self, number: WindowNo) {
        if self.windows.contains_key(&number) {
            self.current = Some(number);
        }
    }

    /// The desktop has the last word, so this also works with too little space.
    pub fn resize(&mut self, number: WindowNo, size: (i32, i32)) {
        if let Some(window) = self.windows.get_mut(&number) {
            window.size = (size.0.clamp(1, MAX_SIDE), size.1.clamp(1, MAX_SIDE));
        }
    }

    /// Put a border at this place of the window, as far as both sides stay large enough.
    pub fn move_border(&mut self, number: WindowNo, way: &[bool], to: (i32, i32)) -> bool {
        let Some(window) = self.windows.get_mut(&number) else {
            return false;
        };
        let (area, active) = (window.area(), window.active);
        let Some((node, area)) = window.tabs[active].root.at(way, area) else {
            return false;
        };
        let Node::Split {
            direction,
            share,
            parts,
        } = node
        else {
            return false;
        };
        let length = area.length(*direction);
        let from_start = match direction {
            Direction::Across => to.0 - area.x,
            Direction::Down => to.1 - area.y,
        };
        let all = (length - GAP).max(1);
        let wanted = (from_start - GAP / 2) as f32 / all as f32;
        let first = Node::first_length(*direction, wanted.clamp(0.0, 1.0), parts, length);
        let before = std::mem::replace(share, first as f32 / all as f32);
        before != *share
    }

    /// Let one pane cover the whole window, or end that.
    pub fn set_fullscreen(&mut self, pane: PaneNo, is_full: bool) -> bool {
        if !self.focus_pane(pane) {
            return false;
        }
        if let Some(window) = self.current.and_then(|it| self.windows.get_mut(&it)) {
            window.fullscreen = is_full.then_some(pane);
        }
        true
    }

    pub fn leave_fullscreen(&mut self, number: WindowNo) {
        if let Some(window) = self.windows.get_mut(&number) {
            window.fullscreen = None;
        }
    }

    /// Put another pane into the place of this one.
    pub fn exchange(&mut self, old: PaneNo, new: PaneNo) -> bool {
        if self.find(new).is_some() {
            return false;
        }
        let Some((number, tab)) = self.find(old) else {
            return false;
        };
        if let Some(window) = self.windows.get_mut(&number) {
            for it in window.tabs.iter_mut().filter(|it| it.number == tab) {
                it.root.replace(old, &mut Some(Node::Pane(new)));
                if it.focus == old {
                    it.focus = new;
                }
            }
            if window.fullscreen == Some(old) {
                window.fullscreen = Some(new);
            }
        }
        true
    }

    /// A window as it was stored. Returns `None` if there is nothing in it, or a pane is there twice.
    pub fn restore(
        &mut self,
        size: (i32, i32),
        tabs: Vec<Node>,
        active: usize,
    ) -> Option<WindowNo> {
        let mut panes = self.panes();
        for root in &tabs {
            panes.extend(root.panes());
        }
        let count = panes.len();
        panes.sort_unstable();
        panes.dedup();
        let is_deep = tabs.iter().any(|root| root.depth() > MAX_DEPTH);
        if tabs.is_empty() || panes.len() != count || is_deep {
            return None;
        }
        let mut tabs = tabs.into_iter().map(|root| {
            let focus = root.panes()[0];
            self.new_tab(root, focus)
        });
        let tabs: Vec<_> = tabs.by_ref().collect();
        let mut tabs = tabs.into_iter();
        let number = self.new_window(tabs.next()?, size);
        for tab in tabs {
            self.insert_tab(number, usize::MAX, tab);
        }
        let window = self.windows.get_mut(&number)?;
        window.active = active.min(window.tabs.len() - 1);
        Some(number)
    }

    /// Everything that must be true at any time. For tests and random runs.
    pub fn check(&self) -> Result<(), String> {
        let mut panes = self.panes();
        let count = panes.len();
        panes.sort_unstable();
        panes.dedup();
        if panes.len() != count {
            return Err("a pane is there twice".into());
        }
        match self.current {
            None if !self.windows.is_empty() => return Err("no window is the current one".into()),
            Some(number) if !self.windows.contains_key(&number) => {
                return Err("the current window is gone".into());
            }
            _ => {}
        }
        for (number, window) in &self.windows {
            let wrong = |what: &str| Err(format!("{number:?}: {what}: {window:?}"));
            if window.active >= window.tabs.len() {
                return wrong("no tab is visible");
            }
            for tab in &window.tabs {
                if !tab.root.has(tab.focus) {
                    return wrong("the focus is elsewhere");
                }
            }
            if let Some(pane) = window.fullscreen
                && pane != window.active_tab().focus
            {
                return wrong("another pane is in fullscreen than the one with the focus");
            }
            check_places(window).or_else(|what| wrong(&what))?;
        }
        Ok(())
    }
}

/// Nothing overlaps, nothing is outside of the window, and each pane is large enough if it can be.
fn check_places(window: &Window) -> Result<(), String> {
    let places = window.arrange();
    let all = Rect::new(0, 0, window.size.0, window.size.1);
    if window.fullscreen.is_some() {
        return match &places.panes[..] {
            [one] if one.content == all => Ok(()),
            _ => Err("a pane does not cover the screen".into()),
        };
    }
    let mut areas = vec![("status", places.status), ("new tab", places.new_tab)];
    if window.size.0 >= window.min_size().0 {
        areas.extend(places.buttons.map(|button| ("button", button)));
    }
    areas.extend(places.tabs.iter().map(|(_, area)| ("tab", *area)));
    areas.extend(places.panes.iter().map(|it| ("title", it.title)));
    areas.extend(places.panes.iter().map(|it| ("pane", it.content)));
    areas.extend(places.borders.iter().map(|it| ("border", it.area)));
    for (at, (name, area)) in areas.iter().enumerate() {
        let is_inside = area.x >= 0
            && area.y >= 0
            && area.width >= 0
            && area.height >= 0
            && area.x + area.width <= all.width
            && area.y + area.height <= all.height;
        if !is_inside {
            return Err(format!("the {name} {area:?} is not inside"));
        }
        for (other_name, other) in &areas[..at] {
            let is_empty = |rect: &Rect| rect.width == 0 || rect.height == 0;
            if !is_empty(area) && !is_empty(other) && area.overlaps(other) {
                return Err(format!(
                    "{name} {area:?} and {other_name} {other:?} overlap"
                ));
            }
        }
    }
    let root = &window.active_tab().root;
    if places.panes.len() != root.panes().len() {
        return Err("a pane has no place".into());
    }
    if window.fits(root) {
        let is_small =
            |it: &&Placed| it.content.width < MIN_PANE.0 || it.content.height < MIN_PANE.1;
        if let Some(small) = places.panes.iter().find(is_small) {
            return Err(format!("{small:?} is too small"));
        }
    }
    Ok(())
}
