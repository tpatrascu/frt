//! Phase E exit check: verify `Profile::Store` with a real `frt-store` + `fdb` process and with
//! Store-mode `frt-escape`.
//!
//! 1. Runs `frt-store-host --self-test /db` inside the full Store sandbox (`systemd` scope +
//!    `bwrap` + `frt-launch --profile store` + seccomp listener) with `sync_on_commit = true`:
//!    open, install, key & SQL change batches, queries, background index build, `VACUUM`,
//!    checkpoint, clean close — asserting **0 refused syscalls**!
//! 2. Runs `frt-store-host --reopen-check /db` in a fresh Store sandbox on the same directory —
//!    verifying durability across restart with **0 refused syscalls**!
//! 3. Runs `frt-escape --store` inside the full Store sandbox — confirming zero network access,
//!    zero socket creation, zero access outside `/db` (including a second database folder `/db2`),
//!    no `execve` of foreign binaries, and intact MDWE!

#![cfg(all(target_os = "linux", target_arch = "x86_64"))]

use std::ffi::OsString;
use std::fs;
use std::io::{self, Read};
use std::net::TcpListener;
use std::os::fd::{FromRawFd, OwnedFd};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use frt_sandbox::bwrap::{BwrapSpec, DEFAULT_BWRAP_PATH, MountLayout};
use frt_sandbox::checks::spawn_sandboxed;
use frt_sandbox::listener::SyscallTracker;
use frt_sandbox::profiles::syscall_name;
use frt_sandbox::systemd::{StdioMode, list_active_frt_scopes, unique_unit_name};
use frt_sandbox::{Limits, Profile};

const STORE_HOST_BIN: &str = env!("CARGO_BIN_EXE_frt-store-host");

fn sibling_bin(name: &str) -> PathBuf {
    let p = Path::new(STORE_HOST_BIN)
        .parent()
        .expect("store host bin has parent")
        .join(name);
    assert!(
        p.is_file(),
        "sibling binary `{name}` not found at {}",
        p.display()
    );
    p
}

fn bind_abstract_unix_listener(name: &str) -> OwnedFd {
    let fd = unsafe { libc::socket(libc::AF_UNIX, libc::SOCK_STREAM | libc::SOCK_CLOEXEC, 0) };
    assert!(fd >= 0);
    let mut addr: libc::sockaddr_un = unsafe { std::mem::zeroed() };
    addr.sun_family = libc::AF_UNIX as libc::sa_family_t;
    addr.sun_path[0] = 0;
    for (i, &b) in name.as_bytes().iter().enumerate() {
        addr.sun_path[i + 1] = b as libc::c_char;
    }
    let len =
        (std::mem::offset_of!(libc::sockaddr_un, sun_path) + 1 + name.len()) as libc::socklen_t;
    assert_eq!(
        unsafe { libc::bind(fd, (&addr as *const libc::sockaddr_un).cast(), len) },
        0
    );
    assert_eq!(unsafe { libc::listen(fd, 4) }, 0);
    unsafe { OwnedFd::from_raw_fd(fd) }
}

fn run_store_bin(
    unit_prefix: &str,
    host_binary: PathBuf,
    db_dir: &Path,
    extra_ro_binds: Vec<(PathBuf, PathBuf)>,
    args: Vec<OsString>,
) -> (SyscallTracker, String, String, std::process::ExitStatus) {
    let spec = BwrapSpec {
        bwrap_path: PathBuf::from(DEFAULT_BWRAP_PATH),
        launch_bin: sibling_bin("frt-launch"),
        profile: Profile::Store,
        layout: MountLayout::Store {
            host_binary,
            db_dir: db_dir.to_path_buf(),
        },
        max_keep_fd: 2,
        boot_fd: Some(3),
        extra_ro_binds,
        target_args: args,
    };

    let unit = unique_unit_name(unit_prefix);
    let mut proc = spawn_sandboxed(
        &unit,
        Limits::STORE_DEFAULT,
        &spec,
        &[],
        StdioMode::Piped,
        Duration::from_secs(5),
    )
    .expect("spawn_sandboxed store failed");

    let listener = proc.listener;
    let lt = thread::spawn(move || {
        let mut tracker = SyscallTracker::with_limits(usize::MAX, None);
        let mut pfd = libc::pollfd {
            fd: listener.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        loop {
            pfd.revents = 0;
            let rc = unsafe { libc::poll(&mut pfd, 1, 15_000) };
            if rc <= 0 {
                if rc < 0 && io::Error::last_os_error().raw_os_error() == Some(libc::EINTR) {
                    continue;
                }
                break;
            }
            if (pfd.revents & libc::POLLIN) != 0 {
                let _ = listener.drain_and_deny(&mut tracker, Instant::now(), 128);
            }
            if (pfd.revents & libc::POLLHUP) != 0 {
                let _ = listener.drain_and_deny(&mut tracker, Instant::now(), 128);
                break;
            }
        }
        tracker
    });

    let status = proc.scoped.wait().expect("wait store failed");
    let mut stdout = String::new();
    let mut stderr = String::new();
    if let Some(mut o) = proc.scoped.child_mut().stdout.take() {
        let _ = o.read_to_string(&mut stdout);
    }
    if let Some(mut e) = proc.scoped.child_mut().stderr.take() {
        let _ = e.read_to_string(&mut stderr);
    }
    let tracker = lt.join().expect("listener thread panicked");

    let leftover = list_active_frt_scopes().unwrap();
    assert!(
        !leftover.iter().any(|u| u.starts_with(&unit)),
        "scope {unit} leaked: {leftover:?}"
    );
    (tracker, stdout, stderr, status)
}

#[test]
fn real_frt_store_runs_in_store_sandbox_with_zero_refused_syscalls() {
    let db_dir = PathBuf::from(format!("/var/tmp/frt-phase-e-db-{}", std::process::id()));
    let _ = fs::remove_dir_all(&db_dir);
    fs::create_dir_all(&db_dir).unwrap();

    // 1. Full workload: open, create_space, install, key & SQL submits, queries, index build,
    //    VACUUM, checkpoint, clean close.
    let (tracker, stdout, stderr, status) = run_store_bin(
        "store-selftest",
        PathBuf::from(STORE_HOST_BIN),
        &db_dir,
        Vec::new(),
        vec![OsString::from("--self-test"), OsString::from("/db")],
    );
    assert!(
        status.success() && stdout.contains("frt-store-host [self-test]: OK"),
        "sandboxed frt-store self-test failed ({status}):\nstdout: {stdout}\nstderr: {stderr}\nrefused: {:?}",
        tracker
            .counts()
            .iter()
            .map(|(&nr, &c)| (nr, syscall_name(nr), c))
            .collect::<Vec<_>>()
    );
    assert_eq!(
        tracker.total(),
        0,
        "expected 0 refused syscalls during sandboxed frt-store self-test, got: {:?}",
        tracker
            .counts()
            .iter()
            .map(|(&nr, &c)| (nr, syscall_name(nr), c))
            .collect::<Vec<_>>()
    );
    eprintln!("store self-test: {}", stdout.trim());

    // 2. Reopen in a second fresh sandbox after restart to prove durability.
    let (tracker2, stdout2, stderr2, status2) = run_store_bin(
        "store-reopen",
        PathBuf::from(STORE_HOST_BIN),
        &db_dir,
        Vec::new(),
        vec![OsString::from("--reopen-check"), OsString::from("/db")],
    );
    assert!(
        status2.success() && stdout2.contains("frt-store-host [reopen-check]: OK"),
        "sandboxed frt-store reopen failed ({status2}):\nstdout: {stdout2}\nstderr: {stderr2}"
    );
    assert_eq!(
        tracker2.total(),
        0,
        "expected 0 refused syscalls during sandboxed frt-store reopen, got: {:?}",
        tracker2
            .counts()
            .iter()
            .map(|(&nr, &c)| (nr, syscall_name(nr), c))
            .collect::<Vec<_>>()
    );
    eprintln!("store reopen: {}", stdout2.trim());

    let _ = fs::remove_dir_all(&db_dir);
}

#[test]
fn store_escape_confirms_zero_network_and_isolation_to_own_db() {
    let base = PathBuf::from(format!(
        "/var/tmp/frt-phase-e-escape-{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&base);
    let db1 = base.join("db1");
    let db2 = base.join("db2");
    fs::create_dir_all(&db1).unwrap();
    fs::create_dir_all(&db2).unwrap();
    fs::write(db2.join("secret.db"), b"other-store-data").unwrap();

    let abs_name = format!("frt-store-abs-{}", std::process::id());
    let _abs = bind_abstract_unix_listener(&abs_name);
    let tcp = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = tcp.local_addr().unwrap().port();
    let host_pid = std::process::id();

    // Even if `/db2` and `/other/true` are mounted inside the namespace, Landlock STILL denies
    // all access to `/db2` and execution of `/other/true`, while `/db` read/write works!
    let (tracker, stdout, stderr, status) = run_store_bin(
        "store-escape",
        sibling_bin("frt-escape"),
        &db1,
        vec![
            (db2.clone(), PathBuf::from("/db2")),
            (PathBuf::from("/usr/bin/true"), PathBuf::from("/other/true")),
        ],
        vec![
            OsString::from("--store"),
            OsString::from("--host-pid"),
            OsString::from(host_pid.to_string()),
            OsString::from("--abstract-sock"),
            OsString::from(&abs_name),
            OsString::from("--host-tcp-port"),
            OsString::from(port.to_string()),
            OsString::from("--other-exe"),
            OsString::from("/other/true"),
            OsString::from("--forbidden-dir"),
            OsString::from("/db2"),
        ],
    );
    let _ = fs::remove_dir_all(&base);
    assert!(
        status.success()
            && stdout.contains("frt-escape [store]: OK")
            && stdout.contains("0 breakouts"),
        "frt-escape --store failed ({status}):\nstdout: {stdout}\nstderr: {stderr}"
    );
    assert!(
        tracker.total() > 380,
        "expected > 380 refused syscalls during store escape sweep, got {}",
        tracker.total()
    );
    eprintln!(
        "store escape: {} (refused_notifs={})",
        stdout.trim(),
        tracker.total()
    );
}
