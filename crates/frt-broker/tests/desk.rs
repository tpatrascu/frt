//! Complete installations with their pages, on a desktop without a screen. `tests/desk/run.sh` starts it,
//! and then these tests. A screen reader reads the pages and presses their buttons.
#![cfg(all(target_os = "linux", target_arch = "x86_64"))]

mod common;
#[path = "../../../tests/desk/desktop.rs"]
mod desktop;
#[path = "../../frt-shell/tests/reader/mod.rs"]
mod reader;

use std::ffi::OsString;
use std::net::UdpSocket;
use std::path::PathBuf;
use std::process::Command;
use std::time::{Duration, Instant};
use std::{env, fs, thread};

use common::*;
use frt_broker::shell::UiPaths;
use frt_broker::{Broker, BrokerPaths};
use frt_sync::crypto::ConnectionSecret;
use reader::{Element, Reader};

/// A computer asks again after some seconds if the home of a space has to decide first.
const LONG: Duration = Duration::from_secs(40);

fn program(name: &str) -> PathBuf {
    let here = env::current_exe().unwrap();
    let mut folders = here.ancestors().skip(1).map(|folder| folder.join(name));
    let found = folders.find(|path| path.is_file());
    found.unwrap_or_else(|| panic!("{name} is not built, see tests/desk/run.sh"))
}

/// Ask the service of the desktop that tells whether there is a screen reader.
fn ask(method: &str, arguments: &[&str]) -> String {
    let out = Command::new("gdbus")
        .args(["call", "--address", &env::var("FRT_TEST_BUS").unwrap()])
        .args(["--dest", "org.a11y.Bus"])
        .args(["--object-path", "/org/a11y/bus", "--method", method])
        .args(arguments)
        .output()
        .unwrap();
    assert!(out.status.success(), "{method}: {out:?}");
    String::from_utf8(out.stdout).unwrap()
}

/// A folder of its own, with everything that an installation has.
struct Computer {
    home: Home,
    paths: BrokerPaths,
}

fn computers<const N: usize>() -> [Computer; N] {
    // All stay taken until all are chosen.
    let sockets = [0; N].map(|_| UdpSocket::bind("127.0.0.1:0").unwrap());
    let ports = sockets.map(|socket| socket.local_addr().unwrap().port());
    let homes: [Home; N] = std::array::from_fn(|n| Home::new(&format!("desk{n}")));
    let mut args: Vec<OsString> = vec!["--this-computer".into(), "--short-pauses".into()];
    for (home, port) in homes.iter().zip(ports) {
        home.with_app();
        let b = home.open();
        let define = DEFINE.replace("needs = [", "needs = [\"insert tasks(space, id, title)\", ");
        install(&b, home.pack("Tasks", 1, &define, QUERY));
        // Nobody answers at this address. The option below replaces it.
        let nobody = format!("192.0.2.1:{port}").parse().unwrap();
        b.set_network(false, Some(nobody)).unwrap();
        b.shutdown();
        fs::write(home.0.join("sync/port"), port.to_string()).unwrap();
        let file = fs::read(home.0.join("sync/connection")).unwrap();
        let secret = ConnectionSecret::from_seed(file[8..40].try_into().unwrap());
        let key = frt_package::format_hex_32(&secret.public().0);
        args.extend(["--instead".into(), format!("{key}=127.0.0.1:{port}").into()]);
    }
    homes.map(|home| Computer {
        home,
        paths: BrokerPaths {
            sync_args: args.clone(),
            ui: Some(UiPaths {
                shell_bin: program("frt-shell"),
                desktop: Some(env::var_os("FRT_TEST_DESKTOP").unwrap().into()),
                bus: Some(env::var("FRT_TEST_BUS").unwrap()),
            }),
            ..Home::paths()
        },
    })
}

/// A running installation, and the pages of its UI service.
struct User<'a> {
    broker: Broker,
    reader: &'a Reader,
    pages: Element,
}

impl<'a> User<'a> {
    /// The screen reader knows the others already.
    fn begin(computer: &Computer, reader: &'a Reader) -> Self {
        let others = reader.programs();
        let broker = Broker::open(&computer.home.0, computer.paths.clone()).unwrap();
        assert!(broker.open_ui());
        let pages = reader.until("there is no window", |it| {
            let new = it.programs().into_iter().find(|one| !others.contains(one));
            new.filter(|one| it.name(one) == "FRT" && it.find(one, "button", "New tab").is_some())
        });
        Self {
            broker,
            reader,
            pages,
        }
    }

    fn database(&self) -> [u8; 32] {
        self.broker.state().unwrap().databases[0].id
    }

    fn all(&self) -> Vec<String> {
        let mut next = vec![self.pages.clone()];
        let mut all = Vec::new();
        while let Some(at) = next.pop() {
            all.push(self.reader.name(&at));
            next.extend(self.reader.children(&at).into_iter().rev());
        }
        all
    }

    #[track_caller]
    fn until<T>(&self, what: &str, mut find: impl FnMut() -> Option<T>) -> T {
        let end = Instant::now() + LONG;
        loop {
            if let Some(found) = find() {
                return found;
            }
            assert!(Instant::now() < end, "{what}: {:#?}", self.all());
            thread::sleep(Duration::from_millis(50));
        }
    }

    #[track_caller]
    fn press(&self, button: &str) {
        let what = format!("there is no button {button:?}");
        self.until(&what, || {
            let button = self.reader.find(&self.pages, "button", button)?;
            self.reader.press(&button).then_some(())
        });
    }

    #[track_caller]
    fn write(&self, field: &str, text: &str) {
        let what = format!("there is no field {field:?}");
        self.until(&what, || {
            let field = self.reader.find(&self.pages, "entry", field)?;
            self.reader.write(&field, text);
            // Only the end of a long one is visible.
            let written = self.reader.text(&field);
            (!written.is_empty() && text.ends_with(&written)).then_some(())
        });
    }

    #[track_caller]
    fn read(&self, text: &str) {
        self.until(&format!("nobody says {text:?}"), || {
            self.all().iter().any(|it| it.contains(text)).then_some(())
        });
    }

    /// The link or code on the page, which is cut into lines.
    #[track_caller]
    fn code(&self) -> String {
        self.until("there is no code", || {
            let all = self.all();
            let at = all.iter().position(|it| it == "Copy it")?;
            let lines = all[at + 1..].iter();
            let is_part = |it: &&String| {
                let mut letters = it.bytes();
                !it.is_empty() && letters.all(|c| matches!(c, b'a'..=b'z' | b'2'..=b'7' | b' '))
            };
            let code: String = lines.take_while(is_part).map(String::as_str).collect();
            let code = code.replace(' ', "");
            (code.len() > 100).then_some(code)
        })
    }

    fn name_yourself(&self, name: &str) {
        self.press("Settings");
        self.press("Your name");
        self.write("Your name", name);
        self.press("Save it");
        self.read("What each app may do");
    }

    fn digits(&self) -> String {
        self.until("there are no digits", || {
            let digits = self.reader.find(&self.pages, "heading", "Digits")?;
            let digits = self.reader.description(&digits);
            (digits.len() == 7).then_some(digits)
        })
    }

    /// An app writes so many rows, and another one waits until there are so many in all.
    #[track_caller]
    fn save(&self, space: u64, first: u64, count: u64) {
        let save = format!("save tasks tasks {space} {first} {count}");
        self.run(&[&save]);
    }

    #[track_caller]
    fn rows(&self, space: u64, count: u64) {
        self.run(&["open tasks", &format!("rows 0 {count} {space}")]);
    }

    #[track_caller]
    fn run(&self, commands: &[&str]) {
        let app = script(&self.broker, 1, commands);
        let exit = self.broker.wait_app(app, LONG).unwrap();
        let output = self.broker.take_app_output(app);
        let is_fine = exit.is_some_and(|exit| exit.code() == Some(0));
        assert!(is_fine, "{commands:?}: {exit:?} {output:?}");
    }
}

/// The exit check of phase G.
#[test]
#[ignore = "needs a desktop, see tests/desk/run.sh"]
fn two_people_share_a_space_and_one_of_them_gets_a_second_computer() {
    let turn = |is_on: &str| {
        let set = "org.freedesktop.DBus.Properties.Set";
        let value = format!("<{is_on}>");
        ask(set, &["org.a11y.Status", "IsEnabled", &value]);
    };
    turn("true");
    let address = ask("org.a11y.Bus.GetAddress", &[]);
    let reader = Reader::at(address.split('\'').nth(1).unwrap());
    let all: [Computer; 3] = computers();

    // Ana makes a space and invites Bob.
    let ana = User::begin(&all[0], &reader);
    ana.name_yourself("Ana");
    ana.press("Spaces");
    ana.press("New space");
    ana.press("Tasks");
    ana.write("Name of the space", "Garden");
    ana.press("Create it");
    ana.press("Garden (Tasks)");
    let db = ana.database();
    let space = ana.broker.spaces(db).unwrap()[0];
    ana.save(space, 0, 10);
    ana.press("Invite somebody");
    ana.press("They can read and write");
    let invitation = ana.code();
    desktop::colors(&[(4, 4)]);

    let bob = User::begin(&all[1], &reader);
    bob.name_yourself("Bob");
    bob.press("Spaces");
    bob.press("Join with an invitation");
    bob.write("Invitation", &invitation);
    bob.press("Look at it");
    bob.read("It is from");
    bob.read("It has 1 member and 10 entries");
    bob.press("Join");
    bob.press("Garden (Tasks)");
    bob.read("2 members. You can read and write.");
    ana.read("Somebody has used the invitation");
    assert!(!ana.all().iter().any(|it| it == "Copy it"));

    // Both write, and the status is right on both.
    bob.rows(space, 10);
    bob.save(space, 100, 5);
    ana.press("Back");
    ana.press("“Bob”");
    ana.press("This is really Bob");
    ana.read("2 members. You are an owner.");
    ana.rows(space, 15);
    for user in [&ana, &bob] {
        user.read("Everything of yours has arrived.");
    }
    bob.read("“Ana” is connected.");
    ana.read("Bob is connected.");

    // While the home is away, what Bob writes is only here.
    let User { broker, .. } = ana;
    broker.shutdown();
    bob.save(space, 200, 3);
    bob.read("changes are only on this computer.");
    bob.read("“Ana” was seen last at ");
    let ana = User::begin(&all[0], &reader);
    bob.read("Everything of yours has arrived.");
    ana.rows(space, 18);

    // A second computer of Ana.
    let second = User::begin(&all[2], &reader);
    second.press("Settings");
    second.press("Your computers");
    second.press("This one is new: show a code");
    let code = second.code();
    desktop::colors(&[(4, 4)]);
    // Her window is as it was before, with the pane of an app that does not run.
    ana.press("New tab");
    ana.press("Settings");
    ana.press("Your computers");
    ana.press("Add one that shows a code");
    ana.write("Code", &code);
    ana.press("Connect");
    assert_eq!(ana.digits(), second.digits());
    desktop::colors(&[(4, 4)]);
    assert!(!second.all().iter().any(|it| it.contains("are the same")));
    ana.press("The digits are the same");
    ana.press("Really? The digits are the same");
    for user in [&ana, &second] {
        user.read("1 space goes over.");
        user.press("Your spaces");
        user.press("Garden (Tasks)");
        user.read("2 members. You are an owner.");
    }
    second.rows(space, 18);
    second.save(space, 300, 2);
    bob.rows(space, 20);
    ana.read("With 2 computers");
    assert_eq!(
        second.broker.person().unwrap(),
        ana.broker.person().unwrap()
    );
    for user in [ana, bob, second] {
        user.broker.shutdown();
    }
    turn("false");
}
