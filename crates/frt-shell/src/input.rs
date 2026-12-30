//! What the user does with tabs, borders and windows. Input for apps comes with phase E.

use std::time::Instant;

use crate::chrome::{self, Spot, Target};
use crate::desk::{DragEvent, Edge, PointerEvent, Turn};
use crate::layout::{BAR, Direction, Node, PaneNo, Place, TabNo, WindowNo};
use crate::screen::Held;
use crate::service::Service;

const LEFT: u32 = 0x110;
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
    fn spot(&self, window: WindowNo, at: (f64, f64)) -> Spot {
        let (Some(screen), Some(it)) = (self.screens.get(&window), self.layout.window(window))
        else {
            return Spot::Nothing;
        };
        if let Some(edge) = edge(it.size, at) {
            return Spot::Edge(edge);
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
            PointerEvent::Up(LEFT) => self.on_up(window),
            PointerEvent::Up(_) => {}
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
            None => self.desk.set_pointer(Self::pointer_for(&spot)),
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
        let last = self
            .screens
            .get_mut(&window)
            .and_then(|it| it.last_click.take());
        let is_double =
            last.is_some_and(|(before, then)| before == spot && time.wrapping_sub(then) <= DOUBLE);
        match (button, &spot) {
            (LEFT, _) => {}
            (MIDDLE, Spot::Tab(tab) | Spot::CloseTab(tab)) => return self.close_tab(*tab),
            (RIGHT, Spot::Bar | Spot::Tab(_)) => return self.desk.show_menu(id, at),
            (_, Spot::Pane(pane) | Spot::Title(pane)) => {
                self.layout.focus_pane(*pane);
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
                    .and_then(|(place, open)| open.take_bar(*pane, place, Instant::now()))
                    .map(Press::Bar);
            }
            Spot::Tab(tab) => {
                self.layout.show_tab(*tab);
                press = Some(Press::Tab(*tab, at));
            }
            Spot::Border(way, direction) => press = Some(Press::Border(way.clone(), *direction)),
            Spot::Nothing => {}
            _ => press = Some(Press::Click(spot.clone())),
        }
        if let Some(screen) = self.screens.get_mut(&window) {
            screen.press = press;
            screen.last_click = (!is_double).then_some((spot, time));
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
        self.desk.set_pointer(Self::pointer_for(&hover));
    }

    fn on_click(&mut self, window: WindowNo, spot: Spot) {
        match spot {
            Spot::CloseTab(tab) => self.close_tab(tab),
            Spot::NewTab => {
                let at = self.layout.window(window).map_or(0, |it| it.active + 1);
                self.open_page(Place::Tab(window, at));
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
            Spot::Banner => self.layout.leave_fullscreen(window),
            Spot::Line(pane, line) => {
                self.layout.focus_pane(pane);
                self.click_line(pane, line);
            }
            _ => {}
        }
    }

    fn close_tab(&mut self, tab: TabNo) {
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

    fn toggle_fullscreen(&mut self, pane: PaneNo) {
        let window = self.layout.find(pane).map(|(window, _)| window);
        let is_full = window
            .and_then(|window| self.layout.window(window))
            .is_some_and(|window| window.fullscreen == Some(pane));
        self.layout.set_fullscreen(pane, !is_full);
    }

    /// A place of a window, from the corner of what a pane shows.
    fn place_in(&self, window: WindowNo, pane: PaneNo, at: (f64, f64)) -> Option<(f64, f64)> {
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
        let Some(open) = self.panes.get_mut(&it.pane) else {
            return;
        };
        let Some(layer) = open.scrolled_at(place) else {
            return;
        };
        let Some(scroll) = open.scrolls.get_mut(&layer) else {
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
