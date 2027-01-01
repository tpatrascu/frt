//! The contract with the UI service, with a real broker and apps, and a stand-in that shows nothing.
#![cfg(all(target_os = "linux", target_arch = "x86_64"))]

mod common;

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use common::*;
use frt_broker::life::AppPhase;
use frt_broker::shell::UiPaths;
use frt_broker::shell_proto::{AppName, Choice, NamedBy, Prompt, PromptKind, SpaceName};
use frt_broker::{Broker, Choices, DatabaseChoice};
use frt_package::format_hex_32;
use frt_sync::crypto::{DeviceSecret, PersonSecret};
use frt_sync::decide::Wish;
use frt_sync::governance::Role;
use frt_sync::identity::DeviceCert;

const LONG: Duration = Duration::from_secs(10);
const TOO_EARLY: Duration = Duration::from_millis(500);

/// A folder with a broker that starts the stand-in.
struct Desk {
    home: Home,
    listener: UnixListener,
    /// Where the broker looks for screen readers.
    bus: String,
}

/// Most of these tests do not look for them.
const NO_BUS: &str = "unix:path=/nonexistent";

impl Desk {
    fn new(tag: &str) -> Self {
        let home = Home::new(&format!("shell-{tag}"));
        home.with_app();
        let listener = UnixListener::bind(home.0.join("test")).unwrap();
        Self {
            home,
            listener,
            bus: NO_BUS.into(),
        }
    }

    /// With these answers to prompts.
    fn open(&self, answers: &str) -> Broker {
        let command = format!(
            "exec '{}' '{}' {answers}",
            env!("CARGO_BIN_EXE_frt-b4-shell"),
            self.home.0.join("test").display(),
        );
        self.open_with(&command)
    }

    fn open_with(&self, command: &str) -> Broker {
        let script = self.home.0.join("shell");
        fs::write(&script, format!("#!/bin/sh\n{command}\n")).unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        let mut paths = Home::paths();
        paths.ui = Some(UiPaths {
            shell_bin: script,
            desktop: None,
            bus: Some(self.bus.clone()),
        });
        Broker::open(self.home.0.join("home"), paths).unwrap()
    }

    fn install(&self, broker: &Broker) -> u64 {
        install(broker, self.home.pack("Tasks", 1, DEFINE, QUERY))
    }

    /// The next UI service that starts.
    #[track_caller]
    fn shell(&self) -> Shell {
        self.shell_within(LONG).expect("no UI service starts")
    }

    fn shell_within(&self, time: Duration) -> Option<Shell> {
        self.listener.set_nonblocking(true).unwrap();
        let end = Instant::now() + time;
        while Instant::now() < end {
            if let Ok((socket, _)) = self.listener.accept() {
                socket.set_nonblocking(false).unwrap();
                return Some(Shell::new(socket));
            }
            thread::sleep(Duration::from_millis(5));
        }
        None
    }
}

/// One process of the stand-in.
struct Shell {
    socket: UnixStream,
    replies: mpsc::Receiver<String>,
    events: mpsc::Receiver<String>,
}

impl Shell {
    fn new(socket: UnixStream) -> Self {
        let lines = BufReader::new(socket.try_clone().unwrap()).lines();
        let ((reply, replies), (event, events)) = (mpsc::channel(), mpsc::channel());
        thread::spawn(move || {
            for line in lines.map_while(Result::ok) {
                _ = match line.strip_prefix("= ") {
                    Some(line) => reply.send(line.to_owned()),
                    None => event.send(line),
                };
            }
        });
        Self {
            socket,
            replies,
            events,
        }
    }

    fn tell(&self, command: &str) {
        writeln!(&self.socket, "{command}").unwrap();
    }

    #[track_caller]
    fn ask(&self, command: &str) -> String {
        self.tell(command);
        let reply = self.replies.recv_timeout(LONG);
        reply.unwrap_or_else(|_| panic!("no answer to {command}"))
    }

    /// Wait for an event that begins like this, and return the rest of it. Others are dropped.
    #[track_caller]
    fn until(&self, begin: &str) -> String {
        let end = Instant::now() + LONG;
        loop {
            let left = end.saturating_duration_since(Instant::now());
            let event = self.events.recv_timeout(left);
            let event = event.unwrap_or_else(|_| panic!("no {begin:?}"));
            if let Some(rest) = event.strip_prefix(begin) {
                return rest.trim().to_owned();
            }
        }
    }
}

/// The service of the desktop that knows whether there is a screen reader.
struct Readers {
    is_on: bool,
}

#[zbus::interface(name = "org.a11y.Status")]
impl Readers {
    #[zbus(property)]
    fn is_enabled(&self) -> bool {
        self.is_on
    }
}

/// It says where their bus is.
struct ReadersBus(String);

#[zbus::interface(name = "org.a11y.Bus")]
impl ReadersBus {
    fn get_address(&self) -> String {
        self.0.clone()
    }
}

/// A bus on which nobody is, and which ends with the test.
struct Bus {
    process: Child,
    address: String,
}

impl Bus {
    fn new(folder: &Path) -> Self {
        let config = folder.join("bus.conf");
        let text = format!(
            "<busconfig><listen>unix:dir={}</listen><auth>EXTERNAL</auth>\
             <policy context='default'><allow send_destination='*' eavesdrop='true'/>\
             <allow receive_sender='*' eavesdrop='true'/><allow own='*'/></policy></busconfig>",
            folder.display()
        );
        fs::write(&config, text).unwrap();
        let mut process = Command::new("dbus-daemon")
            .arg(format!("--config-file={}", config.display()))
            .args(["--nofork", "--print-address=1"])
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut address = String::new();
        let out = process.stdout.take().unwrap();
        BufReader::new(out).read_line(&mut address).unwrap();
        let address = address.trim().to_owned();
        Self { process, address }
    }
}

impl Drop for Bus {
    fn drop(&mut self) {
        _ = self.process.kill();
        _ = self.process.wait();
    }
}

#[test]
fn a_screen_reader_is_found_whenever_it_comes() {
    const PATH: &str = "/org/a11y/bus";
    let mut desk = Desk::new("reader");
    // One for everybody, and one on which only screen readers are.
    let (bus, readers) = (Bus::new(&desk.home.0), Bus::new(&desk.home.0));
    desk.bus = bus.address.clone();
    let broker = desk.open("");
    assert!(broker.open_ui());
    let shell = desk.shell();
    shell.until("! opened");
    // There is no such service yet, and asking for it must not start one.
    assert!(
        shell
            .events
            .recv_timeout(Duration::from_millis(300))
            .is_err()
    );

    let service = zbus::blocking::connection::Builder::address(bus.address.as_str())
        .unwrap()
        .serve_at(PATH, Readers { is_on: false })
        .unwrap()
        .serve_at(PATH, ReadersBus(readers.address.clone()))
        .unwrap()
        .name("org.a11y.Bus")
        .unwrap()
        .build()
        .unwrap();
    let status = service.object_server();
    let status = status.interface::<_, Readers>(PATH).unwrap();
    let turn = |is_on| {
        status.get_mut().is_on = is_on;
        let now = status.get();
        zbus::block_on(now.is_enabled_changed(status.signal_emitter())).unwrap();
    };
    // SAFETY: it only returns a number.
    let here = format!("{} REJECTED EXTERNAL", unsafe { libc::getuid() });
    turn(true);
    assert_eq!(shell.until("! reader"), here);
    // Hearing the same again changes nothing.
    turn(true);
    let quiet = Duration::from_millis(300);
    assert!(shell.events.recv_timeout(quiet).is_err());
    turn(false);
    let next = shell.events.recv_timeout(LONG).unwrap();
    assert_eq!(next, "! no reader");
    turn(true);
    assert_eq!(shell.until("! reader"), here);

    // The next UI service gets a connection of its own.
    let before = broker.ui_pid();
    shell.tell("abort");
    until(|| broker.ui_pid() != before);
    assert!(broker.open_ui());
    let shell = desk.shell();
    assert_eq!(shell.until("! reader"), here);
    broker.shutdown();
}

fn prompt(spaces: &[u64]) -> Prompt {
    let space = |&id: &u64| SpaceName {
        id,
        text: format!("Space {id}"),
        by: NamedBy::Owner,
    };
    Prompt {
        number: 0,
        app: AppName {
            id: 1,
            text: "Tasks".into(),
            by: NamedBy::Itself,
        },
        publisher: vec![1; 32],
        launch: Some(1),
        kind: PromptKind::Item {
            needs: "read history".into(),
            spaces: spaces.iter().map(space).collect(),
        },
        reason: None,
        paths: vec![],
        more: 0,
        may_miss_paths: false,
    }
}

#[track_caller]
fn until_phase(broker: &Broker, launch: u64, phase: AppPhase) {
    until(|| broker.app_phase(launch).unwrap() == Some(phase));
}

#[test]
fn an_app_is_opened_and_hidden_and_a_prompt_survives_the_ui_service() {
    let desk = Desk::new("whole");
    let broker = desk.open("");
    let app = desk.install(&broker);
    // Nothing runs before the user wants something.
    assert_eq!(broker.ui_pid(), None);
    assert!(broker.open_ui());
    let shell = desk.shell();
    shell.until("! opened");

    let apps = shell.ask("apps");
    assert!(
        apps.contains("Tasks") && apps.contains("launch: None"),
        "{apps}"
    );
    assert_eq!(shell.ask(&format!("start {app}")), "Ok(Ok)");
    let pane = shell.until("! pane");
    let words: Vec<_> = pane.split(' ').collect();
    let [_, launch, "Tasks"] = words[..] else {
        panic!("{pane}")
    };
    let launch: u64 = launch.parse().unwrap();
    let process = broker.app_pid(launch).unwrap();
    assert!(
        shell
            .ask("apps")
            .contains(&format!("launch: Some({launch})"))
    );
    until_phase(&broker, launch, AppPhase::Running);
    assert_eq!(shell.ask(&format!("visible {launch} false")), "Ok(())");
    until_phase(&broker, launch, AppPhase::Frozen);
    assert_eq!(shell.ask(&format!("visible {launch} true")), "Ok(())");
    until_phase(&broker, launch, AppPhase::Running);

    assert_eq!(shell.ask("prompt"), "Ok(None)");
    let question = broker.ask(prompt(&[7, 8])).unwrap();
    shell.until("! prompts");
    let shown = shell.ask("prompt");
    assert!(
        shown.starts_with("Ok(Open { prompt: Prompt { number: 1,"),
        "{shown}"
    );
    assert_eq!(shell.ask("answer 1 allow+7"), "Ok(TooEarly)");
    assert_eq!(shell.ask("answer 2 allow+7"), "Ok(Gone)");

    // It ends in the middle. The next one has the same prompt and the same pane.
    let before = broker.ui_pid().unwrap();
    shell.tell("abort");
    let shell = desk.shell();
    assert_ne!(broker.ui_pid(), Some(before));
    assert_eq!(shell.until("! pane"), pane);
    assert_eq!(shell.ask("prompt"), shown);
    // This window is new, so the user has to read it again.
    assert_eq!(shell.ask("answer 1 allow+7"), "Ok(TooEarly)");
    thread::sleep(TOO_EARLY);
    assert_eq!(shell.ask("answer 1 allow+9"), "Err(Service(Invalid))");
    assert_eq!(question.wait(Duration::ZERO), None);
    assert_eq!(shell.ask("answer 1 allow+7"), "Ok(Ok)");
    assert_eq!(question.wait(LONG), Some(Choice::Allow { spaces: vec![7] }));
    assert_eq!(shell.ask("answer 1 allow+7"), "Ok(Gone)");
    assert_eq!(shell.ask("prompt"), "Ok(None)");
    // The app has not noticed anything of all this.
    assert_eq!(broker.app_pid(launch), Some(process));
    assert_eq!(broker.app_phase(launch).unwrap(), Some(AppPhase::Running));

    let number = pane.split(' ').next().unwrap();
    assert_eq!(shell.ask(&format!("close {number}")), "Ok(())");
    until(|| broker.app_phase(launch).unwrap().is_none());
}

#[test]
fn questions_are_answered_in_order_from_a_list() {
    let desk = Desk::new("list");
    let broker = desk.open("0:allow+7 0:deny 100:close 700:allow");
    // Nobody has opened a window. A question alone starts the UI service.
    let first = broker.ask(prompt(&[7])).unwrap();
    let shell = desk.shell();
    let started = Instant::now();
    let others = [prompt(&[7]), prompt(&[]), prompt(&[]), prompt(&[])];
    let [second, given_up, third, fourth] = others.map(|prompt| broker.ask(prompt).unwrap());
    // Nobody waits for this one anymore, so the user never sees it.
    drop(given_up);
    assert_eq!(first.wait(LONG), Some(Choice::Allow { spaces: vec![7] }));
    // The user has just seen it. A yes counts only after half a second, however often it comes.
    let after = started.elapsed();
    assert!(after > Duration::from_millis(450), "after {after:?}");
    assert_eq!(second.wait(LONG), Some(Choice::Deny));
    assert_eq!(third.wait(LONG), Some(Choice::Close));
    assert_eq!(fourth.wait(LONG), Some(Choice::Allow { spaces: vec![] }));
    let mut said = vec![shell.until("#")];
    while !said.last().unwrap().starts_with('5') {
        said.push(shell.until("#"));
    }
    // An early yes is refused until the time is over, and the broker does not wait for that.
    let is_early = |line: &&String| line.ends_with("Ok(TooEarly)");
    assert!(said.iter().filter(is_early).count() > 1, "{said:?}");
    said.retain(|line| !line.ends_with("Ok(TooEarly)"));
    assert_eq!(said, ["1 Ok(Ok)", "2 Ok(Ok)", "4 Ok(Ok)", "5 Ok(Ok)"]);
}

/// The paths of all sockets of this process that others can connect to.
fn listening() -> Vec<String> {
    let handles = fs::read_dir("/proc/self/fd").unwrap();
    let links = handles.filter_map(|handle| fs::read_link(handle.unwrap().path()).ok());
    let own: Vec<_> = links
        .filter_map(|link| {
            let link = link.to_str()?.strip_prefix("socket:[")?;
            Some(link.strip_suffix(']')?.to_owned())
        })
        .collect();
    let mut found = Vec::new();
    for file in ["unix", "tcp", "tcp6"] {
        let text = fs::read_to_string(format!("/proc/self/net/{file}")).unwrap();
        for line in text.lines().skip(1) {
            let words: Vec<_> = line.split_whitespace().collect();
            let (is_listening, inode) = match file {
                // __SO_ACCEPTCON
                "unix" => (words[3] == "00010000", words[6]),
                _ => (words[3] == "0A", words[9]),
            };
            if is_listening && own.iter().any(|it| it == inode) {
                found.push(words.last().unwrap().to_string());
            }
        }
    }
    found
}

#[test]
fn only_the_ui_service_that_the_broker_has_started_gets_a_shell() {
    let desk = Desk::new("second");
    let broker = desk.open("");
    let app = desk.install(&broker);
    assert!(broker.open_ui());
    let shell = desk.shell();
    let question = broker.ask(prompt(&[])).unwrap();
    // An app has a channel to the broker, but nothing of this works there.
    let victim = script(&broker, app, &["hold"]);
    until_phase(&broker, victim, AppPhase::Running);
    let grants = broker.state().unwrap().grants;
    let hostile = script(&broker, app, &["shell"]);
    assert_eq!(success(&broker, hostile), "no shell\n");
    assert_eq!(broker.app_phase(victim).unwrap(), Some(AppPhase::Running));
    assert_eq!(broker.state().unwrap().grants, grants);
    assert_eq!(question.wait(Duration::ZERO), None);
    // There is no other way in: nobody can connect to the broker. The one socket is that of this test,
    // and tests next to this one have their own.
    let foreign = listening()
        .into_iter()
        .filter(|path| !path.contains("frt-b2-shell-"));
    assert_eq!(foreign.collect::<Vec<_>>(), Vec::<String>::new());
    assert!(listening().contains(&desk.home.0.join("test").display().to_string()));
    assert!(shell.ask("prompt").contains("number: 1"));
}

#[test]
fn rights_are_listed_and_taken_away() {
    let desk = Desk::new("rights");
    let broker = desk.open("");
    let app = desk.install(&broker);
    assert!(broker.open_ui());
    let shell = desk.shell();
    let grants = shell.ask(&format!("grants {app}"));
    let rights = "tasks: read tasks(space, id, title) where not archived";
    assert!(grants.contains(&format!("{rights:?}")), "{grants}");
    assert!(grants.contains("spaces: None"), "{grants}");
    let grant = broker.state().unwrap().grants[0].id;
    let holder = hold(&broker, app, "tasks", 2);
    until(|| broker.open_channel_count() == 2);
    assert_eq!(shell.ask("revoke 99"), "Err(Service(NotFound))");
    assert_eq!(shell.ask(&format!("revoke {grant}")), "Ok(())");
    assert_eq!(success(&broker, holder), format!("revoked {grant}\n"));
    assert_eq!(
        shell.ask(&format!("revoke {grant}")),
        "Err(Service(NotFound))"
    );
    assert_eq!(shell.ask(&format!("grants {app}")), "Ok([])");
    assert_eq!(broker.state().unwrap().grants, []);
}

#[test]
fn apps_stay_visible_for_five_seconds_without_a_ui_service() {
    let desk = Desk::new("away");
    // The first one works. All others find no desktop.
    let marker = desk.home.0.join("started");
    let command = format!(
        "echo >> '{0}'\n[ $(wc -l < '{0}') = 1 ] || exit 3\nexec '{1}' '{2}'",
        marker.display(),
        env!("CARGO_BIN_EXE_frt-b4-shell"),
        desk.home.0.join("test").display(),
    );
    let broker = desk.open_with(&command);
    let app = desk.install(&broker);
    let launch = script(&broker, app, &["hold"]);
    let shell = desk.shell();
    shell.until("! pane");
    let starts = |path: &Path| fs::read_to_string(path).unwrap().lines().count();
    until_phase(&broker, launch, AppPhase::Running);
    shell.tell("abort");
    until(|| starts(&marker) == 2);
    let ended = Instant::now();
    until(|| broker.ui_pid().is_none());
    until_phase(&broker, launch, AppPhase::Frozen);
    let after = ended.elapsed();
    assert!(after > Duration::from_millis(4_500), "after {after:?}");

    // A question gets no answer, and does not look for a desktop again. The user does.
    let question = broker.ask(prompt(&[])).unwrap();
    assert_eq!(question.wait(Duration::from_millis(500)), None);
    assert_eq!(starts(&marker), 2);
    fs::write(&marker, "").unwrap();
    assert!(broker.open_ui());
    let shell = desk.shell();
    shell.until("! pane");
    assert!(shell.ask("prompt").contains("number: 1"));
    drop(question);
    shell.until("! prompts");
    assert_eq!(shell.ask("prompt"), "Ok(None)");
}

#[test]
fn whoever_asks_does_not_wait_for_a_broker_that_ends() {
    let desk = Desk::new("ends");
    let broker = desk.open("");
    let question = broker.ask(prompt(&[])).unwrap();
    let _shell = desk.shell();
    let waiting = thread::spawn(move || question.wait(Duration::from_secs(60)));
    let start = Instant::now();
    broker.shutdown();
    assert_eq!(waiting.join().unwrap(), None);
    assert!(start.elapsed() < LONG);
}

/// How often each thread of these processes has waited for something.
fn waits(processes: &[u32]) -> Vec<(PathBuf, String, u64)> {
    let mut found = Vec::new();
    for process in processes {
        for thread in fs::read_dir(format!("/proc/{process}/task")).unwrap() {
            let path = thread.unwrap().path();
            let status = fs::read_to_string(path.join("status")).unwrap();
            let value = |name: &str| {
                let mut lines = status.lines();
                let value = lines.find_map(|line| line.strip_prefix(name));
                value.unwrap().trim().to_owned()
            };
            let count = value("voluntary_ctxt_switches:").parse().unwrap();
            found.push((path, value("Name:"), count));
        }
    }
    found.sort();
    found
}

/// Alone, because all threads of this process count: `--ignored --exact`.
#[test]
#[ignore = "takes a minute, and must run alone"]
fn nothing_wakes_up_in_a_minute() {
    let mut desk = Desk::new("idle");
    // As on most desktops: there is a bus, and no screen reader.
    let bus = Bus::new(&desk.home.0);
    desk.bus = bus.address.clone();
    let broker = desk.open("");
    let app = desk.install(&broker);
    assert!(broker.open_ui());
    let shell = desk.shell();
    assert_eq!(shell.ask(&format!("start {app}")), "Ok(Ok)");
    let pane = shell.until("! pane");
    let launch: u64 = pane.split(' ').nth(1).unwrap().parse().unwrap();
    let _question = broker.ask(prompt(&[7])).unwrap();
    assert!(shell.ask("prompt").contains("number: 1"));
    thread::sleep(Duration::from_secs(3));
    let inner = innermost(broker.app_pid(launch).unwrap()) as u32;
    let own = innermost(broker.ui_pid().unwrap()) as u32;
    let all = [std::process::id(), inner, own];
    let before = waits(&all);
    thread::sleep(Duration::from_secs(60));
    let after = waits(&all);
    println!("{} threads", after.len());
    // Two threads belong to the test program: this one sleeps once, and the first one says after a
    // minute that this takes long.
    let task = Path::new("/proc").join(all[0].to_string()).join("task");
    let (this, first) = (
        task.join(unsafe { libc::gettid() }.to_string()),
        task.join(all[0].to_string()),
    );
    let mut woke = Vec::new();
    for (before, after) in before.iter().zip(&after) {
        if before != after && before.0 != this && before.0 != first {
            woke.push((before, after));
        }
    }
    assert!(woke.is_empty(), "{woke:?}");
    let ours = after
        .iter()
        .filter(|thread| thread.1.starts_with("frt-"))
        .count();
    assert!(ours > 4, "{after:?}");
    assert_eq!(before.len(), after.len());
}

/// Neither app has a way of its own from the private space to the shared one.
#[test]
fn the_settings_show_a_way_through_two_apps() {
    let desk = Desk::new("paths");
    let broker = desk.open("");
    desk.install(&broker);
    let db = broker.state().unwrap().databases[0].id;
    let [private, between, shared] = [0; 3].map(|_| broker.create_space(db).unwrap());
    assert!(broker.open_ui());
    let shell = desk.shell();
    assert_eq!(shell.ask("paths"), "[]");

    // Changing one column is enough to carry something.
    let needs = uses().replace(
        "read tasks(space, id) where not archived\"",
        "read tasks(space, id, title) where not archived\", \"update tasks(title)\"",
    );
    let app = |name: &str, spaces: [u64; 2]| {
        let offer = broker
            .offer(desk.home.pack(name, 1, &needs, QUERY))
            .unwrap();
        let choice = DatabaseChoice {
            spaces: Some(spaces.to_vec()),
            ..DatabaseChoice::default()
        };
        let databases = [("local".to_owned(), choice)].into();
        let choices = Choices {
            databases,
            ..Choices::default()
        };
        broker.accept(offer, choices).unwrap()
    };
    app("Reports", [private, between]);
    let viewer = app("Viewer", [between, shared]);
    // The user is alone in all of them.
    assert_eq!(shell.ask("paths"), "[]");

    let bea = PersonSecret::from_seed([2; 32]);
    let (person, role) = (bea.public(), Role::Writer);
    broker
        .govern(db, shared, Wish::AddMember { person, role })
        .unwrap();
    for device in [3, 4] {
        let device = DeviceSecret::from_seed([device; 32]);
        let cert = DeviceCert::for_device(&bea, &device);
        broker.govern(db, shared, Wish::AddDevice { cert }).unwrap();
    }
    until(|| {
        let members = broker.members(db, shared).unwrap().unwrap();
        members.iter().any(|member| member.devices.len() == 2)
    });
    let name = &format_hex_32(&person.0)[..8];
    let mut expected = [
        (private, format!("{private} Reports Viewer {shared} {name}")),
        (between, format!("{between} Viewer {shared} {name}")),
    ];
    expected.sort();
    let expected = expected.map(|(_, path)| path);
    assert_eq!(shell.ask("paths"), format!("{expected:?}"));

    broker.remove_app(viewer).unwrap();
    assert_eq!(shell.ask("paths"), "[]");
}

/// The UI service starts with the question, and stores its windows at once. Other apps come and go while
/// the user reads. Nobody is asked twice about the same page, but again if it is another one.
#[test]
fn an_answer_counts_although_something_else_has_changed() {
    let desk = Desk::new("meanwhile");
    let broker = desk.open("");
    // Each package in a file of its own.
    let pack = |name: &str, version: u64, dbs: &str, sql: &str| {
        let path = desk.home.pack(name, version, dbs, sql);
        let own = path.with_file_name(format!("{name}-{version}"));
        std::fs::rename(path, &own).unwrap();
        own
    };
    // The next page, and how to agree with it.
    let asked = |shell: &Shell| {
        let shown = loop {
            let shown = shell.ask("prompt");
            if shown.contains("number: ") {
                break shown;
            }
            shell.until("! prompts");
        };
        thread::sleep(TOO_EARLY);
        let number = shown.split_once("number: ").unwrap().1;
        let number = number.split_once(',').unwrap().0.to_owned();
        (shown, format!("answer {number} install+0"))
    };
    let first = pack("Tasks", 1, DEFINE, QUERY);
    let shell = thread::scope(|scope| {
        let installed = scope.spawn(|| broker.install(&first));
        let shell = desk.shell();
        let (_, yes) = asked(&shell);
        assert_eq!(shell.ask("layout windows"), "Ok(())");
        assert_eq!(shell.ask(&yes), "Ok(Ok)");
        assert!(installed.join().unwrap().unwrap().is_some());
        shell
    });
    assert_eq!(broker.state().unwrap().layout, b"windows");

    // Another app of a publisher that is known by now.
    let second = pack("Notes", 1, DEFINE, QUERY);
    let other = pack("Other", 1, "", "");
    thread::scope(|scope| {
        let installed = scope.spawn(|| broker.install(&second));
        let (_, yes) = asked(&shell);
        install(&broker, other);
        assert_eq!(shell.ask(&yes), "Ok(Ok)");
        assert!(installed.join().unwrap().unwrap().is_some());
    });

    // Now the page says that there is an older version.
    let old = pack("Diary", 1, DEFINE, QUERY);
    let more = DEFINE.replace("title)", "title, archived)");
    let new = pack("Diary", 2, &more, QUERY);
    thread::scope(|scope| {
        let installed = scope.spawn(|| broker.install(&new));
        let (shown, yes) = asked(&shell);
        assert!(shown.contains("previous: None"), "{shown}");
        let diary = install(&broker, old);
        assert_eq!(shell.ask(&yes), "Ok(Ok)");
        let (shown, yes) = asked(&shell);
        assert!(shown.contains("previous: Some(1)"), "{shown}");
        assert_eq!(shell.ask(&yes), "Ok(Ok)");
        assert_eq!(installed.join().unwrap().unwrap(), Some(diary));
    });
}

/// Both agree and disagree on the page of an app that uses the data of another one.
#[test]
fn an_app_is_installed_only_as_the_user_has_chosen() {
    let desk = Desk::new("install");
    let broker = desk.open("");
    desk.install(&broker);
    let db = broker.state().unwrap().databases[0].id;
    let [private, shared] = [0; 2].map(|_| broker.create_space(db).unwrap());
    let bea = PersonSecret::from_seed([2; 32]);
    let (person, role) = (bea.public(), Role::Writer);
    broker
        .govern(db, shared, Wish::AddMember { person, role })
        .unwrap();
    until(|| broker.members(db, shared).unwrap().unwrap().len() == 2);
    assert!(broker.open_ui());
    let shell = desk.shell();

    let needs = uses().replace(
        "read tasks(space, id) where not archived\"",
        "read tasks(space, id, title) where not archived\", \"update tasks(title)\"",
    );
    let rights = "[rights]\noptional = [\"background\", \"3d\"]\n\
                  [reasons]\n\"update tasks\" = \"To correct them.\"\n";
    let package = desk.home.pack("Reports", 1, &(needs + rights), QUERY);
    let apps = || broker.state().unwrap().apps.len();
    // Ask, answer once it may be answered, and return what was shown and what came of it.
    let install = |package: &Path, answer: &str| {
        thread::scope(|scope| {
            let installed = scope.spawn(|| broker.install(package));
            // The end of the question before says that something has changed too.
            let shown = loop {
                shell.until("! prompts");
                let shown = shell.ask("prompt");
                if shown.contains("number: ") {
                    break shown;
                }
            };
            let number = shown.split_once("number: ").unwrap().1;
            let number = number.split_once(',').unwrap().0;
            let early = shell.ask(&format!("answer {number} install+0"));
            assert_eq!(early, "Ok(TooEarly)");
            assert!(!installed.is_finished());
            thread::sleep(TOO_EARLY);
            assert_eq!(shell.ask(&format!("answer {number} {answer}")), "Ok(Ok)");
            (shown, installed.join().unwrap())
        })
    };

    for no in ["deny", "close"] {
        let (shown, installed) = install(&package, no);
        assert_eq!(installed.unwrap(), None);
        assert_eq!(apps(), 1);
        for part in [
            "text: \"Reports\"",
            "is_new_publisher: false",
            "previous: None",
            "tasks of Tasks: read tasks(space, id, title) where not archived; update tasks(title)",
            "reason: Some(\"To correct them.\")",
            "what: \"go on while nobody sees it\", reason: None, optional: true, chosen: false",
            "right '3d'",
            // Bea is only in one of the two spaces.
            "through: [AppName",
            "may_miss_paths: false",
        ] {
            assert!(shown.contains(part), "{part} is not in {shown}");
        }
    }
    assert_eq!(shell.ask("paths"), "[]");

    let (_, installed) = install(&package, &format!("install+0={private}"));
    let app = installed.unwrap().unwrap();
    let state = broker.state().unwrap();
    let grant = state.grants.iter().find(|grant| grant.holder == app);
    assert_eq!(grant.unwrap().choices.spaces, Some(vec![private]));
    let installed = |state: &frt_broker::proto::BrokerState| {
        let app = state.apps.iter().find(|it| it.id == app).unwrap();
        app.installed.clone().unwrap()
    };
    assert!(!installed(&state).allow_background);
    // Only the private one is in it, so nothing can get to Bea.
    assert_eq!(shell.ask("paths"), "[]");

    // An update that needs more shows what the user has chosen before.
    let more = uses().replace("id)", "id, title)") + "[rights]\nneeds = [\"background\"]\n";
    let package = desk.home.pack("Reports", 2, &more, QUERY);
    let (shown, updated) = install(&package, &format!("install+0={private}+1"));
    assert_eq!(updated.unwrap(), Some(app));
    assert!(shown.contains("previous: Some(1)"), "{shown}");
    let first = format!("first: Some([{private}])");
    assert!(shown.contains(&first), "{shown}");
    let state = broker.state().unwrap();
    assert!(installed(&state).allow_background);
    assert_eq!(installed(&state).version, 2);
    assert!(
        shell
            .ask("apps")
            .contains("rights: [\"go on while nobody sees it\"]")
    );
}
