//! What a screen reader finds in our windows, and what the user can do with it.

mod reader;
mod setup;
mod tasks;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use frt_app::{Bundle, ColumnMask, Version};
use frt_ipc::handle::{ChannelFd, Handle};
use frt_shell::proto::pane::Event;
use frt_shell::shell_proto::{AppName, Choice, NamedBy, Prompt, PromptKind, SpaceName, shell};
use frt_ui::{
    BACKGROUND_COLOR, Button, CoalescingFrameSource, Column, CpuLayerRenderer, FrameDriver,
    HostConfig, KeyedList, KeyedListConfig, Label, MasonryHost, Purpose, RawWidget, RemotePane,
    TextInput, build_ui,
};
use reader::{Element, Folder, Reader};
use setup::compositor::Desktop;
use setup::{Known, Setup, paint, places};
use tasks::{QUERY, Task, part, rows};

const SIZE: (i32, i32) = (700, 500);
const LONG: Duration = Duration::from_secs(20);
const SELECTED: u32 = 23;
const FOCUSED: u32 = 12;
const CHECKED: u32 = 4;
const ENABLED: u32 = 8;

/// What the user has done in the app: the number of a row, or a text.
#[derive(Debug, Clone, PartialEq)]
enum Done {
    Row(i64),
    Pressed,
    Wrote(String),
}

type Work = Box<dyn FnOnce(&mut RemotePane<Done>, &mut CoalescingFrameSource) + Send>;

/// An app with a list, on a thread of its own.
struct App {
    done: mpsc::Receiver<Done>,
    work: mpsc::Sender<Work>,
    is_over: Arc<AtomicBool>,
    thread: Option<thread::JoinHandle<()>>,
    _raw: setup::TestPane,
}

fn title(id: i64) -> String {
    format!("Task {id}")
}

fn driver() -> (FrameDriver<Done>, [masonry_core::core::WidgetId; 2]) {
    let config = KeyedListConfig::new(30.0, 320.0, 200.0);
    let (list, widget) = KeyedList::<Task, Done>::new(QUERY, config, |row| {
        row.label(ColumnMask::of(1), |task| Arc::from(task.title));
        row.button("Finish", |id| Done::Row(*id));
    });
    let name = TextInput::new("Ada").on_change(Done::Wrote);
    let secret = TextInput::new("swordfish").on_change(Done::Wrote);
    let root = Column::<Done>::new()
        .gap(0.0)
        .child(Label::new("All tasks"))
        .child(Button::new("New task").on_click(|| Done::Pressed))
        .child(name)
        .child(secret)
        .flex_child(RawWidget(widget), 1.0);
    let (root, bindings) = build_ui(root);
    let font = std::fs::read("/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf");
    let config = HostConfig::new(1, 1, font.into_iter().collect::<Vec<_>>());
    let host = MasonryHost::new(root, config);
    let root = host.get_widget(host.content_root_id()).unwrap();
    // The text itself is below the frame around it.
    let areas = [2, 3].map(|at| root.children()[at].children()[0].id());
    let renderer = CpuLayerRenderer::new(Some(BACKGROUND_COLOR));
    let mut driver = FrameDriver::new(host, bindings, renderer);
    driver.register_list::<Task>(list);
    (driver, areas)
}

impl App {
    fn new(setup: &mut Setup, name: &str, count: i64) -> Self {
        let raw = setup.pane(name);
        let channel = raw.channel.clone();
        let (tell, done) = mpsc::channel();
        let (work, works) = mpsc::channel::<Work>();
        let is_over = Arc::new(AtomicBool::new(false));
        let over = is_over.clone();
        let run = move || {
            let (driver, [_, secret]) = driver();
            let mut pane = RemotePane::new(driver, channel);
            pane.set_purpose(secret, Purpose::Password);
            let mut source = CoalescingFrameSource::new();
            let titles: Vec<_> = (0..count).map(|id| (id, title(id))).collect();
            let all = rows(titles.iter().map(|(id, title)| (*id, title.as_str())));
            source.push_commit(Version(1), part(Bundle::snapshot(Version(1), all)));
            pane.driver_mut().notify_changed();
            while !over.load(Ordering::SeqCst) {
                for work in works.try_iter() {
                    work(&mut pane, &mut source);
                }
                if pane.turn(&mut source).is_err() {
                    break;
                }
                for command in pane.take_commands() {
                    _ = tell.send(command);
                }
                thread::sleep(Duration::from_micros(500));
            }
        };
        Self {
            done,
            work,
            is_over,
            thread: Some(thread::spawn(run)),
            _raw: raw,
        }
    }

    /// Ask the app something, on its own thread.
    fn ask<T: Send + 'static>(
        &self,
        work: impl FnOnce(&mut RemotePane<Done>, &mut CoalescingFrameSource) -> T + Send + 'static,
    ) -> T {
        let (tx, rx) = mpsc::channel();
        let work: Work = Box::new(move |pane, source| _ = tx.send(work(pane, source)));
        self.work.send(work).unwrap();
        rx.recv_timeout(LONG).unwrap()
    }
}

impl Drop for App {
    fn drop(&mut self) {
        self.is_over.store(true, Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            _ = thread.join();
        }
    }
}

fn setup() -> Setup {
    Setup::new(Desktop::with_size(SIZE))
}

/// The broker has found a screen reader.
fn begin(setup: &Setup, reader: &Reader) {
    let bus = ChannelFd::from_received(reader.stream().into()).unwrap();
    // SAFETY: it only returns a number.
    let user = unsafe { libc::getuid() };
    setup.tell(shell::Event::ReaderHere { bus, user });
}

#[test]
fn a_screen_reader_finds_a_row_far_away_and_presses_its_button() {
    let folder = Folder::new("row");
    let reader = Reader::new(&folder.0);
    let mut setup = setup();
    let app = App::new(&mut setup, "Tasks", 10_000);
    // It comes later than the app.
    setup.until_shown(1, "nothing is drawn", |picture| picture.parts.len() > 3);
    begin(&setup, &reader);

    let window = reader.wait("frame", "Tasks — FRT");
    let tab = reader.find(&window, "page tab", "Tasks").unwrap();
    assert!(reader.has_state(&tab, SELECTED));
    let pane = reader.find(&window, "panel", "Tasks").unwrap();
    reader.until("there is no label", |it| {
        it.find(&pane, "label", "All tasks")
    });
    let list = reader.until("there is no list", |it| {
        let mut next = vec![pane.clone()];
        while let Some(at) = next.pop() {
            if it.role(&at) == "list" {
                return Some(at);
            }
            next.extend(it.children(&at));
        }
        None
    });
    let rows = reader.until("not all rows are there", |it| {
        Some(it.children(&list)).filter(|rows| rows.len() == 10_000)
    });
    let row = &rows[9_000];
    assert_eq!(reader.name(row), "Task 9000");
    assert_eq!(reader.role(row), "list item");
    assert_eq!(reader.children(row), [], "nobody has drawn it yet");

    assert!(reader.component(row, "ScrollTo"));
    let button = reader.until("the row has no button", |it| {
        it.find(row, "button", "Finish")
    });
    // The same row as before, now where the user can see it.
    let (_, y, _, height) = reader.place(row);
    let content = places(SIZE).panes[0].content;
    assert!(
        y >= content.y && y + height <= content.y + content.height,
        "{y}"
    );
    let (_, button_y, _, button_height) = reader.place(&button);
    // Masonry draws buttons a little higher than these rows.
    let middle = button_y + button_height / 2;
    assert!(
        (middle - (y + height / 2)).abs() <= 1,
        "{button_y} {button_height} in {y} {height}"
    );
    assert!(reader.press(&button));
    assert_eq!(app.done.recv_timeout(LONG), Ok(Done::Row(9_000)));
    setup.no_mistakes();
}

#[test]
fn rows_keep_their_elements_when_others_come_and_go() {
    let folder = Folder::new("rows");
    let reader = Reader::new(&folder.0);
    let mut setup = setup();
    begin(&setup, &reader);
    let app = App::new(&mut setup, "Tasks", 50);
    let last = reader.wait("list item", "Task 49");
    let first = reader.wait("list item", "Task 0");
    app.ask(|pane, source| {
        let mut titles: Vec<_> = (10..50).map(|id| (id, title(id))).collect();
        titles.push((50, "A new one".into()));
        let all = rows(titles.iter().map(|(id, title)| (*id, title.as_str())));
        source.push_commit(Version(2), part(Bundle::snapshot(Version(2), all)));
        pane.driver_mut().notify_changed();
    });
    let new = reader.wait("list item", "A new one");
    assert_ne!(new, first);
    assert_eq!(reader.wait("list item", "Task 49"), last);
    let window = reader.wait("frame", "Tasks — FRT");
    assert_eq!(reader.find(&window, "list item", "Task 0"), None);
    // Pressing something that is gone does nothing.
    reader.component(&first, "ScrollTo");
    assert!(reader.component(&last, "ScrollTo"));
    let button = reader.until("the row has no button", |it| {
        it.find(&last, "button", "Finish")
    });
    assert!(reader.press(&button));
    assert_eq!(app.done.recv_timeout(LONG), Ok(Done::Row(49)));
    setup.no_mistakes();
}

#[test]
fn nobody_hears_a_password() {
    let folder = Folder::new("password");
    let reader = Reader::new(&folder.0);
    let mut setup = setup();
    let app = App::new(&mut setup, "Tasks", 1);
    begin(&setup, &reader);
    let pane = reader.wait("panel", "Tasks");
    let field = |role: &str| {
        reader.until("there is no field", |it| {
            let mut next = vec![pane.clone()];
            while let Some(at) = next.pop() {
                if it.role(&at) == role {
                    return Some(at);
                }
                next.extend(it.children(&at));
            }
            None
        })
    };
    let (name, secret) = (field("entry"), field("password text"));
    assert_eq!(reader.text(&name), "Ada");
    assert_eq!(reader.text(&secret), "•".repeat("swordfish".len()));
    // The user can write into both.
    assert!(reader.write(&name, "Grace"));
    assert_eq!(app.done.recv_timeout(LONG), Ok(Done::Wrote("Grace".into())));
    reader.until("the text stays", |it| {
        (it.text(&name) == "Grace").then_some(())
    });
    assert!(reader.write(&secret, "bream"));
    assert_eq!(app.done.recv_timeout(LONG), Ok(Done::Wrote("bream".into())));
    let masked = "•".repeat(5);
    reader.until("the password stays", |it| {
        (it.text(&secret) == masked).then_some(())
    });
    setup.no_mistakes();
}

#[test]
fn our_own_tabs_and_pages_can_be_used() {
    let folder = Folder::new("tabs");
    let reader = Reader::new(&folder.0);
    let known = Known {
        apps: ["Notes", "Tasks"]
            .iter()
            .zip(1..)
            .map(|(name, id)| AppName {
                id,
                text: (*name).into(),
                by: NamedBy::User,
            })
            .collect(),
        ..Known::default()
    };
    let mut setup = Setup::with(Desktop::with_size(SIZE), known, Duration::from_secs(300));
    let pane = setup.pane("Old");
    paint(&pane, 0xff00_00ff);
    begin(&setup, &reader);
    assert!(reader.press(&reader.wait("button", "New tab")));
    let line = reader.wait("button", "Tasks");
    let window = reader.wait("frame", "New tab — FRT");
    let tabs = [
        reader.wait("page tab", "Old"),
        reader.wait("page tab", "New tab"),
    ];
    assert_eq!(
        tabs.each_ref().map(|it| reader.has_state(it, SELECTED)),
        [false, true]
    );
    // Nobody hears a pane that nobody can see.
    assert_eq!(reader.find(&window, "panel", "Old"), None);
    assert!(reader.press(&line));
    setup.until_known("it does not start", |known| known.started == [2]);

    assert!(reader.press(&tabs[0]));
    reader.wait("panel", "Old");
    assert!(reader.has_state(&tabs[0], SELECTED));
    assert!(reader.press(&reader.wait("button", "Show Old in fullscreen")));
    assert!(reader.press(&reader.wait("button", "Leave fullscreen")));
    assert!(reader.press(&reader.wait("button", "Close the tab Old")));
    setup.until_known("it stays open", |known| known.closed == [1]);
    setup.no_mistakes();
}

#[test]
fn a_line_that_was_heard_is_never_another_one() {
    let folder = Folder::new("lines");
    let reader = Reader::new(&folder.0);
    let apps = |names: &[(&str, u64)]| -> Vec<_> {
        let name = |(name, id): &(&str, u64)| AppName {
            id: *id,
            text: (*name).into(),
            by: NamedBy::User,
        };
        names.iter().map(name).collect()
    };
    let known = Known {
        apps: apps(&[("Notes", 1), ("Tasks", 2)]),
        ..Known::default()
    };
    let setup = Setup::with(Desktop::with_size(SIZE), known, Duration::from_secs(300));
    begin(&setup, &reader);
    setup.tell(shell::Event::Opened);
    let [notes, tasks] = ["Notes", "Tasks"].map(|name| reader.wait("button", name));
    // Another app takes the place of the first one, and the second one moves.
    setup.known.lock().unwrap().apps = apps(&[("Mail", 3), ("Post", 4), ("Tasks", 2)]);
    setup.tell(shell::Event::StatusChanged);
    let mail = reader.wait("button", "Mail");
    assert_ne!(mail, notes);
    assert_eq!(reader.wait("button", "Tasks"), tasks);
    reader.press(&notes);
    assert!(reader.press(&tasks));
    setup.until_known("it does not start", |known| known.started == [2]);
    setup.no_mistakes();
}

fn question(number: u64, launch: Option<u64>) -> Prompt {
    let space = |id, text: &str| SpaceName {
        id,
        text: text.into(),
        by: NamedBy::Owner,
    };
    Prompt {
        number,
        launch,
        app: AppName {
            id: 1,
            text: "Reports".into(),
            by: NamedBy::User,
        },
        publisher: vec![0xab; 32],
        reason: Some("To help you".into()),
        kind: PromptKind::Item {
            needs: "Read your tasks".into(),
            spaces: vec![space(1, "Home"), space(2, "Work")],
        },
        paths: vec![],
        more: 0,
        may_miss_paths: false,
    }
}

#[test]
fn a_question_of_the_broker_can_be_heard_and_answered() {
    let folder = Folder::new("question");
    let reader = Reader::new(&folder.0);
    let mut setup = setup();
    let app = App::new(&mut setup, "Tasks", 1);
    begin(&setup, &reader);
    reader.wait("list item", "Task 0");
    setup.desktop.desktop().give_keys(1);
    setup.ask(Some(question(7, Some(1))));
    // `Alert` is what the desktop calls it.
    let page = reader.until("there is no question", |it| {
        let programs = it.programs();
        let mut found = programs.iter().flat_map(|at| it.children(at));
        found.find_map(|window| {
            let children = it.children(&window).into_iter();
            children.rev().find(|at| it.role(at) == "alert")
        })
    });
    assert_eq!(reader.name(&page), "Reports wants something more");
    let texts: Vec<_> = reader
        .children(&page)
        .iter()
        .map(|it| reader.name(it))
        .collect();
    assert!(texts.contains(&"Read your tasks".into()), "{texts:?}");
    assert!(
        texts.contains(&"The app says: “To help you”".into()),
        "{texts:?}"
    );
    // The app is silent meanwhile, so it cannot answer for the user or confuse them.
    let window = reader.wait("frame", "Tasks — FRT");
    assert_eq!(reader.find(&window, "panel", "Tasks"), None);

    let allow = reader.wait("button", "Allow");
    let work = reader.wait("check box", "Work");
    // After half a second, it can be chosen. Before that, there is nothing to allow.
    let is_on = |it: &Reader, at: &Element| it.has_state(at, ENABLED).then_some(());
    reader.until("it cannot be chosen", |it| is_on(it, &work));
    assert!(!reader.has_state(&allow, ENABLED));
    reader.press(&allow);
    assert!(reader.press(&work));
    reader.until("it is not chosen", |it| {
        it.has_state(&work, CHECKED).then_some(())
    });
    reader.until("it cannot be allowed", |it| is_on(it, &allow));
    assert_eq!(setup.known.lock().unwrap().answers, []);
    assert!(reader.press(&allow));
    let expected = (7, Choice::Allow { spaces: vec![2] });
    setup.until_known("there is no answer", |known| {
        known.answers == [expected.clone()]
    });
    reader.wait("list item", "Task 0");
    drop(app);
    setup.no_mistakes();
}

#[test]
fn a_press_that_comes_too_early_is_no_answer() {
    let folder = Folder::new("early");
    let reader = Reader::new(&folder.0);
    let mut setup = setup();
    let pane = setup.pane("Notes");
    paint(&pane, 0xff00_00ff);
    begin(&setup, &reader);
    reader.wait("panel", "Notes");
    setup.desktop.desktop().give_keys(1);
    setup.ask(Some(question(3, None)));
    let start = Instant::now();
    let refuse = reader.wait("button", "Refuse");
    while start.elapsed() < Duration::from_millis(400) {
        reader.press(&refuse);
        thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(setup.known.lock().unwrap().answers, []);
    reader.until("it never counts", |it| {
        it.press(&refuse);
        thread::sleep(Duration::from_millis(20));
        (!setup.known.lock().unwrap().answers.is_empty()).then_some(())
    });
    assert_eq!(setup.known.lock().unwrap().answers, [(3, Choice::Deny)]);
}

#[test]
fn a_screen_reader_can_go_and_come_back() {
    let folder = Folder::new("again");
    let readers = [Reader::new(&folder.0), Reader::new(&folder.0)];
    let mut setup = setup();
    let app = App::new(&mut setup, "Tasks", 100);
    for reader in readers.iter().chain(&readers) {
        begin(&setup, reader);
        reader.wait("list item", "Task 99");
        let focused = |it: &Reader, at: &Element| it.has_state(at, FOCUSED);
        assert!(!focused(reader, &reader.wait("frame", "Tasks — FRT")));
        assert!(app.ask(|pane, _| pane.driver().host().access_tree_active()));
        setup.tell(shell::Event::ReaderGone);
        reader.until("we are still there", |it| {
            it.programs().is_empty().then_some(())
        });
        let end = Instant::now() + LONG;
        while app.ask(|pane, _| pane.driver().host().access_tree_active()) {
            assert!(Instant::now() < end, "the app still describes itself");
        }
    }
    // One takes the place of the other without a break.
    begin(&setup, &readers[0]);
    readers[0].wait("list item", "Task 99");
    begin(&setup, &readers[1]);
    readers[1].wait("list item", "Task 99");
    // And one that ends by itself does no harm.
    drop(readers);
    let _other = App::new(&mut setup, "Other", 3);
    setup.until_shown(2, "it does not open", |picture| picture.parts.len() > 3);
    setup.no_mistakes();
}

#[test]
fn without_a_screen_reader_no_tree_is_made() {
    let mut setup = setup();
    let app = App::new(&mut setup, "Tasks", 10_000);
    setup.until_shown(1, "nothing is drawn", |picture| picture.parts.len() > 3);
    let raw = setup.pane("Raw");
    paint(&raw, 0xffff_0000);
    assert!(!app.ask(|pane, _| pane.driver().host().access_tree_active()));
    // The app hears nothing of it, and whatever it says is refused.
    let buffer = raw.buffer(10, 10, [0; 4]);
    let said = raw.client.access_tree(buffer, 10).unwrap();
    assert!(matches!(
        said,
        frt_shell::proto::PaneAccessTreeReply::Refused { .. }
    ));
    while let Some(event) = raw.channel.try_recv_event() {
        let event = Event::decode(1, event.event_id, &event.payload, event.handles).unwrap();
        assert!(!matches!(event, Event::AccessWanted { .. }));
    }
    let threads = std::fs::read_dir("/proc/self/task").unwrap();
    let names = threads.filter_map(|it| std::fs::read_to_string(it.ok()?.path().join("comm")).ok());
    let names: Vec<_> = names.collect();
    // Tests of the same program may have started it, so this one counts only when it runs alone.
    if std::env::args().any(|it| it.contains("no_tree_is_made")) {
        assert!(!names.iter().any(|it| it.contains("async-io")), "{names:?}");
    }
}
