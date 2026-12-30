//! All of a frame appears at once, at the next refresh, and an app that is slow holds up nobody else.

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use arrow_array::Int64Array;
use fdb_query::exec::batch::ExecBatch;
use frt_app::{Batch, Bundle, Version};
use frt_ipc::WritableStaging;
use frt_shell::layout::{Direction, Node};
use frt_shell::proto::pane::Event;
use frt_shell::proto::{Layer, PaneNewBufferReply};
use frt_shell::stored::{Slot, Stored, StoredWindow};
use frt_ui::{CoalescingFrameSource, RemotePane};
use setup::compositor::{Desktop, Part};
use setup::*;
use tasks::{Random, driver, part, rows};

mod setup;
mod tasks;

const LAYERS: u32 = 20;
/// Those before it show parts of one large buffer, and nobody writes into it.
const WRITTEN: u32 = 8;
/// Those before it have a buffer each, into which the app draws for each frame.
const COLORS: u32 = 13;
const SIDE: i32 = 7;

/// The colour says which layer it is, and in which state.
fn color_of(layer: u32, state: u32) -> [u8; 4] {
    [state as u8, (state >> 8) as u8, 100 + layer as u8, 255]
}

/// Each layer moves with each state, and every third one is in the one before it.
fn position(layer: u32, state: u32) -> (i32, i32) {
    let own = (
        (10 * layer + state % 4) as i32,
        (state % 5 + layer % 3) as i32,
    );
    if layer % 3 != 2 {
        return own;
    }
    let outer = position(layer - 1, state);
    (outer.0 + own.0 % 9, outer.1 + own.1)
}

/// The state of all layers in a picture. They must be the same, and all in their places.
fn state_of(parts: &[Part], corner: (i32, i32)) -> Option<u32> {
    let is_ours = |part: &&Part| part.place[2..] == [SIDE, SIDE];
    let ours: Vec<_> = parts.iter().filter(is_ours).collect();
    let first = ours.first()?;
    let state = u32::from(first.color[0]) | u32::from(first.color[1]) << 8;
    assert_eq!(ours.len() as u32, LAYERS, "{ours:?}");
    let layers: HashSet<_> = ours
        .iter()
        .map(|part| {
            let layer = u32::from(part.color[2]) - 100;
            assert_eq!(part.color, color_of(layer, state), "two states: {ours:?}");
            let (x, y) = position(layer, state);
            let place = [corner.0 + x, corner.1 + y, SIDE, SIDE];
            assert_eq!(part.place, place, "layer {layer} in state {state}");
            layer
        })
        .collect();
    assert_eq!(layers.len() as u32, LAYERS);
    Some(state)
}

struct Drawer {
    pane: TestPane,
    states: u32,
    large: u32,
    own: Vec<(u32, WritableStaging)>,
    in_use: HashSet<u32>,
}

impl Drawer {
    fn new(pane: TestPane, states: u32) -> Self {
        let buffer = |width, height| {
            let reply = pane.client.new_buffer(width, height).unwrap();
            let PaneNewBufferReply::Buffer { id, area } = reply else {
                panic!("{reply:?}")
            };
            let bytes = u64::from(width * height * 4);
            (id, WritableStaging::from_fd(area, bytes).unwrap())
        };
        // One pixel for each state and layer.
        let (large, mut pixels) = buffer(states, WRITTEN);
        for (at, pixel) in pixels.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            *pixel = color_of(at as u32 / states, at as u32 % states);
        }
        let own = (WRITTEN..COLORS)
            .map(|_| buffer(SIDE as u32, SIDE as u32))
            .collect();
        Self {
            pane,
            states,
            large,
            own,
            in_use: HashSet::new(),
        }
    }

    fn layer(&mut self, id: u32, state: u32) -> Layer {
        let inside = id % 3 == 2;
        let from = if inside {
            position(id - 1, state)
        } else {
            (0, 0)
        };
        let (x, y) = position(id, state);
        let side = SIDE as f64;
        let place = rect((x - from.0) as f64, (y - from.1) as f64, side, side);
        let color = color_of(id, state);
        let mut layer = if id < WRITTEN {
            pixels(id, place, self.large, [state, id, 1, 1])
        } else if id < COLORS {
            let (buffer, memory) = &mut self.own[(id - WRITTEN) as usize];
            memory.as_chunks_mut::<4>().0.fill(color);
            self.in_use.insert(*buffer);
            pixels(id, place, *buffer, [0, 0, SIDE as u32, SIDE as u32])
        } else {
            setup::color(id, place, u32::from_le_bytes(color))
        };
        layer.parent = inside.then(|| id - 1);
        layer
    }

    /// Wait for a frame, and for the buffers of the last one.
    fn frame(&mut self) -> u64 {
        self.pane.client.request_frame().unwrap();
        let mut frame = None;
        let in_use = &mut self.in_use;
        self.pane.until(|event| {
            match event {
                Event::Frame { number, .. } => frame = Some(number),
                Event::Released { buffer } => _ = in_use.remove(&buffer),
                _ => {}
            }
            frame.filter(|_| in_use.is_empty())
        })
    }

    fn draw_all(mut self) {
        for state in 0..self.states {
            let frame = self.frame();
            let layers = (0..LAYERS).map(|id| self.layer(id, state)).collect();
            self.pane.commit(frame, layers, vec![]);
        }
    }
}

/// The exit check of phase C: 10,000 changes, in four windows at the same time.
#[test]
fn twenty_layers_change_all_at_once() {
    const STATES: u32 = 2_500;
    let run = || {
        // Slower than the number of commits that an app has in a second.
        let mut setup = Setup::new(Desktop::with_refresh(
            Some((500, 400)),
            Duration::from_millis(6),
        ));
        let pane = setup.pane("Layers");
        pane.size();
        let corner = places((500, 400)).panes[0].content;
        let corner = (corner.x, corner.y);
        thread::scope(|scope| {
            scope.spawn(move || Drawer::new(pane, STATES).draw_all());
            let mut last = None;
            let mut seen = 0;
            let end = Instant::now() + Duration::from_secs(60);
            while last != Some(STATES - 1) {
                assert!(Instant::now() < end, "it ends with {last:?}");
                let pictures = std::mem::take(&mut setup.desktop.desktop().pictures);
                for picture in pictures {
                    let Some(state) = state_of(&picture.parts, corner) else {
                        assert_eq!(last, None, "the layers are gone");
                        continue;
                    };
                    assert!(last.is_none_or(|last| last <= state), "it goes back");
                    seen += u32::from(last != Some(state));
                    last = Some(state);
                }
                thread::sleep(Duration::from_millis(5));
            }
            assert_eq!(seen, STATES, "some were never shown");
        });
        setup.no_mistakes();
    };
    thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(run);
        }
    });
}

/// A window with two apps next to each other, as from the day before.
fn beside_each_other(names: [&str; 2]) -> Known {
    let mut app = 0;
    let slots = names.map(|name| {
        app += 1;
        Node::Pane(Slot {
            app,
            kind: String::new(),
            name: name.into(),
        })
    });
    let split = Node::Split {
        direction: Direction::Across,
        share: 0.5,
        parts: Box::new(slots),
    };
    let window = StoredWindow {
        size: (900, 400),
        tabs: vec![split],
        active: 0,
    };
    let stored = Stored {
        open: vec![window],
        closed: vec![],
    };
    Known {
        layout: stored.encode(),
        ..Known::default()
    }
}

/// Draw another state for each frame, until it is over.
fn animate(pane: &TestPane, blue: u8, needs: Duration, is_over: &AtomicBool) -> u32 {
    let mut state = 0;
    while !is_over.load(Ordering::SeqCst) {
        let frame = pane.frame();
        thread::sleep(needs);
        let color = u32::from_le_bytes([state as u8, (state >> 8) as u8, blue, 255]);
        let all = rect(0.0, 0.0, 4_000.0, 4_000.0);
        pane.commit(frame, vec![setup::color(1, all, color)], vec![]);
        state += 1;
    }
    state
}

#[test]
fn a_slow_app_does_not_hold_up_the_one_next_to_it() {
    const REFRESH: Duration = Duration::from_micros(16_667);
    const FAST: u8 = 201;
    const SLOW: u8 = 202;
    let desktop = Desktop::with_refresh(None, REFRESH);
    let known = beside_each_other(["Fast", "Slow"]);
    let mut setup = Setup::with(desktop, known, Duration::from_secs(300));
    let (fast, slow) = (setup.pane("Fast"), setup.pane("Slow"));
    setup
        .desktop
        .until("there are two windows", |it| it.titles().len() == 1);
    let is_over = &AtomicBool::new(false);
    let (drawn, slow_drawn) = thread::scope(|scope| {
        let fast = scope.spawn(move || animate(&fast, FAST, Duration::ZERO, is_over));
        let slow = scope.spawn(move || animate(&slow, SLOW, Duration::from_millis(200), is_over));
        thread::sleep(Duration::from_secs(5));
        is_over.store(true, Ordering::SeqCst);
        (fast.join().unwrap(), slow.join().unwrap())
    });
    assert!((15..=26).contains(&slow_drawn), "{slow_drawn} slow frames");

    let desktop = setup.desktop.desktop();
    // The first and the last refresh in which a state was seen, and how many states there were.
    let mut seen = Vec::new();
    let mut last = None;
    for picture in &desktop.pictures {
        let state = picture.parts.iter().find(|part| part.color[2] == FAST);
        if let Some(state) = state.filter(|state| last != Some(state.color)) {
            last = Some(state.color);
            seen.push(picture.refresh);
        }
    }
    let refreshes = seen.last().unwrap() - seen[0] + 1;
    seen.dedup();
    println!(
        "{} of {refreshes} refreshes used, {drawn} drawn",
        seen.len()
    );
    assert!(refreshes > 250, "{refreshes} refreshes");
    assert!(seen.len() as u64 * 100 >= refreshes * 98, "it is held up");
    drop(desktop);
    setup.no_mistakes();
}

#[test]
fn a_changed_row_is_in_the_next_picture() {
    // Slow, because drawing takes 14 ms without optimization.
    const REFRESH: Duration = Duration::from_millis(60);
    const STEPS: u64 = 80;
    let mut setup = Setup::new(Desktop::with_refresh(Some((500, 400)), REFRESH));
    let window = setup.pane("Tasks");
    let mut pane = RemotePane::new(driver((1, 1)), window.channel.clone());
    let mut source = CoalescingFrameSource::new();
    let mut titles: Vec<String> = (0..40).map(|id| format!("Task {id}")).collect();
    let all = titles.iter().enumerate();
    let all = rows(all.map(|(id, title)| (id as i64, title.as_str())));
    source.push_commit(Version(1), part(Bundle::snapshot(Version(1), all)));
    pane.driver_mut().notify_changed();
    let turns = |pane: &mut RemotePane<()>, source: &mut _, time: Duration| {
        let end = Instant::now() + time;
        while Instant::now() < end {
            pane.turn(source).unwrap();
            thread::sleep(Duration::from_micros(100));
        }
    };
    let end = Instant::now() + LONG;
    while !pane.driver().compositor().is_initialized() || pane.driver().frame_requested() {
        assert!(Instant::now() < end, "nothing is drawn");
        turns(&mut pane, &mut source, Duration::from_millis(10));
    }
    turns(&mut pane, &mut source, Duration::from_millis(100));

    let mut random = Random(7);
    let mut late = 0;
    let mut before = setup.desktop.desktop().screenshot(1);
    for step in 0..STEPS {
        // At any moment, but not so late that nobody could draw it in time.
        let rest = REFRESH.as_micros() as u64 / 2;
        let refresh = loop {
            let tick = setup.desktop.desktop().ticks;
            while setup.desktop.desktop().ticks == tick {
                thread::sleep(Duration::from_micros(50));
            }
            thread::sleep(Duration::from_micros(random.below(rest)));
            let desktop = setup.desktop.desktop();
            if desktop.ticks == tick + 1 {
                break desktop.ticks;
            }
        };
        let row = random.below(10) as usize;
        let version = Version(step + 2);
        let title = format!("Task {row} in version {step}");
        let old = std::mem::replace(&mut titles[row], title.clone());
        let change = rows([(row as i64, old.as_str()), (row as i64, title.as_str())]);
        let change = ExecBatch::with_weights(change, Int64Array::from(vec![-1, 1]));
        let change = Bundle::delta(version, Batch::from(change.unwrap()));
        source.push_commit(version, part(change));
        pane.driver_mut().notify_changed();
        let pictures = setup.desktop.desktop().pictures.len();
        turns(&mut pane, &mut source, REFRESH * 5 / 2);

        let desktop = setup.desktop.desktop();
        let after = desktop.screenshot(1);
        let place = after.difference(&before).expect("nothing has changed");
        assert!(place[3] <= 24, "more than one row has changed: {place:?}");
        before = after;
        let mut drawn = desktop.pictures[pictures..].iter().filter(|it| it.is_drawn);
        let shown = drawn.next().expect("no picture has the row").refresh;
        assert_eq!(drawn.count(), 0, "it was drawn twice");
        late += u32::from(shown > refresh + 1);
    }
    println!("{late} of {STEPS} came later than with the next picture");
    assert!(late <= 2, "{late} came later than with the next picture");
    setup.no_mistakes();
}

/// The app asks its store when it hears of a change, and not when the frame begins.
#[test]
fn what_changes_after_the_question_is_in_the_frame_after_the_next() {
    let mut setup = Setup::new(Desktop::with_refresh(
        Some((500, 400)),
        Duration::from_millis(16),
    ));
    let window = setup.pane("Tasks");
    let mut pane = RemotePane::new(driver((1, 1)), window.channel.clone());
    let mut source = CoalescingFrameSource::new();
    let mut title = "Task in version 1".to_owned();
    let all = rows([(0, title.as_str())]);
    source.push_commit(Version(1), part(Bundle::snapshot(Version(1), all)));
    let mut push = |source: &mut CoalescingFrameSource, version: u64| {
        let new = format!("Task in version {version}");
        let change = rows([(0, title.as_str()), (0, new.as_str())]);
        let change = ExecBatch::with_weights(change, Int64Array::from(vec![-1, 1]));
        let change = Bundle::delta(Version(version), Batch::from(change.unwrap()));
        source.push_commit(Version(version), part(change));
        title = new;
    };
    let shown = |pane: &RemotePane<()>| pane.driver().displayed_version();
    // Nobody but the store tells the pane of a change.
    let until = |pane: &mut RemotePane<()>, source: &mut _, version: u64| {
        let end = Instant::now() + LONG;
        while shown(pane) != Some(Version(version)) {
            assert!(Instant::now() < end, "version {version} is not shown");
            let before = shown(pane);
            pane.turn(source).unwrap();
            if shown(pane) != before {
                assert_eq!(shown(pane), Some(Version(version)));
            }
            thread::sleep(Duration::from_micros(100));
        }
    };
    until(&mut pane, &mut source, 1);
    for round in 1..=30 {
        let version = round * 2;
        push(&mut source, version);
        let before = pane.driver().stats();
        // It asks at once, and the frame has not begun.
        pane.turn(&mut source).unwrap();
        assert_eq!(pane.driver().stats().delta_since(before).take_calls, 0);
        push(&mut source, version + 1);
        until(&mut pane, &mut source, version);
        // The store does not tell of it again, so the pane may not go to sleep now.
        assert!(pane.driver().frame_requested(), "a change is lost");
        until(&mut pane, &mut source, version + 1);
        let end = Instant::now() + LONG;
        while pane.driver().frame_requested() {
            assert!(Instant::now() < end, "it never rests");
            pane.turn(&mut source).unwrap();
            thread::sleep(Duration::from_micros(100));
        }
        let taken = pane.driver().stats().delta_since(before).take_calls;
        assert_eq!(taken, 2, "one bundle for each frame");
    }
    setup.no_mistakes();
}

/// The time that an app gets with its frame is when its picture is seen.
#[test]
fn a_frame_says_when_it_will_be_seen() {
    let refresh = Duration::from_millis(16);
    let mut setup = Setup::new(Desktop::with_refresh(Some((500, 400)), refresh));
    let pane = setup.pane("Clock");
    let (mut right, mut late) = (0, 0);
    for state in 0..100u32 {
        pane.client.request_frame().unwrap();
        let (frame, promised) = pane.until(|event| match event {
            Event::Frame {
                number,
                shown_at_ns,
            } => Some((number, shown_at_ns)),
            _ => None,
        });
        let all = rect(0.0, 0.0, 100.0, 100.0);
        pane.commit(
            frame,
            vec![setup::color(1, all, 0xff00_0000 | state)],
            vec![],
        );
        let at = pane.until(|event| match event {
            Event::Shown { number, at_ns } if number == frame => Some(at_ns),
            _ => None,
        });
        if state > 0 {
            // Whoever begins shortly before a refresh may still get into it, but nobody knows that.
            let refresh = refresh.as_nanos() as i64;
            let early = promised as i64 - at as i64;
            right += u32::from(early.abs() < refresh / 4);
            late += u32::from(early <= -refresh / 4);
            assert!(early < refresh * 5 / 4, "it is seen {early} ns earlier");
        }
        thread::sleep(Duration::from_micros(u64::from(state) * 777 % 20_000));
    }
    println!("{right} of 99 were right, {late} were seen later");
    assert!(right >= 60 && late <= 5, "{right} right, {late} later");
    setup.no_mistakes();
}

#[test]
fn an_app_that_draws_nothing_does_not_spin() {
    let mut setup = Setup::new(Desktop::with_refresh(
        Some((500, 400)),
        Duration::from_millis(10),
    ));
    let pane = setup.pane("Nothing");
    let first = pane.frame();
    let start = Instant::now();
    let mut last = first;
    while start.elapsed() < Duration::from_millis(500) {
        last = pane.frame();
    }
    let frames = last - first;
    assert!((25..=60).contains(&frames), "{frames} frames in 500 ms");
    setup.no_mistakes();
}
