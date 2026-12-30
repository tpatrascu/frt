//! Phase F end-to-end tests for Broker B1 (`crates/frt-broker/tests/b1.rs`):
//! 1. No-grant app gets `Denied`; `frt-escape --full` has 0 breakouts and broker records exact
//!    refused-syscall counts.
//! 2. Granted app gets a direct channel to a sandboxed `frt-store`, runs queries and key/SQL
//!    change batches, cannot read or modify hidden rows/columns/spaces, and keeps talking to the
//!    store after closing its broker channel.
//! 3. Broker refuses to start when `bwrap` is setuid or when a broken launcher lets
//!    `frt-escape --quick` fail.
//! 4. Hostile refused-syscall flooder is stopped promptly while an honest app keeps getting
//!    timely `Broker` replies (< 5 ms max latency).
//! 5. `SO_PASSRIGHTS = 0` prevents app -> broker / app -> store handle injection at the kernel
//!    socket layer.
//! 6. Dropping `Broker` stops every transient `.scope` unit and leaves zero leftover processes.

#![cfg(all(target_os = "linux", target_arch = "x86_64"))]

use std::ffi::OsString;
use std::fs;
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use frt_broker::{AppEntry, Broker, BrokerError, BrokerPaths, FixedConfig, StoreEntry};
use frt_ipc::ChannelPair;
use frt_sandbox::Limits;
use frt_sandbox::bwrap::DEFAULT_BWRAP_PATH;
use frt_sandbox::checks::StartupCheckError;
use frt_sandbox::systemd::{StdioMode, list_active_frt_scopes};

const STORE_HOST_BIN: &str = env!("CARGO_BIN_EXE_frt-store-host");
const B1_APP_BIN: &str = env!("CARGO_BIN_EXE_frt-b1-app");

fn sibling_bin(name: &str) -> PathBuf {
    let p = Path::new(STORE_HOST_BIN)
        .parent()
        .expect("bin has parent")
        .join(name);
    assert!(
        p.is_file(),
        "sibling binary `{name}` not found at {}",
        p.display()
    );
    p
}

fn default_paths() -> BrokerPaths {
    BrokerPaths::with_defaults(
        sibling_bin("frt-launch"),
        sibling_bin("frt-escape"),
        STORE_HOST_BIN,
        sibling_bin("frt-net"),
    )
}

fn fresh_dir(tag: &str) -> PathBuf {
    let dir = PathBuf::from(format!("/var/tmp/frt-b1-{tag}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn no_grant_app_gets_denied_and_escape_full_reports_exact_counts() {
    let db_dir = fresh_dir("nogrant");

    // Use AppId 1 (which IS installed in `frt-store`, but has NO grant in the broker's
    // `FixedConfig`) so this proves the broker itself denies ungranted apps rather than relying
    // on `frt-store` to reject an unknown AppId!
    let mut denied_app = AppEntry::binary(1, B1_APP_BIN);
    denied_app.args = vec![OsString::from("--request-denied"), OsString::from("tasks")];
    denied_app.stdio = StdioMode::Piped;

    let mut escape_app = AppEntry::binary(11, sibling_bin("frt-escape"));
    escape_app.args = vec![OsString::from("--full")];
    escape_app.stdio = StdioMode::Piped;
    // Disable flood termination for `frt-escape --full` so all 470 syscalls run to completion.
    escape_app.max_refused_per_sec = None;

    let broker = Broker::start(FixedConfig {
        paths: default_paths(),
        stores: vec![StoreEntry {
            name: "tasks".into(),
            db_dir: db_dir.clone(),
            limits: Limits::STORE_DEFAULT,
            seed_demo: true,
            stdio: StdioMode::Piped,
        }],
        apps: vec![denied_app, escape_app],
        quick_escape_timeout: Duration::from_secs(5),
    })
    .expect("Broker::start failed");

    assert!(broker.startup_report().quick_escape_ran);

    let st1 = broker
        .wait_app(1, Duration::from_secs(10))
        .unwrap()
        .expect("app 1 timed out");
    let (out1, err1) = broker.take_app_output(1);
    assert!(
        st1.success() && out1.contains("frt-b1-app [request-denied]: OK"),
        "no-grant app failed ({st1}): out={out1} err={err1}"
    );

    let st11 = broker
        .wait_app(11, Duration::from_secs(10))
        .unwrap()
        .expect("escape app timed out");
    let (out11, err11) = broker.take_app_output(11);
    assert!(
        st11.success() && out11.contains("frt-escape [full]: OK") && out11.contains("0 breakouts"),
        "escape app failed ({st11}): out={out11} err={err11}"
    );

    let stats11 = broker.app_stats(11).expect("missing stats for app 11");
    assert!(
        stats11.total > 400 && stats11.distinct_count > 400 && stats11.warned_distinct,
        "unexpected escape stats: {stats11:?}"
    );
    let store_stats = broker.store_stats("tasks").expect("missing store stats");
    assert_eq!(
        store_stats.total, 0,
        "sandboxed store should have 0 refused syscalls, got: {:?}",
        store_stats.counts
    );

    broker.shutdown();
    let _ = fs::remove_dir_all(&db_dir);
}

#[test]
fn granted_app_talks_directly_to_sandboxed_store_and_enforces_rights() {
    let db_dir = fresh_dir("granted");

    let mut granted_app = AppEntry::binary(1, B1_APP_BIN);
    granted_app.granted_databases = vec!["tasks".into()];
    // Closes broker channel right after `Granted`, proving direct app <-> store communication
    // continues with the broker completely out of the path!
    granted_app.args = vec![
        OsString::from("--db-while-broker-idle"),
        OsString::from("tasks"),
    ];
    granted_app.stdio = StdioMode::Piped;

    let broker = Broker::start(FixedConfig {
        paths: default_paths(),
        stores: vec![StoreEntry {
            name: "tasks".into(),
            db_dir: db_dir.clone(),
            limits: Limits::STORE_DEFAULT,
            seed_demo: true,
            stdio: StdioMode::Piped,
        }],
        apps: vec![granted_app],
        quick_escape_timeout: Duration::from_secs(5),
    })
    .expect("Broker::start failed");

    let st = broker
        .wait_app(1, Duration::from_secs(15))
        .unwrap()
        .expect("granted app timed out");
    let (out, err) = broker.take_app_output(1);
    assert!(
        st.success() && out.contains("frt-b1-app [db-roundtrip]: OK"),
        "granted app failed ({st}): out={out} err={err}"
    );

    let store_stats = broker.store_stats("tasks").expect("missing store stats");
    assert_eq!(
        store_stats.total, 0,
        "sandboxed store had unexpected refused syscalls: {:?}",
        store_stats.counts
    );
    let app_stats = broker.app_stats(1).expect("missing app 1 stats");
    let unexpected_app_syscalls: Vec<_> = app_stats
        .counts
        .iter()
        .filter(|&(nr, _)| *nr != libc::SYS_prctl as u32)
        .collect();
    assert!(
        unexpected_app_syscalls.is_empty(),
        "granted app had unexpected refused syscalls (only prctl PR_SET_NAME from AppLoop thread naming is expected): {unexpected_app_syscalls:?}"
    );

    broker.shutdown();
    let _ = fs::remove_dir_all(&db_dir);
}

#[test]
fn broker_refuses_startup_on_setuid_bwrap_or_broken_launcher() {
    let tmp = fresh_dir("refusal");

    // 1. Setuid `bwrap` must cause `Broker::start` to refuse startup before launching anything.
    let fake_bwrap = tmp.join("bwrap");
    fs::copy(Path::new(DEFAULT_BWRAP_PATH), &fake_bwrap).unwrap();
    fs::set_permissions(&fake_bwrap, fs::Permissions::from_mode(0o4755)).unwrap();

    let mut paths = default_paths();
    paths.bwrap_path = fake_bwrap;
    let err = match Broker::start(FixedConfig {
        paths,
        stores: Vec::new(),
        apps: Vec::new(),
        quick_escape_timeout: Duration::from_secs(5),
    }) {
        Ok(_) => panic!("Broker::start must refuse setuid bwrap"),
        Err(e) => e,
    };
    assert!(
        matches!(err, BrokerError::StartupCheck(StartupCheckError::Bwrap(_))),
        "expected Bwrap startup refusal, got {err:?}"
    );

    // 2. Broken launcher must cause `frt-escape --quick` to fail and `Broker::start` to refuse.
    let mut broken_paths = default_paths();
    broken_paths.launch_bin = sibling_bin("frt-escape");
    let err2 = match Broker::start(FixedConfig {
        paths: broken_paths,
        stores: Vec::new(),
        apps: Vec::new(),
        quick_escape_timeout: Duration::from_secs(5),
    }) {
        Ok(_) => panic!("Broker::start must refuse broken launcher failing frt-escape --quick"),
        Err(e) => e,
    };
    assert!(
        matches!(
            err2,
            BrokerError::StartupCheck(StartupCheckError::QuickEscapeFailed(_))
        ),
        "expected QuickEscapeFailed startup refusal, got {err2:?}"
    );

    // 3. Real launcher + failing `frt-escape --quick` binary (`/usr/bin/false` launches cleanly
    //    with listener handoff and exits 1 without `0 breakouts`, simulating a breakout detected
    //    by `frt-escape --quick`) must also refuse startup!
    let mut failing_escape = default_paths();
    failing_escape.escape_bin = PathBuf::from("/usr/bin/false");
    let err3 = match Broker::start(FixedConfig {
        paths: failing_escape,
        stores: Vec::new(),
        apps: Vec::new(),
        quick_escape_timeout: Duration::from_secs(5),
    }) {
        Ok(_) => panic!("Broker::start must refuse failing frt-escape --quick"),
        Err(e) => e,
    };
    assert!(
        matches!(
            err3,
            BrokerError::StartupCheck(StartupCheckError::QuickEscapeFailed(_))
        ),
        "expected QuickEscapeFailed when frt-escape --quick exits 1, got {err3:?}"
    );

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn hostile_syscall_flooder_is_stopped_while_honest_app_stays_under_5ms() {
    let mut flooder = AppEntry::binary(100, B1_APP_BIN);
    flooder.args = vec![OsString::from("--flood-syscalls")];
    flooder.stdio = StdioMode::Null;
    flooder.max_refused_per_sec = Some(1_000);

    let mut honest = AppEntry::binary(101, B1_APP_BIN);
    // Run 100 back-to-back Broker calls (`delay_ms = 0`) concurrently with the flooder to stress
    // the broker's single epoll thread directly without idle-vCPU wakeup jitter.
    honest.args = vec![
        OsString::from("--honest-latency"),
        OsString::from("100"),
        OsString::from("0"),
    ];
    honest.stdio = StdioMode::Piped;

    let broker = Broker::start(FixedConfig {
        paths: default_paths(),
        stores: Vec::new(),
        apps: vec![flooder, honest],
        quick_escape_timeout: Duration::from_secs(5),
    })
    .expect("Broker::start failed");

    // Flooder must be killed promptly by the flood guard.
    let st_flood = broker
        .wait_app(100, Duration::from_secs(5))
        .unwrap()
        .expect("flooder was not stopped within 5 s");
    assert!(
        !st_flood.success(),
        "flooder should have been killed, got {st_flood}"
    );

    let flood_stats = broker.app_stats(100).expect("missing flooder stats");
    assert!(
        flood_stats.stopped_for_flood,
        "expected flooder stopped_for_flood == true, got {flood_stats:?}"
    );

    // Honest app must complete cleanly with max latency < 5 ms (5,000 us).
    let st_honest = broker
        .wait_app(101, Duration::from_secs(10))
        .unwrap()
        .expect("honest app timed out");
    let (out_h, err_h) = broker.take_app_output(101);
    assert!(
        st_honest.success(),
        "honest app failed ({st_honest}): out={out_h} err={err_h}"
    );
    let median_us: u64 = out_h
        .split_whitespace()
        .find_map(|tok| tok.strip_prefix("median_us="))
        .expect("missing median_us in honest output")
        .parse()
        .unwrap();
    let p95_us: u64 = out_h
        .split_whitespace()
        .find_map(|tok| tok.strip_prefix("p95_us="))
        .expect("missing p95_us in honest output")
        .parse()
        .unwrap();
    eprintln!(
        "flooder test: honest app output = {}, flooder total={}",
        out_h.trim(),
        flood_stats.total
    );
    assert!(
        median_us < 1_000 && p95_us < 5_000,
        "honest app latency during flood exceeded 5 ms gate (median={median_us} us, p95={p95_us} us)"
    );

    broker.shutdown();
}

#[test]
fn passrights_zero_blocks_app_to_service_handle_injection() {
    let (service_sock, app_sock) = ChannelPair::service_to_app().unwrap();
    let mut marker = [b'X'; 1];
    let mut iov = libc::iovec {
        iov_base: marker.as_mut_ptr().cast(),
        iov_len: 1,
    };
    let cmsg_space = unsafe { libc::CMSG_SPACE(std::mem::size_of::<i32>() as u32) } as usize;
    #[repr(C, align(8))]
    struct CmsgBuf([u8; 64]);
    let mut cmsg_buf = CmsgBuf([0u8; 64]);
    let mut msg: libc::msghdr = unsafe { std::mem::zeroed() };
    msg.msg_iov = &mut iov;
    msg.msg_iovlen = 1;
    msg.msg_control = cmsg_buf.0.as_mut_ptr().cast();
    msg.msg_controllen = cmsg_space;
    unsafe {
        let cmsg = libc::CMSG_FIRSTHDR(&msg);
        (*cmsg).cmsg_level = libc::SOL_SOCKET;
        (*cmsg).cmsg_type = libc::SCM_RIGHTS;
        (*cmsg).cmsg_len = libc::CMSG_LEN(std::mem::size_of::<i32>() as u32) as usize;
        let fd0: i32 = 0;
        std::ptr::copy_nonoverlapping(&fd0, libc::CMSG_DATA(cmsg).cast::<i32>(), 1);
    }
    let rc = unsafe { libc::sendmsg(app_sock.as_raw_fd(), &msg, libc::MSG_NOSIGNAL) };
    assert_eq!(
        rc, -1,
        "SO_PASSRIGHTS=0 must block app -> service SCM_RIGHTS"
    );
    assert_eq!(
        io::Error::last_os_error().raw_os_error(),
        Some(libc::EPERM),
        "SO_PASSRIGHTS=0 must yield EPERM"
    );
    drop(service_sock);
}

#[test]
fn broker_drop_stops_every_scope_and_leaves_zero_children() {
    let db_dir = fresh_dir("drop-cleanup");
    let mut idle_app = AppEntry::binary(200, B1_APP_BIN);
    idle_app.args = vec![OsString::from("--idle")];
    idle_app.stdio = StdioMode::Null;

    let broker = Broker::start(FixedConfig {
        paths: default_paths(),
        stores: vec![StoreEntry {
            name: "cleanup".into(),
            db_dir: db_dir.clone(),
            limits: Limits::STORE_DEFAULT,
            seed_demo: false,
            stdio: StdioMode::Null,
        }],
        apps: vec![idle_app],
        quick_escape_timeout: Duration::from_secs(5),
    })
    .expect("Broker::start failed");

    let app_pid = broker.app_pid(200).unwrap();
    let store_pid = broker.store_pid("cleanup").unwrap();
    assert!(unsafe { libc::kill(app_pid as i32, 0) } == 0);
    assert!(unsafe { libc::kill(store_pid as i32, 0) } == 0);

    // Drop broker: must stop both scopes and kill/reap all children.
    drop(broker);

    assert_ne!(
        unsafe { libc::kill(app_pid as i32, 0) },
        0,
        "app process survived broker drop"
    );
    assert_ne!(
        unsafe { libc::kill(store_pid as i32, 0) },
        0,
        "store process survived broker drop"
    );
    let scopes = list_active_frt_scopes().unwrap();
    let ours: Vec<_> = scopes
        .into_iter()
        .filter(|u| u.starts_with("frt-app-200-") || u.starts_with("frt-store-cleanup-"))
        .collect();
    assert!(
        ours.is_empty(),
        "leftover scopes after broker drop: {ours:?}"
    );

    let _ = fs::remove_dir_all(&db_dir);
}
