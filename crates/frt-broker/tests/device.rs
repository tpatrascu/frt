//! One device of the test with two devices in Kubernetes, see `tests/kind/run.py`. It runs in a pod
//! with its own systemd and network, and does what the script writes to its input: one command per
//! line. Each one gets one line as its answer, which begins with `= ` or, after a mistake, with `! `.
//!
//! The first line is the folder of the device. If it exists already, the device goes on with it.
#![cfg(all(target_os = "linux", target_arch = "x86_64"))]

mod common;

use common::*;
use frt_broker::life::Phase;
use frt_broker::{Broker, Looked};
use frt_store::outside::Stage;
use frt_store::own::Role;
use std::fs;
use std::io::{self, BufRead, Write};
use std::mem::ManuallyDrop;
use std::panic::{self, AssertUnwindSafe};
use std::path::PathBuf;
use std::thread;
use std::time::{Duration, Instant};

const SPACE: u64 = 7;

struct Device {
    b: Broker,
    db: [u8; 32],
}

fn ms(since: Instant) -> String {
    format!("{:.1}", since.elapsed().as_secs_f64() * 1e3)
}

/// The program in a sandbox, and not what holds it.
fn program(pid: Option<u32>) -> i32 {
    innermost(pid.expect("it is not running"))
}

fn within(secs: u64, what: &str, mut done: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(secs);
    while !done() {
        assert!(Instant::now() < end, "{what}: not within {secs} s");
        thread::sleep(Duration::from_millis(2));
    }
}

impl Device {
    fn open(folder: PathBuf) -> Self {
        let is_new = !folder.exists();
        // The folder stays, also after a crash. The pod is deleted with it.
        let home = ManuallyDrop::new(Home(folder));
        if is_new {
            fs::create_dir(&home.0).unwrap();
            fs::copy(env!("CARGO_BIN_EXE_frt-b1-app"), home.0.join("app")).unwrap();
        }
        let b = home.open();
        if is_new {
            let needs = "needs = [\"insert tasks(space, id, title)\", ";
            let define = DEFINE.replace("needs = [", needs);
            let live = "-- live 0: uint64\nSELECT id FROM tasks WHERE space = $1;";
            let queries = format!("{QUERY}\n{live}");
            assert_eq!(install(&b, home.pack("Tasks", 1, &define, &queries)), 1);
        }
        let db = b.state().unwrap().databases[0].id;
        Self { b, db }
    }

    fn store(&self) -> Option<u32> {
        self.b.store_pid(&frt_package::format_hex_32(&self.db))
    }

    fn pid(&self, what: &str) -> i32 {
        program(match what {
            "service" => self.b.sync_pid(),
            "store" => self.store(),
            launch => self.b.app_pid(launch.parse().unwrap()),
        })
    }

    fn connected(&self) -> usize {
        let state = self.b.space_state(self.db, SPACE).unwrap();
        state.devices.iter().filter(|d| d.connected).count()
    }

    fn run(&self, line: &str) -> String {
        let Self { b, db } = self;
        let begin = Instant::now();
        let (command, rest) = line.split_once(' ').unwrap_or((line, ""));
        let words: Vec<_> = rest.split_whitespace().collect();
        let number = |n: usize| words[n].parse::<u64>().unwrap();
        match command {
            "create" => b.create_space_numbered(*db, SPACE).unwrap(),
            "invite" => return b.invite(*db, SPACE, "Family", Role::Writer).unwrap().text,
            "look" => match b.look(rest, Duration::from_secs(20)).unwrap() {
                Looked::Preview(preview) => return format!("{} {}", preview.members, preview.rows),
                other => panic!("{other:?}"),
            },
            // How long it takes until the space is here.
            "join" => {
                b.join(words[0]).unwrap().unwrap();
                let secs = words.get(1).map_or(60, |secs| secs.parse().unwrap());
                within(secs, "joining", || {
                    b.away(*db).unwrap().get(&SPACE) == Some(&Stage::Joined)
                });
                return ms(begin);
            }
            // How far it is with a space that it does not have yet, or not anymore.
            "stage" => return format!("{:?}", b.away(*db).unwrap().get(&SPACE)),
            "leave" => b.leave(*db, SPACE).unwrap().unwrap(),
            "gone" => within(number(0), "leaving", || {
                b.away(*db).unwrap().get(&SPACE) == Some(&Stage::Gone)
            }),
            // Commands for the script of the test app, with `;` in between.
            "app" => {
                let commands: Vec<_> = rest.split(';').map(str::trim).collect();
                return script(b, 1, &commands).to_string();
            }
            // Its output, once it has ended without an error.
            "wait" => {
                let out = success_within(b, number(0), Duration::from_secs(number(1)));
                return out.trim().replace('\n', ";");
            }
            // How many others are connected.
            "connected" => return self.connected().to_string(),
            "connect" => {
                within(number(1), "connecting", || {
                    self.connected() == words[0].parse().unwrap()
                });
                return ms(begin);
            }
            "members" => {
                return b
                    .members(*db, SPACE)
                    .unwrap()
                    .map_or(0, |all| {
                        all.iter().map(|member| member.devices.len()).sum::<usize>()
                    })
                    .to_string();
            }
            // The number of the last own change, and up to which one they are confirmed.
            "own" => {
                let state = b.space_state(*db, SPACE).unwrap();
                return format!("{} {}", state.own_last, state.confirmed_through);
            }
            // When each of the next own changes was confirmed.
            "confirm" => {
                let first = b.space_state(*db, SPACE).unwrap().confirmed_through;
                let (mut last, mut times) = (first, Vec::new());
                within(number(1), "confirming", || {
                    let now = b.space_state(*db, SPACE).unwrap().confirmed_through;
                    let at = monotonic().as_nanos();
                    times.extend((last + 1..=now).map(|_| at.to_string()));
                    last = now;
                    last - first >= number(0)
                });
                return times.join(" ");
            }
            "power" => b.set_power(words[0] == "battery", words[1] == "visible"),
            "network" => {
                let address = words.get(1).map(|address| address.parse().unwrap());
                b.set_network(words[0] == "announce", address).unwrap();
            }
            // The service keeps the port that it finds in its folder. It must not have run before.
            "port" => fs::write(PathBuf::from(words[0]).join("sync/port"), words[1]).unwrap(),
            "kill" => {
                let pid = self.pid(words[0]);
                assert_eq!(unsafe { libc::kill(pid, libc::SIGKILL) }, 0);
            }
            // The largest amount of memory that the program itself has used, in KB, and what it uses now.
            "memory" => {
                let status = fs::read_to_string(format!("/proc/{}/status", self.pid(words[0])));
                let status = status.unwrap();
                let line = |name| {
                    let line = status.lines().find_map(|line| line.strip_prefix(name));
                    line.unwrap().trim().trim_end_matches(" kB").to_owned()
                };
                return format!("{} {}", line("VmHWM:"), line("VmRSS:"));
            }
            // How often its threads have begun to run.
            "wakeups" => {
                let tasks = fs::read_dir(format!("/proc/{}/task", self.pid(words[0]))).unwrap();
                let count = tasks.map(|task| {
                    let status = fs::read_to_string(task.unwrap().path().join("status")).unwrap();
                    let name = "voluntary_ctxt_switches:";
                    let line = status.lines().find_map(|line| line.strip_prefix(name));
                    line.unwrap().trim().parse::<u64>().unwrap()
                });
                return count.sum::<u64>().to_string();
            }
            // Wait until the store has ended by itself, because nobody needs it.
            "rest" => within(number(0), "resting", || {
                b.store_status(*db).unwrap().phase == Phase::Stopped
            }),
            // System calls that the service was not allowed to make.
            "refused" => return b.sync_stats().map_or(0, |stats| stats.total).to_string(),
            _ => panic!("unknown command"),
        }
        "ok".into()
    }
}

#[test]
#[ignore = "a device for tests/kind/run.py"]
fn device() {
    let mut lines = io::stdin().lock().lines().map(Result::unwrap);
    let answer = |text: &str| {
        println!("{text}");
        io::stdout().flush().unwrap();
    };
    let device = Device::open(lines.next().unwrap().into());
    answer("= ready");
    thread::scope(|scope| {
        // `kubectl exec` does not always pass on that its input has ended.
        for line in lines.take_while(|line| line != "end") {
            // Several commands can run at the same time, if they begin with a name of their own.
            let (tag, line) = match line.strip_prefix('@') {
                Some(rest) => rest.split_once(' ').unwrap(),
                None => ("", line.as_str()),
            };
            let is_apart = !tag.is_empty();
            let (tag, line) = (tag.to_owned(), line.to_owned());
            let device = &device;
            let run = move || {
                let done = panic::catch_unwind(AssertUnwindSafe(|| device.run(&line)));
                let text = match done {
                    Ok(text) => format!("={tag} {text}"),
                    Err(cause) => {
                        let text = cause.downcast_ref::<String>().cloned();
                        let text = text.or(cause.downcast_ref::<&str>().map(|s| (*s).into()));
                        let text = text.unwrap_or_default().replace('\n', " ");
                        format!("!{tag} {line}: {text}")
                    }
                };
                println!("{text}");
                io::stdout().flush().unwrap();
            };
            if is_apart {
                scope.spawn(run);
            } else {
                run();
            }
        }
    });
    device.b.shutdown();
}
