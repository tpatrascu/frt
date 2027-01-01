//! A stand-in for the UI service in tests. It shows nothing, and does what a test says.
//!
//! `frt-b4-shell SOCKET [ANSWER...]`: the broker starts it, with its channel as handle 3. The test
//! listens at SOCKET. Each line from there is a command, and gets one line back that begins with `=`:
//!
//! - `prompt`, `answer NUMBER CHOICE`: with a choice as below
//! - `visible LAUNCH true|false`, `focus LAUNCH`, `close PANE`
//! - `apps`, `paths`, `grants APP`, `revoke GRANT`, `start APP`, `stop LAUNCH`
//! - `layout TEXT`: store the windows
//! - `exit CODE`, `abort`: end in that way, without an answer
//!
//! Each event of the broker is a line that begins with `!`.
//!
//! With answers, it also answers prompts by itself, one after the other from this list. The last one
//! counts for all that follow. Each is `MS:CHOICE`: so long after it got the prompt, it answers with
//! `allow`, `allow+SPACE+SPACE`, `install+ITEM+ITEM=SPACE,SPACE`, `deny` or `close`. It says so with a
//! line that begins with `#`.

#![cfg(all(target_os = "linux", target_arch = "x86_64"))]

use std::env;
use std::io::{BufRead, BufReader, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::process;
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::Duration;

use frt_broker::shell_proto::shell::{Client, Event, VERSION};
use frt_broker::shell_proto::{Choice, InstallChoice, Path, ShellAnswerReply, ShellPromptReply};
use frt_ipc::handle::{ChannelFd, Handle};
use frt_ipc::{AppChannel, AppLoop, ChannelMode, Socket};

const STREAM_BYTES: u32 = 1024 * 1024;

type Shell = Client<AppChannel>;

#[derive(Clone)]
struct Test(Arc<Mutex<UnixStream>>);

impl Test {
    /// Without the test, nobody needs this process.
    fn say(&self, line: &str) {
        let mut socket = self.0.lock().unwrap();
        if writeln!(socket, "{line}").is_err() {
            process::exit(0);
        }
    }
}

fn install(text: &str) -> InstallChoice {
    let (number, spaces) = match text.split_once('=') {
        Some((number, spaces)) => (number, Some(spaces)),
        None => (text, None),
    };
    let spaces = spaces.map(|spaces| spaces.split(',').map(|id| id.parse().unwrap()));
    InstallChoice {
        number: number.parse().unwrap(),
        spaces: spaces.map(Iterator::collect),
    }
}

fn choice(text: &str) -> Choice {
    let mut words = text.split('+');
    match words.next() {
        Some("allow") => Choice::Allow {
            spaces: words.map(|space| space.parse().unwrap()).collect(),
        },
        Some("install") => Choice::Install {
            items: words.map(install).collect(),
        },
        Some("deny") => Choice::Deny,
        Some("close") => Choice::Close,
        _ => panic!("unknown choice {text:?}"),
    }
}

/// Answer each prompt from the list, whenever `asked` says that there may be another one.
fn answer_all(shell: &Shell, test: &Test, answers: &[String], asked: &mpsc::Receiver<()>) {
    let mut answers = answers.iter().map(|answer| {
        let (ms, text) = answer.split_once(':').unwrap();
        (Duration::from_millis(ms.parse().unwrap()), choice(text))
    });
    let Some(mut next) = answers.next() else {
        return;
    };
    for () in asked {
        while let Ok(ShellPromptReply::Open { prompt }) = shell.prompt() {
            let (delay, choice) = next.clone();
            thread::sleep(delay);
            let answered = shell.answer(prompt.number, choice);
            test.say(&format!("# {} {answered:?}", prompt.number));
            match answered {
                Ok(ShellAnswerReply::Ok) => next = answers.next().unwrap_or(next),
                // It is still there. The answer comes again, after the same time.
                Ok(ShellAnswerReply::TooEarly) => {}
                Ok(ShellAnswerReply::Gone) => {}
                Err(_) => break,
            }
        }
    }
}

/// `FROM APP... TO PERSON...`, with spaces and people as numbers.
fn path(path: &Path) -> String {
    let apps = path.through.iter().map(|app| app.text.clone());
    let people = path.seen_by.iter().map(|person| person.text.clone());
    let ends = [path.from.id, path.to.id].map(|id| id.to_string());
    let [from, to] = ends.map(std::iter::once);
    let words = from.chain(apps).chain(to).chain(people);
    words.collect::<Vec<_>>().join(" ")
}

/// All items of a stream.
macro_rules! all {
    ($call:expr) => {
        $call.and_then(|mut stream| {
            let mut items = Vec::new();
            while let Some(item) = stream.next_item()? {
                items.push(item);
            }
            Ok(items)
        })
    };
}

/// What a bus answers to somebody who does not say who they are.
fn greet(bus: ChannelFd) -> String {
    let mut bus = UnixStream::from(bus.into_owned_fd());
    // SAFETY: it only reads the flags.
    let flags = unsafe { libc::fcntl(bus.as_raw_fd(), libc::F_GETFL) };
    assert_ne!(
        flags & libc::O_NONBLOCK,
        0,
        "the UI service cannot change that"
    );
    bus.set_nonblocking(false).unwrap();
    bus.write_all(b"\0AUTH\r\n").unwrap();
    let mut answer = String::new();
    BufReader::new(bus).read_line(&mut answer).unwrap();
    answer.trim().to_owned()
}

fn command(shell: &Shell, line: &str) -> String {
    let words: Vec<_> = line.split_whitespace().collect();
    let number = |word: &str| word.parse::<u64>().unwrap();
    match words.as_slice() {
        ["prompt"] => format!("{:?}", shell.prompt()),
        ["answer", prompt, text] => format!("{:?}", shell.answer(number(prompt), choice(text))),
        ["visible", launch, visible] => {
            let visible = visible.parse().unwrap();
            format!("{:?}", shell.set_visible(number(launch), visible))
        }
        ["focus", launch] => format!("{:?}", shell.set_focus(Some(number(launch)))),
        ["close", pane] => format!("{:?}", shell.pane_closed(number(pane))),
        ["apps"] => format!("{:?}", all!(shell.apps(STREAM_BYTES))),
        ["grants", app] => format!("{:?}", all!(shell.grants(number(app), STREAM_BYTES))),
        ["paths"] => match all!(shell.paths(STREAM_BYTES)) {
            Ok(paths) => format!("{:?}", paths.iter().map(path).collect::<Vec<_>>()),
            Err(err) => format!("{err:?}"),
        },
        ["revoke", grant] => format!("{:?}", shell.revoke(number(grant))),
        ["start", app] => format!("{:?}", shell.start(number(app))),
        ["stop", launch] => format!("{:?}", shell.stop(number(launch))),
        ["layout", text] => format!("{:?}", shell.set_layout(text.as_bytes().to_vec())),
        ["exit", code] => process::exit(code.parse().unwrap()),
        ["abort"] => process::abort(),
        _ => panic!("unknown command {line:?}"),
    }
}

fn main() {
    let arguments: Vec<_> = env::args().skip(1).collect();
    let (socket, answers) = arguments.split_first().expect("needs a socket");
    let socket = UnixStream::connect(socket).unwrap();
    let test = Test(Arc::new(Mutex::new(socket.try_clone().unwrap())));

    // SAFETY: nothing else in this process knows about it.
    let broker = unsafe { OwnedFd::from_raw_fd(3) };
    let broker = Socket::from_owned_fd(broker, false).unwrap();
    let connection = AppLoop::spawn(|| {}).unwrap();
    let channel = connection.add_channel(broker, VERSION, ChannelMode::AppToService);
    assert_eq!(channel.wait_handshake(), Ok(VERSION));

    let (ask, asked) = mpsc::channel();
    // There may be one from before.
    ask.send(()).unwrap();
    let (events, says) = (channel.clone(), test.clone());
    thread::spawn(move || {
        // The channels of panes stay open as long as this process.
        let mut panes = Vec::new();
        while let Some(event) = events.recv_event() {
            let (id, payload, handles) = (event.event_id, event.payload, event.handles);
            match Event::decode(VERSION, id, &payload, handles).unwrap() {
                Event::PromptsChanged => {
                    says.say("! prompts");
                    _ = ask.send(());
                }
                Event::PaneWanted {
                    pane,
                    launch,
                    app,
                    channel,
                    ..
                } => {
                    says.say(&format!("! pane {pane} {launch} {}", app.text));
                    panes.push(channel);
                }
                Event::PaneGone { pane } => says.say(&format!("! gone {pane}")),
                Event::StatusChanged => says.say("! status"),
                Event::Opened => says.say("! opened"),
                Event::ReaderHere { bus, user } => {
                    says.say(&format!("! reader {user} {}", greet(bus)));
                }
                Event::ReaderGone => says.say("! no reader"),
            }
        }
        process::exit(0);
    });
    let (shell, says) = (Client::new(channel.clone()), test.clone());
    let answers = answers.to_vec();
    thread::spawn(move || answer_all(&shell, &says, &answers, &asked));

    let shell = Client::new(channel);
    for line in BufReader::new(socket).lines().map_while(Result::ok) {
        test.say(&format!("= {}", command(&shell, &line)));
    }
}
