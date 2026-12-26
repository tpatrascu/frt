//! Single-layer isolation tests (Phase D): proves EVERY security layer independently holds
//! without relying on the other layers to mask a regression.
//!
//! Each test invokes the real production code in `frt-sandbox` for that layer alone:
//! 1. **Namespaces alone** (`bwrap::append_namespace_args`, full host `/` mounted, no Landlock/MDWE/seccomp)
//! 2. **Mounts alone** (`bwrap::append_minimal_base_mounts`, no net/pid/userns-disable, no Landlock/MDWE/seccomp)
//! 3. **Landlock alone** (`landlock::apply`, no bwrap/MDWE/seccomp)
//! 4. **`PR_SET_MDWE` alone** (`frt_sandbox::enable_mdwe`, no bwrap/Landlock/seccomp)
//! 5. **Seccomp alone** (`bpf::build_filter1` + `build_filter2`, no bwrap/Landlock/MDWE)
//! 6. **Cgroups alone** (`systemd::spawn_in_scope`, no bwrap/Landlock/MDWE/seccomp)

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

const FRT_ESCAPE_BIN: &str = env!("CARGO_BIN_EXE_frt-escape");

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
fn layer_namespaces_alone() {
    let abs_name = format!("frt-layer-ns-{}", std::process::id());
    let _abs = bind_abstract_unix_listener(&abs_name);
    let tcp = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = tcp.local_addr().unwrap().port();
    let host_pid = std::process::id();

    // Uses the EXACT production `append_namespace_args`, while mounting the entire host root
    // (`--ro-bind / /` + `--proc /proc`) and skipping Landlock, MDWE, and seccomp.
    let mut args: Vec<OsString> = Vec::new();
    append_namespace_args(&mut args);
    for s in [
        "--ro-bind",
        "/",
        "/",
        "--proc",
        "/proc",
        "--",
        FRT_ESCAPE_BIN,
        "--layer",
        "namespaces",
        "--host-pid",
        &host_pid.to_string(),
        "--abstract-sock",
        &abs_name,
        "--host-tcp-port",
        &port.to_string(),
    ] {
        args.push(OsString::from(s));
    }

    let out = Command::new(DEFAULT_BWRAP_PATH)
        .args(&args)
        .env("FRT_LAYER_SHOULD_CLEAR", "1")
        .output()
        .expect("run bwrap namespaces layer test failed");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success() && stdout.contains("frt-escape [layer:namespaces]: OK"),
        "namespaces-alone layer failed ({}):\nstdout: {stdout}\nstderr: {}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn layer_mounts_alone() {
    // Uses the EXACT production `append_minimal_base_mounts`, with only `--unshare-user` (needed
    // by unprivileged bwrap to create a mount namespace) and NO net/pid/disable-userns/Landlock/
    // MDWE/seccomp!
    let mut args: Vec<OsString> = vec![OsString::from("--unshare-user")];
    append_minimal_base_mounts(&mut args);
    for s in [
        "--dir",
        "/app",
        "--dir",
        "/app/bin",
        "--ro-bind",
        FRT_ESCAPE_BIN,
        "/app/bin/app",
        "--remount-ro",
        "/",
        "--",
        "/app/bin/app",
        "--layer",
        "mounts",
    ] {
        args.push(OsString::from(s));
    }

    let out = Command::new(DEFAULT_BWRAP_PATH)
        .args(&args)
        .output()
        .expect("run bwrap mounts layer test failed");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success() && stdout.contains("frt-escape [layer:mounts]: OK"),
        "mounts-alone layer failed ({}):\nstdout: {stdout}\nstderr: {}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn layer_landlock_alone() {
    let abs_name = format!("frt-layer-ll-{}", std::process::id());
    let _abs = bind_abstract_unix_listener(&abs_name);
    let tcp = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = tcp.local_addr().unwrap().port();
    let host_pid = std::process::id();

    let tmp_dir = PathBuf::from(format!("/var/tmp/frt-layer-ll-{}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp_dir);
    fs::create_dir_all(&tmp_dir).unwrap();
    let write_probe = tmp_dir.join("should_fail");

    let ll_cfg = LandlockConfig {
        profile: Profile::App,
        target_exe: PathBuf::from(FRT_ESCAPE_BIN),
        read_only_dirs: Vec::new(),
        read_write_dirs: Vec::new(),
        include_system_paths: true,
    };

    // Runs directly on the host (NO bwrap, NO MDWE, NO seccomp): installs ONLY Landlock before exec.
    let mut cmd = Command::new(FRT_ESCAPE_BIN);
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
        write_probe.to_str().unwrap(),
    ]);
    unsafe {
        cmd.pre_exec(move || {
            landlock::apply(&ll_cfg)?;
            Ok(())
        });
    }

    let out = cmd.output().expect("run landlock layer test failed");
    let _ = fs::remove_dir_all(&tmp_dir);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success() && stdout.contains("frt-escape [layer:landlock]: OK"),
        "landlock-alone layer failed ({}):\nstdout: {stdout}\nstderr: {}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn layer_mdwe_alone() {
    // Runs directly on the host (NO bwrap, NO Landlock, NO seccomp): sets ONLY PR_SET_MDWE in
    // `pre_exec`, proves `execve` of dynamically linked `frt-escape` still works, and verifies
    // mmap(RWX), mmap(RX, anon), mprotect(RW->RX), and mprotect(R->RX) all return EACCES.
    let mut cmd = Command::new(FRT_ESCAPE_BIN);
    cmd.args(["--layer", "mdwe"]);
    unsafe {
        cmd.pre_exec(|| {
            apply_mdwe_for_profile(Profile::App)?;
            Ok(())
        });
    }
    let out = cmd.output().expect("run mdwe layer test failed");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success() && stdout.contains("frt-escape [layer:mdwe]: OK"),
        "mdwe-alone layer failed ({}):\nstdout: {stdout}\nstderr: {}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn layer_seccomp_alone() {
    // Runs directly on the host (NO bwrap, NO Landlock, NO PR_SET_MDWE): installs stacked
    // Filter 1 (bootstrap) + Filter 2 in `pre_exec`, then runs `frt-escape --layer seccomp`
    // (which tests network, processes, handles including `sendmsg(-1)`, BPF mmap/mprotect checks,
    // and the complete 0..=470 disallowed syscall sweep!).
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
    let _parent_ch = unsafe { OwnedFd::from_raw_fd(sv[0]) };
    let child_ch = unsafe { OwnedFd::from_raw_fd(sv[1]) };
    let child_fd = child_ch.as_raw_fd();

    let f1 = build_filter1(Profile::App, DefaultAction::ErrnoEperm, true);
    let f2 = build_filter2(Profile::App);
    let host_pid = std::process::id();

    let mut cmd = Command::new(FRT_ESCAPE_BIN);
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
    let out = cmd.output().expect("run seccomp layer test failed");
    drop(child_ch);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success() && stdout.contains("frt-escape [layer:seccomp]: OK"),
        "seccomp-alone layer failed ({}):\nstdout: {stdout}\nstderr: {}",
        out.status,
        String::from_utf8_lossy(&out.stderr)
    );

    // Also verify x32 and int 0x80 die with exact SIGSYS under seccomp alone.
    for flag in ["--x32", "--int80"] {
        let f1 = build_filter1(Profile::App, DefaultAction::ErrnoEperm, false);
        let mut cmd = Command::new(FRT_ESCAPE_BIN);
        cmd.arg(flag).stdin(Stdio::null());
        unsafe {
            cmd.pre_exec(move || {
                set_no_new_privs()?;
                f1.install(0)?;
                Ok(())
            });
        }
        let st = cmd.status().unwrap();
        assert_eq!(
            st.signal(),
            Some(libc::SIGSYS),
            "seccomp-alone {flag} must die with SIGSYS, got {st:?}"
        );
    }
}

#[test]
fn layer_cgroups_alone() {
    // Runs directly inside systemd-run --user --scope WITHOUT bwrap, Landlock, MDWE, or seccomp.
    // 1. TasksMax = 16 blocks excess threads.
    let unit_t = unique_unit_name("layer-cg-tasks");
    let mut child_t = spawn_in_scope(
        &unit_t,
        Limits {
            memory_max_bytes: 128 * 1024 * 1024,
            tasks_max: 16,
            cpu_weight: 100,
        },
        Path::new(FRT_ESCAPE_BIN),
        &[OsString::from("--limit-threads")],
        &[],
        StdioMode::Piped,
    )
    .expect("spawn tasks cgroup layer failed");
    let st_t = child_t.wait().unwrap();
    assert!(
        st_t.success(),
        "cgroups-alone TasksMax check failed: {st_t}"
    );

    // 2. MemoryMax = 64 MiB OOM-kills 256 MiB allocation.
    let unit_m = unique_unit_name("layer-cg-mem");
    let mut child_m = spawn_in_scope(
        &unit_m,
        Limits {
            memory_max_bytes: 64 * 1024 * 1024,
            tasks_max: 16,
            cpu_weight: 100,
        },
        Path::new(FRT_ESCAPE_BIN),
        &[OsString::from("--limit-memory")],
        &[],
        StdioMode::Null,
    )
    .expect("spawn memory cgroup layer failed");
    let deadline = Instant::now() + Duration::from_secs(10);
    let st_m = loop {
        if let Some(st) = child_m.try_wait().unwrap() {
            break st;
        }
        assert!(Instant::now() < deadline, "MemoryMax OOM timed out");
        std::thread::sleep(Duration::from_millis(20));
    };
    assert!(
        !st_m.success(),
        "cgroups-alone MemoryMax must kill 256 MiB allocator (got {st_m})"
    );
    let _ = child_m.stop();
}
