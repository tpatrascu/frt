//! What the user types, copies, pastes, clicks and drops, and who hears of it.

mod setup;
mod tasks;

use std::io::Read;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use frt_app::{Bundle, ColumnMask, Version};
use frt_ipc::{MappedRegion, RegionId, WritableStaging};
use frt_shell::layout::{Direction, Node};
use frt_shell::proto::pane::Event;
use frt_shell::proto::{
    ComposeStep, Cursor, Layer, PaneCopyReply, PaneDragReply, PaneNewBufferReply, PointerKind,
    Purpose, Scroll,
};
use frt_shell::stored::{Slot, Stored, StoredWindow};
use frt_ui::{
    BACKGROUND_COLOR, CoalescingFrameSource, Column, CpuLayerRenderer, FrameDriver, HostConfig,
    Key, KeyedList, KeyedListConfig, MasonryHost, RawWidget, RemotePane, TextInput, build_ui,
};
use setup::compositor::Desktop;
use setup::compositor::user::{LEFT, MIDDLE};
use setup::compositor::writer::*;
use setup::{Known, LONG, Setup, TestPane, middle, paint, places, rect};
use tasks::{QUERY, Task, part, rows};
use wayland_protocols::wp::cursor_shape::v1::server::wp_cursor_shape_device_v1::Shape;
use wayland_protocols::wp::text_input::zv3::server::zwp_text_input_v3::ContentPurpose;

const TEXT: &str = "text/plain;charset=utf-8";
/// Nothing comes in this time, so nothing comes at all.
const SILENCE: Duration = Duration::from_millis(150);

fn content_of(content: frt_ipc::handle::RegionFd) -> Vec<u8> {
    let size = content.size();
    let map = MappedRegion::map(RegionId(0), content, size, false).unwrap();
    map.as_slice().to_vec()
}

/// What an app hears of the user, in short.
fn short(event: Event) -> Option<String> {
    Some(match event {
        Event::Key {
            key,
            text,
            down,
            repeated,
            ..
        } => {
            let way = match (down, repeated) {
                (true, true) => "again",
                (true, false) => "down",
                (false, _) => "up",
            };
            format!("{way} {key} {}", text.unwrap_or_default())
                .trim_end()
                .to_owned()
        }
        Event::Compose { step } => match step {
            ComposeStep::Preedit { text, .. } => format!("unfinished {text}"),
            ComposeStep::Commit { text } => format!("done {text}"),
        },
        Event::Focus { focused } => format!("focus {focused}"),
        Event::Paste { kind, content, .. } => {
            let content = content_of(content);
            format!("paste {kind} {}", String::from_utf8_lossy(&content))
        }
        Event::Drop { x, y, content, .. } => {
            let content = content_of(content);
            format!("drop {x} {y} {}", String::from_utf8_lossy(&content))
        }
        _ => return None,
    })
}

/// So many things that the user has done, without those that nobody asked for.
#[track_caller]
fn hears(pane: &TestPane, count: usize) -> Vec<String> {
    let next = |_| pane.until(short);
    (0..count).map(next).collect()
}

/// Whatever comes until nothing more does.
fn hears_in_silence(pane: &TestPane) -> Vec<String> {
    let mut all = Vec::new();
    let mut last = Instant::now();
    while last.elapsed() < SILENCE {
        while let Some(event) = pane.channel.try_recv_event() {
            let event = Event::decode(1, event.event_id, &event.payload, event.handles).unwrap();
            if let Some(event) = short(event) {
                all.push(event);
                last = Instant::now();
            }
        }
        thread::sleep(Duration::from_millis(1));
    }
    all
}

fn plug_in(setup: &Setup, layouts: &str) {
    setup
        .desktop
        .until("a keyboard is wanted", |it| it.writer.keyboard.is_some());
    setup.desktop.desktop().plug_in(layouts);
}

/// A window with one pane that has the keyboard.
fn with_keys(layouts: &str) -> (Setup, TestPane) {
    let mut setup = Setup::new(Desktop::default());
    let pane = setup.pane("Text");
    // It has the focus from the beginning.
    assert_eq!(hears(&pane, 1), ["focus true"]);
    paint(&pane, 0xff00_00ff);
    plug_in(&setup, layouts);
    setup.desktop.desktop().give_keys(1);
    (setup, pane)
}

/// One window with two apps next to each other. The first one has the focus.
fn beside_each_other() -> Known {
    let slots = [1, 2].map(|app| {
        Node::Pane(Slot {
            app,
            kind: String::new(),
            name: format!("App {app}"),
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

/// A buffer with this content.
fn filled(pane: &TestPane, content: &[u8]) -> u32 {
    let width = content.len().div_ceil(4) as u32;
    let reply = pane.client.new_buffer(width, 1).unwrap();
    let PaneNewBufferReply::Buffer { id, area } = reply else {
        panic!("{reply:?}")
    };
    let mut memory = WritableStaging::from_fd(area, u64::from(width) * 4).unwrap();
    memory.as_mut_slice()[..content.len()].copy_from_slice(content);
    id
}

fn copy(pane: &TestPane, content: &str) -> PaneCopyReply {
    let buffer = filled(pane, content.as_bytes());
    let kinds = vec!["text/plain".into()];
    pane.client
        .copy(kinds, buffer, content.len() as u32)
        .unwrap()
}

#[test]
fn text_arrives_as_it_is_written() {
    let (setup, pane) = with_keys("us,de,ru");
    let layout = |number| setup.desktop.desktop().hold_modifiers(0, number);
    setup.desktop.desktop().strike(KEY_A);
    assert_eq!(hears(&pane, 2), ["down a a", "up a"]);

    // An accent waits for its letter.
    layout(1);
    setup.desktop.desktop().strike(KEY_ACCENT);
    setup.desktop.desktop().strike(KEY_E);
    let heard = hears_in_silence(&pane);
    let written: Vec<_> = heard.iter().filter(|it| it.starts_with("down")).collect();
    assert_eq!(written.last().unwrap().as_str(), "down é é", "{heard:?}");
    assert!(heard.iter().all(|it| !it.contains('´')), "{heard:?}");

    layout(2);
    setup.desktop.desktop().strike(KEY_A);
    assert_eq!(hears(&pane, 2), ["down ф ф", "up ф"]);

    // An input method writes only where the app has a place for it.
    let area = rect(10.0, 20.0, 2.0, 16.0);
    pane.client
        .set_text_area(Some(area), Purpose::Text)
        .unwrap();
    setup
        .desktop
        .until("there is a place", |it| it.writer.field.is_on);
    let content = places((960, 640)).panes[0].content;
    let field = setup.desktop.desktop().writer.field.clone();
    assert_eq!((field.place.2, field.place.3), (2, 16));
    let inside = setup.desktop.desktop().inside(1);
    let corner = (inside[0] + content.x + 10, inside[1] + content.y + 20);
    assert_eq!((field.place.0, field.place.1), corner);
    for (unfinished, done) in [
        (Some("に"), None),
        (Some("にほん"), None),
        (None, Some("日本")),
        (None, Some("👩‍🚀")),
    ] {
        setup.desktop.desktop().compose(unfinished, done);
    }
    let heard = hears_in_silence(&pane);
    let shown = |text: &str| heard.iter().position(|it| it == text);
    let order = ["unfinished に", "unfinished にほん", "done 日本", "done 👩‍🚀"];
    let order = order.map(|text| shown(text).unwrap_or_else(|| panic!("{text}: {heard:?}")));
    assert!(order.is_sorted(), "{heard:?}");

    pane.client.set_text_area(None, Purpose::Text).unwrap();
    setup
        .desktop
        .until("there is none", |it| !it.writer.field.is_on);
    setup.no_mistakes();
}

#[test]
fn a_password_is_called_one() {
    let (setup, pane) = with_keys("us");
    let area = rect(0.0, 0.0, 2.0, 16.0);
    pane.client
        .set_text_area(Some(area), Purpose::Password)
        .unwrap();
    setup.desktop.until("it is a password", |it| {
        it.writer.field.purpose == Some(ContentPurpose::Password)
    });
    setup.no_mistakes();
}

#[test]
fn an_app_without_the_focus_hears_nothing_of_the_keyboard() {
    let known = beside_each_other();
    let mut setup = Setup::with(Desktop::default(), known, Duration::from_secs(300));
    let panes = [setup.pane("App 1"), setup.pane("App 2")];
    panes.iter().for_each(|pane| paint(pane, 0xff00_00ff));
    plug_in(&setup, "us");
    // Each has its own half of the window.
    let click = |half: f64| {
        let size = setup.desktop.desktop().inside(1);
        let at = (f64::from(size[2]) * half, f64::from(size[3]) / 2.0);
        setup.desktop.desktop().click(1, at);
    };
    setup.desktop.desktop().give_keys(1);
    for (with, without, half) in [(0, 1, 0.25), (1, 0, 0.75), (0, 1, 0.25)] {
        click(half);
        hears_in_silence(&panes[with]);
        hears_in_silence(&panes[without]);
        {
            let mut desktop = setup.desktop.desktop();
            desktop.strike(KEY_A);
            desktop.strike_with_control(KEY_C);
            // It stays down when the pointer goes over the other app.
            desktop.key(KEY_CONTROL, true);
            desktop.hold_modifiers(CONTROL, 0);
            let size = desktop.inside(1);
            let at = (f64::from(size[2]) * (1.0 - half), 200.0);
            desktop.point(1, at);
        }
        let held = panes[without].until(|event| match event {
            Event::Pointer { modifiers, .. } => Some(modifiers),
            Event::Key { .. } => panic!("it hears a key"),
            _ => None,
        });
        assert!(!held.control, "it knows that a key is down");
        assert_eq!(hears_in_silence(&panes[without]), Vec::<String>::new());
        let heard = hears_in_silence(&panes[with]);
        assert!(heard.contains(&"down a a".to_owned()), "{heard:?}");
        let mut desktop = setup.desktop.desktop();
        desktop.key(KEY_CONTROL, false);
        desktop.hold_modifiers(0, 0);
    }
    // Another program gets the keyboard while a key is down.
    hears_in_silence(&panes[0]);
    setup.desktop.desktop().key(KEY_A, true);
    assert_eq!(panes[0].until(short), "down a a");
    setup.desktop.desktop().take_keys();
    let heard = hears_in_silence(&panes[0]);
    assert_eq!(heard.last().map(String::as_str), Some("focus false"));
    assert_eq!(hears_in_silence(&panes[1]), Vec::<String>::new());
    setup.no_mistakes();
}

#[test]
fn shortcuts_never_reach_an_app() {
    let (setup, pane) = with_keys("us");
    setup.desktop.desktop().strike_with_control(KEY_T);
    setup.desktop.until("there is another tab", |desktop| {
        desktop.last(1).is_some_and(|it| !it.parts.is_empty()) && desktop.titles() != ["Text"]
    });
    let heard = hears_in_silence(&pane);
    assert!(heard.iter().all(|it| !it.contains(" t")), "{heard:?}");
    assert_eq!(heard.last().map(String::as_str), Some("focus false"));
    setup.no_mistakes();
}

#[test]
fn a_key_that_stays_down_comes_again_and_nothing_wakes_up_afterwards() {
    let (setup, pane) = with_keys("us");
    let area = rect(0.0, 0.0, 2.0, 16.0);
    pane.client
        .set_text_area(Some(area), Purpose::Text)
        .unwrap();
    setup.desktop.desktop().key(KEY_A, true);
    // After 200 ms, 50 times a second.
    thread::sleep(Duration::from_millis(700));
    setup.desktop.desktop().key(KEY_A, false);
    let heard = hears_in_silence(&pane);
    let again = heard.iter().filter(|it| *it == "again a a").count();
    assert!((15..=27).contains(&again), "{again} times");
    assert_eq!(heard.first().map(String::as_str), Some("down a a"));
    assert_eq!(heard.last().map(String::as_str), Some("up a"));

    let commits = setup.desktop.desktop().commits;
    // What wakes up again and again does so in each of them. The system also counts what does not
    // come from us, now and then.
    let woken: Vec<_> = (0..3)
        .map(|_| {
            let before = setup.wakes();
            thread::sleep(Duration::from_secs(2));
            setup.wakes() - before
        })
        .collect();
    assert_eq!(setup.desktop.desktop().commits, commits);
    assert!(woken.contains(&0), "it wakes up {woken:?} times in 2 s");
    setup.no_mistakes();
}

#[test]
fn nobody_knows_what_was_copied_until_the_user_pastes() {
    let (setup, pane) = with_keys("us");
    let other = Other::new(&["TARGETS", TEXT, "image/png"], "Grüße");
    setup.desktop.desktop().copied_elsewhere(&other);
    assert_eq!(hears_in_silence(&pane), Vec::<String>::new());
    assert_eq!(other.wanted.load(Ordering::SeqCst), 0);

    // What is typed after it also comes after it.
    setup.desktop.desktop().strike_with_control(KEY_V);
    setup.desktop.desktop().strike(KEY_E);
    let heard = hears_in_silence(&pane);
    let at = |what: &str| {
        let found = heard.iter().position(|it| it == what);
        found.unwrap_or_else(|| panic!("{what}: {heard:?}"))
    };
    let pasted = heard.iter().position(|it| it.ends_with("Grüße"));
    let pasted = pasted.unwrap_or_else(|| panic!("{heard:?}"));
    assert!(heard[pasted].starts_with("paste text/plain"), "{heard:?}");
    assert!(pasted < at("down e e"), "{heard:?}");
    assert_eq!(other.wanted.load(Ordering::SeqCst), 1);
    setup.no_mistakes();
}

#[test]
fn a_program_that_never_finishes_holds_up_only_its_own_paste() {
    let (setup, pane) = with_keys("us");
    let mut other = Arc::into_inner(Other::new(&[TEXT], vec![b'x'; 1000])).unwrap();
    other.hangs = true;
    setup.desktop.desktop().copied_elsewhere(&Arc::new(other));
    setup.desktop.desktop().strike_with_control(KEY_V);
    setup.desktop.desktop().strike(KEY_A);
    // Meanwhile, the pane goes on.
    let start = Instant::now();
    paint(&pane, 0xffff_0000);
    assert!(start.elapsed() < Duration::from_secs(1));
    let mut heard = Vec::new();
    while !heard.contains(&"down a a".to_owned()) {
        heard.extend(hears(&pane, 1));
    }
    assert!(heard.iter().all(|it| !it.starts_with("paste")), "{heard:?}");
    let waited = start.elapsed();
    assert!(waited < Duration::from_secs(7), "{waited:?}");
    setup.no_mistakes();
}

#[test]
fn an_app_copies_only_just_after_an_input() {
    let (setup, pane) = with_keys("us");
    // To have the focus is no input.
    assert_eq!(copy(&pane, "secret"), PaneCopyReply::NotAllowed);
    assert!(setup.desktop.desktop().writer.copied.is_none());

    setup.desktop.desktop().strike_with_control(KEY_C);
    hears_in_silence(&pane);
    assert_eq!(copy(&pane, "from the app"), PaneCopyReply::Ok);
    setup
        .desktop
        .until("it is copied", |it| it.writer.copied.is_some());
    let mut end = setup.desktop.desktop().paste_elsewhere("text/plain");
    let mut content = String::new();
    end.read_to_string(&mut content).unwrap();
    assert_eq!(content, "from the app");

    // Pasting it into an app of ours does not need the desktop.
    setup.desktop.desktop().strike_with_control(KEY_V);
    let heard = hears_in_silence(&pane);
    let pasted = heard.iter().filter(|it| it.starts_with("paste"));
    let pasted: Vec<_> = pasted.collect();
    assert_eq!(pasted.len(), 1, "{heard:?}");
    assert!(pasted[0].ends_with(" from the app"), "{heard:?}");

    thread::sleep(Duration::from_millis(5_100));
    assert_eq!(copy(&pane, "too late"), PaneCopyReply::NotAllowed);
    setup.no_mistakes();
}

#[test]
fn a_large_paste_drops_no_frame_of_the_app_next_to_it() {
    const REFRESH: Duration = Duration::from_micros(16_667);
    const SIZE: usize = 50_000_000;
    const FAST: u8 = 201;
    let desktop = Desktop::with_refresh(None, REFRESH);
    let mut setup = Setup::with(desktop, beside_each_other(), Duration::from_secs(300));
    let (writer, fast) = (setup.pane("App 1"), setup.pane("App 2"));
    paint(&writer, 0xff00_00ff);
    plug_in(&setup, "us");
    setup.desktop.desktop().give_keys(1);
    let content: Vec<u8> = (0..SIZE).map(|at| (at / 7 % 251) as u8).collect();
    let other = Other::new(&[TEXT], content.clone());
    setup.desktop.desktop().copied_elsewhere(&other);

    let is_over = &AtomicBool::new(false);
    let (pasted, took) = thread::scope(|scope| {
        scope.spawn(move || {
            let mut state = 0u32;
            while !is_over.load(Ordering::SeqCst) {
                let frame = fast.frame();
                let color = 0xff00_0000 | u32::from(FAST) << 16 | (state & 0xffff);
                let all = rect(0.0, 0.0, 4_000.0, 4_000.0);
                fast.commit(frame, vec![setup::color(1, all, color)], vec![]);
                state += 1;
            }
        });
        let _over = tasks::Over(is_over);
        thread::sleep(Duration::from_secs(1));
        let start = Instant::now();
        setup.desktop.desktop().strike_with_control(KEY_V);
        let pasted = writer.until(|event| match event {
            Event::Paste { content, .. } => Some(content),
            _ => None,
        });
        let took = start.elapsed();
        thread::sleep(Duration::from_secs(1));
        (pasted, took)
    });
    assert!(content_of(pasted) == content, "something else has arrived");

    let desktop = setup.desktop.desktop();
    let mut seen = Vec::new();
    let mut last = None;
    for picture in &desktop.pictures {
        let state = picture.parts.iter().find(|part| part.color[2] == FAST);
        if let Some(state) = state.filter(|state| last != Some(state.color)) {
            last = Some(state.color);
            seen.push(picture.refresh);
        }
    }
    seen.dedup();
    let refreshes = seen.last().unwrap() - seen[0] + 1;
    let missed = refreshes - seen.len() as u64;
    println!("{missed} of {refreshes} refreshes missed, the paste took {took:?}");
    assert!(refreshes > 100, "{refreshes} refreshes");
    // The first one may be late, because the app has only begun.
    assert!(missed <= 1, "{missed} of {refreshes} are missing");
    drop(desktop);
    setup.no_mistakes();
}

#[test]
fn the_pointer_belongs_to_the_pane_in_which_the_button_went_down() {
    let known = beside_each_other();
    let mut setup = Setup::with(Desktop::default(), known, Duration::from_secs(300));
    let panes = [setup.pane("App 1"), setup.pane("App 2")];
    for pane in &panes {
        paint(pane, 0xff00_00ff);
        pane.client.set_cursor(Cursor::Hand).unwrap();
    }
    let size = setup.desktop.desktop().inside(1);
    let (width, height) = (f64::from(size[2]), f64::from(size[3]));
    let pointer = |pane: &TestPane| {
        pane.until(|event| match event {
            Event::Pointer {
                kind, x, buttons, ..
            } => Some((kind, x, buttons)),
            _ => None,
        })
    };
    setup
        .desktop
        .desktop()
        .point(1, (width / 4.0, height / 2.0));
    assert_eq!(pointer(&panes[0]).0, PointerKind::Enter);
    setup
        .desktop
        .until("it is a hand", |it| it.user.shape == Some(Shape::Pointer));
    setup.desktop.desktop().press(LEFT);
    let down = pointer(&panes[0]);
    let first = PointerKind::Down {
        button: 0,
        clicks: 1,
    };
    assert_eq!((down.0, down.2), (first, 1));
    setup
        .desktop
        .desktop()
        .point(1, (width * 0.75, height / 2.0));
    let moved = pointer(&panes[0]);
    assert_eq!(moved.0, PointerKind::Move);
    assert!(f64::from(moved.1) > width / 2.0, "it is outside: {moved:?}");
    setup.desktop.desktop().release(LEFT);
    assert_eq!(pointer(&panes[0]).0, PointerKind::Up { button: 0 });
    assert_eq!(pointer(&panes[0]).0, PointerKind::Leave);
    // The other one has heard nothing of it.
    let first = panes[1].until(|event| match event {
        Event::Pointer { kind, buttons, .. } => Some((kind, buttons)),
        _ => None,
    });
    assert_eq!(first, (PointerKind::Enter, 0));
    setup.no_mistakes();
}

#[test]
fn what_is_dropped_arrives_where_it_was_dropped() {
    let mut setup = Setup::new(Desktop::default());
    let pane = setup.pane("App");
    paint(&pane, 0xff00_00ff);
    let content = places((960, 640)).panes[0].content;
    let at = (f64::from(content.x) + 30.0, f64::from(content.y) + 40.0);

    let text = Other::new(&[TEXT], "a word");
    setup.desktop.desktop().drag_elsewhere(&text);
    setup.desktop.desktop().point(1, at);
    setup.desktop.until("it is taken", Desktop::is_accepted);
    assert_eq!(
        text.wanted.load(Ordering::SeqCst),
        0,
        "it is not dropped yet"
    );
    setup.desktop.desktop().release(LEFT);
    let dropped = pane.until(|event| short(event).filter(|it| it.starts_with("drop")));
    assert_eq!(dropped, "drop 30 40 a word");
    setup.desktop.until("it is over", |it| !it.is_dragging());

    // Files are for the broker. The app does not even get their names.
    let list = "file:///home/somebody/a%20b.txt\r\nfile:///home/somebody/c.txt\r\n";
    let files = Other::new(&["text/uri-list", TEXT], list);
    setup.desktop.desktop().drag_elsewhere(&files);
    setup.desktop.desktop().point(1, at);
    setup.desktop.until("it is taken", Desktop::is_accepted);
    setup.desktop.desktop().release(LEFT);
    setup.until_known("the broker knows", |known| known.dropped.len() == 1);
    let (launch, files) = setup.known.lock().unwrap().dropped[0].clone();
    assert_eq!(launch, pane.number);
    assert_eq!(files.len(), 2, "{files:?}");
    assert!(files[0].ends_with("a%20b.txt") || files[0].ends_with("a b.txt"));
    let heard = hears_in_silence(&pane);
    assert!(heard.iter().all(|it| !it.contains("somebody")), "{heard:?}");
    setup.desktop.until("it is over", |it| !it.is_dragging());

    // Nobody takes it above the tabs.
    setup.desktop.desktop().drag_elsewhere(&text);
    setup.desktop.desktop().point(1, (30.0, 5.0));
    thread::sleep(SILENCE);
    assert!(!setup.desktop.desktop().is_accepted());
    setup.desktop.desktop().release(LEFT);
    assert_eq!(hears_in_silence(&pane), Vec::<String>::new());
    setup.no_mistakes();
}

/// The program behind the first one writes slowly. Meanwhile, the user already drags the next one.
#[test]
fn a_drop_ends_only_itself() {
    let mut setup = Setup::new(Desktop::default());
    let pane = setup.pane("App");
    paint(&pane, 0xff00_00ff);
    let content = places((960, 640)).panes[0].content;
    let at = (f64::from(content.x) + 30.0, f64::from(content.y) + 40.0);
    let mut slow = Arc::into_inner(Other::new(&[TEXT], vec![b'x'; 1000])).unwrap();
    slow.hangs = true;
    let slow = Arc::new(slow);
    setup.desktop.desktop().drag_elsewhere(&slow);
    setup.desktop.desktop().point(1, at);
    setup.desktop.until("it is taken", Desktop::is_accepted);
    setup.desktop.desktop().release(LEFT);
    setup.desktop.until("nobody reads it", |_| {
        slow.wanted.load(Ordering::SeqCst) == 1
    });

    let text = Other::new(&[TEXT], "a word");
    setup.desktop.desktop().drag_elsewhere(&text);
    setup.desktop.desktop().point(1, at);
    setup.desktop.until("it is taken", Desktop::is_accepted);
    thread::sleep(frt_shell::carry::PATIENCE + Duration::from_millis(500));
    setup.no_mistakes();
    setup.desktop.desktop().release(LEFT);
    let dropped = pane.until(|event| short(event).filter(|it| it.starts_with("drop")));
    assert_eq!(dropped, "drop 30 40 a word");
    setup.desktop.until("it is over", |it| !it.is_dragging());
    setup.no_mistakes();
}

#[test]
fn an_app_drags_only_while_the_button_is_down() {
    let mut setup = Setup::new(Desktop::default());
    let pane = setup.pane("App");
    paint(&pane, 0xff00_00ff);
    let content = places((960, 640)).panes[0].content;
    let drag = |what: &str| {
        let buffer = filled(&pane, what.as_bytes());
        let kinds = vec!["text/plain".into()];
        pane.client.drag(kinds, buffer, what.len() as u32).unwrap()
    };
    setup.click(1, content);
    pane.until(|event| match event {
        Event::Pointer { kind, .. } => (kind == PointerKind::Up { button: 0 }).then_some(()),
        _ => None,
    });
    assert_eq!(drag("too late"), PaneDragReply::NotAllowed);
    assert!(!setup.desktop.desktop().is_dragging());

    setup.desktop.desktop().press(LEFT);
    pane.until(|event| match event {
        Event::Pointer { kind, .. } => matches!(kind, PointerKind::Down { .. }).then_some(()),
        _ => None,
    });
    assert_eq!(drag("a card"), PaneDragReply::Ok);
    setup.desktop.until("it is dragged", Desktop::is_dragging);
    assert!(setup.desktop.desktop().user.icon.is_some());
    let at = middle(content);
    setup.desktop.desktop().point(1, at);
    setup.desktop.until("it is taken", Desktop::is_accepted);
    setup.desktop.desktop().release(LEFT);
    let dropped = pane.until(|event| short(event).filter(|it| it.starts_with("drop")));
    assert!(dropped.ends_with("a card"), "{dropped}");
    setup.desktop.until("it is over", |it| !it.is_dragging());
    setup.no_mistakes();
}

#[derive(Debug, Clone, PartialEq)]
enum Wish {
    Text(String),
    Open(i64),
}

const FIELD: f64 = 40.0;
const ROW: f64 = 40.0;

/// A field to write into, and below it a list in which each row is a button.
fn writing(size: (f32, f32)) -> FrameDriver<Wish> {
    let list = f64::from(size.1) - FIELD;
    let config = KeyedListConfig::new(ROW, size.0.into(), list);
    let (list, widget) = KeyedList::<Task, Wish>::new(QUERY, config, |row| {
        row.button("Open", |id| Wish::Open(*id));
        row.label(ColumnMask::of(1), |task| Arc::from(task.title));
    });
    let root = Column::<Wish>::new()
        .gap(0.0)
        .child(TextInput::new("").on_change(Wish::Text))
        .flex_child(RawWidget(widget), 1.0);
    let (root, bindings) = build_ui(root);
    let font = std::fs::read("/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf");
    let config = HostConfig::new(1, 1, font.into_iter().collect());
    let host = MasonryHost::new(root, config);
    let renderer = CpuLayerRenderer::new(Some(BACKGROUND_COLOR));
    let mut driver = FrameDriver::new(host, bindings, renderer);
    driver.register_list::<Task>(list);
    driver
}

fn turn_for(
    pane: &mut RemotePane<Wish>,
    source: &mut CoalescingFrameSource,
    time: Duration,
) -> Vec<Wish> {
    let start = Instant::now();
    let mut wishes = Vec::new();
    while start.elapsed() < time {
        pane.turn(source).unwrap();
        // What was written into an element is not a shortcut of the app as well.
        for it in pane.keys() {
            let is_letter = matches!(it.key, Key::Character(_)) && it.state.is_down();
            assert!(!is_letter || it.modifiers.ctrl(), "{it:?}");
        }
        wishes.extend(pane.take_commands());
        thread::sleep(Duration::from_millis(1));
    }
    wishes
}

/// The whole way, from the desktop to an element of an app and back.
#[test]
fn elements_of_an_app_get_what_the_user_does() {
    const PAUSE: Duration = Duration::from_millis(400);
    const QUIET: Duration = Duration::from_millis(200);
    let refresh = Duration::from_micros(16_667);
    let mut setup = Setup::new(Desktop::with_refresh(None, refresh));
    let raw = setup.pane("Tasks");
    let content = places((960, 640)).panes[0].content;
    let size = (content.width as f32, content.height as f32);
    let mut pane = RemotePane::new(writing(size), raw.channel.clone());
    let mut source = CoalescingFrameSource::new();
    let titles: Vec<_> = (0..2_000).map(|id| (id, format!("Task {id}"))).collect();
    let all = rows(titles.iter().map(|(id, title)| (*id, title.as_str())));
    source.push_commit(Version(1), part(Bundle::snapshot(Version(1), all)));
    pane.driver_mut().notify_changed();
    turn_for(&mut pane, &mut source, PAUSE);
    plug_in(&setup, "us,de");
    setup.desktop.desktop().give_keys(1);
    let corner = (f64::from(content.x), f64::from(content.y));
    let at = |x: f64, y: f64| (corner.0 + x, corner.1 + y);

    // A click into the field, then letters, an accent, a text of an input method, and a paste.
    setup.desktop.desktop().click(1, at(60.0, 15.0));
    let end = Instant::now() + LONG;
    while !setup.desktop.desktop().writer.field.is_on
        || setup.desktop.desktop().user.shape != Some(Shape::Text)
    {
        assert!(Instant::now() < end, "there is nothing to write into");
        turn_for(&mut pane, &mut source, QUIET);
    }
    {
        let mut desktop = setup.desktop.desktop();
        desktop.strike(KEY_A);
        desktop.hold_modifiers(0, 1);
        desktop.strike(KEY_ACCENT);
        desktop.strike(KEY_E);
        desktop.hold_modifiers(0, 0);
        desktop.compose(Some("に"), None);
        desktop.compose(None, Some("日本"));
        desktop.copied_elsewhere(&Other::new(&[TEXT], "👩‍🚀!"));
        desktop.strike_with_control(KEY_V);
    }
    let mut wishes = turn_for(&mut pane, &mut source, PAUSE);
    let expected = Wish::Text("aé日本👩‍🚀!".into());
    let end = Instant::now() + LONG;
    while wishes.last() != Some(&expected) {
        assert!(Instant::now() < end, "{wishes:?}");
        wishes.extend(turn_for(&mut pane, &mut source, QUIET));
    }

    // A shortcut of the app writes nothing, and the app hears of it.
    setup.desktop.desktop().strike_with_control(KEY_E);
    let end = Instant::now() + LONG;
    while pane
        .keys()
        .iter()
        .all(|it| it.key != Key::Character("e".into()))
    {
        assert!(Instant::now() < end, "the app does not hear of it");
        pane.turn(&mut source).unwrap();
    }
    assert_eq!(pane.take_commands(), []);

    // The user moves the list and clicks, and the app only hears of it afterwards. Rows were added above
    // as well. The button is that of the row which the user saw.
    let mut first = 0;
    for step in 1..=12 {
        let end = {
            setup.desktop.desktop().point(1, at(30.0, 300.0));
            // Not further than the rows that the app has drawn.
            setup
                .desktop
                .desktop()
                .wheel(f64::from(step * 19 % 60) + 5.0);
            thread::sleep(PAUSE);
            // On a busy computer, the list may still be moving.
            let commits = || setup.desktop.desktop().commits;
            let mut before = commits();
            loop {
                thread::sleep(QUIET);
                let now = commits();
                if now == before {
                    break;
                }
                before = now;
            }
            let y = 100.0 + f64::from(step * 37 % 400);
            setup.desktop.desktop().click(1, at(30.0, y));
            y
        };
        let is_changed = step % 3 == 0;
        if is_changed {
            let version = Version(1 + u64::from(step as u32));
            let titles: Vec<_> = (1..=3).map(|at| (first - at, "New".to_owned())).collect();
            let new = rows(titles.iter().map(|(id, title)| (*id, title.as_str())));
            let weights = arrow_array::Int64Array::from(vec![1; 3]);
            let new = fdb_query::exec::batch::ExecBatch::with_weights(new, weights).unwrap();
            let change = Bundle::delta(version, frt_app::Batch::from(new));
            source.push_commit(version, part(change));
            pane.driver_mut().notify_changed();
        }
        let mut wishes = turn_for(&mut pane, &mut source, PAUSE);
        // Until the app has heard of everything.
        loop {
            let place =
                |pane: &RemotePane<Wish>| pane.driver().list::<Task>(QUERY).unwrap().scroll_y();
            let before = place(&pane);
            wishes.extend(turn_for(&mut pane, &mut source, QUIET));
            if place(&pane) == before {
                break;
            }
        }
        if is_changed {
            first -= 3;
        }
        let list = pane.driver().list::<Task>(QUERY).unwrap();
        // Nothing has moved since the click, so this is what the user saw.
        let row = ((list.scroll_y() + end - top_of(&pane)) / ROW).floor() as i64 + first;
        let inside = (list.scroll_y() + end - top_of(&pane)).rem_euclid(ROW);
        if (8.0..32.0).contains(&inside) {
            assert_eq!(wishes, [Wish::Open(row)], "step {step}");
        }
    }

    // Where the user sees only grey lines, a click does nothing, whatever is there afterwards.
    setup.desktop.desktop().wheel(400.0);
    thread::sleep(PAUSE);
    setup.desktop.desktop().click(1, at(30.0, 300.0));
    assert_eq!(turn_for(&mut pane, &mut source, PAUSE), []);
    setup.no_mistakes();
}

/// Where the list begins in the pane.
fn top_of(pane: &RemotePane<Wish>) -> f64 {
    let driver = pane.driver();
    let list = driver.list::<Task>(QUERY).unwrap();
    driver
        .host()
        .widget_window_rect(list.widget_id())
        .unwrap()
        .y0
}

/// The app then has nothing to draw, but the service has to know that it has heard of it.
#[test]
fn a_list_goes_on_after_less_than_a_point() {
    const PAUSE: Duration = Duration::from_millis(400);
    let mut desktop = Desktop::with_refresh(None, Duration::from_micros(16_667));
    desktop.scale = Some(240);
    let mut setup = Setup::new(desktop);
    let raw = setup.pane("Tasks");
    let content = places((960, 640)).panes[0].content;
    let size = (content.width as f32, content.height as f32);
    let mut pane = RemotePane::new(writing(size), raw.channel.clone());
    let mut source = CoalescingFrameSource::new();
    let titles: Vec<_> = (0..2_000).map(|id| (id, format!("Task {id}"))).collect();
    let all = rows(titles.iter().map(|(id, title)| (*id, title.as_str())));
    source.push_commit(Version(1), part(Bundle::snapshot(Version(1), all)));
    pane.driver_mut().notify_changed();
    turn_for(&mut pane, &mut source, PAUSE);
    let at = (f64::from(content.x) + 60.0, f64::from(content.y) + 200.0);
    setup.desktop.desktop().point(1, at);

    let offset = |pane: &RemotePane<Wish>| pane.driver().list::<Task>(QUERY).unwrap().scroll_y();
    for (step, expected) in [(1.5, 1.5), (0.5, 2.0), (5_000.0, 5_002.0)] {
        setup.desktop.desktop().fingers(step);
        // They rest there, so the list does not go on by itself.
        turn_for(&mut pane, &mut source, PAUSE);
        setup.desktop.desktop().lift_fingers();
        turn_for(&mut pane, &mut source, PAUSE);
        assert_eq!(offset(&pane), expected, "after {step}");
    }
    setup.no_mistakes();
}

/// Between a commit and its picture, the user still sees the one before, and clicks into that.
#[test]
fn a_click_names_what_was_visible() {
    const REFRESH: Duration = Duration::from_millis(400);
    let mut setup = Setup::new(Desktop::with_refresh(None, REFRESH));
    let pane = setup.pane("App");
    let content = places((960, 640)).panes[0].content;
    let list = |rgba: u32| Layer {
        scroll: Some(Scroll {
            length: 20_000.0,
            offset: 0.0,
            moved: 0.0,
            row: 20.0,
        }),
        ..setup::color(1, rect(0.0, 0.0, 4_000.0, 400.0), rgba)
    };
    let first = pane.frame();
    pane.commit(first, vec![list(0xff00_00ff)], vec![]);
    pane.shown(first);
    let at = (f64::from(content.x) + 50.0, f64::from(content.y) + 50.0);
    let click = || {
        setup.desktop.desktop().click(1, at);
        pane.until(|event| match event {
            Event::Pointer {
                frame,
                kind: PointerKind::Down { .. },
                within,
                ..
            } => Some((frame, within.unwrap().offset)),
            _ => None,
        })
    };
    assert_eq!(click(), (first, 0.0));

    // The app has drawn something new, and the user has moved the list. Neither is visible yet.
    let second = pane.frame();
    pane.commit(second, vec![list(0xffff_0000)], vec![]);
    pane.shown(second);
    let third = pane.frame();
    pane.commit(third, vec![list(0xff00_ff00)], vec![]);
    setup.desktop.desktop().wheel(30.0);
    thread::sleep(REFRESH / 8);
    assert_eq!(click(), (second, 0.0));
    pane.shown(third);
    thread::sleep(3 * REFRESH);
    let (frame, offset) = click();
    assert_eq!(frame, third);
    assert!(offset > 10.0, "{offset}");
    setup.no_mistakes();
}

#[test]
fn the_middle_button_pastes_what_is_marked() {
    let (setup, pane) = with_keys("us");
    let (copied, marked) = (Other::new(&[TEXT], "copied"), Other::new(&[TEXT], "marked"));
    setup.desktop.desktop().copied_elsewhere(&copied);
    setup.desktop.desktop().marked_elsewhere(&marked);
    assert_eq!(hears_in_silence(&pane), Vec::<String>::new());
    let content = places((960, 640)).panes[0].content;
    {
        let mut desktop = setup.desktop.desktop();
        desktop.point(1, middle(content));
        desktop.press(MIDDLE);
        desktop.release(MIDDLE);
    }
    let heard = hears_in_silence(&pane);
    assert_eq!(heard.len(), 1, "{heard:?}");
    assert!(heard[0].ends_with(" marked"), "{heard:?}");
    let wanted = [&copied, &marked].map(|it| it.wanted.load(Ordering::SeqCst));
    assert_eq!(wanted, [0, 1]);
    setup.no_mistakes();
}
