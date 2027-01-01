//! Brings the desktop to what the [`Layout`](crate::layout::Layout) and the panes say.
//!
//! It compares with what the desktop has already, so nothing is sent twice, and a window in which
//! nothing has changed is left alone. Each window changes all at once.

use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};
use std::io;
use std::mem;
use std::time::{Duration, Instant};

use frt_ui::LayerBuffer;

use crate::chrome::{self, BACKGROUND, Named, Part, Spot, Strip};
use crate::clock::Clock;
use crate::desk::{BufferKey, Pointer, SurfaceId, WindowId, WindowState};
use crate::layout::{Arranged, BAR, PaneNo, Placed, Rect, WindowNo};
use crate::pane::{Size, root_of};
use crate::place::{Area, Shown, arrange};
use crate::proto::{Content, PixelRect};
use crate::scroll::{Content as Rows, Scroller};
use crate::service::{Lines, Open, Scrolled, Seen, Service, Shape, Still};
use crate::still::{Source, reduce};

/// How long a pane that covers the screen shows whose it is.
const BANNER_TIME: Duration = Duration::from_secs(3);
/// Black that lets a third of what is behind it through.
const SHADE_COLOR: u32 = 0xaa00_0000;
/// Half red, green and blue: it is multiplied by its opacity.
const TARGET_COLOR: u32 = 0x8075_5031;

/// A strip as the desktop has it.
struct Painted {
    strip: Strip,
    scale: f64,
    buffer: u64,
}

/// A buffer of ours. They are used again, because tabs and titles keep their size mostly.
pub(crate) struct Own {
    size: Size,
    /// The desktop may still read it.
    is_used: bool,
}

/// What we have drawn ourselves in a window.
#[derive(Default)]
pub(crate) struct Drawn {
    strips: HashMap<Part, Painted>,
    buffers: HashMap<u64, Own>,
}

impl Drawn {
    pub fn released(&mut self, buffer: u64) {
        if let Some(own) = self.buffers.get_mut(&buffer) {
            own.is_used = false;
        }
    }

    /// Whether this buffer may be needed again.
    pub fn shows(&self, buffer: u64) -> bool {
        self.buffers.contains_key(&buffer)
    }

    pub fn buffers(self) -> impl Iterator<Item = u64> {
        self.buffers.into_keys()
    }
}

/// A window of the layout on the desktop.
pub(crate) struct Screen {
    pub id: WindowId,
    pub state: WindowState,
    pub scale: f64,
    pub clock: Clock,
    /// When the picture will be seen that is put together now.
    next_picture: Instant,
    /// Its size when it is neither maximized nor in fullscreen.
    pub floating: (i32, i32),
    is_configured: bool,
    /// The desktop waits for a commit, for example after a new size.
    needs_commit: bool,
    title: String,
    min_size: (i32, i32),
    /// Size, edges.
    body: Option<((i32, i32), bool)>,
    pub drawn: Drawn,
    /// The page with a question of the broker. It is in front of everything else.
    pub asks: Drawn,
    frames: HashMap<PaneNo, (Rect, u32)>,
    contents: HashMap<PaneNo, Rect>,
    target: Option<Rect>,
    /// The part that is dark while the user is asked something.
    shade: Option<Rect>,
    order: Vec<SurfaceId>,
    /// Whether the desktop was asked for fullscreen, and whether it has done that.
    asked_full: bool,
    was_full: bool,
    pub banner_until: Option<Instant>,
    /// The pointer is at the upper edge, where the banner comes back.
    pub wants_banner: bool,
    pub places: Arranged,
    pub hover: Spot,
    pub pointer: Option<(f64, f64)>,
    pub press: Option<crate::input::Press>,
    pub last_click: Option<(Spot, u32, (f64, f64))>,
    /// The app that knows the pointer is over it.
    pub inside: Option<PaneNo>,
    /// The app in which a button went down. It hears of the pointer until all of them are up.
    pub holds: Option<PaneNo>,
}

impl Screen {
    fn new(id: WindowId, size: (i32, i32)) -> Self {
        Self {
            id,
            state: WindowState::default(),
            scale: 1.0,
            clock: Clock::default(),
            next_picture: Instant::now(),
            floating: size,
            is_configured: false,
            needs_commit: false,
            title: String::new(),
            min_size: (0, 0),
            body: None,
            drawn: Drawn::default(),
            asks: Drawn::default(),
            frames: HashMap::new(),
            contents: HashMap::new(),
            target: None,
            shade: None,
            order: Vec::new(),
            asked_full: false,
            was_full: false,
            banner_until: None,
            wants_banner: false,
            places: Arranged::default(),
            hover: Spot::Nothing,
            pointer: None,
            press: None,
            last_click: None,
            inside: None,
            holds: None,
        }
    }

    pub fn on_configure(&mut self, state: WindowState) {
        self.state = state;
        self.is_configured = true;
        // The desktop waits for an answer to each of them.
        self.needs_commit = true;
    }

    /// The desktop has ended the fullscreen that we had asked for.
    pub fn has_left_fullscreen(&mut self) -> bool {
        let has_left = self.asked_full && self.was_full && !self.state.is_fullscreen;
        self.was_full = self.state.is_fullscreen;
        if has_left {
            self.asked_full = false;
        }
        has_left
    }

    /// Whether the desktop has a question of the broker in this window.
    pub fn shows_prompt(&self) -> bool {
        self.shade.is_some()
    }

    pub fn next_time(&self) -> Option<Instant> {
        self.banner_until
    }
}

pub(crate) fn whole(place: Rect, source: (f64, f64)) -> Shown {
    Shown {
        place: Area {
            x: place.x,
            y: place.y,
            width: place.width,
            height: place.height,
        },
        source: Area {
            x: 0.0,
            y: 0.0,
            width: source.0,
            height: source.1,
        },
    }
}

impl Scrolled {
    /// The next picture will be another one, without the app. Fingers that have just moved it probably
    /// do so again. If the picture did not wait for the desktop, one of the app could come in between,
    /// and the content would stand still in it.
    fn is_moving(&self) -> bool {
        self.has_moved || self.scroller.is_moving() || self.scroller.visible() != self.offset
    }
}

const ONE_PIXEL: Area<f64> = Area {
    x: 0.0,
    y: 0.0,
    width: 1.0,
    height: 1.0,
};
/// Grey that lets half of what is behind it through, so it is visible on every background.
const BAR_COLOR: u32 = 0x8040_4040;
/// In points. The hand may miss the bar by a little.
const BAR_WIDTH: i32 = 6;
const BAR_SPACE: i32 = 2;
const BAR_HAND: i32 = 14;
const SMALLEST_BAR: f64 = 24.0;

/// Where the bar can be, from the upper edge of a list that is visible here.
fn track(place: Area<i32>) -> (i32, f64) {
    let length = place.height - 2 * BAR_SPACE;
    (place.y + BAR_SPACE, f64::from(length))
}

fn bar_place(scroller: &Scroller, place: Area<i32>) -> Option<Area<i32>> {
    let (top, track) = track(place);
    if track < 2.0 * SMALLEST_BAR || place.width < 4 * BAR_WIDTH {
        return None;
    }
    let (at, length) = scroller.bar(track, SMALLEST_BAR)?;
    Some(Area {
        x: place.x + place.width - BAR_WIDTH - BAR_SPACE,
        y: top + at.round() as i32,
        width: BAR_WIDTH,
        height: length.round() as i32,
    })
}

/// A line in the middle of each row, about as high as small letters.
fn paint_lines(memory: &mut [u8], row: f64) {
    for (y, pixel) in memory.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let at = ((y as f64 + 0.5) / row).fract();
        let is_line = (0.36..0.64).contains(&at);
        *pixel = if is_line {
            [0x20, 0x20, 0x20, 0x40]
        } else {
            [0; 4]
        };
    }
}

/// The user holds the bar of a list.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Held {
    pub pane: PaneNo,
    pub layer: u32,
    /// From the upper end of the bar to the pointer.
    from: f64,
}

impl Open {
    /// All surfaces from behind to the front. The lines are right in front of the layer to which they
    /// belong, and the bar is in front of everything in it.
    fn order(&self, number: PaneNo, shown: &[(u32, Option<Shown>)]) -> Vec<SurfaceId> {
        let layers = self.pane.layers();
        let mut order = Vec::with_capacity(shown.len());
        // The lists in which the current layer is.
        let mut around: Vec<u32> = Vec::new();
        let is_within = |mut layer: u32, list: u32| {
            while let Some(parent) = layers.get(&layer).and_then(|it| it.parent) {
                if parent == list {
                    return true;
                }
                layer = parent;
            }
            false
        };
        let bar = |list| SurfaceId::Bar(number, list);
        for &(id, _) in shown {
            while let Some(list) = around.pop_if(|list| !is_within(id, *list)) {
                order.push(bar(list));
            }
            order.push(SurfaceId::Layer(number, id));
            if self.scrolls.contains_key(&id) {
                order.push(SurfaceId::Gap(number, id));
                around.push(id);
            }
        }
        order.extend(around.into_iter().rev().map(bar));
        order
    }

    /// The layers of a popup, or of the pane itself.
    fn layers_of(&self, popup: Option<u32>) -> &[(u32, Option<Shown>)] {
        match popup {
            None => &self.layers,
            Some(id) => self.popup(id).map_or(&[], |popup| &popup.layers),
        }
    }

    /// Whether the content of one of these layers is on its way.
    pub(crate) fn is_moving(&self, layers: &[(u32, Option<Shown>)]) -> bool {
        let mut scrolls = layers.iter().filter_map(|(id, _)| self.scrolls.get(id));
        scrolls.any(Scrolled::is_moving)
    }

    /// The user takes the bar of a list at this place of the pane or popup, if there is one. Next to the
    /// bar, it comes to the pointer.
    pub fn take_bar(
        &mut self,
        pane: PaneNo,
        popup: Option<u32>,
        (x, y): (f64, f64),
        now: Instant,
    ) -> Option<Held> {
        let layer = self.scrolled_at(popup, (x, y))?;
        let scroll = self.scrolls.get(&layer)?;
        let bar = scroll.bar?.place;
        let right = f64::from(bar.x + bar.width + BAR_SPACE);
        if x < right - f64::from(BAR_HAND) {
            return None;
        }
        let from = y - f64::from(bar.y);
        let is_on_it = (0.0..f64::from(bar.height)).contains(&from);
        let held = Held {
            pane,
            layer,
            from: if is_on_it {
                from
            } else {
                f64::from(bar.height) / 2.0
            },
        };
        if !is_on_it {
            self.move_bar(held, y, now);
        }
        Some(held)
    }

    pub fn move_bar(&mut self, held: Held, y: f64, now: Instant) {
        let popups = self.popups.iter().flat_map(|popup| &popup.layers);
        let mut layers = self.layers.iter().chain(popups);
        let seen = layers.find(|(layer, _)| *layer == held.layer);
        let place = seen.and_then(|(_, shown)| *shown).map(|shown| shown.place);
        if let (Some(place), Some(scroll)) = (place, self.scrolls.get_mut(&held.layer)) {
            let (top, track) = track(place);
            let at = y - held.from - f64::from(top);
            let offset = scroll.scroller.offset_of_bar(at, track, SMALLEST_BAR);
            scroll.scroller.jump(offset, now);
        }
    }

    /// The layer in front at this place whose content can be moved.
    pub fn scrolled_at(&self, popup: Option<u32>, (x, y): (f64, f64)) -> Option<u32> {
        let is_here = |shown: &Shown| {
            let place = shown.place;
            let is_in = |at: f64, from: i32, length: i32| {
                (0.0..f64::from(length)).contains(&(at - f64::from(from)))
            };
            is_in(x, place.x, place.width) && is_in(y, place.y, place.height)
        };
        let from_front = self.layers_of(popup).iter().rev();
        let here = from_front.filter(|(_, shown)| shown.as_ref().is_some_and(is_here));
        let mut here = here.map(|(id, _)| *id);
        here.find(|id| {
            self.scrolls
                .get(id)
                .is_some_and(|it| it.scroller.can_move())
        })
    }

    /// Bring the moved layers in this popup, or in the pane itself, to what the app has said, and if there
    /// is a new picture, to the time at which it will be seen. Returns whether one of them has moved.
    fn scroll(&mut self, root: Option<u32>, scale: f64, next: Option<Instant>) -> bool {
        let layers = self.pane.layers();
        self.scrolls
            .retain(|id, _| layers.get(id).is_some_and(|layer| layer.scroll.is_some()));
        let mut has_moved = false;
        for (id, layer) in layers
            .iter()
            .filter(|(id, _)| root_of(layers, **id) == root)
        {
            let Some(rows) = &layer.scroll else { continue };
            let view = layer.position.height;
            let moved = self.moved.remove(id).unwrap_or(0.0);
            let scroll = self.scrolls.entry(*id).or_insert_with(|| {
                let rows = Rows {
                    length: rows.length,
                    offset: rows.offset - moved,
                };
                let now = next.unwrap_or_else(Instant::now);
                let scroller = Scroller::new(rows, view, scale, now);
                Scrolled {
                    offset: scroller.visible(),
                    has_moved: false,
                    scroller,
                    wanted: Default::default(),
                    lines: None,
                    gap: None,
                    bar: None,
                }
            });
            scroll.scroller.update(rows.length, moved, view, scale);
            if self.changed.contains_key(id)
                || self.changed.keys().any(|it| is_in(layers, *it, *id))
            {
                let pages = layers.values().filter(|page| page.parent == Some(*id));
                let pages = pages.map(|page| &page.position);
                let parts = pages.map(|at| (at.y, at.y + at.height)).collect();
                scroll.scroller.draw(parts);
            }
            // What the app has moved belongs to its picture, and cannot wait for the next one.
            scroll.offset += moved;
            if let Some(next) = next {
                scroll.scroller.step(next);
                let offset = scroll.scroller.visible();
                scroll.has_moved = offset != scroll.offset;
                has_moved |= scroll.has_moved;
                scroll.offset = offset;
            }
            if let Some(wanted) = scroll.scroller.tell() {
                scroll.wanted.set((self.last_frame, wanted));
            }
        }
        self.moved
            .retain(|id, _| layers.contains_key(id) && root_of(layers, *id) != root);
        has_moved
    }
}

fn is_in(layers: &HashMap<u32, crate::proto::Layer>, layer: u32, parent: u32) -> bool {
    layers
        .get(&layer)
        .is_some_and(|it| it.parent == Some(parent))
}

impl Service {
    pub(crate) fn named(&self, pane: PaneNo) -> Named<'_> {
        if let Some(open) = self.panes.get(&pane) {
            return Named {
                name: &open.slot.name,
                status: (&open.status.0, open.status.1),
                page: None,
            };
        }
        let page = self.pages.get(&pane);
        Named {
            name: page.map_or("", |page| &page.name),
            status: ("", false),
            page: page.map(|page| (&page.lines[..], page.first)),
        }
    }

    /// Bring all windows up to date.
    pub(crate) fn update(&mut self, now: Instant) -> io::Result<()> {
        // Windows that nobody needs anymore. Their panes are gone, or move to another one.
        let gone = self.screens.keys();
        let gone: Vec<_> = gone
            .filter(|number| self.layout.window(**number).is_none())
            .copied()
            .collect();
        for number in gone {
            let id = self.screens[&number].id;
            self.detach_all(|_, open| open.window == Some(id));
            if let Some(screen) = self.screens.remove(&number) {
                self.desk.close_window(id);
                for buffer in screen.drawn.buffers().chain(screen.asks.buffers()) {
                    self.desk.remove_buffer(BufferKey::Own(buffer));
                }
            }
        }
        self.open_screens()?;
        let numbers: Vec<_> = self.layout.windows().keys().copied().collect();
        // A surface cannot move to another window, so each pane leaves the old one first.
        let mut homes = HashMap::new();
        for (number, window) in self.layout.windows() {
            let id = self.screens[number].id;
            let panes = window.arrange().panes.into_iter();
            homes.extend(panes.map(|it| (it.pane, id)));
        }
        self.detach_all(|pane, open| {
            open.window.is_some() && open.window != homes.get(pane).copied()
        });
        numbers
            .into_iter()
            .try_for_each(|number| self.update_window(number, now))
    }

    /// Open each new window. The desktop shows it when it has said how large it is.
    pub(crate) fn open_screens(&mut self) -> io::Result<()> {
        for (&number, window) in self.layout.windows() {
            if let Entry::Vacant(new) = self.screens.entry(number) {
                new.insert(Screen::new(self.desk.open_window("FRT")?, window.size));
            }
        }
        Ok(())
    }

    /// The page with the question of the broker, over everything but the title bar.
    fn update_prompt(
        &mut self,
        number: WindowNo,
        window: &crate::layout::Window,
        screen: &mut Screen,
        order: &mut Vec<SurfaceId>,
        now: Instant,
    ) -> io::Result<bool> {
        let id = screen.id;
        let mut strips = Vec::new();
        let mut shade = None;
        if let Some(asked) = self.asked.as_mut().filter(|it| it.window == Some(number)) {
            let painter = &mut self.painter;
            asked
                .question
                .lay_out(window.size, &mut |text, size, bold| {
                    painter.width(text, size, bold)
                });
            let hover = match (&screen.hover, screen.pointer) {
                (Spot::Prompt(_), Some(at)) => asked.question.control_at(at),
                _ => None,
            };
            strips.push(asked.question.strip(hover, now));
            let (width, height) = window.size;
            shade = Some(Rect::new(0, BAR, width, (height - BAR).max(1)));
        }
        let mut has_changed = false;
        if shade != screen.shade {
            let shown = shade.map(|area| whole(area, (1.0, 1.0)));
            self.desk
                .fill(SurfaceId::Shade(id), id, shown, SHADE_COLOR)?;
            screen.shade = shade;
            has_changed = true;
        }
        if shade.is_some() {
            order.push(SurfaceId::Shade(id));
        }
        let (scale, drawn) = (screen.scale, &mut screen.asks);
        has_changed |= self.update_strips(strips, id, scale, drawn, order)?;
        Ok(has_changed)
    }

    fn waits_for_prompt(&self, number: WindowNo, screen: &Screen) -> bool {
        let asked = self.asked.as_ref();
        let asked = asked.filter(|it| it.window == Some(number));
        screen.state.is_active && asked.is_some_and(|it| it.question.is_unseen())
    }

    fn detach_all(&mut self, is_it: impl Fn(&PaneNo, &Open) -> bool) {
        let mut panes = mem::take(&mut self.panes);
        for (&number, open) in &mut panes {
            if is_it(&number, open) {
                self.detach(number, open);
            }
        }
        self.panes = panes;
    }

    /// The desktop shows the pane no longer. The app does not notice.
    pub(crate) fn detach(&mut self, number: PaneNo, open: &mut Open) {
        open.close_all_popups(&mut self.desk);
        let Some(window) = open.window.take() else {
            return;
        };
        for (layer, _) in open.layers.drain(..) {
            self.desk.remove_surface(SurfaceId::Layer(number, layer));
        }
        for (&layer, scroll) in &mut open.scrolls {
            self.desk.remove_surface(SurfaceId::Gap(number, layer));
            self.desk.remove_surface(SurfaceId::Bar(number, layer));
            (scroll.gap, scroll.bar) = (None, None);
        }
        self.desk.remove_surface(SurfaceId::Still(number));
        self.desk.remove_surface(SurfaceId::Pane(number));
        for screen in self.screens.values_mut().filter(|it| it.id == window) {
            screen.contents.remove(&number);
            screen.needs_commit = true;
        }
        // Nobody will tell when they were seen.
        open.on_the_way.clear();
        open.seen = open.given.clone();
        open.has_frame = false;
    }

    fn update_window(&mut self, number: WindowNo, now: Instant) -> io::Result<()> {
        let (Some(window), Some(mut screen)) = (
            self.layout.window(number).cloned(),
            self.screens.remove(&number),
        ) else {
            return Ok(());
        };
        let done = self.update_screen(number, &window, &mut screen, now);
        self.screens.insert(number, screen);
        done
    }

    fn update_screen(
        &mut self,
        number: WindowNo,
        window: &crate::layout::Window,
        screen: &mut Screen,
        now: Instant,
    ) -> io::Result<()> {
        let id = screen.id;
        // A movement is as even as the pictures, and not as the moments at which we calculate it.
        screen.next_picture = now;
        if let Some(at) = self.desk.now() {
            let rest = screen.clock.next(at).saturating_sub(at);
            screen.next_picture += Duration::from_nanos(rest);
        }
        let title = self.named(window.active_tab().focus).name.to_owned();
        if title != screen.title {
            self.desk.set_title(id, &title);
            screen.title = title;
        }
        let min_size = window.min_size();
        if min_size != screen.min_size {
            self.desk.set_min_size(id, min_size);
            screen.min_size = min_size;
            screen.needs_commit = true;
        }
        let is_full = window.fullscreen.is_some();
        if is_full != screen.asked_full {
            self.desk.set_fullscreen(id, is_full);
            screen.asked_full = is_full;
            screen.banner_until = is_full.then_some(now + BANNER_TIME);
        }
        if !screen.is_configured {
            return Ok(());
        }
        let mut has_changed = mem::take(&mut screen.needs_commit);
        let body = (window.size, screen.state.has_edges());
        if screen.body != Some(body) {
            self.desk.set_window(id, body.0, body.1, BACKGROUND)?;
            screen.body = Some(body);
            has_changed = true;
        }
        screen.places = window.arrange();
        let places = screen.places.clone();
        if let Some(at) = screen.pointer {
            // What is below the pointer may have changed without the pointer.
            screen.hover = self.spot_in(number, window, screen, at);
        }

        let mut order = Vec::new();
        // The frames, behind everything.
        let focus = window.active_tab().focus;
        let mut frames = HashMap::new();
        if !is_full {
            for it in &places.panes {
                let has_focus = screen.state.is_active && it.pane == focus;
                let color = if has_focus {
                    chrome::FOCUS_COLOR
                } else {
                    chrome::FRAME_COLOR
                };
                frames.insert(it.pane, (it.area, color));
            }
        }
        for pane in screen.frames.keys().filter(|it| !frames.contains_key(it)) {
            self.desk.remove_surface(SurfaceId::Frame(*pane));
            has_changed = true;
        }
        for (&pane, frame) in &frames {
            let surface = SurfaceId::Frame(pane);
            if screen.frames.get(&pane) != Some(frame) {
                self.desk
                    .fill(surface, id, Some(whole(frame.0, (1.0, 1.0))), frame.1)?;
                has_changed = true;
            }
            order.push(surface);
        }
        screen.frames = frames;

        // The apps.
        for it in &places.panes {
            if let Some(mut open) = self.panes.remove(&it.pane) {
                let changed = self.update_pane(it, &mut open, screen);
                let popups = self.update_popups(it.pane, &mut open, id, it.content, screen.scale);
                self.panes.insert(it.pane, open);
                popups?;
                has_changed |= changed?;
                order.push(SurfaceId::Pane(it.pane));
            }
        }

        // What we draw ourselves.
        let mut strips = chrome::strips(
            window,
            &places,
            |pane| self.named(pane),
            "",
            screen.state.is_active,
            &screen.hover,
        );
        if screen.banner_until.is_some_and(|until| until <= now) {
            screen.banner_until = None;
        }
        if let Some(pane) = window.fullscreen
            && (screen.banner_until.is_some() || screen.wants_banner)
        {
            strips.push(chrome::banner(
                window.size,
                self.named(pane).name,
                &screen.hover,
            ));
        }
        let (scale, drawn) = (screen.scale, &mut screen.drawn);
        has_changed |= self.update_strips(strips, id, scale, drawn, &mut order)?;

        // Where something would go that is dragged.
        let drag = self.drag.as_ref().and_then(|drag| drag.target);
        let target = drag.filter(|(window, _)| *window == number);
        let target = target.and_then(|(_, target)| chrome::target_area(&places, target));
        if target != screen.target {
            let shown = target.map(|area| whole(area, (1.0, 1.0)));
            self.desk
                .fill(SurfaceId::Target(id), id, shown, TARGET_COLOR)?;
            screen.target = target;
            has_changed = true;
        }
        if self.desk.has_surface(SurfaceId::Target(id)) {
            order.push(SurfaceId::Target(id));
        }
        has_changed |= self.update_prompt(number, window, screen, &mut order, now)?;
        if order != screen.order {
            self.desk.stack(&order);
            screen.order = order;
            has_changed = true;
        }

        // An app that has not drawn for the next picture yet begins at once, so that whatever has
        // changed is in it. All others wait until the desktop has taken it.
        let mut has_to_wait = false;
        for it in &places.panes {
            let Some(open) = self.panes.get_mut(&it.pane) else {
                continue;
            };
            has_to_wait |= open.to_show.is_some() || open.is_moving(&open.layers);
            if !open.wants_frame {
                continue;
            }
            if open.has_frame || screen.state.is_hidden {
                has_to_wait = true;
                continue;
            }
            (open.wants_frame, open.has_frame) = (false, true);
            let seen_at = self.desk.now().map_or(0, |now| screen.clock.next(now));
            open.frame.set((open.pane.ask(), seen_at));
        }
        has_to_wait |= self.waits_for_prompt(number, screen);
        // The desktop answers only to a commit.
        if has_to_wait && self.desk.want_frame(id) {
            has_changed = true;
        }
        if has_changed && let Some(commit) = self.desk.commit(id) {
            for it in &places.panes {
                let Some(open) = self.panes.get_mut(&it.pane) else {
                    continue;
                };
                let offsets = open.scrolls.iter();
                let given = Seen {
                    frame: open.to_show.take().unwrap_or(open.given.frame),
                    offsets: offsets.map(|(layer, it)| (*layer, it.offset)).collect(),
                };
                if given != open.given {
                    open.given = given.clone();
                    open.on_the_way.push((commit, given));
                }
            }
        }
        Ok(())
    }

    /// Returns whether something of it has changed.
    fn update_pane(
        &mut self,
        at: &Placed,
        open: &mut Open,
        screen: &mut Screen,
    ) -> io::Result<bool> {
        let (number, window, place) = (at.pane, screen.id, at.content);
        let shape = Shape {
            size: (place.width.max(1), place.height.max(1)),
            scale: screen.scale,
        };
        if open.shape != Some(shape) {
            open.shape = Some(shape);
            open.configure.set(shape);
        }
        let surface = SurfaceId::Pane(number);
        let mut has_changed = false;
        if open.window != Some(window) {
            open.window = Some(window);
            has_changed = true;
        }
        if screen.contents.insert(number, place) != Some(place) {
            self.desk
                .fill(surface, window, Some(whole(place, (1.0, 1.0))), BACKGROUND)?;
            has_changed = true;
        }
        if let Some(still) = &open.still {
            if open.to_show.is_none_or(|frame| frame <= still.asked) {
                has_changed |= self.show_still(number, still, open, place)?;
                return Ok(has_changed);
            }
            // The app has drawn everything again.
            self.desk.remove_surface(SurfaceId::Still(number));
            self.desk.remove_buffer(still.key);
            open.still = None;
        }

        let stays = |id: &u32| {
            let layer = open.pane.layers().get(id);
            layer.is_some_and(|layer| layer.scroll.is_some())
        };
        for (&layer, scroll) in open.scrolls.iter().filter(|(id, _)| !stays(id)) {
            self.desk.remove_surface(SurfaceId::Gap(number, layer));
            self.desk.remove_surface(SurfaceId::Bar(number, layer));
            if let Some(lines) = scroll.lines {
                self.desk.remove_buffer(BufferKey::Own(lines.buffer));
            }
            has_changed = true;
        }
        // The content moves once for each picture, however often the fingers do.
        let next = (!self.desk.waits_for_frame(window)).then_some(screen.next_picture);
        let mut shown = mem::take(&mut open.layers);
        let done = self.show_layers(number, open, window, None, shape.size, next, &mut shown);
        open.layers = shown;
        has_changed |= done?;
        // Whatever belongs to a popup waits for that.
        let layers = open.pane.layers();
        open.changed.retain(|id, _| root_of(layers, *id).is_some());
        Ok(has_changed || open.to_show.is_some())
    }

    /// Bring the layers of a popup, or of the pane itself, to what the app has said. `seen` is what the
    /// desktop has of them. Returns whether something has changed.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn show_layers(
        &mut self,
        number: PaneNo,
        open: &mut Open,
        window: WindowId,
        root: Option<u32>,
        size: (i32, i32),
        next: Option<Instant>,
        seen: &mut Vec<(u32, Option<Shown>)>,
    ) -> io::Result<bool> {
        let surface = match root {
            None => SurfaceId::Pane(number),
            Some(popup) => SurfaceId::Popup(number, popup),
        };
        let scale = open.shape.map_or(1.0, |shape| shape.scale);
        let mut has_changed = open.scroll(root, scale, next);
        let layers = open.pane.layers();
        let offset = |layer| open.scrolls.get(&layer).map_or(0.0, |it| it.offset);
        let arranged = arrange(layers, root, offset, size);
        let is_there: HashSet<_> = arranged.iter().map(|(layer, _)| *layer).collect();
        for (layer, _) in &*seen {
            if !is_there.contains(layer) {
                self.desk.remove_surface(SurfaceId::Layer(number, *layer));
                has_changed = true;
            }
        }
        let before: HashMap<_, _> = seen.iter().copied().collect();
        let mut has_new = false;
        // The desktop never gets these, so it will not release them.
        let mut unseen = Vec::new();
        for (id, shown) in &arranged {
            let layer_surface = SurfaceId::Layer(number, *id);
            let old = before.get(id);
            let areas = open.changed.remove(id);
            if old == Some(shown) && areas.is_none() {
                continue;
            }
            has_changed = true;
            let is_new = old.is_none();
            if is_new {
                self.desk.add_surface(layer_surface, window, Some(surface));
                has_new = true;
            }
            let has_new_content = areas.is_some();
            let mut areas = areas.unwrap_or_default();
            let picture = match &layers[id].content {
                Content::Color { rgba } => crate::desk::Picture::Color(*rgba),
                Content::Pixels {
                    buffer,
                    source,
                    opaque,
                    ..
                } => {
                    if is_new || old == Some(&None) {
                        // This surface has nothing of it yet.
                        areas = vec![source.clone()];
                    }
                    if shown.is_none() && has_new_content {
                        unseen.push(*buffer);
                    }
                    crate::desk::Picture::Buffer {
                        key: BufferKey::Layer(number, *buffer),
                        opaque: *opaque,
                    }
                }
            };
            let area = |area: &PixelRect| Area {
                x: area.x,
                y: area.y,
                width: area.width,
                height: area.height,
            };
            let areas: Vec<_> = areas.iter().map(area).collect();
            self.desk.show(layer_surface, *shown, picture, &areas)?;
        }
        unseen.into_iter().for_each(|buffer| open.release(buffer));
        let old = seen.iter().map(|(id, _)| id);
        let is_same_order = old.eq(arranged.iter().map(|(id, _)| id));
        *seen = arranged;
        let (has_moved, is_new) = self.update_scrolls(number, open, window, surface, seen)?;
        has_changed |= has_moved;
        if has_new || is_new || !is_same_order {
            self.desk.stack(&open.order(number, seen));
            has_changed = true;
        }
        Ok(has_changed)
    }

    /// Bring the grey lines and the bars of the lists among these layers up to date. Returns whether something has changed,
    /// and whether there is a new surface.
    fn update_scrolls(
        &mut self,
        number: PaneNo,
        open: &mut Open,
        window: WindowId,
        parent: SurfaceId,
        layers: &[(u32, Option<Shown>)],
    ) -> io::Result<(bool, bool)> {
        let (mut has_changed, mut has_new) = (false, false);
        for (&id, scroll) in &mut open.scrolls {
            let Some((_, shown)) = layers.iter().find(|(layer, _)| *layer == id) else {
                continue;
            };
            let rows = open
                .pane
                .layers()
                .get(&id)
                .and_then(|it| it.scroll.as_ref());
            let row = f64::from(rows.map_or(36.0, |rows| rows.row));
            let place = shown.map(|shown| shown.place);

            let bar = place.and_then(|place| bar_place(&scroll.scroller, place));
            let bar = bar.map(|place| Shown {
                place,
                source: ONE_PIXEL,
            });
            if bar != scroll.bar {
                let surface = SurfaceId::Bar(number, id);
                has_new |= scroll.bar.is_none();
                self.desk
                    .fill_in(surface, window, Some(parent), bar, BAR_COLOR)?;
                scroll.bar = bar;
                has_changed = true;
            }

            let surface = SurfaceId::Gap(number, id);
            let place = place.filter(|_| scroll.scroller.has_gap());
            let Some(place) = place else {
                if scroll.gap.take().is_some() {
                    self.desk.remove_surface(surface);
                    has_changed = true;
                }
                continue;
            };
            // The memory for the lines must not depend on a number of the app. Nobody sees where the
            // lines of a row belong that is higher than its list.
            let row = row.min(f64::from(place.height).max(1.0));
            let scale = scroll.scroller.scale();
            let pixels = |points: f64| (points * scale).ceil().max(1.0) as u32;
            let wanted = pixels(f64::from(place.height) + row) + 1;
            let is_fine = |it: &Lines| it.row == row && it.scale == scale && it.height >= wanted;
            let lines = match scroll.lines.filter(is_fine) {
                Some(lines) => lines,
                None => {
                    if let Some(old) = scroll.lines.take() {
                        self.desk.remove_surface(surface);
                        self.desk.remove_buffer(BufferKey::Own(old.buffer));
                        scroll.gap = None;
                    }
                    let lines = Lines {
                        buffer: self.new_own_buffer(Size {
                            width: 1,
                            height: wanted,
                        })?,
                        row,
                        height: wanted,
                        scale,
                    };
                    if let Some(memory) = self.desk.pixels_mut(BufferKey::Own(lines.buffer)) {
                        paint_lines(memory, row * scale);
                    }
                    scroll.lines = Some(lines);
                    lines
                }
            };
            let gap = Shown {
                place,
                source: Area {
                    y: (scroll.offset.rem_euclid(row) * scale).round(),
                    height: f64::from(place.height) * scale,
                    ..ONE_PIXEL
                },
            };
            if scroll.gap != Some(gap) {
                if !self.desk.has_surface(surface) {
                    self.desk.add_surface(surface, window, Some(parent));
                    has_new = true;
                }
                let is_new = scroll.gap.is_none();
                let all = Area {
                    x: 0,
                    y: 0,
                    width: 1,
                    height: lines.height,
                };
                let picture = crate::desk::Picture::Buffer {
                    key: BufferKey::Own(lines.buffer),
                    opaque: false,
                };
                let areas = if is_new { &[all][..] } else { &[] };
                self.desk.show(surface, Some(gap), picture, areas)?;
                scroll.gap = Some(gap);
                has_changed = true;
            }
        }
        Ok((has_changed, has_new))
    }

    pub(crate) fn update_strips(
        &mut self,
        strips: Vec<Strip>,
        window: WindowId,
        scale: f64,
        drawn: &mut Drawn,
        order: &mut Vec<SurfaceId>,
    ) -> io::Result<bool> {
        let mut has_changed = false;
        let parts: HashSet<_> = strips.iter().map(|strip| strip.part).collect();
        drawn.strips.retain(|part, _| {
            let stays = parts.contains(part);
            if !stays {
                self.desk.remove_surface(SurfaceId::Own(window, *part));
                has_changed = true;
            }
            stays
        });
        for strip in strips {
            let surface = SurfaceId::Own(window, strip.part);
            order.push(surface);
            let old = drawn.strips.get(&strip.part);
            let is_same_picture = old.is_some_and(|old| {
                let size = |place: &Rect| (place.width, place.height);
                old.strip.marks == strip.marks
                    && old.scale == scale
                    && size(&old.strip.place) == size(&strip.place)
            });
            if is_same_picture && old.is_some_and(|old| old.strip.place == strip.place) {
                continue;
            }
            has_changed = true;
            let buffer = match old {
                Some(old) if is_same_picture => old.buffer,
                _ => {
                    // The desktop gives a buffer back while it still shows it. So another strip may
                    // show its own again, without painting it.
                    let others = drawn
                        .strips
                        .values()
                        .filter(|it| it.strip.part != strip.part);
                    let others = others.map(|it| it.buffer).collect();
                    self.paint(&strip, scale, &mut drawn.buffers, &others)?
                }
            };
            let size = drawn.buffers[&buffer].size;
            if !self.desk.has_surface(surface) {
                self.desk.add_surface(surface, window, None);
            }
            let shown = whole(strip.place, (size.width.into(), size.height.into()));
            let all = Area {
                x: 0,
                y: 0,
                width: size.width,
                height: size.height,
            };
            let picture = crate::desk::Picture::Buffer {
                key: BufferKey::Own(buffer),
                opaque: !matches!(strip.part, Part::Banner | Part::Prompt),
            };
            self.desk.show(surface, Some(shown), picture, &[all])?;
            if let Some(own) = drawn.buffers.get_mut(&buffer) {
                own.is_used = true;
            }
            let painted = Painted {
                strip,
                scale,
                buffer,
            };
            drawn.strips.insert(painted.strip.part, painted);
        }
        if has_changed {
            let shown: HashSet<_> = drawn.strips.values().map(|it| it.buffer).collect();
            let sizes: HashSet<_> = drawn
                .strips
                .values()
                .map(|it| (it.strip.place.width, it.strip.place.height))
                .collect();
            // One spare buffer for each size that is still in use, so that hovering makes no new ones.
            let mut spare = HashSet::new();
            drawn.buffers.retain(|number, own| {
                let points = |pixels: u32| (f64::from(pixels) / scale).round() as i32;
                let size = (points(own.size.width), points(own.size.height));
                let stays = shown.contains(number)
                    || own.is_used
                    || (sizes.contains(&size) && spare.insert(size));
                if !stays {
                    self.desk.remove_buffer(BufferKey::Own(*number));
                }
                stays
            });
        }
        Ok(has_changed)
    }

    /// Paint a strip into a buffer that nobody reads, and that none of the others needs. Returns its
    /// number.
    pub(crate) fn paint(
        &mut self,
        strip: &Strip,
        scale: f64,
        buffers: &mut HashMap<u64, Own>,
        others: &HashSet<u64>,
    ) -> io::Result<u64> {
        let pixels = |points: i32| (f64::from(points) * scale).round().max(1.0) as u32;
        let size = Size {
            width: pixels(strip.place.width),
            height: pixels(strip.place.height),
        };
        let free = buffers
            .iter()
            .find(|(number, own)| !own.is_used && own.size == size && !others.contains(number));
        let number = match free {
            Some((&number, _)) => number,
            None => self.new_own_buffer(size)?,
        };
        let key = BufferKey::Own(number);
        let memory = vec![0; size.bytes() as usize];
        let mut picture = LayerBuffer::shared(size.width, size.height, Box::new(memory))
            .ok_or(io::ErrorKind::InvalidData)?;
        let painted = self.painter.paint(&strip.marks, scale, &mut picture);
        painted.map_err(|err| io::Error::other(err.to_string()))?;
        let pixels = self.desk.pixels_mut(key).ok_or(io::ErrorKind::NotFound)?;
        pixels.copy_from_slice(picture.pixels());
        buffers.insert(
            number,
            Own {
                size,
                is_used: false,
            },
        );
        Ok(number)
    }

    fn new_own_buffer(&mut self, size: Size) -> io::Result<u64> {
        self.next_buffer += 1;
        let key = BufferKey::Own(self.next_buffer);
        self.desk.add_buffer(key, size)?;
        Ok(self.next_buffer)
    }

    // --- Panes that nobody has seen for long

    /// Keep a small picture of a hidden pane, and give the memory of its buffers back.
    pub(crate) fn reduce(&mut self, number: PaneNo) -> io::Result<()> {
        let Some(open) = self.panes.get(&number) else {
            return Ok(());
        };
        let Some(shape) = open.shape else {
            return Ok(());
        };
        let side = |points: i32| (f64::from(points) * shape.scale / 2.0).ceil().max(1.0) as u32;
        let size = Size {
            width: side(shape.size.0),
            height: side(shape.size.1),
        };
        let layers = open.pane.layers();
        let source = |id: &u32| match &layers[id].content {
            Content::Color { rgba } => Some(Source::Color(*rgba)),
            Content::Pixels { buffer, .. } => {
                let (memory, size) = self.desk.pixels(BufferKey::Layer(number, *buffer))?;
                Some(Source::Pixels { memory, size })
            }
        };
        let offset = |layer| open.scrolls.get(&layer).map_or(0.0, |it| it.offset);
        let seen = arrange(layers, None, offset, shape.size);
        let seen = seen
            .iter()
            .filter_map(|(id, shown)| Some(((*shown)?, source(id)?)));
        let picture = reduce(shape.size, size, BACKGROUND, &seen.collect::<Vec<_>>());
        let key = BufferKey::Own(self.new_own_buffer(size)?);
        if let Some(pixels) = self.desk.pixels_mut(key) {
            pixels.copy_from_slice(&picture);
        }
        let Some(open) = self.panes.get_mut(&number) else {
            return Ok(());
        };
        for buffer in open.pane.buffers() {
            self.desk.empty_buffer(BufferKey::Layer(number, buffer))?;
        }
        open.still = Some(Still {
            key,
            size,
            points: shape.size,
            asked: open.pane.asked(),
        });
        open.redraw = true;
        open.release_all();
        open.to_show = None;
        Ok(())
    }

    /// The small picture, as large as the pane was. If it has another size now, it is cut.
    fn show_still(
        &mut self,
        number: PaneNo,
        still: &Still,
        open: &Open,
        place: Rect,
    ) -> io::Result<bool> {
        let surface = SurfaceId::Still(number);
        if self.desk.has_surface(surface) {
            return Ok(false);
        }
        let Some(window) = open.window else {
            return Ok(false);
        };
        let width = still.points.0.min(place.width);
        let height = still.points.1.min(place.height);
        let part =
            |seen: i32, all: i32, pixels: u32| f64::from(pixels) * f64::from(seen) / f64::from(all);
        let source = (
            part(width, still.points.0, still.size.width),
            part(height, still.points.1, still.size.height),
        );
        let shown = whole(Rect::new(0, 0, width, height), source);
        let all = Area {
            x: 0,
            y: 0,
            width: still.size.width,
            height: still.size.height,
        };
        self.desk
            .add_surface(surface, window, Some(SurfaceId::Pane(number)));
        let picture = crate::desk::Picture::Buffer {
            key: still.key,
            opaque: true,
        };
        self.desk.show(surface, Some(shown), picture, &[all])?;
        Ok(true)
    }

    pub(crate) fn pointer_for(spot: &Spot) -> Pointer {
        use crate::layout::Direction;
        match spot {
            Spot::Border(_, Direction::Across) => Pointer::Across,
            Spot::Border(_, Direction::Down) => Pointer::Down,
            Spot::Edge(edge) => Pointer::Edge(*edge),
            _ => Pointer::Arrow,
        }
    }
}
