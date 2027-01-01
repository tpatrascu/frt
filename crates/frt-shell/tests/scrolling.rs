//! The user moves lists on a small desktop of our own.

mod setup;
mod tasks;

use std::collections::HashMap;
use std::sync::atomic::AtomicBool;
use std::thread;
use std::time::{Duration, Instant};

use frt_shell::layout::Rect as PlaceIn;
use frt_shell::proto::pane::Event;
use frt_shell::proto::{Layer, PaneCommitReply, Scroll, Why};
use setup::compositor::user::LEFT;
use setup::compositor::{Desktop, Picture};
use setup::{Setup, TestPane, color, paint, pixels, places, rect};
use tasks::busy;

const ROW: u32 = 20;
/// Rows of a page. The next one begins two points before its end.
const ROWS: u32 = 40;
const LIST: u32 = 1;
const REFRESH: Duration = Duration::from_micros(16_667);

/// Says in its colour which row it is.
fn row_color(row: u32) -> [u8; 4] {
    let [low, high, ..] = (row + 1).to_le_bytes();
    [low, high, 200, 255]
}

fn list(content: PlaceIn, rows: u32, offset: f64, moved: f64) -> Layer {
    let place = rect(0.0, 0.0, content.width.into(), content.height.into());
    Layer {
        scroll: Some(Scroll {
            length: f64::from(rows * ROW),
            offset,
            moved,
            row: ROW as f32,
        }),
        ..color(LIST, place, 0xff20_2020)
    }
}

/// A page of the list that begins with this row.
fn page(pane: &TestPane, id: u32, width: u32, first: u32) -> Layer {
    let height = ROWS * ROW;
    let buffer = pane.lines(width, height, |y| row_color(first + y / ROW));
    let place = rect(0.0, f64::from(first * ROW), width.into(), height.into());
    Layer {
        parent: Some(LIST),
        ..pixels(id, place, buffer, [0, 0, width, height])
    }
}

/// How far the list has moved in this picture. Every line of it is there, and where it belongs.
#[track_caller]
fn offset(picture: &Picture, content: PlaceIn) -> i32 {
    let mut found = None;
    let mut end = content.y;
    for part in &picture.parts {
        let [low, high, 200, _] = part.color else {
            continue;
        };
        let row = i32::from(u16::from_le_bytes([low, high])) - 1;
        let [x, y, width, height] = part.place;
        assert_eq!((x, width), (content.x, content.width));
        assert_eq!(part.source[3], f64::from(height), "it is stretched");
        assert_eq!(part.source[1].fract(), 0.0, "it is between two pixels");
        let line = row * ROW as i32 + part.source[1] as i32 % ROW as i32;
        let offset = line - (y - content.y);
        assert_eq!(*found.get_or_insert(offset), offset, "{:?}", picture.parts);
        assert!(y <= end, "a gap: {:?}", picture.parts);
        end = y + height;
    }
    assert_eq!(end, content.y + content.height, "{:?}", picture.parts);
    found.unwrap()
}

/// How far it had moved in each picture since then.
#[track_caller]
fn way(setup: &Setup, since: usize, content: PlaceIn) -> Vec<i32> {
    let pictures = &setup.desktop.desktop().pictures[since..];
    pictures.iter().map(|it| offset(it, content)).collect()
}

#[test]
fn a_list_moves_without_its_app() {
    let mut setup = Setup::new(Desktop::with_refresh(None, REFRESH));
    let pane = setup.pane("App");
    let (width, height, _) = pane.size();
    let content = places((960, 640)).panes[0].content;
    assert_eq!(
        (width as i32, height as i32),
        (content.width, content.height)
    );
    let frame = pane.frame();
    let width = width as u32;
    let mut layers = vec![list(content, 1_000, 0.0, 0.0)];
    layers.extend((0..4).map(|at| page(&pane, 2 + at, width, at * ROWS)));
    pane.commit(frame, layers, vec![]);
    pane.shown(frame);
    let is_at = |picture: &Picture, expected: i32| offset(picture, content) == expected;
    setup.until_shown(1, "the beginning", |picture| is_at(picture, 0));

    let middle = (400.0, 300.0);
    let start = {
        let mut desktop = setup.desktop.desktop();
        desktop.point(1, middle);
        desktop.wheel(20.0);
        desktop.pictures.len()
    };
    // Two steps, each as large as for other programs.
    let step = 2.0 * f64::from(content.height).powf(2.0 / 3.0);
    let end = step.round() as i32;
    setup.until_shown(1, "the wheel moves it", |picture| is_at(picture, end));
    let way = way(&setup, start, content);
    assert!(way.len() > 5, "it jumps: {way:?}");
    assert!(way.is_sorted(), "{way:?}");
    let place = pane.until(|event| match event {
        Event::Scrolled { layer, offset, .. } if layer == LIST && offset == f64::from(end) => {
            Some(offset)
        }
        _ => None,
    });
    assert_eq!(place, f64::from(end));

    // Fingers move it by as much as they move, and it goes on when they leave.
    for _ in 0..10 {
        setup.desktop.desktop().fingers(12.0);
        thread::sleep(Duration::from_millis(8));
    }
    setup.until_shown(1, "the fingers move it", |picture| {
        is_at(picture, end + 120)
    });
    setup.desktop.desktop().fingers(12.0);
    setup.desktop.desktop().lift_fingers();
    setup.until_shown(1, "it goes on", |picture| {
        offset(picture, content) > end + 180
    });

    // Then it rests, and nobody does anything.
    thread::sleep(Duration::from_millis(2_500));
    let before = setup.desktop.desktop().pictures.len();
    thread::sleep(Duration::from_millis(300));
    assert_eq!(setup.desktop.desktop().pictures.len(), before);
    setup.no_mistakes();
}

#[test]
fn rows_above_move_nothing_that_is_visible() {
    let mut setup = Setup::new(Desktop::with_refresh(None, REFRESH));
    let pane = setup.pane("App");
    let (width, ..) = pane.size();
    let content = places((960, 640)).panes[0].content;
    let width = width as u32;
    let frame = pane.frame();
    let mut layers = vec![list(content, 1_000, 1_610.0, 0.0)];
    layers.extend((0..3).map(|at| page(&pane, 2 + at, width, (at + 1) * ROWS)));
    pane.commit(frame, layers, vec![]);
    setup.until_shown(1, "the middle", |picture| {
        picture.parts.iter().any(|it| it.color[2] == 200) && offset(picture, content) == 1_610
    });
    let first = setup.desktop.desktop().pictures.len();
    // Seven rows are added above. The same pages are further down now.
    let frame = pane.frame();
    let mut layers = vec![list(content, 1_007, 0.0, f64::from(7 * ROW))];
    for at in 0..3 {
        let mut page = page(&pane, 2 + at, width, (at + 1) * ROWS);
        page.position.y += f64::from(7 * ROW);
        layers.push(page);
    }
    pane.commit(frame, layers, vec![]);
    pane.shown(frame);
    let way = way(&setup, first, content);
    assert!(way.iter().all(|at| *at == 1_610), "it jumps: {way:?}");
    setup.no_mistakes();
}

/// Whether grey lines are visible.
fn has_lines(picture: &Picture) -> bool {
    let mut parts = picture.parts.iter();
    parts.any(|part| part.size.0 == 1 && part.size.1 > 1)
}

/// Upper end and height of the bar.
fn bar(picture: &Picture, content: PlaceIn) -> Option<(i32, i32)> {
    let mut parts = picture.parts.iter();
    let bar = parts.find(|part| part.color == [0x40, 0x40, 0x40, 0x80])?;
    Some((bar.place[1] - content.y, bar.place[3]))
}

#[test]
fn a_jump_does_not_wait_for_the_app() {
    let mut setup = Setup::new(Desktop::with_refresh(None, REFRESH));
    let pane = setup.pane("App");
    let (width, ..) = pane.size();
    let content = places((960, 640)).panes[0].content;
    let width = width as u32;
    let frame = pane.frame();
    let mut layers = vec![list(content, 1_000, 0.0, 0.0)];
    layers.extend((0..2).map(|at| page(&pane, 2 + at, width, at * ROWS)));
    pane.commit(frame, layers, vec![]);
    setup.until_shown(1, "the bar at the beginning", |picture| {
        bar(picture, content).is_some_and(|(at, _)| at == 2) && offset(picture, content) == 0
    });
    let (_, length) = bar(setup.desktop.desktop().last(1).unwrap(), content).unwrap();

    // The user takes the bar and moves it to the end.
    let right = f64::from(content.x + content.width - 5);
    let top = f64::from(content.y + 2) + 5.0;
    let start = {
        let mut desktop = setup.desktop.desktop();
        desktop.point(1, (right, top));
        desktop.press(LEFT);
        desktop.point(1, (right, top + 2_000.0));
        desktop.pictures.len()
    };
    let end = 1_000 * ROW as i32 - content.height;
    let place = pane.until(|event| match event {
        Event::Scrolled {
            offset,
            wanted_from,
            wanted_to,
            ..
        } => Some((offset, wanted_from, wanted_to)),
        _ => None,
    });
    let from = f64::from(end - content.height);
    assert_eq!(place, (f64::from(end), from, f64::from(1_000 * ROW)));
    setup.until_shown(1, "grey lines", has_lines);
    {
        let desktop = setup.desktop.desktop();
        let pictures = &desktop.pictures[start..];
        let first = pictures.iter().position(has_lines).unwrap();
        // Before them, the old rows. Three to five refreshes are 50 to 83 ms.
        for picture in &pictures[..first] {
            assert_eq!(offset(picture, content), 0);
        }
        let last = desktop.last(1).unwrap();
        let at_end = content.height - 2 - length;
        assert_eq!(bar(last, content), Some((at_end, length)));
        assert!(
            !last.parts.iter().any(|part| part.color[2] == 200),
            "old rows"
        );
    }
    // Then the app draws them, and they are where they belong.
    let frame = pane.frame();
    let layers = (0..2).map(|at| page(&pane, 2 + at, width, 920 + at * ROWS));
    pane.commit(frame, layers.collect(), vec![]);
    setup.until_shown(1, "the end", |picture| {
        !has_lines(picture) && offset(picture, content) == end
    });
    setup.desktop.desktop().release(LEFT);
    setup.no_mistakes();
}

/// An app says how high its rows are. It can neither end the service for all others with that, nor
/// take much memory.
#[test]
fn a_huge_row_does_no_harm() {
    let mut setup = Setup::new(Desktop::with_refresh(None, REFRESH));
    let other = setup.pane("Other");
    let pane = setup.pane("App");
    let with_row = |row: f32| {
        let place = rect(0.0, 0.0, 400.0, 400.0);
        Layer {
            scroll: Some(Scroll {
                length: 1_000_000.0,
                offset: 0.0,
                moved: 0.0,
                row,
            }),
            ..color(LIST, place, 0xff20_2020)
        }
    };
    for row in [1e9, 1e8, 16_385.0] {
        let frame = pane.frame();
        let reply = pane.client.commit(frame, vec![with_row(row)], vec![]);
        let why = Why::WrongSize { layer: LIST };
        assert_eq!(reply.unwrap(), PaneCommitReply::Refused { why }, "{row}");
    }
    // No page is there, so all of it is grey lines.
    let frame = pane.frame();
    pane.commit(frame, vec![with_row(16_384.0)], vec![]);
    // Each of the two has a window.
    setup.until_shown(2, "grey lines", has_lines);
    {
        let desktop = setup.desktop.desktop();
        let parts = &desktop.last(2).unwrap().parts;
        let lines = (parts.iter()).find(|part| part.size.0 == 1 && part.size.1 > 1);
        // The lines move by up to one row.
        let height = lines.unwrap().size.1;
        assert!((400..=801).contains(&height), "{height}");
    }
    paint(&other, 0xff10_8040);
    setup.no_mistakes();
}

/// The exit check of phase D.
#[test]
fn ten_thousand_rows_move_in_every_refresh_although_the_app_is_slow() {
    const TIME: Duration = Duration::from_secs(60);
    // Points for every 4 ms, so up to 12,000 in a second. The sum of a few steps is never a multiple of
    // a row, which is 24 points high. Otherwise grey lines would look the same after moving.
    // While the steps change, that cannot be avoided.
    const STEPS: [f64; 6] = [1.0, 5.0, -2.0, 25.0, -13.0, 49.0];
    let mut setup = Setup::new(Desktop::with_refresh(Some((500, 600)), REFRESH));
    let channel = setup.pane("Tasks").channel.clone();
    let is_over = &AtomicBool::new(false);
    let (refreshes, changes, frames) = thread::scope(|scope| {
        let over = tasks::Over(is_over);
        let app = scope.spawn(move || busy(channel, 10_000, is_over));
        // The bar is there as soon as the list is.
        let content = places((500, 600)).panes[0].content;
        setup.until_shown(1, "the list", |picture| bar(picture, content).is_some());
        setup.desktop.desktop().point(1, (200.0, 400.0));
        let start = Instant::now();
        let mut first = None;
        let mut changes = Vec::new();
        let mut last_part = 0;
        while start.elapsed() < TIME {
            thread::sleep(Duration::from_millis(4));
            let part = start.elapsed().as_millis() as usize / 700;
            let mut desktop = setup.desktop.desktop();
            desktop.fingers(STEPS[part % STEPS.len()]);
            if part != last_part {
                last_part = part;
                changes.push(desktop.ticks);
            }
            if start.elapsed() > Duration::from_millis(100) {
                first.get_or_insert(desktop.ticks + 1);
            }
        }
        let last = setup.desktop.desktop().ticks;
        drop(over);
        (first.unwrap()..=last, changes, app.join().unwrap())
    });
    let desktop = setup.desktop.desktop();
    let mut last: HashMap<u64, &Picture> = HashMap::new();
    last.extend(desktop.pictures.iter().map(|it| (it.refresh, it)));
    let (mut all, mut used, mut gaps) = (0, 0, 0);
    let mut before = None;
    for refresh in refreshes {
        let now = last.get(&refresh).copied();
        let has_moved = now.is_some_and(|now| before != Some(&now.parts));
        before = now.map(|now| &now.parts).or(before);
        if changes.iter().any(|at| (*at..=at + 2).contains(&refresh)) {
            continue;
        }
        all += 1;
        used += u64::from(has_moved);
        gaps += u32::from(now.is_some_and(has_lines));
    }
    println!("{used} of {all} refreshes used, {gaps} with grey lines, {frames} frames of the app");
    assert!(all > 3_000, "{all} refreshes");
    assert!(all - used <= all / 1_000, "{used} of {all} refreshes used");
    drop(desktop);
    setup.no_mistakes();
}
