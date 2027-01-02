//! End-to-end exit check for Phase C (`bubblewrap` + `systemd` user scopes + startup checks):
//! 1. Spawns a Rust program via `spawn_sandboxed` (`systemd-run --user --scope --slice=frt.slice`
//!    + `bwrap` + `frt-launch` + listener handoff).
//! 2. Verifies its cgroup is under `/user.slice/.../frt.slice/<unit>.scope` with exact
//!    `memory.max`, `pids.max`, `cpu.weight`, and writable `cgroup.freeze`.
//! 3. Verifies inherited FD 3 (`SOCK_SEQPACKET`) works cleanly through `systemd-run` -> `bwrap` ->
//!    `frt-launch`.
//! 4. Verifies `stop_scope` kills the process and removes the cgroup completely.
//! 5. Verifies `MemoryMax = 64 MiB` OOM-kills a process allocating past the limit.
//! 6. Verifies `TasksMax = 16` rejects excess thread creation.
//! 7. Verifies `StartupChecks::run` passes on this machine and refuses a setuid `bwrap`.
//! 8. Verifies zero leftover `frt-*.scope` units remain.

#![cfg(all(target_os = "linux", target_arch = "x86_64"))]

use std::env;
use std::ffi::OsString;
use std::fs;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::ptr;
use std::sync::{Arc, Barrier};
use std::thread;
use std::time::{Duration, Instant};

use frt_sandbox::bwrap::{BwrapSpec, DEFAULT_BWRAP_PATH, MountLayout};
use frt_sandbox::checks::{StartupCheckConfig, StartupCheckError, StartupChecks, spawn_sandboxed};
use frt_sandbox::systemd::{StdioMode, list_active_frt_scopes, unique_unit_name};
use frt_sandbox::{Limits, Profile};

const FRT_LAUNCH_BIN: &str = env!("CARGO_BIN_EXE_frt-launch");

fn socketpair_seqpacket() -> io::Result<(OwnedFd, OwnedFd)> {
    let mut sv = [-1i32; 2];
    let rc = unsafe {
        libc::socketpair(
            libc::AF_UNIX,
            libc::SOCK_SEQPACKET | libc::SOCK_CLOEXEC,
            0,
            sv.as_mut_ptr(),
        )
    };
    if rc < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { (OwnedFd::from_raw_fd(sv[0]), OwnedFd::from_raw_fd(sv[1])) })
}

fn send_fd3(msg: &[u8]) {
    let rc = unsafe {
        libc::sendto(
            3,
            msg.as_ptr().cast(),
            msg.len(),
            libc::MSG_NOSIGNAL,
            ptr::null(),
            0,
        )
    };
    assert_eq!(rc, msg.len() as isize, "sendto FD 3 failed");
}

fn child_hold() {
    // Verify `/dev/null` is writable while `/tmp` is read-only inside bwrap.
    let null_fd = unsafe { libc::openat(libc::AT_FDCWD, c"/dev/null".as_ptr(), libc::O_WRONLY) };
    assert!(null_fd >= 0, "/dev/null must be writable");
    unsafe { libc::close(null_fd) };

    let tmp_fd = unsafe {
        libc::openat(
            libc::AT_FDCWD,
            c"/tmp/nope".as_ptr(),
            libc::O_WRONLY | libc::O_CREAT,
            0o600,
        )
    };
    assert_eq!(tmp_fd, -1, "/tmp must not be writable");

    // Inside `bwrap --unshare-pid`, `bwrap`'s reaper is PID 1 and our app is PID 2 (definitely
    // NOT a host PID, and isolated from all host processes).
    let pid = unsafe { libc::getpid() };
    assert!(
        pid <= 2,
        "expected PID 1 or 2 inside PID namespace, got {pid}"
    );

    // Notify parent we are live, then block until parent stops our scope.
    send_fd3(b"ready");
    let mut buf = [0u8; 16];
    let _ = unsafe { libc::recv(3, buf.as_mut_ptr().cast(), buf.len(), 0) };
    thread::sleep(Duration::from_secs(30));
}

fn child_oom() {
    send_fd3(b"oom-start");
    // Touch 128 MiB of anonymous memory (double the 64 MiB MemoryMax limit).
    let mut blocks: Vec<Vec<u8>> = Vec::new();
    for i in 0..128u8 {
        let mut v = vec![i.wrapping_add(1); 1024 * 1024];
        // Touch every page so the kernel actually commits RSS.
        for off in (0..v.len()).step_by(4096) {
            v[off] = i.wrapping_add(3);
        }
        blocks.push(v);
    }
    // Should never reach here; force non-zero exit if OOM did not kill us.
    std::hint::black_box(&blocks);
    send_fd3(b"oom-survived");
}

fn child_tasks() {
    let mut handles = Vec::new();
    let hold = Arc::new(Barrier::new(100)); // never reached — holds spawned threads alive
    let mut failed = false;
    for _ in 0..32 {
        let b = Arc::clone(&hold);
        match thread::Builder::new()
            .stack_size(256 * 1024)
            .spawn(move || {
                b.wait();
            }) {
            Ok(h) => handles.push(h),
            Err(_) => {
                failed = true;
                break;
            }
        }
    }
    if failed {
        send_fd3(b"tasks-limited");
        // Exit whole process cleanly (`exit_group`), tearing down parked threads.
        unsafe { libc::_exit(0) };
    } else {
        send_fd3(b"tasks-unlimited");
        unsafe { libc::_exit(1) };
    }
}

fn build_self_spec(child_arg: &str) -> BwrapSpec {
    BwrapSpec {
        bwrap_path: PathBuf::from(DEFAULT_BWRAP_PATH),
        launch_bin: PathBuf::from(FRT_LAUNCH_BIN),
        profile: Profile::App,
        layout: MountLayout::AppBinary {
            host_binary: env::current_exe().unwrap(),
        },
        max_keep_fd: 3,
        boot_fd: Some(4),
        extra_ro_binds: Vec::new(),
        target_args: vec![OsString::from(child_arg)],
    }
}

fn recv_msg(fd: i32, timeout: Duration, scoped: &mut frt_sandbox::ScopedChild) -> Vec<u8> {
    let mut pfd = libc::pollfd {
        fd,
        events: libc::POLLIN,
        revents: 0,
    };
    let rc = unsafe { libc::poll(&mut pfd, 1, timeout.as_millis() as i32) };
    assert!(rc > 0, "timed out waiting for message on FD {fd}");
    let mut buf = [0u8; 64];
    let n = unsafe { libc::recv(fd, buf.as_mut_ptr().cast(), buf.len(), 0) };
    if n <= 0 {
        let mut stderr = String::new();
        if let Some(mut e) = scoped.child_mut().stderr.take() {
            let _ = io::Read::read_to_string(&mut e, &mut stderr);
        }
        panic!(
            "recv returned {n} ({}); child stderr: {stderr}",
            io::Error::last_os_error()
        );
    }
    buf[..n as usize].to_vec()
}

fn test_cgroup_limits_fd3_and_stop_scope() {
    let (parent_ch, child_ch) = socketpair_seqpacket().unwrap();
    let limits = Limits {
        memory_max_bytes: 96 * 1024 * 1024,
        tasks_max: 24,
        cpu_weight: 150,
    };
    let unit = unique_unit_name("hold");
    let spec = build_self_spec("--child-hold");

    let mut proc = spawn_sandboxed(
        &unit,
        limits,
        &spec,
        &[child_ch.as_raw_fd()],
        StdioMode::Piped,
        Duration::from_secs(5),
    )
    .expect("spawn_sandboxed hold failed");
    drop(child_ch);

    // Wait for child to prove FD 3, /dev/null, /tmp, and PID namespace all work.
    assert_eq!(
        recv_msg(
            parent_ch.as_raw_fd(),
            Duration::from_secs(5),
            &mut proc.scoped
        ),
        b"ready"
    );

    // Verify cgroup location and exact kernel limit files.
    let cg = proc.scoped.cgroup_dir().expect("cgroup_dir must exist");
    let cg_str = cg.to_string_lossy();
    assert!(
        cg_str.contains("/frt.slice/") && cg_str.ends_with(&format!("/{unit}.scope")),
        "unexpected cgroup path: {cg_str}"
    );
    assert_eq!(
        fs::read_to_string(cg.join("memory.max")).unwrap().trim(),
        limits.memory_max_bytes.to_string()
    );
    // The file is missing if the kernel does not count swap.
    if let Ok(swap) = fs::read_to_string(cg.join("memory.swap.max")) {
        assert_eq!(
            swap.trim(),
            "0",
            "an app over its limit must not fill the swap"
        );
    }
    assert_eq!(
        fs::read_to_string(cg.join("pids.max")).unwrap().trim(),
        limits.tasks_max.to_string()
    );
    assert_eq!(
        fs::read_to_string(cg.join("cpu.weight")).unwrap().trim(),
        limits.cpu_weight.to_string()
    );
    assert!(
        cg.join("cgroup.freeze").exists(),
        "cgroup.freeze must exist in user scope"
    );

    // Stop scope and verify process and cgroup disappear completely.
    proc.scoped.stop().expect("stop_scope failed");
    assert!(
        !cg.exists(),
        "cgroup {} must be removed after stop_scope",
        cg.display()
    );

    // Verify listener sees EPOLLHUP (all tasks in sandbox exited).
    let mut pfd = libc::pollfd {
        fd: proc.listener.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    let rc = unsafe { libc::poll(&mut pfd, 1, 1000) };
    assert!(rc > 0 && (pfd.revents & libc::POLLHUP) != 0);
}

fn test_memory_max_oom_kills_sandbox() {
    let (parent_ch, child_ch) = socketpair_seqpacket().unwrap();
    let limits = Limits {
        memory_max_bytes: 64 * 1024 * 1024,
        tasks_max: 16,
        cpu_weight: 100,
    };
    let unit = unique_unit_name("oom");
    let spec = build_self_spec("--child-oom");

    let mut proc = spawn_sandboxed(
        &unit,
        limits,
        &spec,
        &[child_ch.as_raw_fd()],
        StdioMode::Null,
        Duration::from_secs(5),
    )
    .expect("spawn_sandboxed oom failed");
    drop(child_ch);

    assert_eq!(
        recv_msg(
            parent_ch.as_raw_fd(),
            Duration::from_secs(5),
            &mut proc.scoped
        ),
        b"oom-start"
    );

    let deadline = Instant::now() + Duration::from_secs(10);
    let status = loop {
        if let Some(st) = proc.scoped.try_wait().unwrap() {
            break st;
        }
        assert!(Instant::now() < deadline, "OOM child did not get killed");
        thread::sleep(Duration::from_millis(20));
    };
    assert!(
        !status.success(),
        "process allocating 128 MiB under MemoryMax=64MiB must be killed (status={status}, sig={:?})",
        status.signal()
    );
    let _ = proc.scoped.stop();
}

fn test_tasks_max_limits_threads() {
    let (parent_ch, child_ch) = socketpair_seqpacket().unwrap();
    let limits = Limits {
        memory_max_bytes: 128 * 1024 * 1024,
        tasks_max: 16,
        cpu_weight: 100,
    };
    let unit = unique_unit_name("tasks");
    let spec = build_self_spec("--child-tasks");

    let mut proc = spawn_sandboxed(
        &unit,
        limits,
        &spec,
        &[child_ch.as_raw_fd()],
        StdioMode::Piped,
        Duration::from_secs(5),
    )
    .expect("spawn_sandboxed tasks failed");
    drop(child_ch);

    let msg = recv_msg(
        parent_ch.as_raw_fd(),
        Duration::from_secs(5),
        &mut proc.scoped,
    );
    assert_eq!(
        msg,
        b"tasks-limited",
        "expected TasksMax=16 to stop thread creation, got {:?}",
        String::from_utf8_lossy(&msg)
    );
    let status = proc.scoped.wait().unwrap();
    assert!(status.success(), "tasks child exited with {status}");
}

fn test_startup_checks_and_setuid_refusal() {
    let report = StartupChecks::run(&StartupCheckConfig::default())
        .expect("StartupChecks::run must succeed on this system");
    assert!(report.landlock_abi >= 6);
    assert!(report.systemd_state == "running" || report.systemd_state == "degraded");
    eprintln!(
        "  startup checks ok: bwrap={}, landlock_abi={}, systemd={}, warnings={:?}",
        report.bwrap.version, report.landlock_abi, report.systemd_state, report.warnings
    );

    // Mock setuid bwrap must cause StartupChecks::run to refuse startup.
    let tmp_dir = PathBuf::from(format!("/var/tmp/frt-suid-check-{}", std::process::id()));
    let _ = fs::remove_dir_all(&tmp_dir);
    fs::create_dir_all(&tmp_dir).unwrap();
    let fake_bwrap = tmp_dir.join("bwrap");
    fs::copy(Path::new(DEFAULT_BWRAP_PATH), &fake_bwrap).unwrap();
    fs::set_permissions(&fake_bwrap, fs::Permissions::from_mode(0o4755)).unwrap();

    let err = StartupChecks::run(&StartupCheckConfig {
        bwrap_path: fake_bwrap,
        ..StartupCheckConfig::default()
    })
    .expect_err("StartupChecks must refuse setuid bwrap");
    assert!(
        matches!(err, StartupCheckError::Bwrap(_)),
        "expected Bwrap error, got {err:?}"
    );
    let _ = fs::remove_dir_all(&tmp_dir);
}

fn main() {
    let args: Vec<String> = env::args().collect();
    if args.iter().any(|a| a == "--child-hold") {
        child_hold();
        return;
    }
    if args.iter().any(|a| a == "--child-oom") {
        child_oom();
        return;
    }
    if args.iter().any(|a| a == "--child-tasks") {
        child_tasks();
        return;
    }

    eprintln!("running Phase C scope_and_bwrap exit checks...");
    test_startup_checks_and_setuid_refusal();
    eprintln!("  test_startup_checks_and_setuid_refusal ... ok");
    test_cgroup_limits_fd3_and_stop_scope();
    eprintln!("  test_cgroup_limits_fd3_and_stop_scope ... ok");
    test_memory_max_oom_kills_sandbox();
    eprintln!("  test_memory_max_oom_kills_sandbox ... ok");
    test_tasks_max_limits_threads();
    eprintln!("  test_tasks_max_limits_threads ... ok");

    // Verify zero leftover frt-*.scope units remain.
    let leftover = list_active_frt_scopes().unwrap();
    assert!(
        leftover.is_empty(),
        "expected zero leftover frt-*.scope units, found: {leftover:?}"
    );
    eprintln!("  zero leftover frt-*.scope units verified ... ok");
}
