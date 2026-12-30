//! Popups of apps: where they are, who hears of what, and when they close.

mod setup;

use std::thread;
use std::time::Duration;

use frt_ipc::{CallError, Error};
use frt_shell::layout::{Direction, Node, Rect as PlaceIn};
use frt_shell::proto::pane::Event;
use frt_shell::proto::{Layer, PaneCommitReply, PanePopupReply, PointerKind, Why};
use frt_shell::stored::{Slot, Stored, StoredWindow};
use setup::compositor::writer::Other;
use setup::compositor::{Desktop, Picture};
use setup::{BLUE, GREEN, Known, RED, Setup, TestPane, color, middle, paint, pixels, places, rect};

const SIZE: (i32, i32) = (700, 500);
const TEXT: &str = "text/plain;charset=utf-8";

/// A window with one pane that the user has just clicked.
fn clicked() -> (Setup, TestPane) {
    let mut setup = Setup::new(Desktop::with_size(SIZE));
    let pane = setup.pane("Menu");
    pane.size();
    paint(&pane, 0xff00_00ff);
    setup
        .desktop
        .until("a keyboard is wanted", |it| it.writer.keyboard.is_some());
    setup.desktop.desktop().plug_in("us");
    setup.desktop.desktop().give_keys(1);
    click_in(&setup, &pane);
    (setup, pane)
}

fn content() -> PlaceIn {
    places(SIZE).panes[0].content
}

#[track_caller]
fn click_in(setup: &Setup, pane: &TestPane) {
    setup.click(1, content());
    pane.until(|event| match event {
        Event::Pointer { kind, .. } => matches!(kind, PointerKind::Up { .. }).then_some(()),
        _ => None,
    });
}

fn open(pane: &TestPane, parent: Option<u32>, pastes: bool) -> PanePopupReply {
    let anchor = rect(10.0, 20.0, 100.0, 30.0);
    let opened = pane.client.popup(parent, anchor, 150.0, 80.0, pastes);
    opened.unwrap()
}

#[track_caller]
fn opened(pane: &TestPane, parent: Option<u32>, pastes: bool) -> u32 {
    match open(pane, parent, pastes) {
        PanePopupReply::Opened { id, width, height } => {
            assert_eq!((width, height), (150.0, 80.0));
            id
        }
        PanePopupReply::NotAllowed => panic!("it is not allowed"),
    }
}

/// Fill a popup with a colour.
fn fill(pane: &TestPane, popup: u32, layer: u32, rgba: u32) {
    let layer = Layer {
        parent: Some(popup),
        ..color(layer, rect(0.0, 0.0, 4_000.0, 4_000.0), rgba)
    };
    pane.commit(pane.frame(), vec![layer], vec![]);
}

#[track_caller]
fn closed(pane: &TestPane) -> u32 {
    pane.until(|event| match event {
        Event::PopupClosed { id } => Some(id),
        _ => None,
    })
}

/// What the app hears of the pointer: in which popup, where, and what.
#[track_caller]
fn hears(pane: &TestPane) -> (Option<u32>, (f32, f32), PointerKind) {
    pane.until(|event| match event {
        Event::Pointer {
            popup, x, y, kind, ..
        } => Some((popup, (x, y), kind)),
        _ => None,
    })
}

/// Something with this colour is exactly here.
fn is_at(picture: &Picture, color: [u8; 4], place: [i32; 4]) -> bool {
    let mut parts = picture.parts.iter();
    parts.any(|part| part.color == color && part.place == place)
}

#[test]
fn a_popup_hangs_below_its_place_in_our_frame() {
    let mut setup = Setup::new(Desktop::with_size(SIZE));
    let pane = setup.pane("Menu");
    pane.size();
    paint(&pane, 0xff00_00ff);
    // The user has done nothing yet.
    assert_eq!(open(&pane, None, false), PanePopupReply::NotAllowed);
    click_in(&setup, &pane);

    let popup = opened(&pane, None, false);
    // Nothing flickers before there is something in it.
    setup
        .desktop
        .until("it does not open", |it| it.popups() == [2]);
    thread::sleep(Duration::from_millis(50));
    assert!(setup.desktop.desktop().last(2).is_none());
    fill(&pane, popup, 7, 0xffff_0000);
    setup.until_shown(2, "it is empty", |it| is_at(it, BLUE, [2, 2, 150, 80]));
    let desktop = setup.desktop.desktop();
    let at = desktop.popup(2).unwrap();
    assert_eq!(at.parent, 1);
    // Our frame goes around it.
    let place = [content().x + 10, content().y + 50, 154, 84];
    assert_eq!(at.place, place);
    assert!(at.has_grab);
    let first = &desktop.last(2).unwrap().parts[1];
    assert_eq!(first.place, [0, 0, 154, 84]);
    assert_ne!(first.color, BLUE);
    // The window itself looks as before.
    let content = content();
    let all = [content.x, content.y, content.width, content.height];
    let window = desktop.last(1).unwrap();
    assert!(is_at(window, RED, all) && !window.parts.iter().any(|it| it.color == BLUE));
    drop(desktop);

    // It changes like the pane does.
    fill(&pane, popup, 7, 0xff00_ff00);
    setup.until_shown(2, "it does not change", |it| {
        is_at(it, GREEN, [2, 2, 150, 80])
    });
    pane.client.close_popup(popup).unwrap();
    setup.desktop.until("it stays", |it| {
        it.popups().is_empty() && it.numbers() == [1]
    });
    let again = pane.client.close_popup(popup);
    assert!(matches!(again, Err(CallError::Service(Error::NotFound))));
    setup.no_mistakes();
}

#[test]
fn the_pointer_over_a_popup_belongs_to_it() {
    let (setup, pane) = clicked();
    let popup = opened(&pane, None, false);
    fill(&pane, popup, 7, 0xffff_0000);
    setup.until_shown(2, "it is empty", |it| is_at(it, BLUE, [2, 2, 150, 80]));
    setup.desktop.desktop().point(2, (12.0, 32.0));
    let place = (10.0, 30.0);
    // The pane hears first that the pointer has left it.
    let entered = loop {
        let heard = hears(&pane);
        if heard.0.is_some() {
            break heard;
        }
    };
    assert_eq!(entered, (Some(popup), place, PointerKind::Enter));
    setup.desktop.desktop().click(2, (12.0, 32.0));
    let kinds = [
        PointerKind::Move,
        PointerKind::Down {
            button: 0,
            clicks: 1,
        },
        PointerKind::Up { button: 0 },
    ];
    for kind in kinds {
        assert_eq!(hears(&pane), (Some(popup), place, kind));
    }
    // Our frame does not belong to the app.
    setup.desktop.desktop().point(2, (1.0, 1.0));
    assert_eq!(hears(&pane).2, PointerKind::Leave);

    // A click elsewhere in the window closes it, and does nothing else.
    setup.click(1, content());
    assert_eq!(closed(&pane), popup);
    setup.desktop.until("it stays", |it| it.popups().is_empty());
    thread::sleep(Duration::from_millis(100));
    while let Some(event) = pane.channel.try_recv_event() {
        let event = Event::decode(1, event.event_id, &event.payload, event.handles).unwrap();
        if let Event::Pointer { kind, .. } = event {
            let is_click = matches!(kind, PointerKind::Down { .. } | PointerKind::Up { .. });
            assert!(!is_click, "the app hears of it");
        }
    }
    // The next one is for the app again.
    click_in(&setup, &pane);
    setup.no_mistakes();
}

#[test]
fn popups_close_with_those_in_them() {
    let (setup, pane) = clicked();
    let first = opened(&pane, None, false);
    fill(&pane, first, 7, 0xffff_0000);
    setup.until_shown(2, "it is empty", |it| is_at(it, BLUE, [2, 2, 150, 80]));
    setup.desktop.desktop().click(2, (12.0, 32.0));
    pane.until(|event| match event {
        Event::Pointer { popup, .. } => (popup == Some(first)).then_some(()),
        _ => None,
    });
    let second = opened(&pane, Some(first), false);
    fill(&pane, second, 8, 0xff00_ff00);
    setup.until_shown(3, "it is empty", |it| is_at(it, GREEN, [2, 2, 150, 80]));
    // Next to the line that it belongs to.
    let place = setup.desktop.desktop().popup(3).unwrap().clone();
    assert_eq!((place.parent, place.place), (2, [112, 22, 154, 84]));

    // Another one at the first takes the place of the second.
    let third = opened(&pane, Some(first), false);
    assert_eq!(closed(&pane), second);
    fill(&pane, third, 9, 0xff00_ff00);
    setup
        .desktop
        .until("it does not open", |it| it.popups().len() == 2);
    // One that is closed has none.
    assert_eq!(open(&pane, Some(second), false), PanePopupReply::NotAllowed);
    // What is drawn into it is not a mistake, because the app may not know it yet.
    fill(&pane, second, 8, 0xff00_00ff);

    // The user goes to another program.
    setup.desktop.desktop().end_popups();
    assert_eq!([closed(&pane), closed(&pane)], [third, first]);
    setup
        .desktop
        .until("they stay", |it| it.popups().is_empty());
    // After this, it is one.
    pane.client.close_popup(second).unwrap();
    let layer = Layer {
        parent: Some(second),
        ..color(8, rect(0.0, 0.0, 9.0, 9.0), 0xff00_00ff)
    };
    let reply = pane.client.commit(pane.frame(), vec![layer], vec![]);
    let PaneCommitReply::Refused { why } = reply.unwrap() else {
        panic!("it was accepted")
    };
    assert!(matches!(why, Why::UnknownParent { .. }), "{why:?}");
    setup.no_mistakes();
}

#[test]
fn a_popup_goes_with_the_focus_and_gives_its_buffers_back() {
    let (mut setup, pane) = clicked();
    let show = |popup: u32, window: usize, layer: u32| {
        let buffer = pane.buffer(150, 80, BLUE);
        let layer = Layer {
            parent: Some(popup),
            ..pixels(layer, rect(0.0, 0.0, 150.0, 80.0), buffer, [0, 0, 150, 80])
        };
        pane.commit(pane.frame(), vec![layer], vec![]);
        setup.until_shown(window, "it is empty", |it| is_at(it, BLUE, [2, 2, 150, 80]));
        buffer
    };
    let released = |buffer: u32| {
        pane.until(|event| match event {
            Event::Released { buffer: it } => (it == buffer).then_some(()),
            _ => None,
        });
    };
    let popup = opened(&pane, None, false);
    released(show(popup, 2, 7));

    // The whole window loses the keyboard.
    setup.desktop.desktop().take_keys();
    assert_eq!(closed(&pane), popup);
    assert_eq!(open(&pane, None, false), PanePopupReply::NotAllowed);
    // Nobody will see this one, so it comes back at once.
    let buffer = pane.buffer(150, 80, RED);
    let layer = Layer {
        parent: Some(popup),
        ..pixels(7, rect(0.0, 0.0, 150.0, 80.0), buffer, [0, 0, 150, 80])
    };
    pane.commit(pane.frame(), vec![layer], vec![]);
    released(buffer);
    pane.client.close_popup(popup).unwrap();

    // Another pane gets the focus.
    setup.desktop.desktop().give_keys(1);
    pane.until(|event| match event {
        Event::Focus { focused } => focused.then_some(()),
        _ => None,
    });
    let popup = opened(&pane, None, false);
    fill(&pane, popup, 7, 0xffff_0000);
    setup
        .desktop
        .until("it does not open", |it| it.popups().len() == 1);
    let other = setup.pane("Other");
    other.size();
    assert_eq!(closed(&pane), popup);
    setup.desktop.until("it stays", |it| it.popups().is_empty());
    setup.no_mistakes();
}

#[test]
fn a_popup_moves_with_nothing() {
    let (setup, pane) = clicked();
    let popup = opened(&pane, None, false);
    fill(&pane, popup, 7, 0xffff_0000);
    setup.until_shown(2, "it is empty", |it| is_at(it, BLUE, [2, 2, 150, 80]));
    // What it hangs at is somewhere else now.
    setup.desktop.desktop().resize(1, (900, 600));
    assert_eq!(closed(&pane), popup);
    // And if the whole window goes.
    pane.client.close_popup(popup).unwrap();
    let popup = opened(&pane, None, false);
    fill(&pane, popup, 7, 0xffff_0000);
    setup
        .desktop
        .until("it does not open", |it| it.popups().len() == 1);
    setup.desktop.desktop().close(1);
    setup
        .desktop
        .until("something stays", |it| it.numbers().is_empty());
    setup.no_mistakes();
}

#[test]
fn paste_is_a_line_of_ours() {
    let (setup, pane) = clicked();
    let other = Other::new(&[TEXT], "from elsewhere");
    setup.desktop.desktop().copied_elsewhere(&other);
    let popup = opened(&pane, None, true);
    fill(&pane, popup, 7, 0xffff_0000);
    // The app is below the line, and cannot draw over it.
    setup.until_shown(2, "it is empty", |it| is_at(it, BLUE, [2, 34, 150, 80]));
    assert_eq!(setup.desktop.desktop().popup(2).unwrap().place[3], 116);
    setup.desktop.desktop().click(2, (20.0, 16.0));
    let pasted = pane.until(|event| match event {
        Event::Paste { kind, .. } => Some(kind),
        _ => None,
    });
    assert_eq!(pasted, TEXT);
    setup.desktop.until("it stays", |it| it.popups().is_empty());
    setup.no_mistakes();
}

#[test]
fn a_hostile_app_gets_no_more_than_its_pane() {
    let (setup, pane) = clicked();
    let ask = |anchor, width, height| pane.client.popup(None, anchor, width, height, false);
    let small = rect(0.0, 0.0, 1.0, 1.0);
    for (anchor, width, height) in [
        (rect(f64::NAN, 0.0, 1.0, 1.0), 10.0, 10.0),
        (rect(0.0, 0.0, -1.0, 1.0), 10.0, 10.0),
        (small.clone(), f32::INFINITY, 10.0),
        (small.clone(), 10.0, -1.0),
    ] {
        let refused = ask(anchor, width, height);
        assert!(matches!(refused, Err(CallError::Service(Error::Invalid))));
    }
    // Over the whole screen, and at a place far away from the pane.
    let far = rect(-1e30, 1e30, 1e30, 1e30);
    let PanePopupReply::Opened { id, width, height } = ask(far, 1e30, 1e30).unwrap() else {
        panic!("it is not allowed")
    };
    let content = content();
    assert_eq!(
        (width, height),
        (content.width as f32, content.height as f32)
    );
    fill(&pane, id, 7, 0xffff_0000);
    let all = [2, 2, content.width, content.height];
    setup.until_shown(2, "it is empty", |it| is_at(it, BLUE, all));

    // Eight of them, of which only the last one is open.
    for _ in 1..8 {
        opened(&pane, None, false);
    }
    assert_eq!(open(&pane, None, false), PanePopupReply::NotAllowed);
    pane.client.close_popup(id).unwrap();
    opened(&pane, None, false);
    setup
        .desktop
        .until("more than one is open", |it| it.popups().len() <= 1);

    // It cannot take the number of a popup for a layer.
    let layer = color(id, rect(0.0, 0.0, 9.0, 9.0), 0xffff_0000);
    let reply = pane.client.commit(pane.frame(), vec![layer], vec![]);
    let PaneCommitReply::Refused { why } = reply.unwrap() else {
        panic!("it was accepted")
    };
    assert_eq!(why, Why::WrongId { layer: id });
    setup.no_mistakes();
}

#[test]
fn an_app_without_the_focus_opens_nothing() {
    let slots = [1, 2].map(|app| {
        Node::Pane(Slot {
            app,
            kind: String::new(),
            name: format!("App {app}"),
        })
    });
    let node = Node::Split {
        direction: Direction::Across,
        share: 0.5,
        parts: Box::new(slots),
    };
    let window = StoredWindow {
        size: SIZE,
        tabs: vec![node],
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
    let mut setup = Setup::with(Desktop::with_size(SIZE), known, Duration::from_secs(300));
    let [left, right] = [1, 2].map(|app| setup.pane_of(app, &format!("App {app}")));
    for pane in [&left, &right] {
        pane.size();
        paint(pane, 0xff00_00ff);
    }
    let half = middle(places(SIZE).panes[0].content);
    for (pane, x) in [(&left, half.0 / 2.0), (&right, half.0 * 1.5)] {
        setup.desktop.desktop().click(1, (x, half.1));
        pane.until(|event| match event {
            Event::Pointer { kind, .. } => matches!(kind, PointerKind::Up { .. }).then_some(()),
            _ => None,
        });
    }
    // Both were used just now, but only the second one still has the focus.
    assert_eq!(open(&left, None, false), PanePopupReply::NotAllowed);
    opened(&right, None, false);
    setup.no_mistakes();
}
