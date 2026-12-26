//! Step B3 with real processes: exits, and a loop that never spins.
#![cfg(all(target_os = "linux", target_arch = "x86_64"))]

mod common;
use common::*;
use frt_broker::{
    AppEntry, Broker, Choices, ExitReason, FixedConfig, Times, Update, grants::now_unix_secs,
    proto::GrantUntil,
};
use frt_package::format_hex_32;
use frt_sandbox::{Scope, systemd::StdioMode};
use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    process::Command,
    sync::{Arc, Mutex, mpsc},
    thread,
    time::{Duration, Instant},
};

/// Folder of the scope of a running process.
fn scope(pid: u32) -> PathBuf {
    let group = fs::read_to_string(format!("/proc/{pid}/cgroup")).unwrap();
    let group = group.trim().strip_prefix("0::/").unwrap();
    assert!(group.ends_with(".scope"), "{group}");
    PathBuf::from("/sys/fs/cgroup").join(group)
}

fn monotonic() -> Duration {
    let mut ts: libc::timespec = unsafe { std::mem::zeroed() };
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) };
    Duration::new(ts.tv_sec as u64, ts.tv_nsec as u32)
}

/// Processor time that the broker's loop has used so far.
fn loop_time(b: &Broker) -> Duration {
    let tid = b.broker_thread_tid().unwrap();
    let stat = fs::read_to_string(format!("/proc/self/task/{tid}/schedstat")).unwrap();
    Duration::from_nanos(stat.split(' ').next().unwrap().parse().unwrap())
}

fn printed_time(b: &Broker, id: u64) -> Duration {
    let (out, _) = b.take_app_output(id);
    Duration::from_nanos(out.trim().strip_prefix("time ").unwrap().parse().unwrap())
}

fn fixed(commands: &[&[&str]], memory: u64) -> Broker {
    let apps = commands.iter().enumerate().map(|(i, args)| {
        let mut app = AppEntry::binary(i as u64 + 1, env!("CARGO_BIN_EXE_frt-b1-app"));
        app.args = args.iter().map(Into::into).collect();
        app.stdio = StdioMode::Piped;
        app.limits.memory_max_bytes = memory;
        app
    });
    Broker::start(FixedConfig {
        paths: Home::paths(),
        stores: vec![],
        apps: apps.collect(),
        quick_escape_timeout: Duration::from_secs(5),
    })
    .unwrap()
}

/// All cases in one test, because an exit without memory next to a crash can confuse the reasons
/// (decision D10 of the plan).
#[test]
fn every_end_is_noticed_at_once_with_its_reason() {
    use ExitReason::*;
    const SOON: Duration = Duration::from_millis(50);
    let b = fixed(
        &[
            &["--script", "sleep 700", "time"],
            &["--script", "sleep 700", "time", "exit 1"],
            &["--script", "sleep 700", "time", "segfault"],
            &["--script", "hold"],
            &["--script", "hold"],
            &["--script", "time", "linger"],
            &["--flood-syscalls"],
        ],
        1 << 30,
    );
    let wait = |b: &Broker, id| {
        b.wait_exit(id, Duration::from_secs(5))
            .unwrap()
            .expect("no exit")
    };
    let ends = thread::scope(|s| {
        let b = &b;
        [1, 2, 3]
            .map(|id| s.spawn(move || (wait(b, id), monotonic())))
            .map(|t| t.join().unwrap())
    });
    for (id, code, reason) in [
        (1, Some(0), Closed),
        (2, Some(1), Crashed),
        (3, Some(128 + libc::SIGSEGV), Crashed),
    ] {
        let (exit, noticed) = ends[id as usize - 1];
        assert_eq!((exit.status.code(), exit.reason), (code, reason), "{id}");
        assert_eq!(b.app_pid(id), None);
        let late = noticed - printed_time(&b, id);
        assert!(late < SOON, "{id}: noticed after {late:?}");
    }

    // From outside: first the sandbox around the app, then only the app itself.
    let around = b.app_pid(4).unwrap();
    let folder = scope(b.app_pid(5).unwrap());
    let inside = fs::read_to_string(folder.join("cgroup.procs")).unwrap();
    let inside = inside.lines().last().unwrap().parse().unwrap();
    assert_ne!(Some(inside), b.app_pid(5));
    // The memory of a crashed app must not go to the crash handler of the system.
    let limits = fs::read_to_string(format!("/proc/{inside}/limits")).unwrap();
    let core = limits.lines().find(|l| l.starts_with("Max core file size"));
    let core: Vec<_> = core.unwrap().split_whitespace().skip(4).take(2).collect();
    assert_eq!(core, ["1", "1"]);
    for (id, pid, code) in [(4, around, None), (5, inside, Some(128 + libc::SIGKILL))] {
        let folder = scope(b.app_pid(id).unwrap());
        let killed = Instant::now();
        assert_eq!(unsafe { libc::kill(pid as i32, libc::SIGKILL) }, 0);
        let exit = wait(&b, id);
        assert!(killed.elapsed() < SOON, "{id}: {:?}", killed.elapsed());
        assert_eq!((exit.status.code(), exit.reason), (code, Crashed), "{id}");
        until(|| !folder.exists());
    }

    // An app without a channel to the broker gets one second.
    let exit = wait(&b, 6);
    let now = monotonic();
    assert_eq!(exit.reason, Closed);
    assert!(!exit.status.success());
    let lingered = now - printed_time(&b, 6);
    let second = Duration::from_secs(1);
    assert!(
        lingered >= second && lingered < second + SOON * 2,
        "{lingered:?}"
    );

    assert_eq!(wait(&b, 7).reason, Flooded);
    assert!(b.app_stats(7).unwrap().stopped_for_flood);
    assert!(b.wait_exit(99, second).unwrap().is_none());
    drop(b);

    for _ in 0..5 {
        let hungry = ["--script", "eat-memory"];
        let b = fixed(&[&hungry, &["--script", "hold"]], 32 << 20);
        let exit = wait(&b, 1);
        assert_eq!(exit.reason, OutOfMemory, "{exit:?}");
        assert!(b.app_pid(2).is_some());
    }
}

#[test]
fn a_call_without_an_answer_times_out_and_the_loop_sleeps_on() {
    let home = Home::new("b3-timeout");
    home.with_app();
    let times = Times {
        call: Duration::from_millis(300),
        ..Times::default()
    };
    let b = Broker::open_with(&home.0, Home::paths(), times, None).unwrap();
    install(&b, home.pack("Tasks", 1, DEFINE, QUERY));
    let db = b.state().unwrap().databases[0].id;
    let store = Scope::open(scope(b.store_pid(&format_hex_32(&db)).unwrap())).unwrap();
    store.freeze().unwrap();
    until(|| store.is_frozen().unwrap() == Some(true));

    let app = script(&b, 1, &["timeout tasks", "timeout tasks", "event", "hold"]);
    thread::sleep(Duration::from_millis(1500));
    let before = loop_time(&b);
    thread::sleep(Duration::from_secs(1));
    let used = loop_time(&b) - before;
    assert!(used < Duration::from_millis(5), "the loop used {used:?}");

    // The store answers after all. Nobody may get a channel from that.
    store.thaw().unwrap();
    success(&b, script(&b, 1, &["open tasks", "rows 0 0 7"]));
    until(|| b.open_channel_count() == 0);
    let folder = scope(b.app_pid(app).unwrap());
    b.remove_app(1).unwrap();
    assert!(!folder.exists());
    let exit = b.wait_exit(app, Duration::from_secs(1)).unwrap().unwrap();
    assert_eq!(exit.reason, ExitReason::Revoked);
    let (out, err) = b.take_app_output(app);
    assert_eq!(out.matches("timeout tasks").count(), 2, "{out} {err}");
}

#[test]
fn grants_until_the_app_closes_end_with_its_last_process() {
    let home = Home::new("b3-app-closes");
    home.with_app();
    let b = home.open();
    let offer = b.offer(home.pack("Tasks", 1, DEFINE, QUERY)).unwrap();
    let mut choices = offer.choices().clone();
    choices.databases.get_mut("tasks").unwrap().until = GrantUntil::AppCloses;
    let app = b.accept(offer, choices).unwrap();
    let db = b.state().unwrap().databases[0].id;
    let running = [(); 2].map(|()| script(&b, app, &["open tasks", "hold"]));
    until(|| b.open_channel_count() == 2);
    for (i, launch) in running.into_iter().enumerate() {
        let pid = b.app_pid(launch).unwrap();
        assert_eq!(unsafe { libc::kill(pid as i32, libc::SIGKILL) }, 0);
        b.wait_exit(launch, Duration::from_secs(5))
            .unwrap()
            .unwrap();
        // The loop ends the grant before it reports the exit.
        assert_eq!(b.has_active_grant(app, db), i == 0);
    }
    until(|| b.state().unwrap().grants.is_empty());
}

fn staging(home: &Home) -> usize {
    let apps = fs::read_dir(home.0.join("apps")).unwrap();
    apps.filter(|e| {
        let name = e.as_ref().unwrap().file_name();
        name.to_str().unwrap().starts_with(".staging-")
    })
    .count()
}

/// A package that arrives only as far as the test writes it.
struct Slow {
    path: PathBuf,
    bytes: Vec<u8>,
}

impl Slow {
    fn new(home: &Home, package: PathBuf) -> Self {
        let path = home.0.join("pipe");
        let made = Command::new("mkfifo").arg(&path).status().unwrap();
        assert!(made.success());
        let bytes = fs::read(package).unwrap();
        Self { path, bytes }
    }
    /// Returns after a part of the package is unpacked. A pipe holds 64 KiB, less than the half.
    fn half(&self, home: &Home) -> fs::File {
        let mut writer = fs::File::options().write(true).open(&self.path).unwrap();
        let half = self.bytes.len() / 2;
        assert!(half > 200 << 10);
        writer.write_all(&self.bytes[..half]).unwrap();
        assert_eq!(staging(home), 1);
        writer
    }
}

#[test]
fn nothing_waits_for_an_offer() {
    let home = Home::new("b3-offer");
    home.with_app();
    let b = home.open();
    let tasks = install(&b, home.pack("Tasks", 1, DEFINE, QUERY));
    let reports = install(&b, home.pack("Reports", 1, "", ""));
    let offer = b.offer(home.pack("Viewer", 1, &uses(), QUERY)).unwrap();
    let mut choices = offer.choices().clone();
    choices.databases.get_mut("local").unwrap().until = GrantUntil::Date(now_unix_secs() + 3);
    let viewer = b.accept(offer, choices).unwrap();
    let state = b.state().unwrap();
    let db = state.databases[0].id;
    let grant = state.grants.iter().find(|g| g.holder == tasks).unwrap().id;
    let open = script(
        &b,
        tasks,
        &["open tasks", "event", "denied tasks", "closed"],
    );
    let removed = script(&b, reports, &["hold"]);
    until(|| b.open_channel_count() == 1);

    let slow = Slow::new(&home, home.pack("Late", 1, "", ""));
    thread::scope(|s| {
        let late = s.spawn(|| b.offer(&slow.path));
        let mut writer = slow.half(&home);
        let start = Instant::now();
        b.revoke(grant).unwrap();
        success(&b, open);
        b.remove_app(reports).unwrap();
        assert!(b.app_pid(removed).is_none());
        success(&b, script(&b, viewer, &["open local"]));
        assert!(start.elapsed() < Duration::from_secs(2));
        until(|| b.state().unwrap().grants.is_empty());
        assert!(b.store_apps(db).unwrap().is_empty());
        assert!(!late.is_finished());

        // All this happened before the offer looked at the state, so it is not stale.
        writer
            .write_all(&slow.bytes[slow.bytes.len() / 2..])
            .unwrap();
        drop(writer);
        let app = b.accept(late.join().unwrap().unwrap(), Choices::default());
        success(&b, script(&b, app.unwrap(), &["denied tasks"]));
    });
    assert_eq!(staging(&home), 0);
}

#[test]
fn a_stopped_offer_leaves_nothing() {
    let home = Home::new("b3-stop-offer");
    home.with_app();
    let b = home.open();
    let package = home.pack("Late", 1, "", "");
    let slow = Slow::new(&home, package.clone());
    thread::scope(|s| {
        let running = s.spawn(|| b.offer(&slow.path));
        let mut writer = slow.half(&home);
        let waiting = s.spawn(|| b.offer(&package));
        b.stop_offers();
        // The offer notices at its next read, so not everything fits into the pipe any more.
        let rest = writer.write_all(&slow.bytes[slow.bytes.len() / 2..]);
        assert_eq!(rest.unwrap_err().kind(), io::ErrorKind::BrokenPipe);
        for offer in [running, waiting] {
            let e = offer.join().unwrap().unwrap_err().to_string();
            assert!(e.contains("offers are stopped"), "{e}");
        }
    });
    assert_eq!(staging(&home), 0);
    assert!(b.update(&package).is_err());
    assert!(b.state().unwrap().apps.is_empty());
}

#[test]
fn an_update_looks_again_once_if_the_state_changes() {
    let home = Home::new("b3-update");
    let (tell, checking) = mpsc::channel();
    let (go_on, wait) = mpsc::channel::<()>();
    let hold = Mutex::new((tell, wait));
    let holding = Arc::new(Mutex::new(false));
    let hook = {
        let holding = holding.clone();
        move |step: &'static str| {
            if step == "checker started" && *holding.lock().unwrap() {
                let (tell, wait) = &*hold.lock().unwrap();
                tell.send(()).unwrap();
                wait.recv().unwrap();
            }
        }
    };
    let steps = Some(Arc::new(hook) as _);
    let b = Broker::open_with(&home.0, Home::paths(), Times::default(), steps).unwrap();
    let tasks = install(&b, home.pack("Tasks", 1, DEFINE, QUERY));
    let mut others: Vec<_> = ["A", "B", "C"]
        .map(|name| install(&b, home.pack(name, 1, "", "")))
        .into();
    let version = |app| {
        let apps = b.state().unwrap().apps;
        let app = apps.into_iter().find(|a| a.id == app).unwrap();
        app.installed.unwrap().version
    };
    *holding.lock().unwrap() = true;
    for (to, changes) in [(2, 1), (3, 2)] {
        let package = home.pack("Tasks", to, DEFINE, QUERY);
        let update = thread::scope(|s| {
            let update = s.spawn(|| b.update(package));
            for look in 0..2 {
                checking.recv_timeout(Duration::from_secs(8)).unwrap();
                if look < changes {
                    b.remove_app(others.pop().unwrap()).unwrap();
                }
                go_on.send(()).unwrap();
            }
            update.join().unwrap()
        });
        if changes == 1 {
            assert!(matches!(update, Ok(Update::Installed(app)) if app == tasks));
        } else {
            assert_eq!(update.unwrap_err().to_string(), "stale offer");
        }
        assert_eq!(version(tasks), 2);
        assert_eq!(staging(&home), 0);
    }
}

/// The scope in which `host`, a path that only one test uses, runs with `mode`.
fn scope_of(host: &Path, mode: &str) -> Option<Scope> {
    let host = host.to_str().unwrap();
    let pid = fs::read_dir("/proc").unwrap().find_map(|p| {
        let pid = p.unwrap().file_name().to_str()?.parse::<u32>().ok()?;
        let args = fs::read(format!("/proc/{pid}/cmdline")).ok()?;
        let args: Vec<_> = args.split(|b| *b == 0).collect();
        (args.contains(&host.as_bytes()) && args.contains(&mode.as_bytes())).then_some(pid)
    })?;
    Some(Scope::open(scope(pid)).unwrap())
}

#[test]
fn a_slow_store_goes_on_unless_somebody_lost_rights() {
    let home = Home::new("b3-slow");
    let mut paths = Home::paths();
    let host = home.0.join("host");
    std::os::unix::fs::symlink(&paths.store_host_bin, &host).unwrap();
    paths.store_host_bin = host.clone();
    let times = Times {
        command: Duration::from_millis(700),
        open: Duration::from_secs(3),
        ..Times::default()
    };
    const SLOW: Duration = Duration::from_millis(1500);
    // The next process of that mode stands still for that long, before it gets its first command.
    let pause: Arc<Mutex<Option<(&str, Duration)>>> = Arc::default();
    let hook = {
        let (pause, host) = (pause.clone(), host.clone());
        move |step: &'static str| {
            let mode = match step {
                "checker started" => "--check",
                "store started" => "--serve",
                _ => return,
            };
            let taken = pause.lock().unwrap().take_if(|p| p.0 == mode);
            if let Some((_, time)) = taken {
                let scope = scope_of(&host, mode).expect("no process");
                scope.freeze().unwrap();
                until(|| scope.is_frozen().unwrap() == Some(true));
                thread::spawn(move || {
                    thread::sleep(time);
                    let _ = scope.thaw();
                });
            }
        }
    };
    let b = Broker::open_with(&home.0, paths, times, Some(Arc::new(hook))).unwrap();
    let paused = |mode, time| *pause.lock().unwrap() = Some((mode, time));

    // A checker that takes too long ends, and nothing is left of the offer.
    let package = home.pack("Tasks", 1, DEFINE, QUERY);
    paused("--check", times.open * 2);
    let start = Instant::now();
    let error = b.offer(&package).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::TimedOut, "{error}");
    assert!(start.elapsed() >= times.open);
    assert!(scope_of(&host, "--check").is_none());
    assert_eq!(staging(&home), 0);

    // Checking and opening may take longer than a command.
    paused("--check", SLOW);
    let start = Instant::now();
    let offer = b.offer(&package).unwrap();
    assert!(start.elapsed() >= SLOW);
    paused("--serve", SLOW);
    let start = Instant::now();
    b.accept(offer, Choices::default()).unwrap();
    assert!(start.elapsed() >= SLOW);

    // A command that takes too long is an error only for its caller.
    let state = b.state().unwrap();
    let db = state.databases[0].id;
    let name = format_hex_32(&db);
    let pid = b.store_pid(&name).unwrap();
    let store = Scope::open(scope(pid)).unwrap();
    let freeze = || {
        store.freeze().unwrap();
        until(|| store.is_frozen().unwrap() == Some(true));
    };
    freeze();
    let error = b.create_space(db, 7).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::TimedOut, "{error}");
    store.thaw().unwrap();
    b.create_space(db, 8).unwrap();
    assert_eq!(b.store_pid(&name), Some(pid));

    // But rights must go in time.
    freeze();
    let start = Instant::now();
    b.revoke(state.grants[0].id).unwrap_err();
    assert!(start.elapsed() >= times.command && start.elapsed() < times.open);
    assert_eq!(b.store_pid(&name), None);
    assert!(scope_of(&host, "--serve").is_none());
}
