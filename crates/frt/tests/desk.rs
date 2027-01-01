//! A real app in its sandbox, with the real broker and UI service, on a desktop without a screen.
//! `tests/desk/run.sh` starts it, and then these tests.

use std::env;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant};

use desktop::{button, colors, eval, keys, place, point, wakeups, windows};
use reader::Reader;

use frt_broker::life::AppPhase;
use frt_broker::process::ExitReason;
use frt_broker::shell::UiPaths;
use frt_broker::{AppEvent, Broker, BrokerPaths, Choices};
use frt_package::{self as package, SigningKey, format_publisher_key};
use frt_sandbox::systemd::StdioMode;

#[path = "../../../tests/desk/desktop.rs"]
mod desktop;
#[path = "../../frt-shell/tests/reader/mod.rs"]
mod reader;

const LONG: Duration = Duration::from_secs(10);
const NO_BUS: &str = "unix:path=/nonexistent";
/// The library's own background, and the place of a picture from the graphics card.
const BACKGROUND: &str = "1d1d1d";
const PICTURE: &str = "303030";
/// Of the content of a pane that is alone in its window. Pictures have the margin of 8 points as well.
const CORNER: (usize, usize) = (10, 72);

/// Something that `tests/desk/run.sh` has built. This test is in `target/debug/build/...` or
/// `target/debug/deps`.
fn program(name: &str) -> PathBuf {
    let here = env::current_exe().unwrap();
    let mut folders = here.ancestors().skip(1).map(|folder| folder.join(name));
    let found = folders.find(|path| path.is_file());
    found.unwrap_or_else(|| panic!("{name} is not built, see tests/desk/run.sh"))
}

struct Home(PathBuf);

impl Home {
    fn new(name: &str) -> Self {
        let path = env::temp_dir().join(format!("frt-desk-{name}-{}", std::process::id()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    /// On a desktop without screen readers.
    fn open(&self, desktop: &Path) -> Broker {
        self.open_on(desktop, NO_BUS)
    }

    fn open_on(&self, desktop: &Path, bus: &str) -> Broker {
        let Some(log) = env::var_os("FRT_TEST_WAYLAND_LOG") else {
            return self.open_with(program("frt-shell"), desktop, bus);
        };
        // For whoever wants to read what the UI service and the desktop say to each other.
        let commands = format!(
            "export WAYLAND_DEBUG=1\nexec '{}' 2>> '{}'",
            program("frt-shell").display(),
            Path::new(&log).display()
        );
        self.open_with(self.script(&commands), desktop, bus)
    }

    fn script(&self, commands: &str) -> PathBuf {
        let script = self.0.join("shell");
        fs::write(&script, format!("#!/bin/sh\n{commands}\n")).unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        script
    }

    fn open_with(&self, shell_bin: PathBuf, desktop: &Path, bus: &str) -> Broker {
        let mut paths = BrokerPaths::with_defaults(
            program("frt-launch"),
            program("frt-escape"),
            program("frt-store-host"),
            program("frt-net"),
        );
        paths.ui = Some(UiPaths {
            shell_bin,
            desktop: Some(desktop.into()),
            bus: Some(bus.into()),
        });
        Broker::open(self.0.join("home"), paths).unwrap()
    }

    fn install(&self, broker: &Broker, name: &str) -> u64 {
        let offer = broker.offer(self.pack(name, "")).unwrap();
        broker.accept(offer, Choices::default()).unwrap()
    }

    /// A package of the test app, with more in its manifest.
    fn pack(&self, name: &str, more: &str) -> PathBuf {
        let app = program("examples/desk_app");
        let small = self.0.join("app");
        let strip = Command::new("strip")
            .arg("-o")
            .args([&small, &app])
            .status();
        assert!(strip.unwrap().success());
        let key = SigningKey::from_bytes(&[12; 32]);
        let publisher = format_publisher_key(&key.verifying_key().to_bytes());
        let manifest = format!(
            "[app]\nname = \"{name}\"\npublisher = \"{publisher}\"\nversion = 1\nruntime = 1\n\
             {more}"
        );
        let program = fs::read(small).unwrap();
        let entries = [
            ("manifest.toml", manifest.as_bytes()),
            ("bin/app", program.as_slice()),
        ];
        let (bytes, _) = package::pack_entries_to_vec(&entries, &key).unwrap();
        let path = self.0.join("package");
        fs::write(&path, bytes).unwrap();
        path
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        _ = package::remove_readonly_tree(&self.0);
    }
}

#[track_caller]
fn until(what: &str, mut is_done: impl FnMut() -> bool) {
    let end = Instant::now() + LONG;
    while !is_done() {
        assert!(Instant::now() < end, "{what}: {:?}", windows());
        thread::sleep(Duration::from_millis(20));
    }
}

fn titles() -> Vec<String> {
    windows().into_iter().map(|(title, _)| title).collect()
}

fn is_open(title: &str) -> bool {
    titles().iter().any(|it| it == title)
}

/// The pane is drawn: its background, and the picture below the text.
fn until_drawn() {
    until("no window opens", || is_open("Hello"));
    until("the pane is not drawn", || {
        colors(&[
            (CORNER.0 + 4, CORNER.1 + 4),
            (CORNER.0 + 100, CORNER.1 + 100),
        ]) == [BACKGROUND, PICTURE]
    });
}

/// The process of the app itself, inside of its sandbox.
fn innermost(pid: u32) -> u32 {
    let group = fs::read_to_string(format!("/proc/{pid}/cgroup")).unwrap();
    let group = group.trim().strip_prefix("0::/").unwrap().to_owned();
    let all = Path::new("/sys/fs/cgroup").join(group).join("cgroup.procs");
    let all = fs::read_to_string(all).unwrap();
    all.lines().last().unwrap().parse().unwrap()
}

#[test]
#[ignore = "needs a desktop, see tests/desk/run.sh"]
fn a_locked_app_shows_its_pane_and_survives_the_ui_service() {
    let desktop = env::var_os("FRT_TEST_DESKTOP").expect("start this with tests/desk/run.sh");
    let home = Home::new("app");
    let broker = home.open(Path::new(&desktop));
    let app = home.install(&broker, "Hello");
    assert_eq!(broker.ui_pid(), None, "nobody needs it yet");
    let launch = broker
        .start_app_with(app, vec![], StdioMode::Piped)
        .unwrap();
    until_drawn();

    // Nothing changes, so nobody wakes up.
    let (shell, pid) = (broker.ui_pid().unwrap(), broker.app_pid(launch).unwrap());
    let inner = innermost(pid);
    thread::sleep(Duration::from_secs(2));
    let before = (wakeups(shell), wakeups(inner));
    thread::sleep(Duration::from_secs(60));
    let after = (wakeups(shell), wakeups(inner));
    assert_eq!(
        after, before,
        "the UI service and the app wake up while idle"
    );

    // The app keeps running while its window is gone, and draws everything again.
    // SAFETY: it only sends a signal, and the broker has not collected this process yet.
    unsafe { libc::kill(shell as i32, libc::SIGKILL) };
    until("the UI service does not start again", || {
        broker.ui_pid().is_some_and(|now| now != shell)
    });
    until_drawn();
    assert_eq!(
        broker.app_pid(launch),
        Some(pid),
        "the app was started again"
    );

    // The user closes the window.
    eval("global.display.focus_window.delete(global.get_current_time())");
    let exit = broker
        .wait_exit(launch, LONG)
        .unwrap()
        .expect("the app goes on");
    let output = broker.take_app_output(launch);
    assert_eq!(exit.reason, ExitReason::Closed, "{output:?}");
    assert_eq!(output, (String::new(), String::new()));
    until("the window stays", || !is_open("Hello"));
    broker.shutdown();
}

#[test]
#[ignore = "needs a desktop, see tests/desk/run.sh"]
fn without_a_desktop_apps_run_and_nobody_tries_again() {
    let home = Home::new("none");
    // Notes each start, however short it is.
    let starts = home.0.join("starts");
    let script = home.script(&format!(
        "echo started >> '{}'\nexec '{}'",
        starts.display(),
        program("frt-shell").display()
    ));
    let broker = home.open_with(script, &home.0.join("no-desktop"), NO_BUS);
    let app = home.install(&broker, "Hello");
    let launch = broker
        .start_app_with(app, vec![], StdioMode::Piped)
        .unwrap();
    let count = || fs::read_to_string(&starts).map_or(0, |text| text.lines().count());
    until("the UI service does not start", || count() > 0);
    until("the UI service does not end", || broker.ui_pid().is_none());
    // After any other end, it would be there again within 100 ms.
    thread::sleep(Duration::from_secs(2));
    assert_eq!(count(), 1, "it was started again");
    let phase = broker.app_phase(launch).unwrap();
    assert_ne!(phase, Some(AppPhase::Stopped));
    broker.shutdown();
}

/// The exit check of phase B.
#[test]
#[ignore = "needs a desktop, see tests/desk/run.sh"]
fn a_tab_moves_between_three_windows_and_its_app_does_not_notice() {
    const PLACES: [(&str, (i32, i32)); 3] =
        [("One", (0, 40)), ("Two", (960, 40)), ("Three", (480, 700))];
    let desktop = env::var_os("FRT_TEST_DESKTOP").expect("start this with tests/desk/run.sh");
    // The desktop has a pointer from now on, as if the mouse had been there before the windows.
    point((960, 1_070));
    let home = Home::new("tabs");
    let broker = home.open(Path::new(&desktop));
    let mut launches = Vec::new();
    for (name, _) in PLACES {
        let app = home.install(&broker, name);
        launches.push(broker.start_app(app).unwrap());
        until("no window opens", || is_open(name));
    }
    let [moved, ..] = launches[..] else {
        unreachable!()
    };
    // Tabs can only be seen and hit outside of the overview.
    colors(&[(4, 4)]);
    for (name, at) in PLACES {
        place(name, at);
        until("a window does not move", || {
            let all = windows();
            all.iter()
                .any(|(title, [x, y, ..])| title == name && (*x, *y) == at)
        });
    }
    thread::sleep(Duration::from_secs(1));
    let phase = |launch| broker.app_phase(launch).unwrap();
    assert!(
        launches
            .iter()
            .all(|&launch| phase(launch) == Some(AppPhase::Running))
    );
    let mut events = broker.events();
    let inner = innermost(broker.app_pid(moved).unwrap());
    let mut before = 0;

    // Its tab is the first one in its own window, and then the second one in each other.
    const TAB: i32 = 60;
    let (mut from, mut x) = (PLACES[0].1, TAB);
    for step in 0..11 {
        if step == 1 {
            // Its first frame was drawn in the overview, and is only confirmed when it is seen again.
            before = wakeups(inner);
        }
        let to = PLACES[1 + step % 2].1;
        let start = (from.0 + x, from.1 + 18);
        point(start);
        thread::sleep(Duration::from_millis(50));
        button(true);
        // The hand does not jump.
        for (x, y) in [(10, 30), (20, 90), (30, 140)] {
            point((start.0 + x, start.1 + y));
            thread::sleep(Duration::from_millis(30));
        }
        until("the tab gets no window of its own", || is_open("One"));
        thread::sleep(Duration::from_millis(200));
        // Behind the only tab there.
        let end = (to.0 + 230, to.1 + 18);
        for part in 1..=5 {
            let way = |from: i32, to: i32| from + (to - from) * part / 5;
            point((way(start.0 + 30, end.0), way(start.1 + 140, end.1)));
            thread::sleep(Duration::from_millis(30));
        }
        button(false);
        // The other one is behind it, so its window has the name of the moved one.
        until(&format!("step {step}: the tab does not arrive"), || {
            let all = windows();
            all.len() == 2
                && all
                    .iter()
                    .any(|(title, [x, y, ..])| title == "One" && (*x, *y) == to)
        });
        (from, x) = (to, end.0 - to.0);
    }

    let after = wakeups(inner);
    while let Ok(event) = events.try_recv() {
        let AppEvent::Changed { launch, status } = event else {
            panic!("events were lost")
        };
        assert_ne!(launch, moved, "the moved app became {status:?}");
    }
    // It has not drawn anything. But it hears that the keyboard leaves and comes back, which GNOME
    // does twice for each move: these are 80 wakeups, and more than 200 if it also has to draw.
    let woken = after - before;
    assert!(woken <= 90, "the moved app has woken up {woken} times");
    broker.shutdown();
}

#[test]
#[ignore = "needs a desktop, see tests/desk/run.sh"]
fn an_app_is_started_from_the_page_and_its_window_comes_back() {
    let desktop = env::var_os("FRT_TEST_DESKTOP").expect("start this with tests/desk/run.sh");
    point((960, 1_070));
    let home = Home::new("page");
    let broker = home.open(Path::new(&desktop));
    let app = home.install(&broker, "Hello");
    assert!(broker.open_ui());
    until("there is no page", || is_open("New tab"));
    // Its second line is the only app. The pointer hits it when the names have arrived.
    let content = |line: i32| {
        let (_, [x, y, width, _]) = windows().into_iter().next().unwrap();
        (x + width / 2, y + 64 + 24 + 34 * line + 17)
    };
    colors(&[(4, 4)]);
    let running = || broker.app_statuses().unwrap().len();
    until("the app does not start", || {
        point(content(1));
        thread::sleep(Duration::from_millis(100));
        button(true);
        button(false);
        thread::sleep(Duration::from_millis(200));
        running() == 1
    });
    until_drawn();
    assert_eq!(windows().len(), 1, "it has another window");
    // The layout is stored at most once in a second.
    thread::sleep(Duration::from_millis(1_500));
    broker.shutdown();
    until("the window stays", || windows().is_empty());

    let broker = home.open(Path::new(&desktop));
    assert!(broker.open_ui());
    until("the window does not come back", || is_open("Hello"));
    assert_eq!(
        broker.app_statuses().unwrap().len(),
        0,
        "nobody has started it"
    );
    // Its pane says so, and offers to start it.
    colors(&[(4, 4)]);
    broker.start_app(app).unwrap();
    until_drawn();
    assert_eq!(windows().len(), 1, "it has another window");
    broker.shutdown();
}

/// The broker asks, and the user answers with the keyboard and the pointer. Neither is a stand-in.
#[test]
#[ignore = "needs a desktop, see tests/desk/run.sh"]
fn the_user_installs_an_app_and_finds_it_in_the_settings() {
    const TAB: u32 = 15;
    const ENTER: u32 = 28;
    const SPACE: u32 = 57;
    let desktop = env::var_os("FRT_TEST_DESKTOP").expect("start this with tests/desk/run.sh");
    point((960, 1_070));
    keys(&[]);
    let home = Home::new("ask");
    let broker = home.open(Path::new(&desktop));
    assert!(broker.open_ui());
    until("there is no page", || is_open("New tab"));
    colors(&[(4, 4)]);
    let package = home.pack(
        "Hello",
        "[rights]\noptional = [\"background\", \"notifications\"]\n\
         [reasons]\nbackground = \"To say hello later as well.\"\n",
    );
    let strike = |key: u32| {
        keys(&[(key, true), (key, false)]);
        thread::sleep(Duration::from_millis(50));
    };
    let apps = || broker.state().unwrap().apps;
    thread::scope(|scope| {
        let installed = scope.spawn(|| broker.install(&package));
        // The part next to the page is dark as long as it is there.
        let edge = colors(&[(6, 300)]);
        until("nobody asks", || colors(&[(6, 300)]) != edge || is_dark());
        thread::sleep(Duration::from_secs(1));
        colors(&[(4, 4)]);
        // It has one line to choose, and the buttons "Decline" and "Install".
        strike(ENTER);
        for key in [TAB, SPACE, TAB, TAB, ENTER] {
            strike(key);
        }
        thread::sleep(Duration::from_millis(300));
        colors(&[(4, 4)]);
        assert!(apps().is_empty(), "nobody has said yes");
        strike(SPACE);
        let app = installed.join().unwrap().unwrap().expect("it was declined");
        let [found] = apps().try_into().unwrap();
        assert_eq!(found.id, app);
        assert!(found.installed.unwrap().allow_background);
    });

    // "Apps", "Hello", "More", "Spaces", "Settings", and then "Back", "What each app may do", "Hello"
    let click = |line: i32| {
        let (_, [x, y, width, _]) = windows().into_iter().next().unwrap();
        point((x + width / 2, y + 64 + 24 + 34 * line + 17));
        thread::sleep(Duration::from_millis(200));
        button(true);
        button(false);
        thread::sleep(Duration::from_millis(300));
        colors(&[(4, 4)]);
    };
    until("the page does not show it", || {
        click(4);
        is_open("Settings")
    });
    click(2);
    broker.shutdown();
}

/// The desktop's own service tells whether there is a screen reader, and where its bus is.
#[test]
#[ignore = "needs a desktop, see tests/desk/run.sh"]
fn a_screen_reader_reads_a_locked_app_through_the_locked_ui_service() {
    let desktop = env::var_os("FRT_TEST_DESKTOP").expect("start this with tests/desk/run.sh");
    let bus = env::var("FRT_TEST_BUS").unwrap();
    let ask = |method: &str, arguments: &[&str]| {
        let out = Command::new("gdbus")
            .args(["call", "--address", &bus, "--dest", "org.a11y.Bus"])
            .args(["--object-path", "/org/a11y/bus", "--method", method])
            .args(arguments)
            .output()
            .unwrap();
        assert!(out.status.success(), "{method}: {out:?}");
        String::from_utf8(out.stdout).unwrap()
    };
    let turn = |is_on: &str| {
        let value = format!("<{is_on}>");
        let set = "org.freedesktop.DBus.Properties.Set";
        ask(set, &["org.a11y.Status", "IsEnabled", &value]);
    };
    turn("false");
    let address = ask("org.a11y.Bus.GetAddress", &[]);
    let reader = Reader::at(address.split('\'').nth(1).unwrap());

    let home = Home::new("reader");
    let broker = home.open_on(Path::new(&desktop), &bus);
    let app = home.install(&broker, "Hello");
    let launch = broker
        .start_app_with(app, vec![], StdioMode::Piped)
        .unwrap();
    until_drawn();
    let ours = || {
        let mut programs = reader.programs().into_iter();
        programs.find(|it| reader.name(it) == "FRT")
    };
    assert_eq!(ours(), None, "nobody listens yet");

    turn("true");
    let find = || {
        let window = reader.wait("frame", "Hello — FRT");
        assert!(reader.find(&window, "page tab", "Hello").is_some());
        let pane = reader.find(&window, "panel", "Hello").unwrap();
        reader.until("the app says nothing", |it| {
            it.find(&pane, "label", "Hello from the sandbox")
        })
    };
    find();

    // The next UI service gets a connection of its own.
    let shell = broker.ui_pid().unwrap();
    // SAFETY: it only sends a signal, and the broker has not collected this process yet.
    unsafe { libc::kill(shell as i32, libc::SIGKILL) };
    until("the UI service does not start again", || {
        broker.ui_pid().is_some_and(|now| now != shell)
    });
    until("the old one is still there", || {
        ours().is_none() || reader.programs().len() == 1
    });
    until_drawn();
    let hello = find();

    // The screen reader goes, and nobody wakes up anymore.
    turn("false");
    until("it still answers", || ours().is_none());
    assert_eq!(reader.name(&hello), "");
    let shell = broker.ui_pid().unwrap();
    let inner = innermost(broker.app_pid(launch).unwrap());
    thread::sleep(Duration::from_secs(2));
    let before = (wakeups(shell), wakeups(inner));
    thread::sleep(Duration::from_secs(10));
    assert_eq!((wakeups(shell), wakeups(inner)), before);

    // It comes back, and closes the pane.
    turn("true");
    find();
    let button = reader.wait("button", "Close Hello");
    assert!(reader.press(&button));
    let exit = broker.wait_exit(launch, LONG).unwrap().unwrap();
    assert_eq!(exit.reason, ExitReason::Closed);
    turn("false");
    broker.shutdown();
}

/// Whether something dark lies over the content of the only window.
fn is_dark() -> bool {
    let seen = colors(&[(6, 300)]);
    let parts = seen[0].as_bytes().chunks(2);
    parts
        .map(|part| u8::from_str_radix(std::str::from_utf8(part).unwrap(), 16).unwrap())
        .all(|part| part < 0x14)
}
