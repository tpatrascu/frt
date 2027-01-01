//! What the user does with the pointer: with tabs, borders and windows, and in apps.

use std::time::Instant;

use crate::chrome::{self, Spot, Target};
use crate::desk::{DragEvent, Edge, Kept, Pointer, PointerEvent, Turn};
use crate::layout::{BAR, Direction, Node, PaneNo, Place, TabNo, WindowNo};
use crate::proto::pane::Event;
use crate::proto::{PointerKind, Within};
use crate::screen::Held;
use crate::service::Service;

pub(crate) const LEFT: u32 = 0x110;
const RIGHT: u32 = 0x111;
const MIDDLE: u32 = 0x112;
/// In points. A hand is never completely still.
const MOVES_AFTER: f64 = 8.0;
/// So far away from the row of tabs, a tab leaves it.
const LEAVES_AFTER: f64 = 24.0;
/// Two clicks within this time, in milliseconds, are one double click.
const DOUBLE: u32 = 400;
/// The width of the corners of a window, by which both sides are resized.
const CORNER: f64 = 16.0;
/// How far a page is scrolled for each line, in points of the wheel.
const WHEEL_LINE: f64 = 15.0;
/// How far a step of the wheel goes in an app that moves its content itself. As in browsers, about.
const WHEEL_STEP: f64 = 50.0;

/// The number of a button for apps, and its bit. They are those of the web.
pub(crate) fn button_of(code: u32) -> Option<(u8, u8)> {
    Some(match code {
        LEFT => (0, 1),
        MIDDLE => (1, 4),
        RIGHT => (2, 2),
        // At the side of the mouse, for the last and the next page.
        0x113 | 0x116 => (3, 8),
        0x114 | 0x115 => (4, 16),
        _ => return None,
    })
}

/// What the pressed button holds.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Press {
    /// Something happens when it is released at the same place.
    Click(Spot),
    Border(Vec<bool>, Direction),
    Tab(TabNo, (f64, f64)),
    Title(PaneNo, (f64, f64)),
    Bar(Held),
}

/// Something that is on its way to another place.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Dragged {
    pub what: What,
    /// Where it would go now.
    pub target: Option<(WindowNo, Target)>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum What {
    /// It hangs at the pointer in a window of its own.
    Tab(TabNo),
    /// It stays where it is until the button is released.
    Pane(PaneNo),
}

/// The edge of a window at this place, which is outside of it.
fn edge(size: (i32, i32), (x, y): (f64, f64)) -> Option<Edge> {
    let (width, height) = (f64::from(size.0), f64::from(size.1));
    let is_inside = (0.0..width).contains(&x) && (0.0..height).contains(&y);
    if is_inside {
        return None;
    }
    let (left, right) = (x < CORNER, x >= width - CORNER);
    let (top, bottom) = (y < CORNER, y >= height - CORNER);
    Some(match (left, right, top, bottom) {
        (true, _, true, _) => Edge::TopLeft,
        (true, _, _, true) => Edge::BottomLeft,
        (_, true, true, _) => Edge::TopRight,
        (_, true, _, true) => Edge::BottomRight,
        (true, ..) => Edge::Left,
        (_, true, ..) => Edge::Right,
        (_, _, true, _) => Edge::Top,
        _ => Edge::Bottom,
    })
}

impl Service {
    pub(crate) fn spot(&self, window: WindowNo, at: (f64, f64)) -> Spot {
        let (Some(screen), Some(it)) = (self.screens.get(&window), self.layout.window(window))
        else {
            return Spot::Nothing;
        };
        self.spot_in(window, it, screen, at)
    }

    /// The same for a window that is being updated.
    pub(crate) fn spot_in(
        &self,
        number: WindowNo,
        it: &crate::layout::Window,
        screen: &crate::screen::Screen,
        at: (f64, f64),
    ) -> Spot {
        if let Some(edge) = edge(it.size, at) {
            return Spot::Edge(edge);
        }
        if let Some(spot) = self.prompt_spot(number, at) {
            return spot;
        }
        if it.fullscreen.is_some()
            && (screen.wants_banner || screen.banner_until.is_some())
            && chrome::is_on_banner(it.size, at)
        {
            return Spot::Banner;
        }
        chrome::spot(&screen.places, |pane| self.named(pane), at)
    }

    pub(crate) fn on_pointer(&mut self, window: WindowNo, event: PointerEvent) {
        match event {
            PointerEvent::At(x, y) => self.on_move(window, (x, y)),
            PointerEvent::Left => {
                self.let_buttons_go(window);
                self.go_inside(window, None);
                if let Some(screen) = self.screens.get_mut(&window) {
                    screen.pointer = None;
                    screen.hover = Spot::Nothing;
                    screen.press = None;
                    screen.wants_banner = false;
                }
                // A pane is dragged with the button down, so the pointer cannot leave before.
                if self.drag.is_some_and(|it| matches!(it.what, What::Pane(_))) {
                    self.drag = None;
                }
            }
            PointerEvent::Down(button, time) => self.on_down(window, button, time),
            PointerEvent::Up(button) => {
                if self
                    .screens
                    .get(&window)
                    .is_some_and(|it| it.holds.is_some())
                {
                    self.on_app_up(window, button);
                } else if button == LEFT {
                    self.on_up(window);
                }
            }
            PointerEvent::Wheel(turn) => self.on_wheel(window, turn),
        }
    }

    fn on_move(&mut self, window: WindowNo, at: (f64, f64)) {
        let spot = self.spot(window, at);
        let Some(screen) = self.screens.get_mut(&window) else {
            return;
        };
        screen.pointer = Some(at);
        screen.wants_banner = at.1 < 4.0 || (screen.wants_banner && spot == Spot::Banner);
        screen.hover = spot.clone();
        let far = |from: (f64, f64)| (at.0 - from.0).hypot(at.1 - from.1) > MOVES_AFTER;
        match screen.press.clone() {
            Some(Press::Border(way, _)) => {
                self.layout
                    .move_border(window, &way, (at.0.round() as i32, at.1.round() as i32));
            }
            Some(Press::Tab(tab, from)) if far(from) => self.drag_tab(window, tab, at),
            Some(Press::Title(pane, from)) if far(from) => {
                let target = chrome::target(&screen.places, at);
                self.drag = Some(Dragged {
                    what: What::Pane(pane),
                    target: None,
                });
                self.aim(target.map(|target| (window, target)));
            }
            Some(Press::Bar(held)) => {
                if let Some(y) = self.place_in(window, held.pane, at).map(|at| at.1)
                    && let Some(open) = self.panes.get_mut(&held.pane)
                {
                    open.move_bar(held, y, Instant::now());
                }
            }
            Some(_) => {}
            None => {
                let pane = screen.holds.or(match spot {
                    Spot::Pane(pane) => Some(pane),
                    _ => None,
                });
                if self
                    .screens
                    .get(&window)
                    .is_some_and(|it| it.inside == pane)
                {
                    if let Some(pane) = pane {
                        self.tell_pointer(window, pane, PointerKind::Move);
                    }
                } else {
                    self.go_inside(window, pane);
                }
            }
        }
    }

    // --- In apps

    fn tell_pointer(&mut self, window: WindowNo, pane: PaneNo, kind: PointerKind) {
        let at = self.screens.get(&window).and_then(|screen| screen.pointer);
        if let Some(place) = at.and_then(|at| self.place_in(window, pane, at)) {
            self.tell_pointer_at(pane, None, place, kind);
        }
    }

    /// The same for a place in a popup, or in the pane itself.
    pub(crate) fn tell_pointer_at(
        &mut self,
        pane: PaneNo,
        popup: Option<u32>,
        (x, y): (f64, f64),
        kind: PointerKind,
    ) {
        let modifiers = self.typing.modifiers(pane);
        let Some(open) = self.panes.get_mut(&pane) else {
            return;
        };
        let within = open.scrolled_at(popup, (x, y)).map(|layer| {
            let mut offsets = open.seen.offsets.iter();
            // Popups have pictures of their own, and the last one of them is on the screen already.
            let seen = offsets.find(|(it, _)| *it == layer && popup.is_none());
            let now = open.scrolls.get(&layer).map_or(0.0, |it| it.offset);
            Within {
                layer,
                offset: seen.map_or(now, |(_, offset)| *offset),
            }
        });
        open.hears(Event::Pointer {
            frame: open.seen.frame,
            kind,
            popup,
            x: x as f32,
            y: y as f32,
            within,
            buttons: open.buttons,
            modifiers,
        });
    }

    /// The pointer is over this app now, or over none.
    fn go_inside(&mut self, window: WindowNo, pane: Option<PaneNo>) {
        let pane = pane.filter(|pane| self.panes.contains_key(pane));
        let Some(screen) = self.screens.get_mut(&window) else {
            return;
        };
        let old = std::mem::replace(&mut screen.inside, pane);
        if old == pane {
            return;
        }
        if let Some(old) = old {
            self.tell_pointer(window, old, PointerKind::Leave);
        }
        if let Some(pane) = pane {
            self.tell_pointer(window, pane, PointerKind::Enter);
        }
    }

    /// What is below the pointer may change without the pointer, for example with another tab.
    pub(crate) fn follow_pointer(&mut self) {
        let screens = self.screens.iter().filter(|(_, it)| it.pointer.is_some());
        let windows: Vec<_> = screens.map(|(&window, _)| window).collect();
        for window in windows {
            let Some(screen) = self.screens.get_mut(&window) else {
                continue;
            };
            let is_there = |pane: &PaneNo| screen.places.panes.iter().any(|it| it.pane == *pane);
            let is_gone = screen.holds.is_some_and(|pane| !is_there(&pane));
            let hover = screen.hover.clone();
            if is_gone {
                self.let_buttons_go(window);
            }
            let Some(screen) = self.screens.get(&window) else {
                continue;
            };
            if screen.press.is_some() {
                continue;
            }
            let pane = match (screen.holds, &hover) {
                (Some(pane), _) | (None, &Spot::Pane(pane)) => Some(pane),
                _ => None,
            };
            self.go_inside(window, pane);
            let pointer = match pane.and_then(|pane| self.panes.get(&pane)) {
                Some(open) => Pointer::App(open.cursor.clone()),
                None => Self::pointer_for(&hover),
            };
            self.desk.set_pointer(pointer);
        }
    }

    fn on_app_down(&mut self, window: WindowNo, pane: PaneNo, (button, bit): (u8, u8), clicks: u8) {
        let Some(open) = self.panes.get_mut(&pane) else {
            return;
        };
        open.buttons |= bit;
        open.acted();
        if let Some(screen) = self.screens.get_mut(&window) {
            screen.holds = Some(pane);
        }
        // Before the click, the app hears that it has the focus.
        if self.focused().is_some() {
            self.follow_focus(self.layout.focus());
        }
        self.go_inside(window, Some(pane));
        self.tell_pointer(window, pane, PointerKind::Down { button, clicks });
    }

    fn on_app_up(&mut self, window: WindowNo, code: u32) {
        let holds = self.screens.get(&window).and_then(|screen| screen.holds);
        let (Some(pane), Some((button, bit))) = (holds, button_of(code)) else {
            return;
        };
        let Some(open) = self.panes.get_mut(&pane).filter(|it| it.buttons & bit != 0) else {
            return;
        };
        open.buttons &= !bit;
        let is_over = open.buttons == 0;
        self.tell_pointer(window, pane, PointerKind::Up { button });
        if let Some(screen) = self.screens.get_mut(&window).filter(|_| is_over) {
            screen.holds = None;
        }
    }

    /// Nobody will tell when a button goes up.
    pub(crate) fn let_buttons_go(&mut self, window: WindowNo) {
        let holds = self.screens.get_mut(&window).and_then(|it| it.holds.take());
        let Some(pane) = holds else { return };
        for (button, bit) in [LEFT, MIDDLE, RIGHT, 0x113, 0x114]
            .into_iter()
            .filter_map(button_of)
        {
            if let Some(open) = self.panes.get_mut(&pane)
                && open.buttons & bit != 0
            {
                open.buttons &= !bit;
                self.tell_pointer(window, pane, PointerKind::Up { button });
            }
        }
    }

    /// Within the row, the tab changes its position. Outside, it gets a window that hangs at the pointer.
    fn drag_tab(&mut self, window: WindowNo, tab: TabNo, at: (f64, f64)) {
        let Some(it) = self.layout.window(window) else {
            return;
        };
        let width = f64::from(it.size.0);
        let is_near = (-LEAVES_AFTER..f64::from(BAR) + LEAVES_AFTER).contains(&at.1)
            && (-LEAVES_AFTER..width + LEAVES_AFTER).contains(&at.0);
        let is_only = it.tabs.len() == 1;
        if is_near {
            let places = self.screens.get(&window).map(|screen| &screen.places);
            let to = places.and_then(|places| chrome::target(places, (at.0, 0.0)));
            if let Some(Target::Tab(to)) = to {
                _ = self.layout.move_tab(tab, Some((window, to)), it.size);
            }
            return;
        }
        let size = it.size;
        if let Some(screen) = self.screens.get_mut(&window) {
            screen.press = None;
        }
        let own = if is_only {
            window
        } else {
            let moved = self.layout.move_tab(tab, None, size);
            let Some((own, _)) = moved.ok().and_then(|()| self.layout.find_tab(tab)) else {
                return;
            };
            own
        };
        let Some(from) = self.screens.get(&window).map(|screen| screen.id) else {
            return;
        };
        // The new window has to exist before it can hang at the pointer.
        if self.open_screens().is_err() {
            return;
        }
        let place = if is_only {
            (at.0 as i32, at.1.max(4.0) as i32)
        } else {
            (60, BAR / 2)
        };
        if let Some(screen) = self.screens.get(&own)
            && self.desk.drag_window(from, screen.id, place)
        {
            self.drag = Some(Dragged {
                what: What::Tab(tab),
                target: None,
            });
        }
    }

    /// Show where it would go, if it can.
    fn aim(&mut self, target: Option<(WindowNo, Target)>) {
        let Some(drag) = self.drag else { return };
        let target = target.filter(|&(window, target)| {
            let mut after = self.layout.clone();
            put(&mut after, drag.what, window, target)
        });
        self.drag = Some(Dragged { target, ..drag });
    }

    fn drop_it(&mut self) {
        if let Some(Dragged {
            what,
            target: Some((window, target)),
        }) = self.drag.take()
        {
            put(&mut self.layout, what, window, target);
        }
    }

    pub(crate) fn on_drag(&mut self, event: DragEvent) {
        match event {
            DragEvent::Over(id, x, y) => {
                let screen = self.screens.iter().find(|(_, screen)| screen.id == id);
                let target = screen.and_then(|(&window, screen)| {
                    Some((window, chrome::target(&screen.places, (x, y))?))
                });
                self.aim(target);
            }
            DragEvent::Out => self.aim(None),
            DragEvent::Dropped => self.drop_it(),
            DragEvent::Ended => self.drag = None,
        }
    }

    fn on_down(&mut self, window: WindowNo, button: u32, time: u32) {
        let Some(screen) = self.screens.get(&window) else {
            return;
        };
        let (Some(at), id) = (screen.pointer, screen.id) else {
            return;
        };
        let spot = self.spot(window, at);
        // This click only closes them, wherever it goes.
        if self.close_every_popup() {
            return;
        }
        let last = self
            .screens
            .get_mut(&window)
            .and_then(|it| it.last_click.take());
        let is_double = last.is_some_and(|(before, then, from)| {
            let is_near = (at.0 - from.0).hypot(at.1 - from.1) <= MOVES_AFTER;
            before == spot && is_near && time.wrapping_sub(then) <= DOUBLE
        });
        let holds = self.screens.get(&window).and_then(|screen| screen.holds);
        if let (Some(pane), Some(button)) = (holds, button_of(button)) {
            // Another button in the same app, wherever the pointer is now.
            return self.on_app_down(window, pane, button, 1);
        }
        match (button, &spot) {
            (LEFT, _) => {}
            (MIDDLE, Spot::Tab(tab) | Spot::CloseTab(tab)) => return self.close_tab(*tab),
            (RIGHT, Spot::Bar | Spot::Tab(_)) => return self.desk.show_menu(id, at),
            (_, Spot::Title(pane)) => {
                self.layout.focus_pane(*pane);
                return;
            }
            (_, Spot::Pane(pane)) => {
                self.layout.focus_pane(*pane);
                if let Some(number) = button_of(button) {
                    self.on_app_down(window, *pane, number, 1);
                }
                if button == MIDDLE && self.panes.contains_key(pane) {
                    self.paste(*pane, Kept::Marked);
                }
                return;
            }
            _ => return,
        }
        let mut press = None;
        match &spot {
            Spot::Edge(edge) => self.desk.resize_window(id, *edge),
            Spot::Bar if is_double => self.toggle_maximized(window),
            Spot::Bar => self.desk.move_window(id),
            Spot::Title(pane) if is_double => self.toggle_fullscreen(*pane),
            Spot::Title(pane) => {
                self.layout.focus_pane(*pane);
                press = Some(Press::Title(*pane, at));
            }
            Spot::Pane(pane) => {
                self.layout.focus_pane(*pane);
                let place = self.place_in(window, *pane, at);
                let open = self.panes.get_mut(pane);
                press = place
                    .zip(open)
                    .and_then(|(place, open)| open.take_bar(*pane, None, place, Instant::now()))
                    .map(Press::Bar);
                if press.is_none() {
                    self.on_app_down(window, *pane, (0, 1), if is_double { 2 } else { 1 });
                }
            }
            Spot::Tab(tab) => {
                self.layout.show_tab(*tab);
                press = Some(Press::Tab(*tab, at));
            }
            // What cannot be pressed now cannot be released later either.
            Spot::Prompt(control) => {
                let control = control.filter(|control| self.takes_press(*control));
                press = control.map(|_| Press::Click(spot.clone()));
            }
            Spot::Border(way, direction) => press = Some(Press::Border(way.clone(), *direction)),
            Spot::Nothing => {}
            _ => press = Some(Press::Click(spot.clone())),
        }
        if let Some(screen) = self.screens.get_mut(&window) {
            screen.press = press;
            screen.last_click = (!is_double).then_some((spot, time, at));
        }
    }

    fn on_up(&mut self, window: WindowNo) {
        let Some(screen) = self.screens.get_mut(&window) else {
            return;
        };
        let (press, hover) = (screen.press.take(), screen.hover.clone());
        match press {
            Some(Press::Click(spot)) if spot == hover => self.on_click(window, spot),
            Some(Press::Title(..)) => self.drop_it(),
            _ => {}
        }
    }

    pub(crate) fn on_click(&mut self, window: WindowNo, spot: Spot) {
        match spot {
            Spot::CloseTab(tab) => self.close_tab(tab),
            Spot::NewTab => {
                let at = self.layout.window(window).map_or(0, |it| it.active + 1);
                _ = self.open_page(Place::Tab(window, at));
            }
            Spot::Minimize => {
                if let Some(screen) = self.screens.get(&window) {
                    self.desk.minimize(screen.id);
                }
            }
            Spot::Maximize => self.toggle_maximized(window),
            Spot::Close => self.close_window(window),
            Spot::ClosePane(pane) => self.close_pane(pane),
            Spot::FullPane(pane) => self.toggle_fullscreen(pane),
            Spot::Status(pane) => self.open_status(pane),
            Spot::Banner => self.layout.leave_fullscreen(window),
            Spot::Prompt(Some(control)) => self.press_prompt(control),
            Spot::Line(pane, line) => {
                self.layout.focus_pane(pane);
                self.click_line(pane, line);
            }
            _ => {}
        }
    }

    pub(crate) fn close_tab(&mut self, tab: TabNo) {
        let Some((window, at)) = self.layout.find_tab(tab) else {
            return;
        };
        let it = &self.layout.windows()[&window];
        if it.tabs.len() == 1 {
            return self.close_window(window);
        }
        for pane in it.tabs[at].root.panes() {
            self.close_pane(pane);
        }
    }

    fn toggle_maximized(&mut self, window: WindowNo) {
        if let Some(screen) = self.screens.get(&window) {
            self.desk
                .set_maximized(screen.id, !screen.state.is_maximized);
        }
    }

    pub(crate) fn toggle_fullscreen(&mut self, pane: PaneNo) {
        let window = self.layout.find(pane).map(|(window, _)| window);
        if window.is_some() && window == self.asks_in() {
            // The title bar has to stay visible.
            return;
        }
        let is_full = window
            .and_then(|window| self.layout.window(window))
            .is_some_and(|window| window.fullscreen == Some(pane));
        self.layout.set_fullscreen(pane, !is_full);
    }

    /// A place of a window, from the corner of what a pane shows.
    pub(crate) fn place_in(
        &self,
        window: WindowNo,
        pane: PaneNo,
        at: (f64, f64),
    ) -> Option<(f64, f64)> {
        let mut panes = self.screens.get(&window)?.places.panes.iter();
        let content = panes.find(|it| it.pane == pane)?.content;
        Some((at.0 - f64::from(content.x), at.1 - f64::from(content.y)))
    }

    fn on_wheel(&mut self, window: WindowNo, turn: Turn) {
        let Some(screen) = self.screens.get(&window) else {
            return;
        };
        let Some((x, at_y)) = screen.pointer else {
            return;
        };
        if self.prompt_spot(window, (x, at_y)).is_some() {
            let step = if turn.has_fingers {
                1.0
            } else {
                WHEEL_STEP / Turn::STEP
            };
            if let Some(asked) = &mut self.asked {
                asked.question.scroll(turn.y * step);
            }
            return;
        }
        let mut panes = screen.places.panes.iter();
        let Some(it) = panes.find(|it| it.content.contains(x, at_y)) else {
            return;
        };
        if let Some(page) = self.pages.get_mut(&it.pane) {
            let last = chrome::last_first_line(it.content.height, page.lines.len());
            page.wheel += turn.y / WHEEL_LINE;
            let lines = page.wheel.trunc();
            page.wheel -= lines;
            page.first = page.first.saturating_add_signed(lines as isize).min(last);
            return;
        }
        let place = (x - f64::from(it.content.x), at_y - f64::from(it.content.y));
        self.turn(it.pane, None, place, turn);
    }

    /// The user scrolls at this place of a pane, or of one of its popups.
    pub(crate) fn turn(&mut self, pane: PaneNo, popup: Option<u32>, place: (f64, f64), turn: Turn) {
        let Some(open) = self.panes.get_mut(&pane) else {
            return;
        };
        let layer = open
            .scrolled_at(popup, place)
            .filter(|_| turn.y != 0.0 || turn.x == 0.0);
        let Some(scroll) = layer.and_then(|layer| open.scrolls.get_mut(&layer)) else {
            if (turn.x, turn.y) != (0.0, 0.0) {
                let scale = if turn.has_fingers {
                    1.0
                } else {
                    WHEEL_STEP / Turn::STEP
                };
                let (dx, dy) = ((turn.x * scale) as f32, (turn.y * scale) as f32);
                self.tell_pointer_at(pane, popup, place, PointerKind::Wheel { dx, dy });
            }
            return;
        };
        let (scroller, now) = (&mut scroll.scroller, Instant::now());
        if turn.has_fingers {
            if turn.y != 0.0 {
                scroller.drag(turn.y, now);
            }
            if turn.is_over {
                scroller.let_go(now);
            }
        } else {
            // The larger the list, the further a step goes, as in other programs of the desktop.
            let step = scroller.view().powf(2.0 / 3.0);
            scroller.wheel(turn.y / Turn::STEP * step, now);
        }
    }
}

/// Returns false if there is no space for it.
fn put(layout: &mut crate::layout::Layout, what: What, window: WindowNo, target: Target) -> bool {
    let size = crate::service::FIRST_SIZE;
    let done = match (what, target) {
        (What::Tab(tab), Target::Tab(at)) => layout.move_tab(tab, Some((window, at)), size),
        (What::Pane(pane), Target::Tab(at)) => layout.move_pane(pane, Place::Tab(window, at), size),
        (What::Pane(pane), Target::Beside(other, side)) => {
            layout.move_pane(pane, Place::Beside(other, side), size)
        }
        (What::Tab(tab), Target::Beside(other, side)) => {
            let Some((from, at)) = layout.find_tab(tab) else {
                return false;
            };
            // A tab with several panes stays a tab.
            let Node::Pane(pane) = layout.windows()[&from].tabs[at].root else {
                return false;
            };
            layout.move_pane(pane, Place::Beside(other, side), size)
        }
    };
    done.is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_edges_of_a_window_are_around_it() {
        let size = (800, 600);
        assert_eq!(edge(size, (0.0, 0.0)), None);
        assert_eq!(edge(size, (799.9, 599.9)), None);
        for (at, expected) in [
            ((-1.0, 300.0), Edge::Left),
            ((800.0, 300.0), Edge::Right),
            ((400.0, -0.1), Edge::Top),
            ((400.0, 607.0), Edge::Bottom),
            ((-3.0, 10.0), Edge::TopLeft),
            ((790.0, -3.0), Edge::TopRight),
            ((10.0, 601.0), Edge::BottomLeft),
            ((803.0, 595.0), Edge::BottomRight),
        ] {
            assert_eq!(edge(size, at), Some(expected), "{at:?}");
        }
    }
}
