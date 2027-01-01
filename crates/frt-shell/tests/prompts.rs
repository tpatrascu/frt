//! The questions of the broker: what is drawn, when an answer counts, and what an app can do about it.
//! And the settings.

mod setup;

use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

use frt_shell::fonts::Fonts;
use frt_shell::layout::{BAR, TITLE};
use frt_shell::prompt::{Control, Question, TOO_EARLY, Word};
use frt_shell::proto::pane::Event;
use frt_shell::proto::{PanePopupReply, PointerKind};
use frt_shell::shell_proto::{
    AppName, Choice, GrantInfo, InstallChoice, InstallItem, NamedBy, Path as FlowPath, PersonName,
    Prompt, PromptKind, SpaceName, shell,
};
use frt_ui::paint::MarkPainter;
use setup::compositor::user::LEFT;
use setup::compositor::writer::*;
use setup::compositor::{Desktop, Picture};
use setup::{Known, Setup, TestPane, count, middle, paint, places, rect};

const SIZE: (i32, i32) = (800, 700);
const PINK: [u8; 4] = [255, 0, 255, 255];
const SILENCE: Duration = Duration::from_millis(150);

fn app(id: u64, text: &str) -> AppName {
    AppName {
        id,
        text: text.into(),
        by: NamedBy::User,
    }
}

fn space(id: u64, text: &str) -> SpaceName {
    SpaceName {
        id,
        text: text.into(),
        by: NamedBy::Owner,
    }
}

fn eva() -> PersonName {
    PersonName {
        key: vec![7; 32],
        text: "Eva".into(),
        by: NamedBy::User,
        same: false,
    }
}

fn path() -> FlowPath {
    FlowPath {
        from: space(1, "Private notes"),
        to: space(2, "Project X"),
        through: vec![app(1, "Reports")],
        seen_by: vec![eva()],
        more: 3,
    }
}

fn prompt(number: u64, kind: PromptKind) -> Prompt {
    Prompt {
        number,
        app: app(1, "Reports"),
        publisher: vec![0xab; 32],
        launch: None,
        kind,
        reason: Some("To count them.".into()),
        paths: vec![path()],
        more: 2,
        may_miss_paths: true,
    }
}

fn wants(number: u64, spaces: &[u64]) -> Prompt {
    let spaces = spaces.iter().map(|id| space(*id, &format!("Space {id}")));
    let kind = PromptKind::Item {
        needs: "read tasks(title)".into(),
        spaces: spaces.collect(),
    };
    prompt(number, kind)
}

fn installs(number: u64) -> Prompt {
    let item = |number, optional, spaces| InstallItem {
        number,
        what: format!("item {number}"),
        reason: Some("We need it.".into()),
        optional,
        chosen: false,
        spaces,
        first: None,
    };
    let kind = PromptKind::Install {
        version: 2,
        previous: Some(1),
        is_new_publisher: true,
        items: vec![
            item(0, false, vec![space(7, "Home"), space(8, "Work")]),
            item(1, true, vec![]),
        ],
        unavailable: vec!["right '3d'".into()],
    };
    prompt(number, kind)
}

/// A window with one pane that has the keyboard and is red.
fn with_pane() -> (Setup, TestPane) {
    let mut setup = Setup::new(Desktop::with_size(SIZE));
    let pane = setup.pane("Reports");
    pane.size();
    paint(&pane, 0xffff_00ff);
    setup
        .desktop
        .until("a keyboard is wanted", |it| it.writer.keyboard.is_some());
    setup.desktop.desktop().plug_in("us");
    setup.desktop.desktop().give_keys(1);
    (setup, pane)
}

/// The same page as in the window, so that a test knows where something is on it.
struct Twin {
    question: Question,
    painter: MarkPainter,
}

impl Twin {
    fn new(prompt: &Prompt) -> Self {
        let mut twin = Self {
            question: Question::new(prompt.clone(), false),
            painter: MarkPainter::new(Fonts::open(Path::new("/usr/share/fonts")).own()),
        };
        twin.lay_out();
        twin.question.shown(Instant::now() - 2 * TOO_EARLY);
        twin
    }

    fn lay_out(&mut self) {
        let painter = &mut self.painter;
        self.question.lay_out(SIZE, &mut |text, size, bold| {
            painter.width(text, size, bold)
        });
    }

    fn at(&self, control: Control) -> (f64, f64) {
        let place = self.question.place_of(control).expect("it is on the page");
        (place.x0 + 8.0, place.center().y)
    }

    /// Click it, in the window as well.
    fn click(&mut self, setup: &Setup, control: Control) {
        setup.desktop.desktop().click(1, self.at(control));
        let before = self.question.place();
        self.question.press(control, Instant::now());
        self.lay_out();
        // The next click is for what the user sees then, and not for what comes a moment later.
        if self.question.place() != before {
            setup.until_shown(1, "the page stays as it was", |it| is_shown(it, self));
        }
    }
}

const ALLOW: Control = Control::Word(Word::Allow);
const DENY: Control = Control::Word(Word::Deny);
const CLOSE: Control = Control::Word(Word::Close);

/// Whether there is a page at the place where this one belongs.
fn is_shown(picture: &Picture, twin: &Twin) -> bool {
    let place = twin.question.place();
    let place = [place.x, place.y, place.width, place.height];
    picture.parts.iter().any(|part| part.place == place)
}

/// The desktop shows the question, and the user had enough time to read it.
#[track_caller]
fn read(setup: &Setup, prompt: &Prompt) -> Twin {
    let twin = Twin::new(prompt);
    setup.until_shown(1, "nobody asks", |it| is_shown(it, &twin));
    thread::sleep(TOO_EARLY + Duration::from_millis(100));
    twin
}

#[track_caller]
fn until_answers(setup: &Setup, answers: &[(u64, Choice)]) {
    setup.until_known("there is no answer", |it| it.answers.len() >= answers.len());
    assert_eq!(setup.known.lock().unwrap().answers, answers);
}

fn has_answers(setup: &Setup) -> bool {
    !setup.known.lock().unwrap().answers.is_empty()
}

#[test]
fn every_kind_of_question_is_drawn_and_answered() {
    let (setup, _pane) = with_pane();
    let grows = |own| PromptKind::Grows {
        space: space(2, "Project X"),
        who: eva(),
        own,
    };
    let allow = |spaces: &[u64]| Choice::Allow {
        spaces: spaces.to_vec(),
    };
    let item = |number, spaces| InstallChoice { number, spaces };
    let less = Choice::Install {
        items: vec![item(0, Some(vec![8])), item(1, None)],
    };
    let steps = [
        (wants(1, &[]), vec![ALLOW], allow(&[])),
        (wants(2, &[4]), vec![ALLOW], allow(&[4])),
        (
            wants(3, &[4, 5, 6]),
            // Without one, it cannot be allowed.
            vec![ALLOW, Control::Space(0, 4), Control::Space(0, 6), ALLOW],
            allow(&[4, 6]),
        ),
        (wants(4, &[4]), vec![DENY], Choice::Deny),
        (wants(5, &[4]), vec![CLOSE], Choice::Close),
        (prompt(6, grows(true)), vec![ALLOW], allow(&[])),
        (prompt(7, grows(false)), vec![DENY], Choice::Deny),
        (
            installs(8),
            vec![
                Control::AllSpaces(0),
                Control::Space(0, 8),
                Control::Item(1),
                ALLOW,
            ],
            less,
        ),
        (installs(9), vec![DENY], Choice::Deny),
    ];
    let mut answers = Vec::new();
    for (prompt, clicks, answer) in steps {
        setup.ask(Some(prompt.clone()));
        let mut twin = read(&setup, &prompt);
        for control in clicks {
            assert_eq!(setup.known.lock().unwrap().answers, answers);
            twin.click(&setup, control);
        }
        answers.push((prompt.number, answer));
        until_answers(&setup, &answers);
        setup.until_shown(1, "it stays", |it| !is_shown(it, &twin));
    }
    setup.no_mistakes();
}

#[test]
fn a_hundred_clicks_in_the_first_half_second_do_nothing() {
    let (setup, _pane) = with_pane();
    let first = wants(1, &[]);
    let twin = Twin::new(&first);
    let hurry = |prompt: &Prompt| {
        // The one before looks the same, and may be answered as long as it is there.
        let before = setup.desktop.desktop().pictures.len();
        setup.ask(Some(prompt.clone()));
        setup.desktop.until("nobody asks", |desktop| {
            let new = desktop.pictures[before..].iter();
            new.rev().any(|it| is_shown(it, &twin))
        });
        let start = Instant::now();
        for _ in 0..100 {
            setup.desktop.desktop().click(1, twin.at(ALLOW));
            thread::sleep(Duration::from_millis(1));
        }
        let time = start.elapsed();
        assert!(time < TOO_EARLY, "this machine is too slow: {time:?}");
        // Down in time, but up later.
        setup.desktop.desktop().press(LEFT);
        let time = start.elapsed();
        assert!(time < TOO_EARLY, "this machine is too slow: {time:?}");
        thread::sleep(TOO_EARLY);
        setup.desktop.desktop().release(LEFT);
        thread::sleep(SILENCE);
        assert!(!has_answers(&setup));
    };
    hurry(&first);
    // The time of the one before does not count for the next one, which looks the same.
    let second = Prompt { number: 2, ..first };
    hurry(&second);
    setup.desktop.desktop().click(1, twin.at(ALLOW));
    until_answers(&setup, &[(2, Choice::Allow { spaces: vec![] })]);
    setup.no_mistakes();
}

#[test]
fn an_early_click_does_not_count_because_we_hear_of_it_late() {
    let (setup, _pane) = with_pane();
    let first = wants(1, &[]);
    let twin = Twin::new(&first);
    setup.ask(Some(first));
    setup.until_shown(1, "nobody asks", |it| is_shown(it, &twin));
    thread::sleep(Duration::from_millis(100));
    setup.stall();
    thread::sleep(Duration::from_millis(50));
    for _ in 0..10 {
        setup.desktop.desktop().click(1, twin.at(ALLOW));
    }
    setup.desktop.desktop().plug_in("us");
    for key in [KEY_TAB, KEY_TAB, KEY_TAB, KEY_SPACE, KEY_ESCAPE] {
        setup.desktop.desktop().strike(key);
    }
    thread::sleep(Duration::from_secs(1));
    assert!(!has_answers(&setup));
    setup.desktop.desktop().click(1, twin.at(ALLOW));
    until_answers(&setup, &[(1, Choice::Allow { spaces: vec![] })]);
    setup.no_mistakes();
}

#[test]
fn the_time_begins_again_with_the_focus_and_after_keys() {
    let (setup, _pane) = with_pane();
    // The user is writing something when it appears.
    setup.desktop.desktop().key(KEY_A, true);
    thread::sleep(Duration::from_millis(50));
    let first = wants(1, &[]);
    setup.ask(Some(first.clone()));
    let twin = read(&setup, &first);
    let click = || setup.desktop.desktop().click(1, twin.at(ALLOW));
    click();
    setup.desktop.desktop().key(KEY_A, false);
    thread::sleep(Duration::from_millis(100));
    click();
    thread::sleep(SILENCE);
    assert!(!has_answers(&setup));

    // The window was not in front meanwhile.
    thread::sleep(TOO_EARLY);
    setup.desktop.desktop().take_keys();
    thread::sleep(Duration::from_millis(50));
    click();
    setup.desktop.desktop().give_keys(1);
    thread::sleep(Duration::from_millis(100));
    click();
    thread::sleep(SILENCE);
    assert!(!has_answers(&setup));
    thread::sleep(TOO_EARLY);
    click();
    until_answers(&setup, &[(1, Choice::Allow { spaces: vec![] })]);
    setup.no_mistakes();
}

#[test]
fn the_keyboard_answers_but_never_with_enter() {
    let (setup, pane) = with_pane();
    let first = wants(1, &[4, 5]);
    setup.ask(Some(first.clone()));
    read(&setup, &first);
    let strike = |keys: &[u32]| {
        for key in keys {
            setup.desktop.desktop().strike(*key);
        }
    };
    strike(&[KEY_ENTER, KEY_TAB, KEY_ENTER, KEY_SPACE, KEY_ENTER]);
    // The other space, and the three buttons.
    strike(&[KEY_TAB, KEY_TAB, KEY_TAB, KEY_TAB, KEY_ENTER]);
    thread::sleep(SILENCE);
    assert!(!has_answers(&setup));
    strike(&[KEY_SPACE]);
    let allowed = (1, Choice::Allow { spaces: vec![4] });
    until_answers(&setup, std::slice::from_ref(&allowed));

    let second = wants(2, &[]);
    setup.ask(Some(second.clone()));
    read(&setup, &second);
    strike(&[KEY_ESCAPE]);
    until_answers(&setup, &[allowed, (2, Choice::Close)]);
    // Now the app has the keyboard again, and has heard nothing of all this.
    strike(&[KEY_E]);
    let key = pane.until(|event| match event {
        Event::Key { key, .. } => Some(key),
        _ => None,
    });
    assert_eq!(key, "e");
    setup.no_mistakes();
}

#[test]
fn no_app_hears_or_draws_anything_meanwhile() {
    let (setup, pane) = with_pane();
    let content = places(SIZE).panes[0].content;
    setup.click(1, content);
    let anchor = rect(0.0, 0.0, 10.0, 10.0);
    let open = || {
        let opened = pane.client.popup(None, anchor.clone(), 50.0, 50.0, false);
        opened.unwrap()
    };
    pane.until(|event| match event {
        Event::Pointer { kind, .. } => matches!(kind, PointerKind::Up { .. }).then_some(()),
        _ => None,
    });
    let PanePopupReply::Opened { id, .. } = open() else {
        panic!("it is not allowed")
    };
    setup.desktop.until("it does not open", |it| {
        it.popup(2).is_some_and(|it| it.has_grab)
    });
    // The app holds a button and has a popup when it appears.
    setup.desktop.desktop().press(LEFT);
    let first = wants(1, &[]);
    setup.ask(Some(first.clone()));
    let mut closed = false;
    pane.until(|event| {
        closed |= matches!(event, Event::PopupClosed { id: it } if it == id);
        (closed && matches!(event, Event::Focus { focused: false })).then_some(())
    });
    setup.desktop.desktop().release(LEFT);
    let twin = read(&setup, &first);
    assert_eq!(open(), PanePopupReply::NotAllowed);
    while pane.channel.try_recv_event().is_some() {}
    // Next to the page, everything is dark and dead.
    setup.desktop.desktop().click(1, (20.0, 600.0));
    setup.desktop.desktop().wheel(30.0);
    setup.desktop.desktop().strike(KEY_A);
    // A new picture of the app is behind it all.
    paint(&pane, 0xffff_00ff);
    setup.desktop.desktop().click(1, (20.0, 600.0));
    thread::sleep(SILENCE);
    let mut heard = Vec::new();
    while let Some(event) = pane.channel.try_recv_event() {
        let event = Event::decode(1, event.event_id, &event.payload, event.handles).unwrap();
        if matches!(event, Event::Pointer { .. } | Event::Key { .. }) {
            heard.push(event);
        }
    }
    assert!(heard.is_empty(), "{heard:?}");
    let desktop = setup.desktop.desktop();
    let parts = &desktop.last(1).unwrap().parts;
    let pink = parts.iter().rposition(|it| it.color == PINK);
    let dark = [0, BAR, SIZE.0, SIZE.1 - BAR];
    let shade = parts
        .iter()
        .position(|it| it.place == dark && it.color[3] < 255);
    let place = twin.question.place();
    let page = [place.x, place.y, place.width, place.height];
    let page = parts.iter().position(|it| it.place == page);
    assert!(pink < shade && shade < page, "{pink:?} {shade:?} {page:?}");
    drop(desktop);
    assert!(!has_answers(&setup));
    setup.no_mistakes();
}

#[test]
fn what_hangs_at_the_pointer_does_not_fall_through_a_question() {
    let (setup, pane) = with_pane();
    let text = Other::new(&["text/plain;charset=utf-8"], "a word");
    setup.desktop.desktop().drag_elsewhere(&text);
    let at = middle(places(SIZE).panes[0].content);
    setup.desktop.desktop().point(1, at);
    setup.desktop.until("it is not taken", Desktop::is_accepted);
    let first = wants(1, &[]);
    setup.ask(Some(first.clone()));
    read(&setup, &first);
    // The pointer has not moved since.
    setup.desktop.desktop().release(LEFT);
    thread::sleep(SILENCE);
    while let Some(event) = pane.channel.try_recv_event() {
        let event = Event::decode(1, event.event_id, &event.payload, event.handles).unwrap();
        assert!(!matches!(event, Event::Drop { .. }), "it arrives");
    }
    assert!(!has_answers(&setup));
    setup.no_mistakes();
}

#[test]
fn whoever_imitates_a_question_stays_below_its_own_title() {
    let (setup, pane) = with_pane();
    let content = places(SIZE).panes[0].content;
    // As large as it can, and in front of everything.
    let frame = pane.frame();
    let mut fake = setup::color(9, rect(-500.0, -500.0, 5_000.0, 5_000.0), 0xffff_00ff);
    fake.order = i32::MAX;
    pane.commit(frame, vec![fake], vec![]);
    pane.shown(frame);
    let desktop = setup.desktop.desktop();
    let shot = desktop.screenshot(1);
    let places = shot.pixels.iter().enumerate();
    let places = places.filter(|(_, color)| **color == PINK);
    let places = places.map(|(at, _)| (at as i32 % shot.width, at as i32 / shot.width));
    let is_inside = |(x, y)| content.contains(f64::from(x), f64::from(y));
    assert!(places.clone().count() > 1_000);
    assert!(places.clone().all(is_inside));
    // A real one begins at the bar, over the title of the app, where this one never gets.
    let twin = Twin::new(&wants(1, &[]));
    assert_eq!(twin.question.place().y, BAR);
    assert!(places.map(|(_, y)| y).min().unwrap() >= BAR + TITLE);
    drop(desktop);
    setup.no_mistakes();
}

#[test]
fn a_question_stays_until_it_is_answered() {
    let (setup, _pane) = with_pane();
    let first = wants(1, &[]);
    setup.known.lock().unwrap().is_early = true;
    setup.ask(Some(first.clone()));
    let mut twin = read(&setup, &first);
    // The broker has not accepted this one, so it appears again.
    let before = setup.desktop.desktop().pictures.len();
    twin.click(&setup, ALLOW);
    setup.desktop.until("it does not disappear", |desktop| {
        let new = desktop.pictures[before..].iter();
        new.filter(|it| it.window == 1)
            .any(|it| !is_shown(it, &twin))
    });
    read(&setup, &first);
    assert!(!has_answers(&setup));
    // Another one that takes its place, and then nobody asks anymore.
    let second = installs(2);
    setup.ask(Some(second.clone()));
    let twin = read(&setup, &second);
    setup.ask(None);
    setup.until_shown(1, "it stays", |it| !is_shown(it, &twin));
    assert!(!has_answers(&setup));

    // Closing the window is no answer of the user.
    let third = wants(3, &[]);
    setup.ask(Some(third.clone()));
    read(&setup, &third);
    setup.desktop.desktop().close(1);
    until_answers(&setup, &[(3, Choice::Close)]);
    setup.no_mistakes();
}

#[test]
fn whoever_is_asked_without_a_window_gets_one() {
    let setup = Setup::new(Desktop::with_size(SIZE));
    let first = wants(1, &[]);
    setup.ask(Some(first.clone()));
    let mut twin = read(&setup, &first);
    assert_eq!(setup.desktop.desktop().titles(), ["New tab"]);
    twin.click(&setup, ALLOW);
    until_answers(&setup, &[(1, Choice::Allow { spaces: vec![] })]);
    setup.no_mistakes();
}

#[test]
fn the_title_bar_comes_back_for_a_question() {
    let (setup, _pane) = with_pane();
    let before = places(SIZE).panes[0].content;
    let title = middle(places(SIZE).panes[0].title);
    {
        let mut desktop = setup.desktop.desktop();
        for _ in 0..2 {
            desktop.point(1, title);
            desktop.press(LEFT);
            desktop.release(LEFT);
        }
    }
    setup
        .desktop
        .until("nobody asks for the whole screen", |desktop| {
            desktop.asked.last() == Some(&(1, "fullscreen".into()))
        });
    let first = wants(1, &[]);
    setup.ask(Some(first.clone()));
    let mut twin = read(&setup, &first);
    setup.until_shown(1, "there is no title", |it| {
        let place = [before.x, before.y, before.width, before.height];
        it.parts.iter().any(|part| part.place == place)
    });
    twin.click(&setup, CLOSE);
    until_answers(&setup, &[(1, Choice::Close)]);
    setup.no_mistakes();
}

// --- Settings

/// The place of a line of the page in the only pane.
fn line(number: i32) -> (f64, f64) {
    let content = places(SIZE).panes[0].content;
    let y = content.y + 24 + 34 * number + 17;
    (middle(content).0, f64::from(y))
}

#[test]
fn the_user_takes_a_right_away_and_lets_an_app_ask_again() {
    let grant = |id, needs: &str| GrantInfo {
        id,
        app: 1,
        needs: needs.into(),
        spaces: Some(vec![space(1, "Home")]),
    };
    let known = Known {
        apps: vec![app(1, "Reports")],
        grants: vec![grant(5, "read tasks"), grant(6, "read notes")],
        refused: vec!["update tasks(title)".into()],
        paths: vec![path()],
        ..Known::default()
    };
    let setup = Setup::with(Desktop::with_size(SIZE), known, Duration::from_secs(300));
    setup.tell(shell::Event::Opened);
    setup
        .desktop
        .until("there is no page", |it| it.titles() == ["New tab"]);
    // Each page needs what the broker says, and is drawn again after it.
    let click = |number: i32| {
        let before = setup.desktop.desktop().pictures.len();
        setup.desktop.desktop().click(1, line(number));
        setup
            .desktop
            .until("nothing happens", |it| it.pictures.len() > before);
        thread::sleep(SILENCE);
    };
    thread::sleep(SILENCE);
    // "Apps", "Reports", "More", "Spaces", "Settings"
    click(4);
    setup
        .desktop
        .until("no settings", |it| it.titles() == ["Settings"]);
    // "Back", "What each app may do", "Reports"
    click(2);
    // "Back", its name, key, limits (one or two lines), and then each right with 3 lines.
    let grants = || setup.known.lock().unwrap().grants.clone();
    let refused = || setup.known.lock().unwrap().refused.clone();
    let find = |is_done: &dyn Fn() -> bool| {
        for number in 4..16 {
            setup.desktop.desktop().click(1, line(number));
            thread::sleep(SILENCE);
            assert_eq!(grants().len(), 2, "one click is not enough");
            if is_done() {
                return number;
            }
            // A second one at the same place, if something waits for it there.
            setup.desktop.desktop().click(1, line(number));
            thread::sleep(SILENCE);
            if is_done() || grants().len() < 2 {
                return number;
            }
        }
        panic!("there is no such line");
    };
    find(&|| false);
    assert_eq!(grants(), [grant(6, "read notes")]);
    assert_eq!(refused().len(), 1);
    // The last line of the page is about what was refused.
    for number in (6..16).rev() {
        setup.desktop.desktop().click(1, line(number));
        thread::sleep(SILENCE);
        if refused().is_empty() {
            break;
        }
    }
    assert!(refused().is_empty());
    assert_eq!(grants().len(), 1);
    setup.no_mistakes();
}

#[test]
fn nothing_wakes_up_while_a_question_waits() {
    let (setup, _pane) = with_pane();
    let first = wants(1, &[]);
    setup.ask(Some(first.clone()));
    read(&setup, &first);
    thread::sleep(SILENCE);
    let commits = setup.desktop.desktop().commits;
    // The system also counts what does not come from us, now and then.
    let woken = [(); 3].map(|()| {
        let before = setup.wakes();
        thread::sleep(Duration::from_secs(1));
        setup.wakes() - before
    });
    assert_eq!(setup.desktop.desktop().commits, commits);
    assert!(woken.contains(&0), "it wakes up {woken:?} times in 1 s");
    assert_eq!(count(setup.desktop.desktop().last(1).unwrap(), PINK), 1);
    setup.no_mistakes();
}
