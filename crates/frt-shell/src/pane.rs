//! What one app shows in one pane: its layers, its buffers and its limits.
//!
//! Nothing here knows the desktop. A commit is checked as a whole before any of it counts, so a
//! picture is never half new.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use crate::proto::{Content, Layer, PixelRect, Rect, Why};

pub const MAX_LAYERS: usize = 64;
/// Of all buffers of a pane together.
pub const MAX_BUFFER_BYTES: u64 = 256 * 1024 * 1024;
/// One more pixel would not fit into what a desktop can show anyway.
pub const MAX_SIDE: u32 = 16_384;
/// In points. More than any list is long, and small enough to calculate with parts of a pixel.
const MAX_POINTS: f64 = 1e9;
/// Grey lines that are closer to each other would only be a grey area.
const SMALLEST_ROW: f32 = 4.0;
/// No window is higher, so nobody could ever see two rows at once.
const LARGEST_ROW: f32 = MAX_SIDE as f32;
pub const MAX_COMMITS_PER_SECOND: u32 = 200;
/// A pane that is refused more often than this in a second is stopped.
pub const MAX_REFUSED_PER_SECOND: u32 = 100;

/// That the app has opened and not closed itself.
pub const MAX_POPUPS: usize = 8;
/// Popups are named like layers, and have the numbers from here on.
const FIRST_POPUP: u32 = 1 << 31;

/// Each one is a file and a mapping.
pub const MAX_BUFFERS: usize = 256;
const BYTES_PER_PIXEL: u64 = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Size {
    pub width: u32,
    pub height: u32,
}

impl Size {
    pub fn bytes(self) -> u64 {
        u64::from(self.width) * u64::from(self.height) * BYTES_PER_PIXEL
    }

    fn contains(self, rect: &PixelRect) -> bool {
        let fits = |from: u32, length: u32, all: u32| {
            length > 0 && from.checked_add(length).is_some_and(|end| end <= all)
        };
        fits(rect.x, rect.width, self.width) && fits(rect.y, rect.height, self.height)
    }
}

/// Counts what happens within a second.
#[derive(Debug, Default)]
struct PerSecond {
    since: Option<Instant>,
    count: u32,
}

impl PerSecond {
    /// Returns how often it has happened in this second, with this time.
    fn add(&mut self, now: Instant) -> u32 {
        let is_over = |since| now.duration_since(since) >= Duration::from_secs(1);
        if self.since.is_none_or(is_over) {
            *self = Self {
                since: Some(now),
                count: 0,
            };
        }
        self.count += 1;
        self.count
    }
}

/// What a commit has changed, for whoever draws it.
#[derive(Debug, Default, PartialEq)]
pub struct Changes {
    /// New or changed layers, as the app has sent them.
    pub changed: Vec<Layer>,
    pub removed: Vec<u32>,
}

#[derive(Debug, PartialEq)]
pub enum Outcome {
    Shown(Changes),
    Refused(Why),
    /// It was refused so often that the pane is stopped.
    Stop,
}

/// The state of a pane, as the app has described it.
#[derive(Debug, Default)]
pub struct Pane {
    layers: HashMap<u32, Layer>,
    buffers: HashMap<u32, Size>,
    next_buffer: u32,
    /// Until the app says that it does not need them anymore.
    popups: HashSet<u32>,
    last_popup: u32,
    /// The last frame that the app was asked to draw.
    asked: u64,
    commits: PerSecond,
    refused: PerSecond,
}

impl Pane {
    pub fn layers(&self) -> &HashMap<u32, Layer> {
        &self.layers
    }

    pub fn buffers(&self) -> impl Iterator<Item = u32> {
        self.buffers.keys().copied()
    }

    pub fn buffer(&self, id: u32) -> Option<Size> {
        self.buffers.get(&id).copied()
    }

    /// The number for a new buffer, if it does not take too much memory.
    pub fn add_buffer(&mut self, size: Size) -> Option<u32> {
        let side_fits = |side| (1..=MAX_SIDE).contains(&side);
        if !side_fits(size.width) || !side_fits(size.height) {
            return None;
        }
        let used: u64 = self.buffers.values().map(|size| size.bytes()).sum();
        if used + size.bytes() > MAX_BUFFER_BYTES || self.buffers.len() >= MAX_BUFFERS {
            return None;
        }
        let id = self.next_buffer;
        self.next_buffer = id.checked_add(1)?;
        self.buffers.insert(id, size);
        Some(id)
    }

    /// Returns false if there is no such buffer, or a layer still shows it.
    pub fn free_buffer(&mut self, id: u32) -> bool {
        let shows =
            |layer: &Layer| matches!(layer.content, Content::Pixels { buffer, .. } if buffer == id);
        if self.layers.values().any(shows) {
            return false;
        }
        self.buffers.remove(&id).is_some()
    }

    /// The number for a new popup, if there are not too many.
    pub fn add_popup(&mut self) -> Option<u32> {
        if self.popups.len() >= MAX_POPUPS {
            return None;
        }
        self.last_popup = self.last_popup.checked_add(1)?;
        let id = FIRST_POPUP.checked_add(self.last_popup)?;
        self.popups.insert(id);
        Some(id)
    }

    /// Returns its layers, which are gone now.
    pub fn close_popup(&mut self, id: u32) -> Vec<Layer> {
        self.popups.remove(&id);
        let layers = &self.layers;
        let gone = layers
            .keys()
            .filter(|layer| root_of(layers, **layer) == Some(id));
        let gone: Vec<_> = gone.copied().collect();
        gone.iter()
            .filter_map(|id| self.layers.remove(id))
            .collect()
    }

    /// The last frame that the app was asked to draw.
    pub fn asked(&self) -> u64 {
        self.asked
    }

    /// The number of the next frame that the app may draw.
    pub fn ask(&mut self) -> u64 {
        self.asked += 1;
        self.asked
    }

    /// All of it counts, or nothing does.
    pub fn commit(
        &mut self,
        frame: u64,
        changed: Vec<Layer>,
        removed: Vec<u32>,
        now: Instant,
    ) -> Outcome {
        let result = if self.commits.add(now) > MAX_COMMITS_PER_SECOND {
            Err(Why::TooOften)
        } else {
            self.check(frame, &changed, &removed)
        };
        match result {
            Ok(after) => {
                self.layers = after;
                Outcome::Shown(Changes { changed, removed })
            }
            Err(_) if self.refused.add(now) > MAX_REFUSED_PER_SECOND => Outcome::Stop,
            Err(why) => Outcome::Refused(why),
        }
    }

    /// The layers after the commit.
    fn check(
        &self,
        frame: u64,
        changed: &[Layer],
        removed: &[u32],
    ) -> Result<HashMap<u32, Layer>, Why> {
        // An old one only means that the app was slow. One that nobody has asked for is made up.
        if frame > self.asked {
            return Err(Why::WrongFrame);
        }
        if changed.len() > MAX_LAYERS || removed.len() > MAX_LAYERS {
            return Err(Why::TooManyLayers);
        }
        for layer in changed {
            self.check_layer(layer)?;
        }
        let mut after = self.layers.clone();
        for id in removed {
            after.remove(id);
        }
        after.extend(changed.iter().map(|layer| (layer.id, layer.clone())));
        if after.len() > MAX_LAYERS {
            return Err(Why::TooManyLayers);
        }
        check_parents(&after, &self.popups)?;
        Ok(after)
    }

    fn check_layer(&self, layer: &Layer) -> Result<(), Why> {
        let id = layer.id;
        if id >= FIRST_POPUP {
            return Err(Why::WrongId { layer: id });
        }
        let is_fine = |rect: &Rect| {
            let place = |at: f64| at.is_finite() && at.abs() <= MAX_POINTS;
            let length = |length: f64| place(length) && length >= 0.0;
            place(rect.x) && place(rect.y) && length(rect.width) && length(rect.height)
        };
        if !is_fine(&layer.position) || !layer.clip.iter().all(is_fine) {
            return Err(Why::WrongSize { layer: id });
        }
        if let Some(scroll) = &layer.scroll {
            let is_fine = (0.0..=MAX_POINTS).contains(&scroll.length)
                && (0.0..=MAX_POINTS).contains(&scroll.offset)
                && (-MAX_POINTS..=MAX_POINTS).contains(&scroll.moved)
                && (SMALLEST_ROW..=LARGEST_ROW).contains(&scroll.row);
            if !is_fine {
                return Err(Why::WrongSize { layer: id });
            }
        }
        if let Content::Pixels {
            buffer,
            source,
            changed,
            ..
        } = &layer.content
        {
            let size = self.buffers.get(buffer);
            let size = size.ok_or(Why::UnknownBuffer { layer: id })?;
            if !size.contains(source) || !changed.iter().all(|rect| size.contains(rect)) {
                return Err(Why::OutsideOfBuffer { layer: id });
            }
        }
        Ok(())
    }
}

/// The popup in which a layer is, or `None` if it is in the pane itself.
pub fn root_of(layers: &HashMap<u32, Layer>, mut layer: u32) -> Option<u32> {
    while let Some(at) = layers.get(&layer) {
        layer = at.parent?;
    }
    Some(layer)
}

/// Each layer has a parent that exists, and none is above itself.
fn check_parents(layers: &HashMap<u32, Layer>, popups: &HashSet<u32>) -> Result<(), Why> {
    let mut fine = HashSet::new();
    for &start in layers.keys() {
        let mut way = Vec::new();
        let mut at = start;
        while !fine.contains(&at) {
            if way.contains(&at) {
                return Err(Why::Circle { layer: start });
            }
            way.push(at);
            match layers[&at].parent {
                None => break,
                Some(parent) if layers.contains_key(&parent) => at = parent,
                Some(parent) if popups.contains(&parent) => break,
                Some(_) => return Err(Why::UnknownParent { layer: at }),
            }
        }
        fine.extend(way);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proto::Scroll;

    const SIZE: Size = Size {
        width: 100,
        height: 50,
    };

    fn rect(x: f64, y: f64, width: f64, height: f64) -> Rect {
        Rect {
            x,
            y,
            width,
            height,
        }
    }

    fn color(id: u32, parent: Option<u32>) -> Layer {
        Layer {
            id,
            parent,
            order: 0,
            position: rect(0.0, 0.0, 10.0, 10.0),
            clip: None,
            scroll: None,
            content: Content::Color { rgba: 0xff00_00ff },
        }
    }

    fn pixels(id: u32, buffer: u32, source: [u32; 4]) -> Layer {
        let [x, y, width, height] = source;
        let source = PixelRect {
            x,
            y,
            width,
            height,
        };
        Layer {
            content: Content::Pixels {
                buffer,
                source,
                opaque: true,
                changed: Vec::new(),
            },
            ..color(id, None)
        }
    }

    fn refused(pane: &mut Pane, changed: Vec<Layer>, removed: Vec<u32>) -> Why {
        let before = pane.layers.clone();
        let outcome = pane.commit(0, changed, removed, Instant::now());
        assert_eq!(
            pane.layers, before,
            "a refused commit has changed something"
        );
        match outcome {
            Outcome::Refused(why) => why,
            other => panic!("not refused: {other:?}"),
        }
    }

    fn shown(pane: &mut Pane, changed: Vec<Layer>, removed: Vec<u32>) {
        let outcome = pane.commit(0, changed, removed, Instant::now());
        assert!(matches!(outcome, Outcome::Shown(_)), "{outcome:?}");
    }

    #[test]
    fn layers_need_a_parent_and_no_circle() {
        let mut pane = Pane::default();
        let why = refused(&mut pane, vec![color(1, Some(2))], vec![]);
        assert_eq!(why, Why::UnknownParent { layer: 1 });
        shown(&mut pane, vec![color(1, Some(2)), color(2, None)], vec![]);
        let why = refused(&mut pane, vec![color(2, Some(1))], vec![]);
        assert!(matches!(why, Why::Circle { .. }));
        let why = refused(&mut pane, vec![color(3, Some(3))], vec![]);
        assert_eq!(why, Why::Circle { layer: 3 });
        // A parent cannot go without its children.
        let why = refused(&mut pane, vec![], vec![2]);
        assert_eq!(why, Why::UnknownParent { layer: 1 });
        shown(&mut pane, vec![], vec![1, 2]);
        assert!(pane.layers().is_empty());
    }

    #[test]
    fn a_layer_shows_only_what_is_in_its_buffer() {
        let mut pane = Pane::default();
        let why = refused(&mut pane, vec![pixels(1, 0, [0, 0, 1, 1])], vec![]);
        assert_eq!(why, Why::UnknownBuffer { layer: 1 });
        let buffer = pane.add_buffer(SIZE).unwrap();
        shown(&mut pane, vec![pixels(1, buffer, [0, 0, 100, 50])], vec![]);
        for source in [
            [0, 0, 101, 50],
            [1, 0, 100, 50],
            [0, 50, 1, 1],
            [0, 0, 0, 1],
            [u32::MAX, 0, 2, 1],
        ] {
            let why = refused(&mut pane, vec![pixels(1, buffer, source)], vec![]);
            assert_eq!(why, Why::OutsideOfBuffer { layer: 1 }, "{source:?}");
        }
        assert!(!pane.free_buffer(buffer), "it is still shown");
        shown(&mut pane, vec![], vec![1]);
        assert!(pane.free_buffer(buffer));
        assert!(!pane.free_buffer(buffer));
    }

    #[test]
    fn numbers_that_nobody_can_calculate_with_are_refused() {
        let mut pane = Pane::default();
        for bad in [f64::NAN, f64::INFINITY, -1.0, 2e9] {
            let mut layer = color(1, None);
            layer.position.width = bad;
            let why = refused(&mut pane, vec![layer], vec![]);
            assert_eq!(why, Why::WrongSize { layer: 1 }, "{bad}");
        }
        let fine = Scroll {
            length: 360_000.0,
            offset: 0.0,
            moved: -36.0,
            row: 36.0,
        };
        let with = |scroll: Scroll| Layer {
            scroll: Some(scroll),
            ..color(1, None)
        };
        for (length, offset, moved, row) in [
            (-1.0, 0.0, 0.0, 36.0),
            (f64::NAN, 0.0, 0.0, 36.0),
            (100.0, -1.0, 0.0, 36.0),
            (100.0, 0.0, f64::INFINITY, 36.0),
            (100.0, 0.0, 0.0, 0.0),
            (100.0, 0.0, 0.0, f32::NAN),
            (100.0, 0.0, 0.0, LARGEST_ROW + 1.0),
            (1e9, 0.0, 0.0, 1e9),
        ] {
            let bad = with(Scroll {
                length,
                offset,
                moved,
                row,
            });
            let why = refused(&mut pane, vec![bad], vec![]);
            assert_eq!(why, Why::WrongSize { layer: 1 });
        }
        shown(&mut pane, vec![with(fine)], vec![]);
    }

    #[test]
    fn memory_and_layers_are_limited() {
        let mut pane = Pane::default();
        let large = Size {
            width: 4096,
            height: 4096,
        };
        for _ in 0..4 {
            assert!(pane.add_buffer(large).is_some());
        }
        assert_eq!(
            pane.add_buffer(Size {
                width: 1,
                height: 1
            }),
            None
        );
        assert!(pane.free_buffer(0));
        // A number is never used again, so an old commit cannot show a new buffer.
        assert_eq!(pane.add_buffer(large), Some(4));
        let wide = Size {
            width: MAX_SIDE + 1,
            height: 1,
        };
        assert_eq!(Pane::default().add_buffer(wide), None);

        let all = (0..64).map(|id| color(id, None)).collect();
        shown(&mut pane, all, vec![]);
        let why = refused(&mut pane, vec![color(64, None)], vec![]);
        assert_eq!(why, Why::TooManyLayers);
        shown(&mut pane, vec![color(64, None)], vec![0]);
    }

    #[test]
    fn who_commits_too_often_is_refused_and_then_stopped() {
        let mut pane = Pane::default();
        let start = Instant::now();
        let mut commit = |at| pane.commit(0, vec![], vec![], start + at);
        for _ in 0..200 {
            assert!(matches!(commit(Duration::ZERO), Outcome::Shown(_)));
        }
        for _ in 0..100 {
            assert_eq!(commit(Duration::ZERO), Outcome::Refused(Why::TooOften));
        }
        assert_eq!(commit(Duration::ZERO), Outcome::Stop);
        assert!(matches!(commit(Duration::from_secs(1)), Outcome::Shown(_)));
    }

    #[test]
    fn a_frame_that_nobody_asked_for_is_refused() {
        let mut pane = Pane::default();
        let now = Instant::now();
        let commit = |pane: &mut Pane, frame| pane.commit(frame, vec![], vec![], now);
        assert_eq!(commit(&mut pane, 1), Outcome::Refused(Why::WrongFrame));
        assert_eq!(pane.ask(), 1);
        assert!(matches!(commit(&mut pane, 1), Outcome::Shown(_)));
    }
}
