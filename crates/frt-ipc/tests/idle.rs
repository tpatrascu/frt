//! An idle service and app with open channels use 0 ns processor time and 0 wakeups.
//!
//! Uses the `/proc/self/task` check from `crates/frt-store/tests/idle.rs`, tracking every thread
//! spawned inside the process (excluding only the current test thread and, when running under
//! libtest's multi-threaded runner, the main libtest watchdog thread that wakes at 60 s to print
//! "has been running for over 60 seconds").

use std::collections::BTreeMap;
use std::time::Duration;

use frt_ipc::{
    AppLoop, ChannelId, ChannelMode, ChannelPair, ClientTransport, HandleSet, IncomingCall,
    ServiceConfig, ServiceContext, ServiceHandler, ServiceLoop,
};

struct EchoService;

impl ServiceHandler for EchoService {
    fn on_call(&mut self, channel: ChannelId, call: IncomingCall, ctx: &mut ServiceContext<'_>) {
        let _ = ctx.reply_final(channel, call.call_id, &call.payload, HandleSet::new());
    }
}

/// CPU time and voluntary context switches for each background thread (`tid -> (comm, cpu, sleeps)`).
fn thread_usage() -> BTreeMap<u32, (String, Duration, u64)> {
    let mut out = BTreeMap::new();
    let me = std::fs::read_link("/proc/thread-self")
        .unwrap()
        .file_name()
        .unwrap()
        .to_string_lossy()
        .parse::<u32>()
        .unwrap();
    let pid = std::process::id();
    for entry in std::fs::read_dir("/proc/self/task").unwrap() {
        let path = entry.unwrap().path();
        let tid: u32 = path.file_name().unwrap().to_string_lossy().parse().unwrap();
        // Skip the test runner's current thread and (if separate) the libtest main watchdog thread.
        if tid == me || tid == pid {
            continue;
        }
        let comm = std::fs::read_to_string(path.join("comm"))
            .unwrap()
            .trim()
            .to_owned();
        let sched = std::fs::read_to_string(path.join("schedstat")).unwrap();
        let cpu = Duration::from_nanos(sched.split(' ').next().unwrap().parse::<u64>().unwrap());
        let status = std::fs::read_to_string(path.join("status")).unwrap();
        let line = status
            .lines()
            .find(|line| line.starts_with("voluntary_ctxt"));
        let sleeps = line
            .unwrap()
            .split_whitespace()
            .last()
            .unwrap()
            .parse::<u64>()
            .unwrap();
        out.insert(tid, (comm, cpu, sleeps));
    }
    out
}

fn check(duration: Duration) {
    let service = ServiceLoop::spawn(ServiceConfig::new(1), EchoService).unwrap();
    let app = AppLoop::spawn(|| {}).unwrap();

    // Open 20 channels and warm them up with handshakes + echo calls.
    let mut channels = Vec::new();
    for i in 0..20u32 {
        let (srv_sock, app_sock) = ChannelPair::service_to_app().unwrap();
        service.add_channel(srv_sock, ChannelMode::ServiceToApp);
        let ch = app.add_channel(app_sock, 1, ChannelMode::AppToService);
        assert_eq!(ch.wait_handshake(), Ok(1));
        let (reply, _) = ch
            .call_unary(0, i.to_le_bytes().to_vec(), HandleSet::new())
            .unwrap();
        assert_eq!(reply, i.to_le_bytes());
        channels.push(ch);
    }

    // Let both epoll threads settle into blocking `epoll_wait(..., -1)`.
    std::thread::sleep(Duration::from_millis(100));
    let before = thread_usage();
    assert!(
        before.values().any(|(c, _, _)| c == "frt-ipc-service"),
        "missing service thread in {before:?}"
    );
    assert!(
        before.values().any(|(c, _, _)| c == "frt-ipc-app"),
        "missing app thread in {before:?}"
    );
    std::thread::sleep(duration);
    let after = thread_usage();
    assert_eq!(
        after, before,
        "idle service/app woke up or used CPU: before={before:?}, after={after:?}"
    );

    drop(channels);
    app.shutdown();
    service.shutdown();
}

#[test]
fn idle_service_and_app_do_nothing() {
    check(Duration::from_secs(3));
}

#[test]
#[ignore = "slow"]
fn idle_service_and_app_do_nothing_for_a_minute() {
    check(Duration::from_secs(60));
}
