//! Per-layer isolation tests inside `frt-broker` (`crates/frt-broker/tests/layers.rs`), verifying
//! each security layer (namespaces, mounts, Landlock, `PR_SET_MDWE`, seccomp, cgroups) on its own.

#![cfg(all(target_os = "linux", target_arch = "x86_64"))]

use std::ffi::OsString;
use std::fs;
use std::io;
use std::net::TcpListener;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use frt_sandbox::bpf::{DefaultAction, build_filter1, build_filter2};
use frt_sandbox::bwrap::{DEFAULT_BWRAP_PATH, append_minimal_base_mounts, append_namespace_args};
use frt_sandbox::landlock::{self, LandlockConfig};
use frt_sandbox::systemd::{StdioMode, spawn_in_scope, unique_unit_name};
use frt_sandbox::{Limits, Profile, apply_mdwe_for_profile, set_no_new_privs};

const STORE_HOST_BIN: &str = env!("CARGO_BIN_EXE_frt-store-host");

fn escape_bin() -> PathBuf {
    let p = Path::new(STORE_HOST_BIN)
        .parent()
        .expect("bin has parent")
        .join("frt-escape");
    assert!(p.is_file(), "frt-escape not found at {}", p.display());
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

#[test]
fn broker_layer_namespaces_alone() {
    let esc = escape_bin();
    let abs_name = format!("frt-blayer-ns-{}", std::process::id());
    let _abs = bind_abstract_unix_listener(&abs_name);
    let tcp = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = tcp.local_addr().unwrap().port();
    let host_pid = std::process::id();

    let mut args: Vec<OsString> = Vec::new();
    append_namespace_args(&mut args);
    args.extend([
        OsString::from("--ro-bind"),
        OsString::from("/"),
        OsString::from("/"),
        OsString::from("--proc"),
        OsString::from("/proc"),
        OsString::from("--"),
        esc.into_os_string(),
        OsString::from("--layer"),
        OsString::from("namespaces"),
        OsString::from("--host-pid"),
        OsString::from(host_pid.to_string()),
        OsString::from("--abstract-sock"),
        OsString::from(&abs_name),
        OsString::from("--host-tcp-port"),
        OsString::from(port.to_string()),
    ]);

    let out = Command::new(DEFAULT_BWRAP_PATH)
        .args(&args)
        .env("FRT_LAYER_SHOULD_CLEAR", "1")
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success() && stdout.contains("frt-escape [layer:namespaces]: OK"),
        "namespaces layer failed ({}): stdout={stdout} stderr={}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn broker_layer_mounts_alone() {
    let esc = escape_bin();
    let mut args: Vec<OsString> = vec![OsString::from("--unshare-user")];
    append_minimal_base_mounts(&mut args);
    args.extend([
        OsString::from("--dir"),
        OsString::from("/app"),
        OsString::from("--dir"),
        OsString::from("/app/bin"),
        OsString::from("--ro-bind"),
        esc.into_os_string(),
        OsString::from("/app/bin/app"),
        OsString::from("--remount-ro"),
        OsString::from("/"),
        OsString::from("--"),
        OsString::from("/app/bin/app"),
        OsString::from("--layer"),
        OsString::from("mounts"),
    ]);

    let out = Command::new(DEFAULT_BWRAP_PATH)
        .args(&args)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success() && stdout.contains("frt-escape [layer:mounts]: OK"),
        "mounts layer failed ({}): stdout={stdout} stderr={}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn broker_layer_landlock_alone() {
    let esc = escape_bin();
    let abs_name = format!("frt-blayer-ll-{}", std::process::id());
    let _abs = bind_abstract_unix_listener(&abs_name);
    let tcp = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = tcp.local_addr().unwrap().port();
    let host_pid = std::process::id();

    let tmp = PathBuf::from(format!("/var/tmp/frt-blayer-ll-{}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).unwrap();
    let probe = tmp.join("write_denied");

    let ll_cfg = LandlockConfig {
        profile: Profile::App,
        target_exe: esc.clone(),
        read_only_dirs: Vec::new(),
        read_write_dirs: Vec::new(),
        include_system_paths: true,
    };

    let mut cmd = Command::new(&esc);
    cmd.args([
        "--layer",
        "landlock",
        "--host-pid",
        &host_pid.to_string(),
        "--abstract-sock",
        &abs_name,
        "--host-tcp-port",
        &port.to_string(),
        "--host-write-probe",
        probe.to_str().unwrap(),
    ]);
    unsafe {
        cmd.pre_exec(move || {
            landlock::apply(&ll_cfg)?;
            Ok(())
        });
    }
    let out = cmd.output().unwrap();
    let _ = fs::remove_dir_all(&tmp);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success() && stdout.contains("frt-escape [layer:landlock]: OK"),
        "landlock layer failed ({}): stdout={stdout} stderr={}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn broker_layer_mdwe_alone() {
    let esc = escape_bin();
    let mut cmd = Command::new(&esc);
    cmd.args(["--layer", "mdwe"]);
    unsafe {
        cmd.pre_exec(|| {
            apply_mdwe_for_profile(Profile::App)?;
            Ok(())
        });
    }
    let out = cmd.output().unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success() && stdout.contains("frt-escape [layer:mdwe]: OK"),
        "mdwe layer failed ({}): stdout={stdout} stderr={}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn broker_layer_seccomp_alone() {
    let esc = escape_bin();
    let mut sv = [-1i32; 2];
    assert_eq!(
        unsafe {
            libc::socketpair(
                libc::AF_UNIX,
                libc::SOCK_SEQPACKET | libc::SOCK_CLOEXEC,
                0,
                sv.as_mut_ptr(),
            )
        },
        0
    );
    let _parent = unsafe { OwnedFd::from_raw_fd(sv[0]) };
    let child = unsafe { OwnedFd::from_raw_fd(sv[1]) };
    let child_fd = child.as_raw_fd();

    let f1 = build_filter1(Profile::App, DefaultAction::ErrnoEperm, true);
    let f2 = build_filter2(Profile::App);
    let host_pid = std::process::id();

    let mut cmd = Command::new(&esc);
    cmd.args([
        "--layer",
        "seccomp",
        "--host-pid",
        &host_pid.to_string(),
        "--channel-fd",
        "3",
    ]);
    unsafe {
        cmd.pre_exec(move || {
            if libc::dup2(child_fd, 3) < 0 {
                return Err(io::Error::last_os_error());
            }
            set_no_new_privs()?;
            f1.install(0)?;
            f2.install(0)?;
            Ok(())
        });
    }
    let out = cmd.output().unwrap();
    drop(child);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success() && stdout.contains("frt-escape [layer:seccomp]: OK"),
        "seccomp layer failed ({}): stdout={stdout} stderr={}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );

    for flag in ["--x32", "--int80"] {
        let f1 = build_filter1(Profile::App, DefaultAction::ErrnoEperm, false);
        let mut cmd = Command::new(&esc);
        cmd.arg(flag).stdin(Stdio::null());
        unsafe {
            cmd.pre_exec(move || {
                set_no_new_privs()?;
                f1.install(0)?;
                Ok(())
            });
        }
        let st = cmd.status().unwrap();
        assert_eq!(st.signal(), Some(libc::SIGSYS));
    }
}

#[test]
fn broker_layer_cgroups_alone() {
    let esc = escape_bin();
    let unit_t = unique_unit_name("blayer-tasks");
    let mut c_t = spawn_in_scope(
        &unit_t,
        Limits {
            memory_max_bytes: 128 * 1024 * 1024,
            tasks_max: 16,
            cpu_weight: 100,
        },
        &esc,
        &[OsString::from("--limit-threads")],
        &[],
        StdioMode::Piped,
    )
    .unwrap();
    assert!(c_t.wait().unwrap().success());

    let unit_m = unique_unit_name("blayer-mem");
    let mut c_m = spawn_in_scope(
        &unit_m,
        Limits {
            memory_max_bytes: 64 * 1024 * 1024,
            tasks_max: 16,
            cpu_weight: 100,
        },
        &esc,
        &[OsString::from("--limit-memory")],
        &[],
        StdioMode::Null,
    )
    .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    let st = loop {
        if let Some(s) = c_m.try_wait().unwrap() {
            break s;
        }
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(20));
    };
    assert!(!st.success());
    let _ = c_m.stop();
}
