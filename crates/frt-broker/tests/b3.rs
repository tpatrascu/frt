//! Step B3 with real processes: exits, a loop that never spins, stores on demand, hidden
//! apps, limits and too little memory.
#![cfg(all(target_os = "linux", target_arch = "x86_64"))]

mod common;
use common::*;
use frt_broker::{
    AppEntry, AppEvent, AppStatus, Broker, BrokerPaths, Choices, ExitReason, FixedConfig, Times,
    Update,
    grants::{GrantTable, now_unix_secs},
    life::{AppPhase, Phase},
    process::{ProcessTable, spawn_app},
    proto::{AppLimits, GrantChoices, GrantObject, GrantSource, GrantUntil},
    serve::{BrokerLoop, InitialBrokerState, ListenerOwner},
};
use frt_package::format_hex_32;
use frt_sandbox::{
    Limits, Scope,
    bwrap::MountLayout,
    listener::SyscallTracker,
    systemd::{StdioMode, spawn_in_scope, unique_unit_name},
};
use std::{
    collections::BTreeMap,
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    process::Command,
    sync::{Arc, Mutex, mpsc},
    thread,
    time::{Duration, Instant},
};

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
    let first = script(&b, app, &["open tasks", "hold"]);
    let last = script(&b, app, &["hold"]);
    until(|| b.open_channel_count() == 1 && phase(&b, last) == Some(AppPhase::Running));
    // The automatic replacement is another live process.
    crash_and_restart(&b, first, AppPhase::Running);
    until(|| b.open_channel_count() == 1);
    assert!(b.has_active_grant(app, db));
    b.close_app(first).unwrap();
    assert!(b.has_active_grant(app, db));
    crash_and_restart(&b, last, AppPhase::Running);
    assert!(!b.has_active_grant(app, db));
    assert!(b.state().unwrap().grants.is_empty());
    assert!(b.store_apps(db).unwrap().is_empty());
    success(&b, script(&b, app, &["denied tasks"]));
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
    let hook: Arc<dyn Fn(&'static str) + Send + Sync> = Arc::new(hook);
    let open = || Broker::open_with(&home.0, paths.clone(), times, Some(hook.clone())).unwrap();
    let b = open();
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
    // Installing waits only as long as for a command, because revoking waits for it. Then nothing is
    // left, not even the store that is still opening.
    paused("--serve", SLOW);
    let start = Instant::now();
    let error = b.accept(offer, Choices::default()).unwrap_err().to_string();
    assert!(error.contains("does not start in time"), "{error}");
    assert!(start.elapsed() < SLOW);
    assert!(scope_of(&host, "--serve").is_none());
    let databases = fs::read_dir(home.0.join("databases")).unwrap();
    assert_eq!(databases.count(), 0);
    install(&b, package);
    let db = b.state().unwrap().databases[0].id;
    drop(b);
    let b = open();
    // The next one waits less long, but opening goes on.
    paused("--serve", SLOW);
    assert!(b.store_apps(db).is_err());
    until(|| b.store_apps(db).is_ok());
    assert_eq!(b.store_status(db).unwrap().failures, 0);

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
    let error = b.create_space_numbered(db, 7).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::TimedOut, "{error}");
    store.thaw().unwrap();
    b.create_space_numbered(db, 8).unwrap();
    assert_eq!(b.store_pid(&name), Some(pid));

    // But rights must go in time.
    freeze();
    let start = Instant::now();
    b.revoke(state.grants[0].id).unwrap();
    assert!(start.elapsed() >= times.command && start.elapsed() < times.open);
    assert_eq!(b.store_pid(&name), None);
    assert!(scope_of(&host, "--serve").is_none());
}

/// `DEFINE` with the right to add rows.
fn writing() -> String {
    DEFINE.replace("needs = [", "needs = [\"insert tasks(space, id, title)\", ")
}

/// One app with a database of its own and space 7, which it may write.
fn writer(home: &Home, b: &Broker) -> (u64, [u8; 32]) {
    let app = install(b, home.pack("Tasks", 1, &writing(), QUERY));
    let db = b.state().unwrap().databases[0].id;
    b.create_space_numbered(db, 7).unwrap();
    b.set_role(db, 7, Some(2)).unwrap();
    (app, db)
}

fn open_with(home: &Home, times: Times) -> Broker {
    Broker::open_with(&home.0, Home::paths(), times, None).unwrap()
}

#[test]
fn an_app_survives_twenty_dead_stores_and_saves_every_row_once() {
    let home = Home::new("b3-kills");
    home.with_app();
    // Every new store is healthy at once, so there are no pauses.
    let mut times = Times::default();
    times.stores.healthy = Duration::ZERO;
    let b = open_with(&home, times);
    let (app, db) = writer(&home, &b);
    let name = format_hex_32(&db);
    // Enough that saving takes longer than all kills. Between two of them, it saves about 30.
    let run = script(&b, app, &["save tasks tasks 7 1 1000", "rows 0 1000 7"]);
    let pid = b.app_pid(run);
    let mut stores = Vec::new();
    for i in 0..20 {
        // Kill it at different moments of its work.
        until(|| b.open_channel_count() == 1);
        thread::sleep(Duration::from_millis(i * 7 % 40));
        let store = b.store_pid(&name).unwrap();
        assert!(!stores.contains(&store));
        stores.push(store);
        assert_eq!(unsafe { libc::kill(innermost(store), libc::SIGKILL) }, 0);
        until(|| b.store_pid(&name).is_some_and(|new| new != store));
        assert!(pid.is_some() && b.app_pid(run) == pid, "saved too fast");
    }
    // Each row waits for the disk, and some disks need more than 10 ms for that.
    let out = success_within(&b, run, Duration::from_secs(40));
    assert!(out.contains("saved 1000, opened 21"), "{out:.200}");
    let status = b.store_status(db).unwrap();
    assert!(status.last_failure.unwrap().contains("Crashed"));
}

#[test]
fn a_request_at_a_dying_store_moves_to_the_next_one() {
    let home = Home::new("b3-moves");
    home.with_app();
    let b = home.open();
    let (app, db) = writer(&home, &b);
    let store = Scope::open(scope(b.store_pid(&format_hex_32(&db)).unwrap())).unwrap();
    store.freeze().unwrap();
    until(|| store.is_frozen().unwrap() == Some(true));
    let run = script(&b, app, &["open tasks", "rows 0 0 7"]);
    thread::sleep(Duration::from_millis(500));
    assert!(b.app_pid(run).is_some() && b.open_channel_count() == 0);
    store.kill().unwrap();
    success(&b, run);
    assert_eq!(b.store_status(db).unwrap().failures, 1);
}

#[test]
fn a_store_that_cannot_write_asks_to_be_opened_again() {
    let home = Home::new("b3-reopen");
    home.with_app();
    // Programs inherit this. A write over the limit below then fails instead of ending the store.
    unsafe { libc::signal(libc::SIGXFSZ, libc::SIG_IGN) };
    let b = home.open();
    let (app, db) = writer(&home, &b);
    let name = format_hex_32(&db);
    let run = script(&b, app, &["save tasks tasks 7 1 200", "rows 0 200 7"]);
    until(|| b.open_channel_count() == 1);
    thread::sleep(Duration::from_millis(50));
    let store = b.store_pid(&name).unwrap();
    let none = libc::rlimit {
        rlim_cur: 0,
        rlim_max: libc::RLIM_INFINITY,
    };
    let limited = unsafe {
        libc::prlimit(
            innermost(store),
            libc::RLIMIT_FSIZE,
            &none,
            std::ptr::null_mut(),
        )
    };
    assert_eq!(limited, 0, "{}", io::Error::last_os_error());
    let out = success(&b, run);
    assert!(out.contains("saved 200, opened 2"), "{out:.200}");
    assert_ne!(b.store_pid(&name), Some(store));
    let status = b.store_status(db).unwrap();
    assert_eq!(status.failures, 1);
    assert_eq!(
        status.last_failure.as_deref(),
        Some("it asked to be opened again")
    );
}

#[test]
fn stores_run_only_while_somebody_needs_them() {
    let home = Home::new("b3-demand");
    home.with_app();
    let mut times = Times::default();
    times.stores.idle = Duration::from_millis(600);
    let b = open_with(&home, times);
    let (app, db) = writer(&home, &b);
    let other = install(&b, home.pack("Reports", 1, "", ""));
    drop(b);

    let b = open_with(&home, times);
    let name = format_hex_32(&db);
    let phase = || b.store_status(db).unwrap().phase;
    // Neither opening the broker nor an app without the right starts it.
    success(&b, script(&b, other, &["denied tasks"]));
    assert_eq!((phase(), b.store_pid(&name)), (Phase::Stopped, None));

    // Two processes of the app wait for the same start.
    let insert = "insert tasks 7 1 title=First";
    let first = script(&b, app, &["open tasks", insert, "sleep 1500", "rows 0 1 7"]);
    let second = script(&b, app, &["open tasks", "rows 0 1 7"]);
    until(|| phase() == Phase::Running);
    let store = b.store_pid(&name).unwrap();
    success(&b, second);
    success(&b, first);
    assert_eq!(b.store_pid(&name), Some(store));
    let unused = Instant::now();
    until(|| phase() == Phase::Stopped);
    let took = unused.elapsed();
    assert!(took >= times.stores.idle / 2 && took < times.stores.idle * 3);
    assert_eq!(b.store_pid(&name), None);
    let status = b.store_status(db).unwrap();
    assert_eq!((status.failures, status.last_failure), (0, None));

    // Revoking needs no store. The next one starts without the rights.
    let grant = b.state().unwrap().grants[0].id;
    b.revoke(grant).unwrap();
    assert_eq!(phase(), Phase::Stopped);
    success(&b, script(&b, app, &["denied tasks"]));
    assert_eq!(phase(), Phase::Stopped);
    assert!(b.store_apps(db).unwrap().is_empty());
}

#[test]
fn a_damaged_database_stays_as_it_is_and_wakes_up_nobody() {
    let home = Home::new("b3-damaged");
    home.with_app();
    let b = home.open();
    let (app, db) = writer(&home, &b);
    success(
        &b,
        script(&b, app, &["open tasks", "insert tasks 7 1 title=First"]),
    );
    drop(b);
    let dir = home.0.join("databases").join(format_hex_32(&db));
    let good = files(&dir);
    let store_files = || {
        good.iter()
            .filter(|(path, _)| !path.ends_with("schema.sql"))
    };
    for (path, content) in store_files() {
        fs::write(path, vec![0x5a; content.len()]).unwrap();
    }
    let bad = files(&dir);
    assert!(good != bad);

    let mut times = Times::default();
    times.stores.pause = Duration::from_millis(700);
    times.call = Duration::from_secs(2);
    let b = open_with(&home, times);
    let ask = || success(&b, script(&b, app, &["unavailable tasks"]));
    // The app gets its answer before the process of the store has ended.
    let stopped_after = |failures| {
        until(|| {
            let status = b.store_status(db).unwrap();
            (status.phase, status.failures) == (Phase::Stopped, failures)
        })
    };
    ask();
    ask();
    stopped_after(2);
    let status = b.store_status(db).unwrap();
    println!("{status:?}");
    // The pause is over, but nobody asks.
    let before = loop_time(&b);
    thread::sleep(times.stores.pause * 2);
    assert!(loop_time(&b) - before < Duration::from_millis(1));
    assert_eq!(b.store_status(db).unwrap(), status);
    // Now the pause is twice as long, and whoever asks meanwhile waits for its end.
    ask();
    let failed = Instant::now();
    ask();
    assert!(failed.elapsed() >= times.stores.pause * 2 - Duration::from_millis(200));
    stopped_after(4);
    // The next pause is longer than a request may wait. That is no failure of the store.
    let asked = Instant::now();
    ask();
    assert!(asked.elapsed() >= times.call);
    assert_eq!(b.store_status(db).unwrap().failures, 4);
    assert!(files(&dir) == bad);

    for (path, content) in store_files() {
        fs::write(path, content).unwrap();
    }
    success(&b, script(&b, app, &["open tasks", "rows 0 1 7"]));
    assert_eq!(b.store_status(db).unwrap().phase, Phase::Running);
}

fn files(dir: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut all = BTreeMap::new();
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            all.extend(files(&path));
        } else {
            all.insert(path.clone(), fs::read(&path).unwrap());
        }
    }
    all
}

#[test]
fn revoking_during_a_start_wins() {
    let home = Home::new("b3-revoke-start");
    home.with_app();
    let (tell, opening) = mpsc::channel();
    let (go_on, wait) = mpsc::channel::<()>();
    let hold = Mutex::new((tell, wait));
    let holding = Arc::new(Mutex::new(false));
    let hook = {
        let holding = holding.clone();
        move |step: &'static str| {
            if step == "store opened" && std::mem::take(&mut *holding.lock().unwrap()) {
                let (tell, wait) = &*hold.lock().unwrap();
                tell.send(()).unwrap();
                wait.recv().unwrap();
            }
        }
    };
    install(&home.open(), home.pack("Tasks", 1, DEFINE, QUERY));
    install(&home.open(), home.pack("Viewer", 1, &uses(), QUERY));
    let steps = Some(Arc::new(hook) as _);
    let b = Broker::open_with(&home.0, Home::paths(), Times::default(), steps).unwrap();
    let state = b.state().unwrap();
    let db = state.databases[0].id;
    *holding.lock().unwrap() = true;
    let tasks = script(&b, 1, &["denied tasks"]);
    let viewer = script(&b, 2, &["open local"]);
    opening.recv_timeout(Duration::from_secs(8)).unwrap();
    // The app waits for the store, and gets its answer before the store is ready.
    b.revoke(state.grants.iter().find(|g| g.holder == 1).unwrap().id)
        .unwrap();
    success(&b, tasks);
    assert_eq!(b.store_status(db).unwrap().phase, Phase::Starting);
    go_on.send(()).unwrap();
    success(&b, viewer);
    let apps = b.store_apps(db).unwrap();
    assert_eq!(apps.iter().map(|a| a.app_id).collect::<Vec<_>>(), [2]);
}

fn scope_of_app(b: &Broker, launch: u64) -> Scope {
    Scope::open(scope(b.app_pid(launch).unwrap())).unwrap()
}

fn phase(b: &Broker, launch: u64) -> Option<AppPhase> {
    b.app_phase(launch).unwrap()
}

/// Hide a running app and return how long it took until all of it stood still.
fn freeze(b: &Broker, launch: u64) -> Duration {
    let scope = scope_of_app(b, launch);
    until(|| phase(b, launch) == Some(AppPhase::Running));
    // The broker thaws an app a moment after it has said so.
    until(|| scope.is_frozen().unwrap() == Some(false));
    let start = Instant::now();
    b.set_visible(launch, false).unwrap();
    while scope.is_frozen().unwrap() != Some(true) {
        assert!(start.elapsed() < Duration::from_secs(5), "not frozen");
        thread::sleep(Duration::from_micros(100));
    }
    let took = start.elapsed();
    assert_eq!(phase(b, launch), Some(AppPhase::Frozen));
    took
}

const SAVE: Duration = Duration::from_millis(100);

#[test]
fn a_hidden_app_is_frozen_when_it_is_ready_or_after_its_time() {
    let modes = ["at-once", "late 30", "never", "wrong", "late 300"];
    let modes = modes.map(|m| format!("saving {m}"));
    let mut commands: Vec<Vec<&str>> = modes.iter().map(|m| vec!["--script", m, "hold"]).collect();
    commands.push(vec!["--script", "saving never", "spin"]);
    let commands: Vec<_> = commands.iter().map(Vec::as_slice).collect();
    let b = fixed(&commands, 1 << 30);
    for launch in 1..=6 {
        let mut times: Vec<_> = (0..9)
            .map(|_| {
                let took = freeze(&b, launch);
                b.set_visible(launch, true).unwrap();
                took
            })
            .collect();
        times.sort_unstable();
        let (least, median) = (times[0], times[4]);
        let expected = match launch {
            1 => Duration::ZERO..SAVE / 10,
            2 => Duration::from_millis(30)..Duration::from_millis(40),
            _ => SAVE..SAVE * 11 / 10,
        };
        assert!(least >= expected.start, "{launch}: {times:?}");
        assert!(median < expected.end, "{launch}: {times:?}");
    }
    // The last one would use a whole processor.
    let stat = scope(b.app_pid(6).unwrap()).join("cpu.stat");
    let used = || {
        fs::read_to_string(&stat)
            .unwrap()
            .lines()
            .next()
            .map(str::to_owned)
    };
    freeze(&b, 6);
    let before = (used(), loop_time(&b));
    thread::sleep(Duration::from_secs(1));
    assert_eq!(used(), before.0);
    assert!(loop_time(&b) - before.1 < Duration::from_millis(5));
}

#[test]
fn a_thousand_switches_end_as_asked_last() {
    let modes = ["at-once", "late 3", "late 99", "never", "wrong"];
    let modes = modes.map(|m| format!("saving {m}"));
    let commands: Vec<_> = modes.iter().map(|m| ["--script", m, "spin"]).collect();
    let commands: Vec<_> = commands.iter().map(<[_; 3]>::as_slice).collect();
    let b = fixed(&commands, 1 << 30);
    let mut slow = b.events();
    thread::scope(|s| {
        for launch in 1..=commands.len() as u64 {
            let b = &b;
            s.spawn(move || {
                let scope = scope_of_app(b, launch);
                // Not the same moments in every run.
                let mut seed = std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos() as u64 + launch;
                println!("app {launch}: seed {seed}");
                let mut random = |n: u64| {
                    seed ^= seed << 13;
                    seed ^= seed >> 7;
                    seed ^= seed << 17;
                    seed % n
                };
                for i in 1..=1000 {
                    let visible = random(2) == 0;
                    b.set_visible(launch, visible).unwrap();
                    // Most of the time nothing, else around the answer and the deadline.
                    let us = match random(20) {
                        0 => 95_000 + random(10_000),
                        1..=4 => random(5_000),
                        _ => 0,
                    };
                    thread::sleep(Duration::from_micros(us));
                    if i % 100 == 0 {
                        thread::sleep(SAVE * 13 / 10);
                        let wanted = if visible {
                            AppPhase::Running
                        } else {
                            AppPhase::Frozen
                        };
                        assert_eq!(phase(b, launch), Some(wanted), "{launch}, switch {i}");
                        assert_eq!(scope.is_frozen().unwrap(), Some(!visible), "{launch}, {i}");
                    }
                }
                b.close_app(launch).unwrap();
            });
        }
    });
    assert_eq!(slow.try_recv(), Ok(AppEvent::Resync));
    let snapshot = b.app_statuses().unwrap();
    assert_eq!(snapshot.len(), commands.len());
    assert!(
        snapshot
            .values()
            .all(|s| s.reason == Some(ExitReason::Closed))
    );
}

#[test]
fn an_app_can_be_hidden_while_it_starts() {
    let home = Home::new("b3-start-hidden");
    home.with_app();
    let times = Times {
        app_start: Duration::from_millis(700),
        ..Times::default()
    };
    let b = open_with(&home, times);
    let app = install(&b, home.pack("Reports", 1, "", ""));

    let hidden = script(&b, app, &["events 2"]);
    b.set_visible(hidden, false).unwrap();
    until(|| phase(&b, hidden) == Some(AppPhase::Frozen));
    b.set_visible(hidden, true).unwrap();
    let out = success(&b, hidden);
    assert_eq!(out, "Suspend { number: 1, deadline_ms: 100 }\nResume\n");

    let shown = script(&b, app, &["saving never", "sleep 300", "hold"]);
    b.set_visible(shown, false).unwrap();
    b.set_visible(shown, true).unwrap();
    thread::sleep(Duration::from_millis(400));
    assert_eq!(phase(&b, shown), Some(AppPhase::Running));

    // This one never connects to the broker.
    let mute = run(&b, app, &["--spin"]);
    let start = Instant::now();
    b.set_visible(mute, false).unwrap();
    let scope = scope_of_app(&b, mute);
    until(|| scope.is_frozen().unwrap() == Some(true));
    assert!(start.elapsed() >= times.app_start);
    b.set_visible(mute, true).unwrap();
    until(|| scope.is_frozen().unwrap() == Some(false));
    assert_eq!(phase(&b, mute), Some(AppPhase::Starting));
    b.close_app(mute).unwrap();
}

#[test]
fn a_frozen_app_can_be_revoked_removed_closed_and_killed() {
    let home = Home::new("b3-frozen");
    home.with_app();
    let (b, opened) = scenarios::observe(&home, Times::default(), "database denied");
    let app = install(&b, home.pack("Tasks", 1, DEFINE, QUERY));
    let grant = b.state().unwrap().grants[0].id;
    let revoked = script(
        &b,
        app,
        &[
            "open tasks",
            "denied unknown",
            "events 3",
            "denied tasks",
            "closed",
        ],
    );
    // The broker counts the channel before the app finishes the store handshake.
    // The next request for an unknown name proves that the handshake finished.
    opened.recv_timeout(Duration::from_secs(8)).unwrap();
    assert_eq!(b.open_channel_count(), 1);
    freeze(&b, revoked);
    b.revoke(grant).unwrap();
    assert_eq!(b.open_channel_count(), 0);
    thread::sleep(Duration::from_millis(50));
    let frozen = scope_of_app(&b, revoked).is_frozen().unwrap();
    assert_eq!(frozen, Some(true), "the message has thawed it");
    b.set_visible(revoked, true).unwrap();
    let out = success(&b, revoked);
    let expected = format!(
        "Suspend {{ number: 1, deadline_ms: 100 }}\nRevoked {{ grant: {grant} }}\nResume\n"
    );
    assert_eq!(out, expected);

    let [closed, killed, removed] = [(); 3].map(|()| script(&b, app, &["saving never", "hold"]));
    for launch in [closed, killed, removed] {
        freeze(&b, launch);
    }
    let ends = |launch, reason, start: Instant| {
        let exit = b.wait_exit(launch, Duration::from_secs(5)).unwrap();
        let took = start.elapsed();
        let exit = exit.expect("no exit");
        assert_eq!(exit.reason, reason);
        assert!(took < SAVE, "{reason:?} after {took:?}");
        exit
    };
    let start = Instant::now();
    b.close_app(closed).unwrap();
    ends(closed, ExitReason::Closed, start);
    // Only the program itself. The frozen sandbox around it must notice that.
    let pid = innermost(b.app_pid(killed).unwrap());
    let start = Instant::now();
    assert_eq!(unsafe { libc::kill(pid, libc::SIGKILL) }, 0);
    let exit = ends(killed, ExitReason::Crashed, start);
    assert_eq!(exit.status.code(), Some(128 + libc::SIGKILL));
    let start = Instant::now();
    b.remove_app(app).unwrap();
    ends(removed, ExitReason::Revoked, start);
    assert_stopped(&b, removed, ExitReason::Revoked);
    assert_stopped(&b, killed, ExitReason::Revoked);
    // For apps that have ended.
    assert!(b.set_visible(removed, true).is_err());
    assert_eq!(phase(&b, removed), None);
    b.close_app(removed).unwrap();
    assert!(b.close_app(99).is_err());
}

#[test]
fn a_closed_app_can_save_but_not_stay() {
    let b = fixed(
        &[
            // Not `hold`: the channel closes at the deadline too, so it could end before it is killed.
            &["--script", "saving never", "spin"],
            &["--script", "saving close", "spin"],
            &["--script", "saving at-once", "spin"],
            &["--script", "saving exit", "spin"],
            // No crash, because it was asked to end.
            &["--script", "saving never", "events 1", "exit 3"],
        ],
        1 << 30,
    );
    for launch in 1..=5 {
        until(|| phase(&b, launch) == Some(AppPhase::Running));
        let start = Instant::now();
        b.close_app(launch).unwrap();
        let took = start.elapsed();
        // The first two keep going until the deadline, the others end before.
        let expected = if launch <= 2 {
            SAVE..SAVE * 2
        } else {
            Duration::ZERO..SAVE
        };
        assert!(expected.contains(&took), "{launch}: {took:?}");
        let exit = b.wait_exit(launch, Duration::ZERO).unwrap().unwrap();
        assert_eq!(exit.reason, ExitReason::Closed);
        let status = exit.status;
        assert_eq!(status.success(), launch == 4, "{launch}: {status:?}");
    }
}

#[test]
fn all_apps_save_at_the_same_time_when_the_broker_ends() {
    let home = Home::new("b3-shutdown");
    home.with_app();
    let b = home.open();
    let (app, _) = writer(&home, &b);
    let mut apps: Vec<_> = (0..19)
        .map(|_| script(&b, app, &["saving never", "hold"]))
        .collect();
    // This one saves something when it is asked to end.
    apps.push(script(
        &b,
        app,
        &[
            "saving never",
            "open tasks",
            "events 1",
            "insert tasks 7 1 title=Draft",
            "hold",
        ],
    ));
    for &launch in &apps {
        until(|| phase(&b, launch) == Some(AppPhase::Running));
    }
    until(|| b.open_channel_count() == 1);
    freeze(&b, apps[0]);
    let scopes: Vec<_> = (apps.iter())
        .map(|&launch| scope(b.app_pid(launch).unwrap()))
        .collect();
    let start = Instant::now();
    drop(b);
    let took = start.elapsed();
    assert!(took >= SAVE && took < SAVE * 10, "{took:?}");
    assert!(scopes.iter().all(|s| !s.exists()));

    let b = home.open();
    let read = script(&b, app, &["open tasks", "rows 0 1 7"]);
    success(&b, read);
}

#[test]
fn a_frozen_app_does_not_delay_another_one_on_the_same_store() {
    let home = Home::new("b3-frozen-peer");
    home.with_app();
    let b = home.open();
    let (app, _) = writer(&home, &b);
    let other = script(&b, app, &["save tasks tasks 7 100000 100000"]);
    until(|| b.open_channel_count() == 1);
    for i in 0..5 {
        // It stands still at any point of its work, also while the store answers it.
        thread::sleep(Duration::from_millis(20 + 7 * i));
        freeze(&b, other);
        let first = i * 20 + 1;
        let save = format!("save tasks tasks 7 {first} 20");
        let start = Instant::now();
        let out = success(&b, script(&b, app, &[&save]));
        assert!(out.contains("saved 20, opened 1"), "{out}");
        assert!(
            start.elapsed() < Duration::from_secs(1),
            "{:?}",
            start.elapsed()
        );
        b.set_visible(other, true).unwrap();
    }
    assert!(b.app_pid(other).is_some());
    b.close_app(other).unwrap();
}

/// More messages than fit into the queue, all at once and only for the first app.
#[test]
fn a_frozen_app_with_too_many_messages_ends() {
    let each = frt_ipc::HEADER_LEN + 8;
    let too_many = frt_ipc::MAX_OUTBOUND_BYTES / each + 5_000;
    let mut grants = GrantTable::new();
    let expiry = now_unix_secs() + 4;
    for (holder, count) in [(1, too_many), (2, too_many / 2)] {
        for i in 0..count as u64 {
            let mut db = [0; 32];
            db[..8].copy_from_slice(&i.to_le_bytes());
            let choices = GrantChoices {
                spaces: None,
                accepted_optional: vec![],
                explicit_tables: vec![],
                passed_on_name: None,
            };
            let (object, until) = (GrantObject::Database(db), GrantUntil::Date(expiry));
            grants
                .issue(
                    holder,
                    object,
                    GrantSource::Prompt,
                    until,
                    choices,
                    now_unix_secs(),
                )
                .unwrap();
        }
    }
    let processes = Arc::new(Mutex::new(ProcessTable::default()));
    let (mut app_channels, mut listeners) = (vec![], vec![]);
    let paths = Home::paths();
    for id in [1, 2] {
        let (process, socket, listener) = spawn_app(
            &paths.bwrap_path,
            &paths.launch_bin,
            id,
            MountLayout::AppBinary {
                host_binary: env!("CARGO_BIN_EXE_frt-b1-app").into(),
            },
            false,
            Limits::APP_DEFAULT,
            &["--script", "events 2", "hold"].map(Into::into),
            &[],
            StdioMode::Piped,
        )
        .unwrap();
        processes.lock().unwrap().insert_app(id, process);
        app_channels.push((id, socket));
        listeners.push((ListenerOwner::App(id), listener, SyscallTracker::new()));
    }
    let mut broker = BrokerLoop::spawn(InitialBrokerState {
        app_channels,
        store_channels: vec![],
        listeners,
        processes: processes.clone(),
        grants,
        db_name_map: Default::default(),
    })
    .unwrap();
    let process = |id| processes.lock().unwrap().app(id).unwrap();
    let phase = |id| broker.app_phase(id).unwrap();
    for id in [1, 2] {
        until(|| phase(id) == Some(AppPhase::Running));
        broker.set_visible(id, false).unwrap();
        until(|| phase(id) == Some(AppPhase::Frozen));
    }
    assert!(now_unix_secs() < expiry, "the test is too slow");
    let exit = process(1).wait(Duration::from_secs(8)).unwrap();
    assert!(exit.is_some());
    assert_eq!((phase(1), phase(2)), (None, Some(AppPhase::Frozen)));
    broker.set_visible(2, true).unwrap();
    assert!(process(2).wait(Duration::from_secs(5)).unwrap().is_some());
    let (out, _) = process(2).take_output();
    assert!(out.contains("Suspend") && out.contains("Revoked"), "{out}");
    broker.shutdown();
    processes.lock().unwrap().stop_all();
}

const BACKGROUND: &str = "[rights]\noptional = [\"background\"]\n";

/// Install an app that may go on while it is hidden.
fn install_background(home: &Home, b: &Broker, name: &str) -> u64 {
    let offer = b.offer(home.pack(name, 1, BACKGROUND, "")).unwrap();
    let mut choices = offer.choices().clone();
    assert!(!choices.allow_background, "the user must choose it");
    choices.allow_background = true;
    b.accept(offer, choices).unwrap()
}

/// A number from a file of the scope in which this app runs.
fn setting(b: &Broker, launch: u64, file: &str) -> u64 {
    let path = scope(b.app_pid(launch).unwrap()).join(file);
    fs::read_to_string(path).unwrap().trim().parse().unwrap()
}

/// The broker has asked for it, but does not wait until it is written.
fn until_weight(b: &Broker, launch: u64, weight: u64) {
    until(|| setting(b, launch, "cpu.weight") == weight);
}

/// Such a write can wait for the kernel, and nobody would get an answer from the loop meanwhile.
#[test]
fn the_loop_never_writes_to_the_files_of_a_scope() {
    let home = Home::new("b3-writes");
    home.with_app();
    // Without the file for memory pressure, because the loop does write to that one.
    let memory = FakeMemory::new(&home, home.0.join("none"));
    let b = Broker::open_with(&home.0, memory.paths.clone(), Times::default(), None).unwrap();
    let player = install_background(&home, &b, "Player");
    let app = install(&b, home.pack("Reports", 1, "", ""));
    let background = script(&b, player, &["hold"]);
    let [first, crashing, closed, flood] = [
        &["saving never", "hold"][..],
        &["hold"],
        &["saving never", "hold"],
        &["events 1", "flood"],
    ]
    .map(|commands| script(&b, app, commands));
    for launch in [background, first, crashing, closed, flood] {
        until(|| phase(&b, launch) == Some(AppPhase::Running));
    }
    // It says once that the file is missing.
    freeze(&b, first);
    let tid = b.broker_thread_tid().unwrap();
    let writes = || {
        let io = fs::read_to_string(format!("/proc/self/task/{tid}/io")).unwrap();
        let count = io.lines().find_map(|l| l.strip_prefix("syscw: ")).unwrap();
        count.parse::<u64>().unwrap()
    };
    let before = writes();
    let check = |what| assert_eq!(writes(), before, "the loop has written: {what}");

    let group = scope_of_app(&b, first);
    b.set_visible(first, true).unwrap();
    until(|| group.is_frozen().unwrap() == Some(false));
    freeze(&b, first);
    check("freezing and thawing");
    b.set_visible(background, false).unwrap();
    until_weight(&b, background, 10);
    check("weight");
    let groups = [crashing, closed, flood].map(|launch| scope(b.app_pid(launch).unwrap()));
    // The reason counts although somebody else does the killing.
    b.close_app(closed).unwrap();
    assert_stopped(&b, closed, ExitReason::Closed);
    // It waits for its first event.
    b.set_visible(flood, false).unwrap();
    b.set_visible(flood, true).unwrap();
    let exit = b.wait_exit(flood, Duration::from_secs(5)).unwrap();
    assert_eq!(exit.unwrap().reason, ExitReason::Flooded);
    check("killing");
    crash_and_restart(&b, crashing, AppPhase::Running);
    until(|| groups.iter().all(|g| !g.exists()));
    check("what is left of an ended process");
}

#[test]
fn a_hidden_app_goes_on_only_with_the_right_to_do_so() {
    let home = Home::new("b3-background");
    home.with_app();
    let b = home.open();
    let app = install_background(&home, &b, "Player");
    let launch = script(&b, app, &["saving never", "events 1", "hold"]);
    until(|| phase(&b, launch) == Some(AppPhase::Running));
    until_weight(&b, launch, 100);
    b.set_visible(launch, false).unwrap();
    assert_eq!(phase(&b, launch), Some(AppPhase::Background));
    until_weight(&b, launch, 10);
    // Otherwise systemd would bring back the old weight when it reads its files again.
    let folder = scope(b.app_pid(launch).unwrap());
    let unit = folder.file_name().unwrap().to_owned();
    let known = || {
        let args = ["--user", "show", "-p", "CPUWeight", "--value"];
        let out = Command::new("systemctl").args(args).arg(&unit).output();
        let out = String::from_utf8(out.unwrap().stdout).unwrap();
        out.trim().parse::<u64>().unwrap()
    };
    until(|| known() == 10);
    thread::sleep(SAVE * 2);
    assert_eq!(scope_of_app(&b, launch).is_frozen().unwrap(), Some(false));
    b.set_visible(launch, true).unwrap();
    assert_eq!(phase(&b, launch), Some(AppPhase::Running));
    until_weight(&b, launch, 100);
    until(|| known() == 100);
    // It does not answer, so that it has the time to print its first event.
    b.close_app(launch).unwrap();
    let (out, _) = b.take_app_output(launch);
    assert!(out.starts_with("Stop"), "{out}");

    // An update keeps the choice, but not if the app no longer asks for the right.
    let allowed = |b: &Broker| {
        let apps = b.state().unwrap().apps;
        apps[0].installed.as_ref().unwrap().allow_background
    };
    let update = b.update(home.pack("Player", 2, BACKGROUND, "")).unwrap();
    assert!(matches!(update, Update::Installed(_)) && allowed(&b));
    let offer = b.offer(home.pack("Player", 3, "", "")).unwrap();
    assert!(!offer.choices().allow_background);
    let mut choices = offer.choices().clone();
    choices.allow_background = true;
    let error = b.accept(offer, choices).unwrap_err().to_string();
    assert!(error.contains("background not declared"), "{error}");
    let needed = BACKGROUND.replace("optional", "needs");
    let offer = b.offer(home.pack("Other", 1, &needed, "")).unwrap();
    assert!(offer.choices().allow_background);
    let error = b.accept(offer, Choices::default()).unwrap_err().to_string();
    assert!(error.contains("background required"), "{error}");
}

#[test]
fn limits_of_an_app_are_kept_and_enforced() {
    let home = Home::new("b3-limits");
    home.with_app();
    let b = home.open();
    let app = install_background(&home, &b, "Player");
    let limits = |memory, threads, weight| {
        Some(AppLimits {
            memory,
            threads,
            weight,
            unread_ms: 30_000,
        })
    };
    let running = script(&b, app, &["hold"]);
    let of = |b: &Broker, launch| {
        ["memory.max", "pids.max", "cpu.weight"].map(|file| setting(b, launch, file))
    };
    assert_eq!(of(&b, running), [1 << 30, 64, 100]);
    assert!(b.set_limits(app, limits(1 << 20, 20, 7)).is_err());
    assert!(b.set_limits(99, limits(64 << 20, 20, 7)).is_err());
    b.set_limits(app, limits(64 << 20, 20, 7)).unwrap();
    until_weight(&b, running, 7);
    assert_eq!(of(&b, running), [1 << 30, 64, 7]);
    // In the background, the lower one counts.
    b.set_visible(running, false).unwrap();
    until_weight(&b, running, 7);
    b.set_limits(app, limits(64 << 20, 20, 50)).unwrap();
    until_weight(&b, running, 10);
    b.set_visible(running, true).unwrap();
    until_weight(&b, running, 50);
    drop(b);

    let b = home.open();
    let next = script(&b, app, &["hold"]);
    assert_eq!(of(&b, next), [64 << 20, 20, 50]);
    let hungry = script(&b, app, &["eat-memory"]);
    let exit = b.wait_exit(hungry, Duration::from_secs(8)).unwrap();
    assert_eq!(exit.unwrap().reason, ExitReason::OutOfMemory);
    assert_stopped(&b, hungry, ExitReason::OutOfMemory);
    assert_eq!(phase(&b, next), Some(AppPhase::Running));
    b.set_limits(app, None).unwrap();
    until_weight(&b, next, 100);
}

#[test]
fn a_visible_app_gets_ten_times_the_share_of_one_in_the_background() {
    let home = Home::new("b3-share");
    home.with_app();
    let b = home.open();
    let app = install_background(&home, &b, "Player");
    let apps = [(); 2].map(|()| script(&b, app, &["spin"]));
    let mut one: libc::cpu_set_t = unsafe { std::mem::zeroed() };
    unsafe { libc::CPU_SET(0, &mut one) };
    for launch in apps {
        until(|| phase(&b, launch) == Some(AppPhase::Running));
        // Every thread that can compute.
        let pid = innermost(b.app_pid(launch).unwrap());
        for thread in fs::read_dir(format!("/proc/{pid}/task")).unwrap() {
            let name = thread.unwrap().file_name();
            let tid = name.to_str().unwrap().parse().unwrap();
            let set = unsafe { libc::sched_setaffinity(tid, size_of_val(&one), &one) };
            assert_eq!(set, 0, "{}", io::Error::last_os_error());
        }
    }
    b.set_visible(apps[1], false).unwrap();
    let used = |launch| {
        let stat = fs::read_to_string(scope(b.app_pid(launch).unwrap()).join("cpu.stat"));
        let stat = stat.unwrap();
        let used = stat.lines().next().unwrap().strip_prefix("usage_usec ");
        used.unwrap().parse::<f64>().unwrap()
    };
    thread::sleep(SAVE);
    let before = apps.map(used);
    thread::sleep(Duration::from_secs(2));
    let after = apps.map(used);
    let ratio = (after[0] - before[0]) / (after[1] - before[1]);
    println!("1 to {ratio:.1}");
    assert!((8.0..12.5).contains(&ratio), "{ratio}");
}

/// Files that say how much memory is left, and that a small group waits for memory.
struct FakeMemory {
    paths: BrokerPaths,
}

impl FakeMemory {
    fn new(home: &Home, pressure: PathBuf) -> Self {
        let mut paths = Home::paths();
        paths.pressure_file = pressure;
        paths.meminfo_file = home.0.join("meminfo");
        let memory = Self { paths };
        memory.left(50);
        memory
    }
    fn left(&self, percent: u64) {
        let text = format!("MemTotal: 100 kB\nMemAvailable: {percent} kB\n");
        let new = self.paths.meminfo_file.with_extension("new");
        fs::write(&new, text).unwrap();
        fs::rename(new, &self.paths.meminfo_file).unwrap();
    }
}

fn wait_memory_needed(b: &Broker, launch: u64) -> Instant {
    let exit = b.wait_exit(launch, Duration::from_secs(8)).unwrap();
    assert_eq!(exit.expect("no exit").reason, ExitReason::MemoryNeeded);
    assert_stopped(b, launch, ExitReason::MemoryNeeded);
    Instant::now()
}

#[test]
fn memory_pressure_ends_the_apps_that_were_hidden_longest() {
    let home = Home::new("b3-pressure");
    home.with_app();
    let on = home.0.join("on");
    fs::write(&on, "").unwrap();
    let limits = Limits {
        memory_max_bytes: 64 << 20,
        ..Limits::APP_DEFAULT
    };
    let mut load = spawn_in_scope(
        &unique_unit_name("b3-pressure"),
        limits,
        Path::new(env!("CARGO_BIN_EXE_frt-b1-app")),
        &["--wait-for-memory".into(), on.clone().into()],
        &[],
        StdioMode::Null,
    )
    .unwrap();
    until(|| load.scope().is_some());
    let group = load.scope().unwrap().clone();
    let pressure = group.path().join("memory.pressure");
    let waited = || {
        let text = fs::read_to_string(&pressure).unwrap();
        let total = text.split_once("total=").unwrap().1.lines().next().unwrap();
        Duration::from_micros(total.parse().unwrap())
    };
    until(|| waited() > Duration::from_millis(100));
    fs::remove_file(&on).unwrap();
    // The kernel updates the total every 2 s, and the last wait can take 2 s.
    until(|| {
        let before = waited();
        thread::sleep(Duration::from_millis(2_500));
        waited() == before
    });

    let memory = FakeMemory::new(&home, pressure.clone());
    memory.left(7);
    let b = Broker::open_with(&home.0, memory.paths.clone(), Times::default(), None).unwrap();
    let player = install_background(&home, &b, "Player");
    let app = install(&b, home.pack("Reports", 1, "", ""));
    let [background, visible] = [player, app].map(|app| script(&b, app, &["hold"]));
    let [second, first, third] = [(); 3].map(|()| script(&b, app, &["hold"]));
    until(|| phase(&b, background) == Some(AppPhase::Running));
    b.set_visible(background, false).unwrap();
    // The broker runs in this process.
    let watched = || {
        let files = fs::read_dir("/proc/self/fd").unwrap();
        let mut files = files.filter_map(|f| fs::read_link(f.ok()?.path()).ok());
        files.any(|f| f == pressure)
    };
    assert!(!watched(), "nothing to end");
    for launch in [first, second, third] {
        freeze(&b, launch);
    }
    until(watched);
    let all_live = |launches: &[u64]| launches.iter().all(|&l| b.app_pid(l).is_some());
    let all = [first, second, third, background, visible];
    // Longer than two windows.
    let windows = Duration::from_millis(4_500);

    let before = waited();
    thread::sleep(windows);
    assert_eq!(waited(), before);
    assert!(all_live(&all), "ended without any pressure");

    // Pressure alone can come from a group that is over its own limit.
    memory.left(50);
    fs::write(&on, "").unwrap();
    thread::sleep(windows);
    assert!(
        waited() - before > Duration::from_millis(40),
        "{:?}",
        waited() - before
    );
    assert!(all_live(&all), "ended although much memory is left");

    memory.left(7);
    let one = wait_memory_needed(&b, first);
    assert!(all_live(&all[1..]));
    let two = wait_memory_needed(&b, second);
    memory.left(50);
    assert!(two - one > Duration::from_millis(1_500), "{:?}", two - one);
    thread::sleep(Duration::from_millis(2_500));
    assert!(all_live(&all[2..]));
    b.set_visible(third, true).unwrap();
    assert_eq!(phase(&b, third), Some(AppPhase::Running));
    until(|| !watched());
    drop(b);
    load.stop().unwrap();
}

#[test]
fn very_little_memory_ends_a_hidden_app_at_the_next_start_or_hiding() {
    let home = Home::new("b3-low");
    home.with_app();
    // Also without the file of the kernel for pressure.
    let memory = FakeMemory::new(&home, home.0.join("none"));
    let b = Broker::open_with(&home.0, memory.paths.clone(), Times::default(), None).unwrap();
    let app = install(&b, home.pack("Reports", 1, "", ""));
    let [first, second, third] = [(); 3].map(|()| script(&b, app, &["hold"]));
    for launch in [first, second] {
        freeze(&b, launch);
    }
    memory.left(5);
    let more = script(&b, app, &["hold"]);
    assert!(b.app_pid(first).is_some());
    memory.left(4);
    let last = script(&b, app, &["hold"]);
    wait_memory_needed(&b, first);
    assert!(b.app_pid(second).is_some());
    until(|| phase(&b, third) == Some(AppPhase::Running));
    b.set_visible(third, false).unwrap();
    wait_memory_needed(&b, second);
    assert_eq!(phase(&b, third), Some(AppPhase::Frozen));
    assert!([more, last].iter().all(|&l| b.app_pid(l).is_some()));
}

fn assert_stopped(b: &Broker, launch: u64, reason: ExitReason) {
    let stopped = AppStatus {
        phase: AppPhase::Stopped,
        reason: Some(reason),
    };
    assert_eq!(b.app_status(launch).unwrap(), Some(stopped));
    assert_eq!(b.app_statuses().unwrap()[&launch], stopped);
    assert_eq!(b.app_pid(launch), None);
}

fn crash(b: &Broker, launch: u64) -> u32 {
    let pid = b.app_pid(launch).unwrap();
    assert_eq!(unsafe { libc::kill(pid as i32, libc::SIGKILL) }, 0);
    pid
}

fn crash_and_restart(b: &Broker, launch: u64, expected: AppPhase) {
    let old = crash(b, launch);
    until(|| b.app_pid(launch).is_some_and(|pid| pid != old) && phase(b, launch) == Some(expected));
    assert_eq!(
        b.app_status(launch).unwrap().unwrap(),
        AppStatus {
            phase: expected,
            reason: None
        }
    );
}

#[test]
fn crashes_restart_the_same_launch_twice_with_the_current_package() {
    let home = Home::new("b3-restart");
    home.with_app();
    let b = home.open();
    let app = install(&b, home.pack("Reports", 1, "", ""));
    let mut events = b.events();
    let launch = script(&b, app, &["saving exit", "events 1"]);
    until(|| phase(&b, launch) == Some(AppPhase::Running));
    let old = b.launched_package(launch).unwrap().unwrap();
    crash_and_restart(&b, launch, AppPhase::Running);
    assert_eq!(b.launched_package(launch).unwrap(), Some(old));
    let update = b.update(home.pack("Reports", 2, "", "")).unwrap();
    assert!(matches!(update, Update::Installed(_)));
    let new = b.state().unwrap().apps[0]
        .installed
        .as_ref()
        .unwrap()
        .package_hash;
    assert_ne!(old, new);
    assert_eq!(b.launched_package(launch).unwrap(), Some(old));
    crash_and_restart(&b, launch, AppPhase::Running);
    assert_eq!(b.launched_package(launch).unwrap(), Some(new));
    crash(&b, launch);
    for _ in 0..3 {
        for phase in [
            AppPhase::Starting,
            AppPhase::Running,
            AppPhase::Stopping,
            AppPhase::Stopped,
        ] {
            let reason = (phase == AppPhase::Stopped).then_some(ExitReason::Crashed);
            assert_eq!(
                events.recv_timeout(Duration::from_secs(5)).unwrap(),
                AppEvent::Changed {
                    launch,
                    status: AppStatus { phase, reason }
                }
            );
        }
    }
    assert_stopped(&b, launch, ExitReason::Crashed);
    assert!(b.set_visible(launch, true).is_err());
    assert_eq!(events.try_recv(), Err(mpsc::TryRecvError::Empty));

    // The next explicit open has a fresh count. Piped output and arguments survive a restart.
    let next = script(&b, app, &["saving never", "events 1"]);
    assert_ne!(launch, next);
    crash_and_restart(&b, next, AppPhase::Running);
    b.close_app(next).unwrap();
    assert_stopped(&b, next, ExitReason::Closed);
    assert!(b.take_app_output(next).0.starts_with("Stop"));
}

#[test]
fn background_crashes_count_across_launches_in_a_rolling_minute() {
    use std::sync::{
        OnceLock,
        atomic::{AtomicU64, Ordering},
    };
    static SECOND: AtomicU64 = AtomicU64::new(0);
    static START: OnceLock<Instant> = OnceLock::new();
    let times = Times {
        crash_clock: || {
            *START.get_or_init(Instant::now) + Duration::from_secs(SECOND.load(Ordering::SeqCst))
        },
        ..Times::default()
    };
    let home = Home::new("b3-crash-window");
    home.with_app();
    let b = open_with(&home, times);
    let app = install_background(&home, &b, "Player");
    let [hidden, shown] = [(); 2].map(|()| script(&b, app, &["hold"]));
    b.set_visible(hidden, false).unwrap();
    crash_and_restart(&b, hidden, AppPhase::Background);
    until_weight(&b, hidden, 10);
    SECOND.store(30, Ordering::SeqCst);
    crash_and_restart(&b, shown, AppPhase::Running);
    SECOND.store(61, Ordering::SeqCst);
    crash_and_restart(&b, hidden, AppPhase::Background);
    SECOND.store(62, Ordering::SeqCst);
    crash(&b, shown);
    let exit = b.wait_exit(shown, Duration::from_secs(5)).unwrap().unwrap();
    assert_eq!(exit.reason, ExitReason::Crashed);
    assert_stopped(&b, shown, ExitReason::Crashed);
    assert_eq!(phase(&b, hidden), Some(AppPhase::Background));
}

#[test]
fn a_crash_during_suspend_waits_for_visibility_and_can_be_cancelled() {
    let home = Home::new("b3-crash-suspend");
    home.with_app();
    let b = home.open();
    let app = install(&b, home.pack("Reports", 1, "", ""));
    let launch = script(&b, app, &["saving never", "events 1", "exit 7"]);
    for show in [true, false] {
        until(|| phase(&b, launch) == Some(AppPhase::Running));
        b.set_visible(launch, false).unwrap();
        let exit = b
            .wait_exit(launch, Duration::from_secs(5))
            .unwrap()
            .unwrap();
        assert_eq!(exit.status.code(), Some(7));
        assert_stopped(&b, launch, ExitReason::Crashed);
        b.set_visible(launch, false).unwrap();
        assert_stopped(&b, launch, ExitReason::Crashed);
        if show {
            b.set_visible(launch, true).unwrap();
        } else {
            b.close_app(launch).unwrap();
            assert!(b.set_visible(launch, true).is_err());
            assert_stopped(&b, launch, ExitReason::Closed);
        }
    }
}

#[test]
fn visibility_and_close_during_a_restart_reach_the_new_process() {
    let home = Home::new("b3-restarting");
    home.with_app();
    let (tell, starting) = mpsc::channel();
    let (resume, wait) = mpsc::channel();
    let wait = Mutex::new(wait);
    let limit = Duration::from_secs(5);
    let hook = move |step| {
        if step == "app restarting" {
            tell.send(()).unwrap();
            wait.lock().unwrap().recv_timeout(limit).unwrap();
        }
    };
    let b = Broker::open_with(
        &home.0,
        Home::paths(),
        Times::default(),
        Some(Arc::new(hook)),
    )
    .unwrap();
    let app = install(&b, home.pack("Reports", 1, "", ""));
    let launch = script(&b, app, &["hold"]);
    let pause_restart = || {
        until(|| phase(&b, launch) == Some(AppPhase::Running));
        crash(&b, launch);
        starting.recv_timeout(limit).unwrap();
        assert_eq!(
            b.app_status(launch).unwrap().unwrap().phase,
            AppPhase::Starting
        );
    };
    pause_restart();
    b.set_visible(launch, false).unwrap();
    resume.send(()).unwrap();
    until(|| phase(&b, launch) == Some(AppPhase::Frozen));
    b.set_visible(launch, true).unwrap();
    pause_restart();
    thread::scope(|s| {
        let closing = s.spawn(|| b.close_app(launch));
        until(|| b.app_status(launch).unwrap().unwrap().reason == Some(ExitReason::Closed));
        resume.send(()).unwrap();
        closing.join().unwrap().unwrap();
    });
    assert_stopped(&b, launch, ExitReason::Closed);
    assert!(b.set_visible(launch, true).is_err());
    let flood = run(&b, app, &["--flood-syscalls"]);
    assert_eq!(
        b.wait_exit(flood, limit).unwrap().unwrap().reason,
        ExitReason::Flooded
    );
    assert_stopped(&b, flood, ExitReason::Flooded);
}

#[path = "b3/scenarios.rs"]
mod scenarios;
