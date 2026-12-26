//! Step B3 with real processes: exits, and a loop that never spins.
#![cfg(all(target_os = "linux", target_arch = "x86_64"))]

mod common;
use common::*;
use frt_broker::{AppEntry, Broker, ExitReason, FixedConfig, Times, proto::GrantUntil};
use frt_package::format_hex_32;
use frt_sandbox::{Scope, systemd::StdioMode};
use std::{
    fs,
    path::PathBuf,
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
