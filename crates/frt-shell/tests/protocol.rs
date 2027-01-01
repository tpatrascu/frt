//! The UI service against a compositor that notes every mistake in the order of the protocol.

use std::thread;
use std::time::Duration;

use frt_ipc::WritableStaging;
use frt_shell::layout::{Direction, Node, TITLE};
use frt_shell::proto::PaneNewBufferReply;
use frt_shell::proto::pane::Event;
use frt_shell::shell_proto::{AppName, NamedBy, shell};
use frt_shell::stored::{Slot, Stored, StoredWindow};
use setup::compositor::user::LEFT;
use setup::compositor::{Desktop, Picture};
use setup::*;
use wayland_protocols::wp::cursor_shape::v1::server::wp_cursor_shape_device_v1::Shape;
use wayland_protocols::xdg::shell::server::xdg_toplevel::State;

mod setup;

/// The service has done everything that it heard of.
const PAUSE: Duration = Duration::from_millis(50);

#[test]
fn windows_open_change_and_close_without_a_mistake() {
    for keeps_buffers in [false, true] {
        let mut desktop = Desktop::with_size((500, 400));
        desktop.keeps_buffers = keeps_buffers;
        let mut setup = Setup::new(desktop);
        let pane = setup.pane("Tasks");
        let content = places((500, 400)).panes[0].content;
        // Tabs, title, frame and status take the rest.
        assert_eq!((content.x, content.y), (2, 64));
        assert_eq!(pane.size(), (496.0, 312.0, 1.0));
        assert_eq!(setup.desktop.desktop().titles(), ["Tasks"]);
        let frame = pane.frame();
        let red = pane.buffer(496, 312, RED);
        let all = [0, 0, 496, 312];
        let layer = |id, buffer| pixels(id, rect(0.0, 0.0, 496.0, 312.0), buffer, all);
        pane.commit(frame, vec![layer(1, red)], vec![]);
        pane.shown(frame);
        setup.until_shown(1, "the red layer is missing", |picture| {
            has(picture, content, RED, [0, 0, 496, 312])
        });

        // Another buffer for the same layer, and the old one is given back.
        let frame = pane.frame();
        let blue = pane.buffer(496, 312, BLUE);
        pane.commit(frame, vec![layer(1, blue)], vec![]);
        pane.client.free_buffer(red).unwrap();
        pane.shown(frame);
        setup.until_shown(1, "the blue layer is missing", |picture| {
            has(picture, content, BLUE, [0, 0, 496, 312]) && count(picture, RED) == 0
        });

        // Layers in each other, another parent, and then without the outer one.
        let frame = pane.frame();
        let mut inner = color(3, rect(5.0, 5.0, 10.0, 10.0), 0xff00_ff00);
        inner.parent = Some(2);
        let outer = color(2, rect(100.0, 100.0, 50.0, 50.0), 0xff11_1111);
        pane.commit(frame, vec![inner.clone(), outer], vec![]);
        setup.until_shown(1, "the inner layer is not in the outer one", |picture| {
            has(picture, content, GREEN, [105, 105, 10, 10])
        });
        inner.parent = Some(1);
        pane.commit(frame, vec![inner], vec![2]);
        setup.until_shown(1, "the inner layer has not moved", |picture| {
            has(picture, content, GREEN, [5, 5, 10, 10])
                && count(picture, [0x11, 0x11, 0x11, 255]) == 0
        });

        setup.desktop.desktop().resize(1, (400, 300));
        assert_eq!(pane.size(), (396.0, 212.0, 1.0));

        // The user closes it, and the broker hears of it.
        setup.desktop.desktop().close(1);
        setup.until_known("the broker knows nothing", |it| it.closed == [pane.number]);
        setup
            .desktop
            .until("the window stays", |desktop| desktop.titles().is_empty());
        assert!(pane.channel.recv_event().is_none() || pane.channel.is_closed());
        setup.no_mistakes();
    }
}

#[test]
fn an_app_that_ends_keeps_its_place() {
    let mut setup = Setup::new(Desktop::default());
    let (first, second) = (setup.pane("First"), setup.pane("Second"));
    // The desktop leaves the size to us.
    let content = places((960, 640)).panes[0].content;
    let expected = (content.width as f32, content.height as f32, 1.0);
    assert_eq!(first.size(), expected);
    second.size();
    let frame = first.frame();
    let red = first.buffer(10, 10, RED);
    let layer = pixels(1, rect(0.0, 0.0, 10.0, 10.0), red, [0, 0, 10, 10]);
    first.commit(frame, vec![layer], vec![]);
    first.channel.close();
    setup.until_shown(1, "the picture of the app stays", |picture| {
        count(picture, RED) == 0
    });
    // The other one goes on.
    let frame = second.frame();
    second.commit(
        frame,
        vec![color(1, rect(0.0, 0.0, 5.0, 5.0), 0xff00_0000)],
        vec![],
    );
    second.shown(frame);
    setup.tell(shell::Event::PaneGone {
        pane: second.number,
    });
    assert!(second.channel.recv_event().is_none() || second.channel.is_closed());
    assert_eq!(setup.desktop.desktop().titles(), ["First", "Second"]);
    // Both start again, the second one first.
    let second = setup.pane_of(second.number, "Second");
    let first = setup.pane_of(first.number, "First");
    paint(&second, 0xff00_ff00);
    paint(&first, 0xff00_00ff);
    let all = [0, 0, content.width, content.height];
    setup.until_shown(1, "the first one is elsewhere", |picture| {
        has(picture, content, RED, all)
    });
    setup.until_shown(2, "the second one is elsewhere", |picture| {
        has(picture, content, GREEN, all)
    });

    // An app that goes on after 100 mistakes is stopped, and the user reads why.
    let bad = color(1, rect(f64::NAN, 0.0, 1.0, 1.0), 0);
    let stopped = (0..200).any(|_| first.client.commit(0, vec![bad.clone()], vec![]).is_err());
    assert!(stopped, "it goes on");
    setup.until_shown(1, "the picture of the app stays", |picture| {
        count(picture, RED) == 0
    });
    assert_eq!(setup.desktop.desktop().titles(), ["First", "Second"]);
    setup.no_mistakes();
}

/// Fill the pane with one colour.
/// The exit check of phase B, without GNOME.
#[test]
fn a_tab_moves_between_windows_and_its_app_does_not_notice() {
    let size = (800, 600);
    let mut setup = Setup::new(Desktop::with_size(size));
    let panes = [setup.pane("Red"), setup.pane("Green"), setup.pane("Blue")];
    let content = places(size).panes[0].content;
    for (pane, rgba) in panes.iter().zip([0xff00_00ff, 0xff00_ff00, 0xffff_0000]) {
        pane.size();
        paint(pane, rgba);
    }
    setup.until_known("not all are visible", |it| it.visible.len() == 3);
    let all = [0, 0, content.width, content.height];

    // The red tab goes from window to window, and always is the only one or the second one there.
    let mut from = 1;
    for step in 0..10 {
        let tabs = if step == 0 { 1 } else { 2 };
        let to = if from == 2 { 3 } else { 2 };
        let start = middle(places_of(size, tabs).tabs[tabs as usize - 1].1);
        {
            let mut desktop = setup.desktop.desktop();
            desktop.point(from, start);
            desktop.press(LEFT);
            // Far below the row of tabs, so it leaves the window.
            desktop.point(from, (start.0, 200.0));
        }
        setup
            .desktop
            .until("the tab does not hang at the pointer", |desktop| {
                let hangs = |(_, what): &(_, String)| what == "hang at the pointer";
                desktop.is_dragging()
                    && desktop.asked.iter().filter(|it| hangs(it)).count() == step + 1
            });
        // Into the row of the other window, behind its only tab.
        let end = places(size).new_tab;
        setup.desktop.desktop().point(to, middle(end));
        setup.until_shown(to, "nobody shows where it would go", |picture| {
            picture.parts.iter().any(|part| part.color == TARGET)
        });
        setup.desktop.desktop().release(LEFT);
        setup.until_shown(to, "the tab has not arrived", |picture| {
            has(picture, content, RED, all)
        });
        setup.desktop.until("a window is left over", |desktop| {
            desktop.numbers() == [2, 3] && !desktop.is_dragging()
        });
        from = to;
    }

    let known = setup.known.lock().unwrap();
    // The two others were hidden behind it, but the moved one was always visible.
    let hidden = known.visible.iter().filter(|it| **it == (1, false)).count();
    assert_eq!(hidden, 0, "{:?}", known.visible);
    assert_eq!(known.focus, Some(1));
    assert_eq!(known.closed, []);
    // All windows have the same size, so there is nothing to draw.
    while let Some(event) = panes[0].channel.try_recv_event() {
        let event = Event::decode(1, event.event_id, &event.payload, event.handles).unwrap();
        let is_input = matches!(event, Event::Focus { .. } | Event::Pointer { .. });
        assert!(
            is_input || matches!(event, Event::Shown { .. }),
            "{event:?}"
        );
    }
    setup.no_mistakes();
}

#[test]
fn a_pane_is_dragged_beside_another_one_and_covers_the_screen() {
    let size = (900, 600);
    let mut setup = Setup::new(Desktop::with_size(size));
    let first = setup.pane("Red");
    let whole = first.size();
    paint(&first, 0xff00_00ff);
    let second = setup.pane("Green");
    second.size();
    paint(&second, 0xff00_ff00);
    let content = places(size).panes[0].content;

    // The green tab onto the right side of the red pane.
    {
        let mut desktop = setup.desktop.desktop();
        let start = middle(places(size).tabs[0].1);
        desktop.point(2, start);
        desktop.press(LEFT);
        desktop.point(2, (start.0, 300.0));
    }
    setup
        .desktop
        .until("the tab does not hang at the pointer", |desktop| {
            desktop.is_dragging()
        });
    let right = f64::from(content.x + content.width) - 20.0;
    setup.desktop.desktop().point(1, (right, 300.0));
    setup.until_shown(1, "nobody shows where it would go", |picture| {
        picture.parts.iter().any(|part| part.color == TARGET)
    });
    setup.desktop.desktop().release(LEFT);
    let (half, other) = (first.size(), second.size());
    assert!(
        half.0 < whole.0 / 2.0 && other.0 < whole.0 / 2.0,
        "{half:?} {other:?}"
    );
    assert_eq!((half.1, other.1), (whole.1, whole.1));
    // The next size comes when an app has done something about the last one.
    paint(&first, 0xff00_00ff);
    paint(&second, 0xff00_ff00);

    setup
        .desktop
        .until("the drag does not end", |desktop| !desktop.is_dragging());

    // The border between them.
    {
        let mut desktop = setup.desktop.desktop();
        desktop.point(1, (450.0, 300.0));
    }
    let shape = |shape| move |desktop: &Desktop| desktop.user.shape == Some(shape);
    setup
        .desktop
        .until("the pointer has no arrows", shape(Shape::ColResize));
    {
        let mut desktop = setup.desktop.desktop();
        desktop.press(LEFT);
        desktop.point(1, (600.0, 300.0));
        desktop.release(LEFT);
    }
    let (wider, narrower) = (first.size(), second.size());
    assert!(wider.0 > half.0 + 100.0 && narrower.0 < other.0 - 100.0);
    paint(&first, 0xff00_00ff);

    // A double click on the title of the red one.
    {
        let mut desktop = setup.desktop.desktop();
        for _ in 0..2 {
            desktop.point(1, (100.0, 50.0));
            desktop.press(LEFT);
            desktop.release(LEFT);
        }
    }
    setup
        .desktop
        .until("nobody asks for the whole screen", |desktop| {
            desktop.asked.last() == Some(&(1, "fullscreen".into()))
        });
    let state = vec![State::Activated, State::Fullscreen];
    setup
        .desktop
        .desktop()
        .set_state(1, state, Some((1920, 1080)));
    let mut now = (0.0, 0.0, 0.0);
    while now != (1920.0, 1080.0, 1.0) {
        now = first.size();
        paint(&first, 0xff00_00ff);
    }
    setup.until_known("the hidden one counts as visible", |it| {
        it.visible.last() == Some(&(2, false))
    });
    // Whose it is, for three seconds, and then again at the upper edge.
    let banner = |picture: &Picture| picture.parts.len() > 5;
    setup.until_shown(1, "nobody says whose this is", banner);
    setup.desktop.desktop().point(1, (900.0, 500.0));
    setup.until_shown(1, "the banner stays", |picture| !banner(picture));
    setup.desktop.desktop().point(1, (960.0, 1.0));
    setup.until_shown(1, "the banner does not come back", banner);
    // A real click takes longer than the service needs to draw its window again.
    setup.desktop.desktop().point(1, (960.0, 12.0));
    thread::sleep(PAUSE);
    setup.desktop.desktop().press(LEFT);
    thread::sleep(PAUSE);
    setup.desktop.desktop().release(LEFT);
    setup.desktop.until("there is no way out", |desktop| {
        desktop.asked.last() == Some(&(1, "leave fullscreen".into()))
    });
    setup.no_mistakes();
}

#[test]
fn an_app_starts_from_a_page_and_windows_come_back() {
    let app = |id, name: &str| AppName {
        id,
        text: name.into(),
        by: NamedBy::Itself,
    };
    let known = Known {
        apps: vec![app(1, "Tasks"), app(BROKEN, "Broken")],
        ..Known::default()
    };
    let size = (700, 500);
    let mut setup = Setup::with(Desktop::with_size(size), known, Duration::from_secs(300));
    setup.tell(shell::Event::Opened);
    setup.desktop.until("there is no page", |desktop| {
        desktop.titles() == ["New tab"]
    });
    // Its lines: "Apps", then one for each of them.
    let content = places(size).panes[0].content;
    let line = |number: i32| {
        let y = content.y + 24 + 34 * number + 17;
        (f64::from(content.x + content.width / 2), f64::from(y))
    };
    let click = |setup: &Setup, app: u64| {
        let number = if app == 1 { 1 } else { 2 };
        // The names have to be there first.
        for _ in 0..500 {
            setup.desktop.desktop().click(1, line(number));
            thread::sleep(Duration::from_millis(10));
            if setup.known.lock().unwrap().started.contains(&app) {
                return;
            }
        }
        panic!("{app} was not started");
    };
    click(&setup, BROKEN);
    // The reason is a line above the others now.
    setup.desktop.desktop().click(1, line(2));
    setup.until_known("the other one does not start", |it| {
        it.started == [BROKEN, 1]
    });
    let pane = setup.pane("Tasks");
    pane.size();
    paint(&pane, 0xff00_00ff);
    setup.until_shown(1, "it is not where it was started", |picture| {
        has(picture, content, RED, [0, 0, content.width, content.height])
    });
    assert_eq!(setup.desktop.desktop().numbers(), [1]);
    setup.until_known("the layout is not stored", |it| {
        Stored::decode(&it.layout).open.len() == 1
    });
    setup.no_mistakes();
    let layout = setup.known.lock().unwrap().layout.clone();
    drop(setup);

    // The next day.
    let known = Known {
        layout,
        apps: vec![app(1, "Tasks")],
        ..Known::default()
    };
    let mut setup = Setup::with(Desktop::default(), known, Duration::from_secs(300));
    setup.tell(shell::Event::Opened);
    setup.desktop.until("the window is not back", |desktop| {
        desktop.titles() == ["Tasks"]
    });
    // "Tasks is not running", "Start it"
    setup.until_shown(1, "there is nothing in it", |_| true);
    setup.desktop.desktop().click(1, line(1));
    setup.until_known("it does not start", |it| it.started == [1]);
    let pane = setup.pane("Tasks");
    assert_eq!(pane.size(), (696.0, 412.0, 1.0));
    assert_eq!(setup.desktop.desktop().numbers(), [1]);
    setup.no_mistakes();
}

#[test]
fn a_pane_that_nobody_sees_gives_its_memory_back() {
    let size = (500, 400);
    let rests = Duration::from_millis(50);
    let mut setup = Setup::with(Desktop::with_size(size), Known::default(), rests);
    let pane = setup.pane("Red");
    pane.size();
    let content = places(size).panes[0].content;
    let frame = pane.frame();
    let (width, height) = (content.width as u32, content.height as u32);
    let reply = pane.client.new_buffer(width, height).unwrap();
    let PaneNewBufferReply::Buffer { id, area } = reply else {
        panic!("{reply:?}")
    };
    let mut memory = WritableStaging::from_fd(area, u64::from(width * height * 4)).unwrap();
    memory.as_chunks_mut::<4>().0.fill(RED);
    let place = rect(0.0, 0.0, width as f64, height as f64);
    let layer = pixels(1, place, id, [0, 0, width, height]);
    pane.commit(frame, vec![layer.clone()], vec![]);
    pane.shown(frame);

    // A new tab in front of it.
    setup.click(1, places(size).new_tab);
    pane.until(|event| matches!(event, Event::Redraw).then_some(()));
    assert!(memory.as_slice().iter().all(|&byte| byte == 0));

    // The small picture is there at once, although the app does nothing.
    setup.click(1, places_of(size, 2).tabs[0].1);
    setup.until_shown(1, "the small picture is missing", |picture| {
        let half = (content.width / 2, content.height / 2);
        let mut parts = picture.parts.iter();
        parts.any(|part| part.color == RED && part.size == half)
    });
    let frame = pane.frame();
    memory.as_chunks_mut::<4>().0.fill(BLUE);
    pane.commit(frame, vec![layer], vec![]);
    setup.until_shown(1, "the new picture is missing", |picture| {
        let all = [0, 0, content.width, content.height];
        has(picture, content, BLUE, all) && count(picture, RED) == 0
    });
    setup.no_mistakes();
}

/// The desktop gives a buffer back while it still shows it, and the next title must not go into that.
#[test]
fn a_title_never_gets_the_name_of_another_app() {
    // Which buffer is taken depends on the order of a map, which is another one each time.
    for _ in 0..4 {
        move_titles();
    }
}

fn move_titles() {
    let slots = ["Mail", "Bank"].map(|name| {
        Node::Pane(Slot {
            app: 1,
            kind: String::new(),
            name: name.into(),
        })
    });
    let split = Node::Split {
        direction: Direction::Down,
        share: 0.5,
        parts: Box::new(slots),
    };
    let size = (600, 500);
    let window = StoredWindow {
        size,
        tabs: vec![split],
        active: 0,
    };
    let stored = Stored {
        open: vec![window],
        closed: vec![],
    };
    let known = Known {
        layout: stored.encode(),
        ..Known::default()
    };
    let rests = Duration::from_secs(300);
    let mut setup = Setup::with(Desktop::with_size(size), known, rests);
    let _panes = (setup.pane("Mail"), setup.pane("Bank"));
    setup.until_shown(1, "the titles are missing", |picture| {
        let titles = picture.parts.iter().filter(|it| it.place[3] == TITLE);
        titles.count() == 2
    });
    let titles = || {
        let desktop = setup.desktop.desktop();
        let parts = &desktop.last(1).unwrap().parts;
        let titles = parts.iter().filter(|it| it.place[3] == TITLE);
        let mut places: Vec<_> = titles.map(|it| it.place).collect();
        places.sort_by_key(|place| place[1]);
        places
    };
    // Everything but the two buttons.
    let pixels = |[left, top, width, height]: [i32; 4]| {
        let shot = setup.desktop.desktop().screenshot(1);
        let lines = (top..top + height).map(|y| (y * shot.width + left) as usize);
        let lines = lines.map(|at| shot.pixels[at..at + width as usize - 80].to_vec());
        lines.collect::<Vec<_>>()
    };
    let point = |at| {
        setup.desktop.desktop().point(1, at);
        thread::sleep(PAUSE);
    };
    let bank = pixels(titles()[1]);
    assert_ne!(pixels(titles()[0]), bank, "both have the same name");
    for round in 0..2 {
        let [mail, lower] = titles()[..] else {
            panic!("there are not two titles")
        };
        // The cross of the upper one lights up, and then it does not.
        let middle = f64::from(mail[1] + TITLE / 2);
        point((f64::from(mail[0] + mail[2] - 10), middle));
        point((f64::from(mail[0] + 60), middle));
        // The lower title only moves.
        let border = f64::from(lower[1]) - 3.0;
        let to = border + if round % 2 == 0 { 40.0 } else { -40.0 };
        point((300.0, border));
        setup.desktop.desktop().press(LEFT);
        point((300.0, to));
        setup.desktop.desktop().release(LEFT);
        thread::sleep(PAUSE);
        let now = titles()[1];
        assert_ne!(now, lower, "the border does not move");
        assert!(pixels(now) == bank, "round {round}: it has another name");
    }
    setup.no_mistakes();
}

/// An app waits for its buffers before it draws the next picture.
#[test]
fn what_is_drawn_while_nobody_looks_is_given_back() {
    let size = (500, 400);
    let rests = Duration::from_millis(50);
    let mut setup = Setup::with(Desktop::with_size(size), Known::default(), rests);
    let pane = setup.pane("Red");
    pane.size();
    let content = places(size).panes[0].content;
    let (width, height) = (content.width as u32, content.height as u32);
    let place = rect(0.0, 0.0, width.into(), height.into());
    let layer = |buffer| pixels(1, place.clone(), buffer, [0, 0, width, height]);
    let first = pane.buffer(width, height, RED);
    let frame = pane.frame();
    pane.commit(frame, vec![layer(first)], vec![]);
    pane.shown(frame);

    let released = |id| {
        pane.until(|event| match event {
            Event::Released { buffer } if buffer == id => Some(()),
            _ => None,
        });
    };
    // One that is drawn before the small picture is made, and one after it.
    let (second, third) = (
        pane.buffer(width, height, BLUE),
        pane.buffer(width, height, GREEN),
    );
    let frame = pane.frame();
    setup.click(1, places(size).new_tab);
    setup.until_known("it counts as visible", |it| {
        it.visible.last() == Some(&(1, false))
    });
    pane.commit(frame, vec![layer(second)], vec![]);
    pane.until(|event| matches!(event, Event::Redraw).then_some(()));
    released(second);
    pane.commit(frame, vec![layer(third)], vec![]);
    released(third);

    setup.click(1, places_of(size, 2).tabs[0].1);
    let last = pane.buffer(width, height, GREEN);
    let frame = pane.frame();
    pane.commit(frame, vec![layer(last)], vec![]);
    setup.until_shown(1, "the new picture is missing", |picture| {
        has(
            picture,
            content,
            GREEN,
            [0, 0, content.width, content.height],
        )
    });
    setup.no_mistakes();
}
