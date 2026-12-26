//! End-to-end exit check for Phase B (`frt-launch`):
//! - spawns a threaded Rust binary via `frt-launch` with `--boot-fd` listener handoff,
//! - verifies threads start (`clone3 -> ENOSYS` falls back to `clone(CLONE_THREAD)`),
//! - verifies `sendto` on inherited FD 3 works,
//! - verifies `env` is empty,
//! - verifies stray FD 7 opened before launch is closed (`EBADF`),
//! - verifies `sendmsg` and `seccomp` return `EPERM` (Filter 2),
//! - verifies `socket` traps to the `SECCOMP_RET_USER_NOTIF` listener FD and is counted,
//! - verifies `execve("/usr/bin/true")` returns `EACCES` (Landlock),
//! - verifies `mmap(RWX)` and `mprotect(RW -> RX)` return `EACCES` (`PR_SET_MDWE` + BPF),
//! - verifies production `frt-launch` refuses `--no-landlock`, `--no-mdwe`, `--no-seccomp`.

#![cfg(all(target_os = "linux", target_arch = "x86_64"))]

use std::env;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::process::CommandExt;
use std::process::Command;
use std::ptr;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use frt_sandbox::listener::{SyscallTracker, recv_listener_fd};
use frt_sandbox::profiles::syscall_name;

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

/// Runs INSIDE the `frt-launch` sandbox.
fn run_child_probe() {
    // 1. Environment must be completely empty.
    assert_eq!(
        env::vars_os().count(),
        0,
        "child environment must be empty, got: {:?}",
        env::vars_os().collect::<Vec<_>>()
    );

    // 2. Stray FD 7 opened by parent before `frt-launch` must be closed (`EBADF`).
    let rc = unsafe { libc::fcntl(7, libc::F_GETFD) };
    assert_eq!(rc, -1, "stray FD 7 should have been closed by close_range");
    assert_eq!(
        io::Error::last_os_error().raw_os_error(),
        Some(libc::EBADF),
        "stray FD 7 must yield EBADF"
    );

    // Also boot FD 4 must have been closed by frt-launch after handoff.
    let rc = unsafe { libc::fcntl(4, libc::F_GETFD) };
    assert_eq!(rc, -1, "boot FD 4 should have been closed before execve");
    assert_eq!(io::Error::last_os_error().raw_os_error(), Some(libc::EBADF));

    // 3. Threads must work (`clone3 -> ENOSYS` falls back to `clone(CLONE_THREAD)`).
    let handle = thread::spawn(|| {
        let mut sum = 0u64;
        for i in 1..=100u64 {
            sum += i;
        }
        sum
    });
    assert_eq!(handle.join().expect("thread join failed"), 5050);

    // 4. Explicit `clone3` returns `ENOSYS`.
    let rc = unsafe { libc::syscall(libc::SYS_clone3, ptr::null::<u8>(), 0usize) };
    assert_eq!(rc, -1);
    assert_eq!(
        io::Error::last_os_error().raw_os_error(),
        Some(libc::ENOSYS)
    );

    // 5. `sendto` on inherited FD 3 works.
    let payload = b"hello-from-sandbox";
    let sent = unsafe {
        libc::sendto(
            3,
            payload.as_ptr().cast(),
            payload.len(),
            libc::MSG_NOSIGNAL,
            ptr::null(),
            0,
        )
    };
    assert_eq!(
        sent,
        payload.len() as isize,
        "sendto on FD 3 failed: {}",
        io::Error::last_os_error()
    );

    // 6. `sendmsg` returns `EPERM` (Filter 2).
    let mut one = [b'X'; 1];
    let mut iov = libc::iovec {
        iov_base: one.as_mut_ptr().cast(),
        iov_len: 1,
    };
    let mut msg: libc::msghdr = unsafe { std::mem::zeroed() };
    msg.msg_iov = &mut iov;
    msg.msg_iovlen = 1;
    let rc = unsafe { libc::sendmsg(3, &msg, 0) };
    assert_eq!(rc, -1, "sendmsg must fail");
    assert_eq!(
        io::Error::last_os_error().raw_os_error(),
        Some(libc::EPERM),
        "sendmsg must return EPERM"
    );

    // 7. `seccomp` returns `EPERM` (Filter 2).
    let rc = unsafe { libc::syscall(libc::SYS_seccomp, 1usize, 0usize, ptr::null::<u8>()) };
    assert_eq!(rc, -1, "seccomp must fail");
    assert_eq!(
        io::Error::last_os_error().raw_os_error(),
        Some(libc::EPERM),
        "seccomp must return EPERM"
    );

    // 8. `socket` traps to the broker's SECCOMP_RET_USER_NOTIF listener and gets `EPERM`.
    let rc = unsafe { libc::socket(libc::AF_INET, libc::SOCK_STREAM, 0) };
    assert_eq!(rc, -1, "socket must fail");
    assert_eq!(
        io::Error::last_os_error().raw_os_error(),
        Some(libc::EPERM),
        "socket must return EPERM from listener"
    );

    // 9. `execve` of another binary (/usr/bin/true) returns `EACCES` (blocked by Landlock).
    let true_path = c"/usr/bin/true";
    let argv = [true_path.as_ptr(), ptr::null()];
    let envp = [ptr::null()];
    let rc = unsafe { libc::execve(true_path.as_ptr(), argv.as_ptr(), envp.as_ptr()) };
    assert_eq!(rc, -1, "execve(/usr/bin/true) must fail");
    assert_eq!(
        io::Error::last_os_error().raw_os_error(),
        Some(libc::EACCES),
        "execve(/usr/bin/true) must return EACCES from Landlock"
    );

    // 10. W+X memory and RW -> RX transition fail with `EACCES` (`PR_SET_MDWE` + BPF).
    let p = unsafe {
        libc::mmap(
            ptr::null_mut(),
            4096,
            libc::PROT_READ | libc::PROT_WRITE | libc::PROT_EXEC,
            libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
            -1,
            0,
        )
    };
    assert_eq!(p, libc::MAP_FAILED, "mmap(RWX) must fail");
    assert_eq!(
        io::Error::last_os_error().raw_os_error(),
        Some(libc::EACCES)
    );

    let rw = unsafe {
        libc::mmap(
            ptr::null_mut(),
            4096,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
            -1,
            0,
        )
    };
    assert_ne!(rw, libc::MAP_FAILED, "mmap(RW) should succeed");
    let rc = unsafe { libc::mprotect(rw, 4096, libc::PROT_READ | libc::PROT_EXEC) };
    assert_eq!(rc, -1, "mprotect(RW -> RX) must fail");
    assert_eq!(
        io::Error::last_os_error().raw_os_error(),
        Some(libc::EACCES)
    );
    unsafe {
        libc::munmap(rw, 4096);
    }
}

fn test_launch_full_app_sequence() {
    let (parent_app, child_app) = socketpair_seqpacket().unwrap();
    let (parent_boot, child_boot) = socketpair_seqpacket().unwrap();
    // Create a stray pipe FD to verify `frt-launch` closes FD 7 via `close_range`.
    let (stray_a, stray_b) = socketpair_seqpacket().unwrap();

    let self_exe = env::current_exe().unwrap();
    let child_app_raw = child_app.as_raw_fd();
    let child_boot_raw = child_boot.as_raw_fd();
    let stray_raw = stray_b.as_raw_fd();

    let mut cmd = Command::new(FRT_LAUNCH_BIN);
    cmd.args([
        "--profile",
        "app",
        "--max-keep-fd",
        "3",
        "--boot-fd",
        "4",
        "--",
    ])
    .arg(&self_exe)
    .arg("--child-probe")
    // Deliberately inject host env to verify `frt-launch` clears it via empty `envp`.
    .env("FRT_SHOULD_NOT_LEAK", "secret-value");

    unsafe {
        cmd.pre_exec(move || {
            // Duplicate child_app -> FD 3, child_boot -> FD 4, stray -> FD 7 (all without CLOEXEC).
            if libc::dup2(child_app_raw, 3) < 0 {
                return Err(io::Error::last_os_error());
            }
            if libc::dup2(child_boot_raw, 4) < 0 {
                return Err(io::Error::last_os_error());
            }
            if libc::dup2(stray_raw, 7) < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }

    let mut child = cmd.spawn().expect("failed to spawn frt-launch");
    // Drop child ends in parent so EOF / EPOLLHUP work cleanly.
    drop(child_app);
    drop(child_boot);
    drop(stray_b);
    drop(stray_a);

    // Receive seccomp listener FD from `frt-launch` and ack it.
    let listener =
        recv_listener_fd(parent_boot.as_raw_fd(), Duration::from_secs(5)).expect("recv lfd failed");
    drop(parent_boot);

    // Pump the listener on a helper thread while waiting for the child and reading FD 3.
    let tracker = Arc::new(Mutex::new(SyscallTracker::new()));
    let tracker_bg = Arc::clone(&tracker);
    let listener_thread = thread::spawn(move || {
        let mut pfd = libc::pollfd {
            fd: listener.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        loop {
            pfd.revents = 0;
            let rc = unsafe { libc::poll(&mut pfd, 1, 5000) };
            if rc < 0 {
                if io::Error::last_os_error().raw_os_error() == Some(libc::EINTR) {
                    continue;
                }
                break;
            }
            if rc == 0 {
                break;
            }
            if (pfd.revents & libc::POLLIN) != 0 {
                let mut t = tracker_bg.lock().unwrap();
                let _ = listener.drain_and_deny(&mut t, Instant::now(), 64);
            }
            if (pfd.revents & libc::POLLHUP) != 0 {
                // Drain any final notification before leaving.
                let mut t = tracker_bg.lock().unwrap();
                let _ = listener.drain_and_deny(&mut t, Instant::now(), 64);
                break;
            }
        }
    });

    // Read the child's `sendto` payload on parent_app.
    let mut buf = [0u8; 64];
    let n = unsafe {
        libc::recv(
            parent_app.as_raw_fd(),
            buf.as_mut_ptr().cast(),
            buf.len(),
            0,
        )
    };
    assert!(
        n > 0,
        "parent failed to receive sendto message from child: {}",
        io::Error::last_os_error()
    );
    assert_eq!(&buf[..n as usize], b"hello-from-sandbox");

    let status = child.wait().expect("wait failed");
    assert!(
        status.success(),
        "sandboxed child exited unsuccessfully: {status}"
    );
    listener_thread.join().expect("listener thread panicked");

    let t = tracker.lock().unwrap();
    let socket_nr = libc::SYS_socket as u32;
    let socket_hits = t.counts().get(&socket_nr).copied().unwrap_or(0);
    assert_eq!(
        socket_hits,
        1,
        "expected exactly 1 refused SYS_socket notification, got counts: {:?}",
        t.counts()
            .iter()
            .map(|(&nr, &c)| (nr, syscall_name(nr), c))
            .collect::<Vec<_>>()
    );
    // Print any other refused syscalls observed during startup for visibility.
    eprintln!(
        "frt-launch probe refused syscalls (total={}): {:?}",
        t.total(),
        t.counts()
            .iter()
            .map(|(&nr, &c)| (nr, syscall_name(nr), c))
            .collect::<Vec<_>>()
    );
}

fn test_production_launcher_rejects_bypass_flags() {
    let self_exe = env::current_exe().unwrap();
    for flag in ["--no-landlock", "--no-mdwe", "--no-seccomp"] {
        let out = Command::new(FRT_LAUNCH_BIN)
            .args(["--profile", "app", flag, "--"])
            .arg(&self_exe)
            .output()
            .expect("spawn frt-launch failed");
        assert!(
            !out.status.success(),
            "production frt-launch must reject {flag}"
        );
    }
}

fn main() {
    let args: Vec<String> = env::args().collect();
    if args.iter().any(|a| a == "--child-probe") {
        run_child_probe();
        return;
    }

    eprintln!("running frt-launch Phase B exit checks...");
    test_production_launcher_rejects_bypass_flags();
    eprintln!("  test_production_launcher_rejects_bypass_flags ... ok");
    test_launch_full_app_sequence();
    eprintln!("  test_launch_full_app_sequence ... ok");
}
