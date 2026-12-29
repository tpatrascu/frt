//! Random operations on the windows, tabs and panes of the UI service (`--test shell`).
//!
//! A list of panes is all that the model needs: whatever the user does, each open pane is there once,
//! nothing overlaps, exactly one pane has the focus, and what is refused changes nothing.

use frt_shell::layout::{Layout, Node, PaneNo, Place, Refused, Side, TabNo, WindowNo};
use frt_shell::stored::{Slot, Stored, StoredWindow};

use crate::rng::Rng;

const STEPS: usize = 40;
const SIDES: [Side; 4] = [Side::Left, Side::Right, Side::Top, Side::Bottom];

macro_rules! counts {
    ($($name:ident: $text:literal,)*) => {
        #[derive(Debug, Default)]
        pub struct Counts {
            pub steps: u64,
            $(pub $name: u64,)*
        }

        impl Counts {
            pub fn all(&self) -> Vec<(&'static str, u64)> {
                vec![$(($text, self.$name)),*]
            }

            pub fn too_rare(&self) -> Vec<&'static str> {
                let all = self.all().into_iter();
                all.filter(|(_, count)| *count < 100).map(|(name, _)| name).collect()
            }
        }
    };
}

counts! {
    opened: "panes opened",
    no_space: "panes refused, because there was no space",
    unknown: "places that do not exist",
    closed: "panes closed",
    panes_moved: "panes moved",
    panes_not_moved: "panes that could not move",
    tabs_moved: "tabs moved",
    tabs_not_moved: "tabs that could not move",
    resized: "windows resized",
    borders: "borders moved",
    fullscreen: "panes in fullscreen, and back",
    tabs_shown: "tabs and windows brought to the front",
    focus_moved: "focus moved",
    exchanged: "panes exchanged",
    restored: "windows stored and restored",
}

struct Run {
    rng: Rng,
    layout: Layout,
    panes: Vec<PaneNo>,
    next: u64,
}

impl Run {
    fn size(&mut self) -> (i32, i32) {
        let mut side = |from: usize, more: usize| (from + self.rng.below(more)) as i32;
        // Sometimes smaller than the desktop should allow.
        match side(0, 8) {
            0 => (side(0, 300), side(0, 200)),
            _ => (side(300, 3_000), side(200, 1_800)),
        }
    }

    fn new_pane(&mut self) -> PaneNo {
        self.next += 1;
        PaneNo(self.next)
    }

    fn pane(&mut self) -> PaneNo {
        if self.panes.is_empty() || self.rng.percent(3) {
            return PaneNo(u64::MAX);
        }
        *self.rng.pick(&self.panes)
    }

    fn window(&mut self) -> WindowNo {
        let all: Vec<_> = self.layout.windows().keys().copied().collect();
        if all.is_empty() || self.rng.percent(3) {
            return WindowNo(u32::MAX);
        }
        *self.rng.pick(&all)
    }

    fn tab(&mut self) -> TabNo {
        let windows = self.layout.windows().values();
        let all: Vec<_> = windows
            .flat_map(|window| window.tabs.iter().map(|tab| tab.number))
            .collect();
        if all.is_empty() || self.rng.percent(3) {
            return TabNo(u32::MAX);
        }
        *self.rng.pick(&all)
    }

    fn place(&mut self) -> Place {
        match self.rng.below(6) {
            0 => Place::NewWindow,
            1 | 2 => Place::Tab(self.window(), self.rng.below(6)),
            _ => Place::Beside(self.pane(), *self.rng.pick(&SIDES)),
        }
    }

    /// Returns whether it was refused, and so must have changed nothing.
    fn step(&mut self, counts: &mut Counts) -> Result<bool, String> {
        let before = self.layout.clone();
        let is_refused = match self.rng.below(18) {
            0..=4 => {
                let (pane, place, size) = (self.new_pane(), self.place(), self.size());
                let opened = self.layout.open(pane, place, size);
                match opened {
                    Ok(()) => {
                        counts.opened += 1;
                        self.panes.push(pane);
                        if self.layout.focus() != Some(pane) {
                            return Err(format!("no focus after opening at {place:?}"));
                        }
                    }
                    Err(Refused::NoSpace) => counts.no_space += 1,
                    Err(_) => counts.unknown += 1,
                }
                opened.is_err()
            }
            5 => {
                let pane = self.pane();
                let is_closed = self.layout.close(pane);
                counts.closed += u64::from(is_closed);
                self.panes.retain(|it| *it != pane);
                !is_closed
            }
            6..=8 => {
                let (pane, place, size) = (self.pane(), self.place(), self.size());
                let moved = self.layout.move_pane(pane, place, size);
                if moved.is_ok() {
                    counts.panes_moved += 1;
                    if self.layout.focus() != Some(pane) {
                        return Err(format!("no focus after moving to {place:?}"));
                    }
                } else {
                    counts.panes_not_moved += 1;
                }
                moved.is_err()
            }
            9 | 10 => {
                let (tab, size) = (self.tab(), self.size());
                let to = match self.rng.below(4) {
                    0 => None,
                    _ => Some((self.window(), self.rng.below(6))),
                };
                let moved = self.layout.move_tab(tab, to, size);
                if moved.is_ok() {
                    counts.tabs_moved += 1;
                    self.is_same_tab(&before, tab)?;
                } else {
                    counts.tabs_not_moved += 1;
                }
                moved.is_err()
            }
            11 => {
                let (window, size) = (self.window(), self.size());
                self.layout.resize(window, size);
                counts.resized += 1;
                false
            }
            12 => {
                let window = self.window();
                let borders = self.layout.window(window).map(|it| it.arrange().borders);
                let borders = borders.unwrap_or_default();
                if borders.is_empty() {
                    return Ok(true);
                }
                let border = self.rng.pick(&borders);
                let to = (self.rng.below(3_300) as i32, self.rng.below(2_000) as i32);
                let has_moved = self.layout.move_border(window, &border.way, to);
                counts.borders += u64::from(has_moved);
                !has_moved
            }
            13 => {
                let (pane, is_full) = (self.pane(), self.rng.percent(66));
                if self.rng.percent(20) {
                    let window = self.window();
                    self.layout.leave_fullscreen(window);
                    let left = self.layout.window(window);
                    if left.is_some_and(|window| window.fullscreen.is_some()) {
                        return Err("it is still in fullscreen".into());
                    }
                    counts.fullscreen += 1;
                    return Ok(false);
                }
                let is_done = self.layout.set_fullscreen(pane, is_full);
                counts.fullscreen += u64::from(is_done);
                !is_done
            }
            14 => {
                match self.rng.below(4) {
                    0 => {
                        let tab = self.tab();
                        self.layout.show_tab(tab);
                    }
                    1 => self.layout.next_tab(1),
                    2 => self.layout.next_tab(-1),
                    _ => {
                        let window = self.window();
                        self.layout.activate(window);
                    }
                }
                counts.tabs_shown += 1;
                false
            }
            15 => {
                let is_done = if self.rng.percent(50) {
                    let pane = self.pane();
                    let is_done = self.layout.focus_pane(pane);
                    if is_done && self.layout.focus() != Some(pane) {
                        return Err("another pane has the focus".into());
                    }
                    is_done
                } else {
                    let side = *self.rng.pick(&SIDES);
                    self.layout.focus_side(side)
                };
                counts.focus_moved += u64::from(is_done);
                !is_done
            }
            16 => {
                let (old, new) = (self.pane(), self.new_pane());
                let is_done = self.layout.exchange(old, new);
                if is_done {
                    counts.exchanged += 1;
                    self.panes.retain(|it| *it != old);
                    self.panes.push(new);
                }
                !is_done
            }
            _ => return self.restore(counts),
        };
        Ok(is_refused)
    }

    /// Whatever happens to a tab, its panes stay as they are.
    fn is_same_tab(&self, before: &Layout, tab: TabNo) -> Result<(), String> {
        let of = |layout: &Layout| {
            let (window, at) = layout.find_tab(tab)?;
            Some((window, at, layout.windows()[&window].tabs[at].clone()))
        };
        let (Some((_, _, old)), Some((window, at, new))) = (of(before), of(&self.layout)) else {
            return Err("the tab is gone".into());
        };
        let is_active = self.layout.windows()[&window].active == at;
        if old != new || !is_active || self.layout.current() != Some(window) {
            return Err("the tab has changed".into());
        }
        Ok(())
    }

    /// A window is closed, stored, read, and opened again with new panes.
    fn restore(&mut self, counts: &mut Counts) -> Result<bool, String> {
        let number = self.window();
        let Some(window) = self.layout.window(number).cloned() else {
            return Ok(true);
        };
        let slot = |pane: &PaneNo| {
            Some(Slot {
                app: pane.0,
                kind: String::new(),
                name: format!("App {}", pane.0),
            })
        };
        let tabs = window.tabs.iter();
        let stored = Stored {
            open: vec![StoredWindow {
                size: window.size,
                tabs: tabs
                    .filter_map(|tab| tab.root.filter_map(&mut { slot }))
                    .collect(),
                active: window.active,
            }],
            closed: Vec::new(),
        };
        let read = Stored::decode(&stored.encode());
        if read != stored {
            return Err(format!("{stored:?} was read as {read:?}"));
        }
        for pane in window.tabs.iter().flat_map(|tab| tab.root.panes()) {
            self.layout.close(pane);
            self.panes.retain(|it| *it != pane);
        }
        let mut tabs: Vec<Node> = Vec::new();
        for tab in &read.open[0].tabs {
            tabs.extend(tab.filter_map(&mut |_: &Slot| {
                let pane = self.new_pane();
                self.panes.push(pane);
                Some(pane)
            }));
        }
        let opened = self.layout.restore(window.size, tabs, window.active);
        let opened = opened.and_then(|number| self.layout.window(number));
        let opened = opened.ok_or("the window does not come back")?;
        let shape = |window: &frt_shell::layout::Window| {
            let places = window.arrange().panes.into_iter();
            places.map(|it| it.area).collect::<Vec<_>>()
        };
        // One that was too small for its panes comes back as large as they need.
        let min = window.min_size();
        let is_small = window.size.0 < min.0 || window.size.1 < min.1;
        if is_small && (opened.size.0 < window.size.0 || opened.size.1 < window.size.1) {
            return Err(format!("{window:?} is even smaller now: {opened:?}"));
        }
        let is_full = window.fullscreen.is_some();
        if !is_small && !is_full && shape(opened) != shape(&window) {
            return Err(format!("{window:?} came back as {opened:?}"));
        }
        counts.restored += 1;
        Ok(false)
    }

    fn check(&self) -> Result<(), String> {
        let mut found = self.layout.panes();
        let mut expected = self.panes.clone();
        found.sort_unstable();
        expected.sort_unstable();
        if found != expected {
            return Err(format!("{expected:?} should be there, and {found:?} is"));
        }
        let focus = self.layout.focus();
        if focus.is_some() == self.panes.is_empty() {
            return Err(format!("the focus is {focus:?}"));
        }
        if focus.is_some_and(|pane| !self.layout.visible().contains(&pane)) {
            return Err(format!("nobody sees {focus:?}, which has the focus"));
        }
        self.layout.check()
    }
}

pub fn run(seed: u64, counts: &mut Counts) -> Result<(), String> {
    let mut run = Run {
        rng: Rng::new(seed),
        layout: Layout::default(),
        panes: Vec::new(),
        next: 0,
    };
    for step in 0..STEPS {
        let before = run.layout.clone();
        let at = |err: String| format!("step {step}: {err}\nbefore: {before:?}");
        let is_refused = run.step(counts).map_err(at)?;
        if is_refused && run.layout != before {
            return Err(at("something refused has changed the layout".into()));
        }
        run.check().map_err(at)?;
        counts.steps += 1;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn random_runs() {
        let mut counts = Counts::default();
        for seed in 1..=3_000 {
            run(seed, &mut counts).unwrap_or_else(|err| panic!("seed {seed}: {err}"));
        }
        assert_eq!(counts.too_rare(), Vec::<&str>::new());
    }
}
