//! A real app in its sandbox, with the real broker and UI service, on a desktop without a screen.
//! `tests/desk/run.sh` starts it, and then these tests.

use std::env;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant};

use desktop::{colors, eval, wakeups};
use frt_broker::life::AppPhase;
use frt_broker::process::ExitReason;
use frt_broker::shell::UiPaths;
use frt_broker::{Broker, BrokerPaths, Choices};
use frt_package::{self as package, SigningKey, format_publisher_key};
use frt_sandbox::systemd::StdioMode;

#[path = "../../../tests/desk/desktop.rs"]
mod desktop;

const LONG: Duration = Duration::from_secs(10);
/// The library's own background, and the place of a picture from the graphics card.
const BACKGROUND: &str = "1d1d1d";
const PICTURE: &str = "303030";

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

    fn open(&self, desktop: &Path) -> Broker {
        self.open_with(program("frt-shell"), desktop)
    }

    fn open_with(&self, shell_bin: PathBuf, desktop: &Path) -> Broker {
        let mut paths = BrokerPaths::with_defaults(
            program("frt-launch"),
            program("frt-escape"),
            program("frt-store-host"),
        );
        paths.ui = Some(UiPaths {
            shell_bin,
            desktop: Some(desktop.into()),
        });
        Broker::open(self.0.join("home"), paths).unwrap()
    }

    fn install(&self, broker: &Broker) -> u64 {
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
            "[app]\nname = \"Hello\"\npublisher = \"{publisher}\"\nversion = 1\nruntime = 1\n"
        );
        let program = fs::read(small).unwrap();
        let entries = [
            ("manifest.toml", manifest.as_bytes()),
            ("bin/app", program.as_slice()),
        ];
        let (bytes, _) = package::pack_entries_to_vec(&entries, &key).unwrap();
        let path = self.0.join("package");
        fs::write(&path, bytes).unwrap();
        let offer = broker.offer(path).unwrap();
        broker.accept(offer, Choices::default()).unwrap()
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
        assert!(Instant::now() < end, "{what}");
        thread::sleep(Duration::from_millis(20));
    }
}

fn windows() -> String {
    eval("global.get_window_actors().map(it => it.meta_window.title).join()")
}

/// The pane is drawn: its background, and the picture below the text.
fn until_drawn() {
    until("no window opens", || windows().contains("Hello"));
    until("the pane is not drawn", || {
        colors(&[(4, 4), (100, 100)]) == [BACKGROUND, PICTURE]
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
    let app = home.install(&broker);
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
    until("the window stays", || !windows().contains("Hello"));
    broker.shutdown();
}

#[test]
#[ignore = "needs a desktop, see tests/desk/run.sh"]
fn without_a_desktop_apps_run_and_nobody_tries_again() {
    let home = Home::new("none");
    // Notes each start, however short it is.
    let (starts, script) = (home.0.join("starts"), home.0.join("shell"));
    let text = format!(
        "#!/bin/sh\necho started >> '{}'\nexec '{}'\n",
        starts.display(),
        program("frt-shell").display()
    );
    fs::write(&script, text).unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
    let broker = home.open_with(script, &home.0.join("no-desktop"));
    let app = home.install(&broker);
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
