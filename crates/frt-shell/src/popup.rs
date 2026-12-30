//! Popups of apps: menus and the like, which can leave their window.
//!
//! The desktop decides where one goes, and closes it when the user does something elsewhere. The frame
//! around it is always ours, and it is never larger than its pane. So it cannot be taken for a window,
//! or for a question of the broker.

use std::io;
use std::time::Instant;

use crate::chrome::{self, BACKGROUND, FOCUS_COLOR};
use crate::desk::{BufferKey, Desk, DeskEvent, Kept, Pointer, PointerEvent, SurfaceId, WindowId};
use crate::input::{LEFT, button_of};
use crate::layout::{PaneNo, Rect};
use crate::place::{Area, Shown};
use crate::proto::PointerKind;
use crate::proto::pane::Event;
use crate::screen::{Drawn, Held, whole};
use crate::service::{Open, Service};

const BORDER: i32 = 2;
/// The line that says "Paste".
const LINE: i32 = 32;

pub(crate) struct Popup {
    pub id: u32,
    /// Another popup of the same pane.
    pub parent: Option<u32>,
    /// In the pane, or in what the other popup shows.
    pub anchor: Rect,
    /// Of what the app shows in it.
    pub size: (i32, i32),
    pub pastes: bool,
    /// The app has been told, or has closed it itself.
    pub is_closed: bool,
    window: Option<WindowId>,
    /// Where its pane was when it opened.
    place: Option<(WindowId, Rect)>,
    is_configured: bool,
    is_visible: bool,
    pub layers: Vec<(u32, Option<Shown>)>,
    drawn: Drawn,
    /// From its corner, with the frame.
    pointer: Option<(f64, f64)>,
    /// The app knows that the pointer is over it.
    is_inside: bool,
    /// A button went down in it.
    holds: bool,
    presses_paste: bool,
    bar: Option<Held>,
}

impl Popup {
    pub fn new(id: u32, parent: Option<u32>, anchor: Rect, size: (i32, i32), pastes: bool) -> Self {
        Self {
            id,
            parent,
            anchor,
            size,
            pastes,
            is_closed: false,
            window: None,
            place: None,
            is_configured: false,
            is_visible: false,
            layers: Vec::new(),
            drawn: Drawn::default(),
            pointer: None,
            is_inside: false,
            holds: false,
            presses_paste: false,
            bar: None,
        }
    }

    /// Where the app shows something, from the corner of the popup.
    fn content(&self) -> Rect {
        let line = if self.pastes { LINE } else { 0 };
        Rect::new(BORDER, BORDER + line, self.size.0, self.size.1)
    }

    fn whole_size(&self) -> (i32, i32) {
        let content = self.content();
        (
            content.x + content.width + BORDER,
            content.y + content.height + BORDER,
        )
    }

    /// The place of the pointer, from the corner of what the app shows.
    fn place_in(&self, (x, y): (f64, f64)) -> (f64, f64) {
        let content = self.content();
        (x - f64::from(content.x), y - f64::from(content.y))
    }

    fn is_on_paste(&self) -> bool {
        let line = Rect::new(BORDER, BORDER, self.size.0, LINE);
        self.pastes && self.pointer.is_some_and(|(x, y)| line.contains(x, y))
    }

    pub fn shows(&self, buffer: u64) -> bool {
        self.drawn.shows(buffer)
    }

    pub fn released(&mut self, buffer: u64) {
        self.drawn.released(buffer);
    }
}

impl Open {
    pub(crate) fn has_popup(&self) -> bool {
        self.popups.iter().any(|popup| !popup.is_closed)
    }

    pub(crate) fn popup(&self, id: u32) -> Option<&Popup> {
        self.popups.iter().find(|popup| popup.id == id)
    }

    fn popup_mut(&mut self, id: u32) -> Option<&mut Popup> {
        self.popups.iter_mut().find(|popup| popup.id == id)
    }

    /// Whether this popup is the other one, or in it.
    fn is_in_popup(&self, id: u32, other: u32) -> bool {
        let mut at = Some(id);
        while let Some(id) = at {
            if id == other {
                return true;
            }
            at = self.popup(id).and_then(|popup| popup.parent);
        }
        false
    }

    /// Close these popups and tell the app. What it still draws into them, nobody sees.
    pub(crate) fn close_popups(&mut self, desk: &mut Desk, is_it: impl Fn(&Self, u32) -> bool) {
        // The last one was opened from one before it, and has to go first.
        for at in (0..self.popups.len()).rev() {
            let id = self.popups[at].id;
            if self.popups[at].is_closed || !is_it(self, id) {
                continue;
            }
            let popup = &mut self.popups[at];
            popup.is_closed = true;
            popup.is_visible = false;
            if let Some(window) = popup.window.take() {
                desk.close_window(window);
            }
            for buffer in std::mem::take(&mut popup.drawn).buffers() {
                desk.remove_buffer(BufferKey::Own(buffer));
            }
            let has_held = popup.holds;
            for (layer, _) in std::mem::take(&mut popup.layers) {
                if let Some(scroll) = self.scrolls.get_mut(&layer) {
                    (scroll.gap, scroll.bar) = (None, None);
                }
            }
            if has_held {
                self.buttons = 0;
            }
            self.hears(Event::PopupClosed { id });
        }
    }

    pub(crate) fn close_all_popups(&mut self, desk: &mut Desk) {
        self.close_popups(desk, |_, _| true);
    }

    /// All but this one, and those from which it was opened.
    pub(crate) fn close_other_popups(&mut self, desk: &mut Desk, stays: Option<u32>) {
        self.close_popups(desk, |open, id| {
            stays.is_none_or(|stays| !open.is_in_popup(stays, id))
        });
    }

    /// The app does not need it anymore. Returns false if there is none with this number.
    pub(crate) fn forget_popup(&mut self, desk: &mut Desk, id: u32) -> bool {
        let Some(at) = self.popups.iter().position(|popup| popup.id == id) else {
            return false;
        };
        self.close_popups(desk, |open, other| {
            other != id && open.is_in_popup(other, id)
        });
        if !self.popups[at].is_closed {
            // Whoever closes it knows that already.
            self.close_popups(desk, |_, other| other == id);
            self.input.pop_back();
        }
        self.popups.remove(at);
        for layer in self.pane.close_popup(id) {
            self.moved.remove(&layer.id);
            if self.changed.remove(&layer.id).is_some() {
                self.release_layer(&layer.content);
            }
        }
        true
    }

    /// Nobody will ever see what the app has drawn into a closed popup, so it gets the buffers back.
    fn drop_unseen(&mut self) {
        let changed: Vec<_> = self.changed.keys().copied().collect();
        for id in changed {
            let layers = self.pane.layers();
            let root = crate::pane::root_of(layers, id);
            let is_closed = |id| self.popup(id).is_none_or(|popup| popup.is_closed);
            if root.is_some_and(is_closed) {
                self.changed.remove(&id);
                if let Some(layer) = self.pane.layers().get(&id).cloned() {
                    self.release_layer(&layer.content);
                }
            }
        }
    }

    fn release_layer(&mut self, content: &crate::proto::Content) {
        if let crate::proto::Content::Pixels { buffer, .. } = content {
            self.release(*buffer);
        }
    }
}

impl Service {
    /// Bring the popups of a pane up to date, which is at this place of its window.
    pub(crate) fn update_popups(
        &mut self,
        number: PaneNo,
        open: &mut Open,
        window: WindowId,
        place: Rect,
        scale: f64,
    ) -> io::Result<()> {
        if open.popups.is_empty() {
            return Ok(());
        }
        let has_moved = |popup: &Popup| popup.place.is_some_and(|at| at != (window, place));
        if open.popups.iter().any(has_moved) {
            open.close_all_popups(&mut self.desk);
        }
        open.drop_unseen();
        // From the first one, so that each parent is there before those in it.
        for at in 0..open.popups.len() {
            let popup = &open.popups[at];
            if popup.is_closed {
                continue;
            }
            if popup.window.is_none() {
                let (parent, corner) = match popup.parent {
                    None => (Some(window), place),
                    Some(parent) => {
                        let parent = open.popup(parent).filter(|parent| parent.is_visible);
                        let corner = parent.map_or(place, Popup::content);
                        (parent.and_then(|parent| parent.window), corner)
                    }
                };
                let Some(parent) = parent else { continue };
                let anchor = Area {
                    x: corner.x + popup.anchor.x,
                    y: corner.y + popup.anchor.y,
                    width: popup.anchor.width,
                    height: popup.anchor.height,
                };
                let (size, is_below) = (popup.whole_size(), popup.parent.is_none());
                let new = self.desk.open_popup(parent, anchor, size, is_below)?;
                let popup = &mut open.popups[at];
                (popup.window, popup.place) = (new, Some((window, place)));
                continue;
            }
            self.update_popup(number, open, at, scale)?;
        }
        Ok(())
    }

    fn update_popup(
        &mut self,
        number: PaneNo,
        open: &mut Open,
        at: usize,
        scale: f64,
    ) -> io::Result<()> {
        let popup = &mut open.popups[at];
        let (id, size, content) = (popup.id, popup.size, popup.content());
        let Some(window) = popup.window.filter(|_| popup.is_configured) else {
            return Ok(());
        };
        let is_empty = !(open.pane.layers().values()).any(|layer| layer.parent == Some(id));
        if is_empty && !popup.is_visible {
            // An empty frame would only flicker.
            return Ok(());
        }
        let surface = SurfaceId::Popup(number, id);
        let mut has_changed = false;
        if !popup.is_visible {
            popup.is_visible = true;
            let whole_size = popup.whole_size();
            self.desk
                .set_window(window, whole_size, false, FOCUS_COLOR)?;
            let shown = Some(whole(content, (1.0, 1.0)));
            self.desk.fill(surface, window, shown, BACKGROUND)?;
            has_changed = true;
        }
        if popup.pastes {
            let mut strip = chrome::paste_line((size.0, LINE), popup.is_on_paste());
            (strip.place.x, strip.place.y) = (BORDER, BORDER);
            let mut drawn = std::mem::take(&mut popup.drawn);
            let mut order = vec![surface];
            let done = self.update_strips(vec![strip], window, scale, &mut drawn, &mut order);
            popup.drawn = drawn;
            has_changed |= done?;
        }
        let next = (!self.desk.waits_for_frame(window)).then(Instant::now);
        let mut layers = std::mem::take(&mut open.popups[at].layers);
        let done = self.show_layers(number, open, window, Some(id), size, next, &mut layers);
        let is_moving = open.is_moving(&layers);
        open.popups[at].layers = layers;
        has_changed |= done?;
        if is_moving && self.desk.want_frame(window) {
            has_changed = true;
        }
        if has_changed || self.desk.has_changes(window) {
            self.desk.commit(window);
        }
        Ok(())
    }

    /// The desktop says something about a window that is not in the layout.
    pub(crate) fn on_popup(&mut self, window: WindowId, event: DeskEvent) {
        let found = self.panes.iter_mut().find_map(|(&number, open)| {
            let mut popups = open.popups.iter_mut();
            let popup = popups.find(|popup| popup.window == Some(window))?;
            Some((number, popup))
        });
        let Some((pane, popup)) = found else { return };
        let id = popup.id;
        match event {
            DeskEvent::Configure { .. } => popup.is_configured = true,
            DeskEvent::Frame(_) => self.desk.frame_came(window),
            DeskEvent::Close(_) => {
                if let Some(open) = self.panes.get_mut(&pane) {
                    open.close_popups(&mut self.desk, |open, other| open.is_in_popup(other, id));
                }
            }
            DeskEvent::Pointer(_, event) => self.on_popup_pointer(pane, id, event),
            _ => {}
        }
    }

    /// Close all popups. Returns whether there was one.
    pub(crate) fn close_every_popup(&mut self) -> bool {
        let mut has_closed = false;
        for open in self.panes.values_mut().filter(|open| open.has_popup()) {
            open.close_all_popups(&mut self.desk);
            has_closed = true;
        }
        has_closed
    }

    fn on_popup_pointer(&mut self, pane: PaneNo, id: u32, event: PointerEvent) {
        let Some(open) = self.panes.get_mut(&pane) else {
            return;
        };
        let cursor = open.cursor.clone();
        let Some(popup) = open.popup_mut(id) else {
            return;
        };
        if let PointerEvent::At(x, y) = event {
            popup.pointer = Some((x, y));
        }
        let is_on_paste = popup.is_on_paste();
        let content = popup.content();
        let is_over = popup.pointer.is_some_and(|(x, y)| content.contains(x, y));
        let place = popup.pointer.map(|at| popup.place_in(at));
        let Some(place) = place else { return };
        let tell = |service: &mut Self, kind| service.tell_pointer_at(pane, Some(id), place, kind);
        match event {
            PointerEvent::At(..) => {
                if let Some(held) = popup.bar {
                    open.move_bar(held, place.1, Instant::now());
                    return;
                }
                let is_inside = is_over || popup.holds;
                let was_inside = std::mem::replace(&mut popup.is_inside, is_inside);
                self.desk.set_pointer(if is_inside {
                    Pointer::App(cursor)
                } else {
                    Pointer::Arrow
                });
                match (was_inside, is_inside) {
                    (false, true) => tell(self, PointerKind::Enter),
                    (true, true) => tell(self, PointerKind::Move),
                    (true, false) => tell(self, PointerKind::Leave),
                    (false, false) => {}
                }
            }
            PointerEvent::Left => {
                (popup.presses_paste, popup.bar) = (false, None);
                let holds = std::mem::take(&mut popup.holds);
                let was_inside = std::mem::take(&mut popup.is_inside);
                if holds {
                    self.let_popup_buttons_go(pane, id, place);
                }
                if was_inside {
                    self.tell_pointer_at(pane, Some(id), place, PointerKind::Leave);
                }
                if let Some(popup) = self.panes.get_mut(&pane).and_then(|it| it.popup_mut(id)) {
                    popup.pointer = None;
                }
            }
            PointerEvent::Down(code, _) => {
                if is_on_paste {
                    popup.presses_paste = code == LEFT;
                    return;
                }
                let Some((button, bit)) = button_of(code).filter(|_| is_over) else {
                    return;
                };
                if code == LEFT
                    && let Some(held) = open.take_bar(pane, Some(id), place, Instant::now())
                {
                    if let Some(popup) = open.popup_mut(id) {
                        popup.bar = Some(held);
                    }
                    return;
                }
                if let Some(popup) = open.popup_mut(id) {
                    popup.holds = true;
                }
                open.buttons |= bit;
                open.acted();
                tell(self, PointerKind::Down { button, clicks: 1 });
            }
            PointerEvent::Up(code) => {
                popup.bar = None;
                if std::mem::take(&mut popup.presses_paste) && is_on_paste {
                    open.acted();
                    open.close_all_popups(&mut self.desk);
                    self.paste(pane, Kept::Clipboard);
                    return;
                }
                let Some((button, bit)) = button_of(code).filter(|_| popup.holds) else {
                    return;
                };
                if open.buttons & bit == 0 {
                    return;
                }
                open.buttons &= !bit;
                let is_last = open.buttons == 0;
                if let Some(popup) = open.popup_mut(id).filter(|_| is_last) {
                    popup.holds = false;
                }
                tell(self, PointerKind::Up { button });
            }
            PointerEvent::Wheel(turn) => {
                if is_over {
                    self.turn(pane, Some(id), place, turn);
                }
            }
        }
    }

    fn let_popup_buttons_go(&mut self, pane: PaneNo, id: u32, place: (f64, f64)) {
        for (button, bit) in [(0, 1), (1, 4), (2, 2), (3, 8), (4, 16)] {
            if let Some(open) = self.panes.get_mut(&pane)
                && open.buttons & bit != 0
            {
                open.buttons &= !bit;
                self.tell_pointer_at(pane, Some(id), place, PointerKind::Up { button });
            }
        }
    }
}

/// Cut an anchor to the part that is really there. It has at least one point.
pub(crate) fn cut_anchor(anchor: &crate::proto::Rect, size: (i32, i32)) -> Rect {
    let part = |from: f64, length: f64, all: i32| {
        let end = f64::from(all.max(1));
        let start = from.clamp(0.0, end - 1.0).floor();
        let stop = (from + length).clamp(start + 1.0, end).ceil();
        (start as i32, (stop - start) as i32)
    };
    let (x, width) = part(anchor.x, anchor.width, size.0);
    let (y, height) = part(anchor.y, anchor.height, size.1);
    Rect::new(x, y, width, height)
}
