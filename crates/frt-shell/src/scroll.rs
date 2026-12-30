//! Moves the content of a layer, in every frame and without asking the app. Knows no desktop.
//!
//! The user is never held up. If the app is too slow, the content moves on, and whatever is missing is
//! filled with grey lines until it arrives.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// After this time, a step of the wheel has moved the content by two thirds of its way.
const WHEEL: f64 = 0.045;
/// The same for the speed that is left when the fingers leave a touchpad.
const FLING: f64 = 0.325;
/// Points in a second. Whatever is slower would stand still in some pictures, which looks like a mistake.
const SLOWEST: f64 = 70.0;
const FASTEST: f64 = 12_000.0;
/// The speed of the fingers is that of the last movements within this time.
const MEASURED: Duration = Duration::from_millis(80);
/// What was visible before a jump stays for so long, unless the new rows are there earlier.
pub const HOLD: Duration = Duration::from_millis(50);
/// The app is told again when this much of a screen has passed.
const TELL_AGAIN: f64 = 0.125;

/// What an app says about a layer whose content moves. In points.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Content {
    /// From its beginning to its end.
    pub length: f64,
    /// Where it starts, if nobody has moved it yet.
    pub offset: f64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Motion {
    Rests,
    /// Comes closer to a place, and is the slower the closer it is.
    To(f64),
    /// Goes on with this speed, in points per second, and loses it.
    Fling(f64),
}

/// What the app should draw next.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Wanted {
    pub offset: f64,
    pub from: f64,
    pub to: f64,
}

/// The place of one layer. All lengths are in points.
#[derive(Debug, Clone)]
pub struct Scroller {
    offset: f64,
    /// What is visible while the rows of a jump are on their way, and until when.
    old: Option<(f64, Instant)>,
    motion: Motion,
    /// When the motion was calculated last.
    moved_at: Instant,
    fingers: VecDeque<(Instant, f64)>,
    length: f64,
    view: f64,
    /// Pixels for each point. Rows are sharp only at whole pixels.
    scale: f64,
    /// What the app has drawn: from where to where, in order, and not connected to each other.
    drawn: Vec<(f64, f64)>,
    told: Option<Wanted>,
}

impl Scroller {
    pub fn new(content: Content, view: f64, scale: f64, now: Instant) -> Self {
        let mut new = Self {
            offset: 0.0,
            old: None,
            motion: Motion::Rests,
            moved_at: now,
            fingers: VecDeque::new(),
            length: content.length,
            view,
            scale,
            drawn: Vec::new(),
            told: None,
        };
        new.offset = new.within(content.offset);
        // The app knows where it starts.
        new.told = Some(new.wanted());
        new
    }

    fn end(&self) -> f64 {
        (self.length - self.view).max(0.0)
    }

    fn within(&self, offset: f64) -> f64 {
        offset.clamp(0.0, self.end())
    }

    /// The first point that is visible, at a whole pixel.
    pub fn visible(&self) -> f64 {
        let offset = self.old.map_or(self.offset, |(old, _)| old);
        // The end may be between two pixels. The last whole one before it is close enough.
        let last = (self.end() * self.scale + 1e-6).floor();
        (offset * self.scale).round().min(last) / self.scale
    }

    pub fn length(&self) -> f64 {
        self.length
    }

    pub fn view(&self) -> f64 {
        self.view
    }

    pub fn scale(&self) -> f64 {
        self.scale
    }

    pub fn can_move(&self) -> bool {
        self.end() > 0.0
    }

    /// Whether the next picture will be another one, without anybody doing something.
    pub fn is_moving(&self) -> bool {
        self.motion != Motion::Rests || self.old.is_some()
    }

    // --- What the app says

    /// The app has other rows, or the pane has another size. `moved` is how far the app itself has moved
    /// the content, for example because rows were added above the visible ones.
    pub fn update(&mut self, length: f64, moved: f64, view: f64, scale: f64) {
        (self.length, self.view, self.scale) = (length, view, scale);
        if moved != 0.0 {
            // Whatever the user does meanwhile goes on from the new place.
            if let Motion::To(target) = &mut self.motion {
                *target += moved;
            }
            if let Some((old, _)) = &mut self.old {
                *old += moved;
            }
            self.offset += moved;
            if let Some(told) = &mut self.told {
                told.offset += moved;
            }
        }
        self.offset = self.within(self.offset);
        if let Motion::To(target) = self.motion {
            self.motion = Motion::To(self.within(target));
        }
        if let Some((old, until)) = self.old {
            self.old = Some((self.within(old), until));
        }
    }

    /// The app has drawn these parts, each from one place to another.
    pub fn draw(&mut self, mut parts: Vec<(f64, f64)>) {
        parts.sort_unstable_by(|a, b| a.0.total_cmp(&b.0));
        self.drawn.clear();
        for (from, to) in parts {
            match self.drawn.last_mut() {
                Some(last) if from <= last.1 => last.1 = last.1.max(to),
                _ => self.drawn.push((from, to)),
            }
        }
        if self.has(self.offset) {
            self.old = None;
        }
    }

    /// Whether everything between these two places is there. Less than a pixel is nothing that anybody
    /// could see.
    fn has_all(&self, from: f64, to: f64) -> bool {
        let pixel = 1.0 / self.scale;
        let mut parts = self.drawn.iter();
        to - from <= pixel || parts.any(|part| part.0 <= from + pixel && part.1 >= to - pixel)
    }

    /// Whether everything is there that is visible at this offset.
    fn has(&self, offset: f64) -> bool {
        self.has_all(offset, (offset + self.view).min(self.length))
    }

    /// Whether grey lines are visible.
    pub fn has_gap(&self) -> bool {
        !self.has(self.visible())
    }

    // --- What the user does

    /// A step of the wheel, which is a jump for the finger and must not be one for the eye.
    pub fn wheel(&mut self, by: f64, now: Instant) {
        self.step(now);
        let from = match self.motion {
            // Each step adds to those before it, unless the user turns around.
            Motion::To(target) if (target - self.offset) * by > 0.0 => target,
            _ => self.offset,
        };
        self.fingers.clear();
        self.go(Motion::To(self.within(from + by)), now);
    }

    /// Two fingers on a touchpad move the content directly.
    pub fn drag(&mut self, by: f64, now: Instant) {
        self.motion = Motion::Rests;
        while self
            .fingers
            .front()
            .is_some_and(|(at, _)| now.duration_since(*at) > MEASURED)
        {
            self.fingers.pop_front();
        }
        self.fingers.push_back((now, by));
        self.offset = self.within(self.offset + by);
        self.old = None;
        self.moved_at = now;
    }

    /// The fingers have left the touchpad.
    pub fn let_go(&mut self, now: Instant) {
        let recent = |(at, _): &&(Instant, f64)| now.duration_since(*at) <= MEASURED;
        let way: f64 = self.fingers.iter().filter(recent).map(|(_, by)| by).sum();
        self.fingers.clear();
        let speed = way / MEASURED.as_secs_f64();
        if speed.abs() >= SLOWEST {
            self.go(Motion::Fling(speed.clamp(-FASTEST, FASTEST)), now);
        }
    }

    /// The user takes the bar, or presses the key for the end.
    pub fn jump(&mut self, offset: f64, now: Instant) {
        let before = self.visible();
        self.motion = Motion::Rests;
        self.fingers.clear();
        self.offset = self.within(offset);
        self.moved_at = now;
        if self.has(self.offset) {
            self.old = None;
        } else if self.old.is_none() && self.has(before) {
            self.old = Some((before, now + HOLD));
        }
    }

    fn go(&mut self, motion: Motion, now: Instant) {
        self.motion = motion;
        self.moved_at = now;
        self.old = None;
    }

    // --- The next picture

    /// Move everything to where it is at this time.
    pub fn step(&mut self, now: Instant) {
        let time = now.saturating_duration_since(self.moved_at).as_secs_f64();
        self.moved_at = self.moved_at.max(now);
        match self.motion {
            Motion::Rests => {}
            Motion::To(target) => {
                let rest = (target - self.offset) * (-time / WHEEL).exp();
                let rest = rest.signum() * (rest.abs() - SLOWEST * time).max(0.0);
                if (rest * self.scale).abs() < 0.5 {
                    self.offset = target;
                    self.motion = Motion::Rests;
                } else {
                    self.offset = target - rest;
                }
            }
            Motion::Fling(speed) => {
                let left = speed * (-time / FLING).exp();
                let wished = self.offset + (speed - left) * FLING;
                self.offset = self.within(wished);
                self.motion = if left.abs() < SLOWEST || self.offset != wished {
                    Motion::Rests
                } else {
                    Motion::Fling(left)
                };
            }
        }
        if self.old.is_some_and(|(_, until)| until <= now) {
            self.old = None;
        }
    }

    fn wanted(&self) -> Wanted {
        Wanted {
            offset: (self.offset * self.scale).round() / self.scale,
            from: (self.offset - self.view).max(0.0),
            to: (self.offset + 2.0 * self.view).min(self.length),
        }
    }

    /// Something for the app to do, if there is anything new. It hears of it when less than half of a
    /// screen is left in one direction, and once more when everything stands still.
    pub fn tell(&mut self) -> Option<Wanted> {
        let wanted = self.wanted();
        let half = self.view / 2.0;
        let above = (self.offset - half).max(0.0);
        let below = (self.offset + self.view + half).min(self.length);
        let is_short = !self.has_all(above, below);
        let passed = self
            .told
            .map_or(f64::INFINITY, |told| (told.offset - wanted.offset).abs());
        let is_new = if self.motion == Motion::Rests && self.fingers.is_empty() {
            passed * self.scale >= 0.5
        } else {
            is_short && passed >= TELL_AGAIN * self.view
        };
        is_new.then(|| {
            self.told = Some(wanted);
            wanted
        })
    }

    // --- The bar

    /// Where the bar is, and how long, if the content is longer than what is visible.
    pub fn bar(&self, track: f64, smallest: f64) -> Option<(f64, f64)> {
        let end = self.end();
        if end <= 0.0 {
            return None;
        }
        let length = (track * self.view / self.length).max(smallest).min(track);
        let offset = self.within(self.offset);
        Some(((track - length) * offset / end, length))
    }

    /// The offset at which the bar begins at this place.
    pub fn offset_of_bar(&self, at: f64, track: f64, smallest: f64) -> f64 {
        let Some((_, length)) = self.bar(track, smallest) else {
            return 0.0;
        };
        let way = track - length;
        if way <= 0.0 {
            return 0.0;
        }
        self.within(self.end() * at / way)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FRAME: Duration = Duration::from_micros(16_667);

    fn list(offset: f64) -> (Scroller, Instant) {
        let now = Instant::now();
        let content = Content {
            length: 240_000.0,
            offset,
        };
        let mut list = Scroller::new(content, 600.0, 1.0, now);
        list.draw(vec![((offset - 600.0).max(0.0), offset + 1_200.0)]);
        (list, now)
    }

    #[test]
    fn a_step_of_the_wheel_arrives_where_it_should() {
        let (mut list, mut now) = list(0.0);
        list.wheel(100.0, now);
        now += FRAME;
        list.wheel(50.0, now);
        let mut before = 0.0;
        while list.is_moving() {
            now += FRAME;
            list.step(now);
            assert!(list.visible() > before, "it stands still at {before}");
            before = list.visible();
        }
        assert_eq!(before, 150.0);
        // Turning around counts from here, and not from where it was going.
        list.wheel(1_000.0, now);
        now += FRAME;
        list.wheel(-20.0, now);
        let start = list.visible();
        while list.is_moving() {
            now += FRAME;
            list.step(now);
        }
        assert!((list.visible() - start + 20.0).abs() <= 1.0);
        // Nothing is before the beginning.
        list.wheel(-1e9, now);
        list.step(now + Duration::from_secs(5));
        assert_eq!((list.visible(), list.is_moving()), (0.0, false));
    }

    #[test]
    fn a_touchpad_goes_on_for_a_while() {
        let (mut list, mut now) = list(1_000.0);
        for _ in 0..20 {
            now += Duration::from_millis(8);
            list.drag(8.0, now);
        }
        assert_eq!(list.visible(), 1_160.0);
        list.let_go(now);
        let mut speeds = Vec::new();
        while list.is_moving() {
            let before = list.visible();
            now += FRAME;
            list.step(now);
            speeds.push(list.visible() - before);
        }
        assert!(speeds.len() > 30, "it stops at once");
        assert!(speeds[0] > 10.0 && speeds[speeds.len() - 1] <= 1.0);
        // Fingers that rest before they leave do not push.
        list.drag(8.0, now);
        list.let_go(now + Duration::from_millis(200));
        assert!(!list.is_moving());
    }

    #[test]
    fn the_app_hears_early_enough_and_not_too_often() {
        let (mut list, mut now) = list(10_000.0);
        assert_eq!(list.tell(), None, "it knows that already");
        list.drag(200.0, now);
        assert_eq!(list.tell(), None, "enough is left");
        now += FRAME;
        list.drag(150.0, now);
        let wanted = list.tell().expect("less than half of a screen is left");
        assert_eq!(
            (wanted.offset, wanted.from, wanted.to),
            (10_350.0, 9_750.0, 11_550.0)
        );
        now += FRAME;
        list.drag(10.0, now);
        assert_eq!(list.tell(), None, "it was told a moment ago");
        assert!(!list.has_gap());
        now += FRAME;
        list.drag(400.0, now);
        assert!(list.has_gap(), "nothing is there yet");
        assert!(list.tell().is_some());
        list.draw(vec![(9_750.0, 11_550.0)]);
        assert!(!list.has_gap());
        // When it stands still, the app knows exactly where.
        list.drag(3.0, now);
        list.let_go(now + Duration::from_secs(1));
        assert_eq!(list.tell().map(|it| it.offset), Some(10_763.0));
        assert_eq!(list.tell(), None);
    }

    #[test]
    fn after_a_jump_the_old_rows_stay_for_a_moment() {
        let (mut list, now) = list(0.0);
        list.jump(100_000.0, now);
        assert_eq!(list.visible(), 0.0);
        assert_eq!(list.tell().map(|it| it.offset), Some(100_000.0));
        list.step(now + HOLD / 2);
        assert!(!list.has_gap());
        list.step(now + HOLD);
        assert_eq!(list.visible(), 100_000.0);
        assert!(list.has_gap());
        list.draw(vec![(99_400.0, 101_200.0)]);
        assert!(!list.has_gap());
        // Rows that come earlier are seen at once.
        list.jump(0.0, now);
        assert_eq!(list.visible(), 100_000.0);
        list.draw(vec![(0.0, 1_200.0)]);
        assert_eq!(list.visible(), 0.0);
        // Where everything is there, nothing waits.
        list.jump(500.0, now);
        assert_eq!(list.visible(), 500.0);
    }

    #[test]
    fn rows_that_are_added_above_move_what_is_visible() {
        let (mut list, mut now) = list(5_000.0);
        list.wheel(240.0, now);
        now += FRAME;
        list.step(now);
        let before = list.visible();
        list.update(240_240.0, 240.0, 600.0, 1.0);
        assert_eq!(list.visible(), before + 240.0);
        now += Duration::from_secs(2);
        list.step(now);
        assert_eq!(list.visible(), 5_480.0);
        // Most rows are gone.
        list.update(700.0, 0.0, 600.0, 1.0);
        assert_eq!(list.visible(), 100.0);
        list.update(100.0, 0.0, 600.0, 1.0);
        assert_eq!((list.visible(), list.can_move()), (0.0, false));
        assert_eq!(list.bar(600.0, 24.0), None);
    }

    #[test]
    fn the_bar_shows_and_sets_the_place() {
        let (list, _) = list(0.0);
        assert_eq!(list.bar(600.0, 24.0), Some((0.0, 24.0)));
        for at in [0.0, 100.0, 576.0] {
            let offset = list.offset_of_bar(at, 600.0, 24.0);
            let mut there = list.clone();
            there.jump(offset, Instant::now());
            let (seen, _) = there.bar(600.0, 24.0).unwrap();
            assert!((seen - at).abs() < 1e-6, "{seen} and not {at}");
        }
    }

    #[test]
    fn a_place_is_always_at_a_whole_pixel() {
        let now = Instant::now();
        let content = Content {
            length: 10_000.0,
            offset: 0.0,
        };
        let mut list = Scroller::new(content, 600.0, 1.25, now);
        for step in 0..500 {
            list.drag(f64::from(step % 7) * 0.31, now);
            let pixels = list.visible() * 1.25;
            assert!((pixels - pixels.round()).abs() < 1e-9, "{pixels}");
        }
    }
}
