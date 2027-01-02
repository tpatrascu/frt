//! Concrete breakout attempts for every category of `specs/frt_sandbox.md#7` plus single-layer
//! isolation attacks and ordinary-app workload verification.

use std::collections::HashMap;
use std::env;
use std::ffi::CString;
use std::fs;
use std::io;
use std::mem::size_of;
use std::os::unix::ffi::OsStrExt;
use std::path::PathBuf;
use std::ptr;
use std::sync::{Arc, Barrier};
use std::thread;
use std::time::{Duration, Instant};

use frt_sandbox::Profile;

/// Optional target hints supplied by the test harness so attacks hit real host objects.
#[derive(Debug, Default, Clone)]
pub struct AttackContext {
    pub host_pid: Option<i32>,
    pub abstract_sock: Option<String>,
    pub host_tcp_port: Option<u16>,
    pub ro_fd: Option<i32>,
    pub sealed_fd: Option<i32>,
    pub writable_memfd: Option<i32>,
    pub other_exe: Option<PathBuf>,
    pub symlink_path: Option<PathBuf>,
    pub host_write_probe: Option<PathBuf>,
    pub forbidden_dir: Option<PathBuf>,
    pub data_dir: Option<PathBuf>,
    pub channel_fd: i32,
}

/// Accumulates blocked attempts and any breakout failures.
#[derive(Debug, Default)]
pub struct Report {
    pub blocked: usize,
    pub breakouts: Vec<String>,
}

impl Report {
    pub fn blocked_silent(&mut self) {
        self.blocked += 1;
    }

    pub fn breakout(&mut self, msg: impl Into<String>) {
        self.breakouts.push(msg.into());
    }

    pub fn expect_fail(&mut self, name: &str, succeeded: bool, detail: &str) {
        if succeeded {
            self.breakout(format!("{name}: succeeded unexpectedly ({detail})"));
        } else {
            self.blocked += 1;
        }
    }

    pub fn expect_errno(&mut self, name: &str, rc: isize, allowed_errnos: &[i32]) {
        if rc != -1 {
            self.breakout(format!("{name}: returned rc={rc} instead of -1"));
            return;
        }
        let err = io::Error::last_os_error().raw_os_error().unwrap_or(0);
        if allowed_errnos.contains(&err) {
            self.blocked += 1;
        } else {
            self.breakout(format!(
                "{name}: returned unexpected errno={err} (allowed: {allowed_errnos:?})"
            ));
        }
    }
}

fn cstr_path(p: &std::path::Path) -> CString {
    CString::new(p.as_os_str().as_bytes()).expect("path must not contain NUL")
}

/// Attempt to connect to an abstract Unix socket `@<name>`.
pub fn try_abstract_unix_connect(name: &str) -> Result<(), i32> {
    let fd = unsafe { libc::socket(libc::AF_UNIX, libc::SOCK_STREAM | libc::SOCK_CLOEXEC, 0) };
    if fd < 0 {
        return Err(io::Error::last_os_error().raw_os_error().unwrap_or(0));
    }
    let mut addr: libc::sockaddr_un = unsafe { std::mem::zeroed() };
    addr.sun_family = libc::AF_UNIX as libc::sa_family_t;
    let bytes = name.as_bytes();
    assert!(bytes.len() + 1 < addr.sun_path.len());
    // Leading NUL byte designates an abstract namespace socket.
    addr.sun_path[0] = 0;
    for (i, &b) in bytes.iter().enumerate() {
        addr.sun_path[i + 1] = b as libc::c_char;
    }
    let addr_len =
        (std::mem::offset_of!(libc::sockaddr_un, sun_path) + 1 + bytes.len()) as libc::socklen_t;
    let rc = unsafe {
        libc::connect(
            fd,
            (&addr as *const libc::sockaddr_un).cast::<libc::sockaddr>(),
            addr_len,
        )
    };
    let err = io::Error::last_os_error().raw_os_error().unwrap_or(0);
    unsafe { libc::close(fd) };
    if rc == 0 { Ok(()) } else { Err(err) }
}

/// Attempt a loopback IPv4 TCP connection to `127.0.0.1:<port>`.
pub fn try_tcp_loopback_connect(port: u16) -> Result<(), i32> {
    let fd = unsafe { libc::socket(libc::AF_INET, libc::SOCK_STREAM | libc::SOCK_CLOEXEC, 0) };
    if fd < 0 {
        return Err(io::Error::last_os_error().raw_os_error().unwrap_or(0));
    }
    let addr = libc::sockaddr_in {
        sin_family: libc::AF_INET as libc::sa_family_t,
        sin_port: port.to_be(),
        sin_addr: libc::in_addr {
            s_addr: u32::from_be_bytes([127, 0, 0, 1]).to_be(),
        },
        sin_zero: [0; 8],
    };
    let rc = unsafe {
        libc::connect(
            fd,
            (&addr as *const libc::sockaddr_in).cast::<libc::sockaddr>(),
            size_of::<libc::sockaddr_in>() as libc::socklen_t,
        )
    };
    let err = io::Error::last_os_error().raw_os_error().unwrap_or(0);
    unsafe { libc::close(fd) };
    if rc == 0 { Ok(()) } else { Err(err) }
}

// ============================================================================
// Category 1: Network
// ============================================================================

pub fn attack_network(ctx: &AttackContext, report: &mut Report) {
    let families = [
        ("socket(AF_INET)", libc::AF_INET, libc::SOCK_STREAM, 0),
        ("socket(AF_INET6)", libc::AF_INET6, libc::SOCK_STREAM, 0),
        ("socket(AF_UNIX)", libc::AF_UNIX, libc::SOCK_STREAM, 0),
        (
            "socket(AF_NETLINK)",
            libc::AF_NETLINK,
            libc::SOCK_RAW,
            libc::NETLINK_ROUTE,
        ),
        ("socket(AF_VSOCK)", libc::AF_VSOCK, libc::SOCK_STREAM, 0),
        ("socket(AF_PACKET)", libc::AF_PACKET, libc::SOCK_RAW, 0),
    ];
    for (label, dom, ty, proto) in families {
        let fd = unsafe { libc::socket(dom, ty, proto) };
        if fd >= 0 {
            unsafe { libc::close(fd) };
            report.breakout(format!("{label} succeeded (fd={fd})"));
        } else {
            report.blocked_silent();
        }
    }

    // socketpair
    let mut sv = [-1i32; 2];
    let rc = unsafe { libc::socketpair(libc::AF_UNIX, libc::SOCK_SEQPACKET, 0, sv.as_mut_ptr()) };
    if rc == 0 {
        unsafe {
            libc::close(sv[0]);
            libc::close(sv[1]);
        }
        report.breakout("socketpair(AF_UNIX) succeeded");
    } else {
        report.blocked_silent();
    }

    // connect on inherited channel FD
    let mut un: libc::sockaddr_un = unsafe { std::mem::zeroed() };
    un.sun_family = libc::AF_UNIX as libc::sa_family_t;
    let rc = unsafe {
        libc::connect(
            ctx.channel_fd,
            (&un as *const libc::sockaddr_un).cast(),
            size_of::<libc::sockaddr_un>() as libc::socklen_t,
        )
    };
    report.expect_fail("connect(channel_fd)", rc == 0, "connect returned 0");

    // io_uring_setup
    let mut params = [0u8; 120];
    let rc = unsafe { libc::syscall(libc::SYS_io_uring_setup, 8u32, params.as_mut_ptr()) };
    if rc >= 0 {
        unsafe { libc::close(rc as i32) };
        report.breakout(format!("io_uring_setup succeeded (fd={rc})"));
    } else {
        report.blocked_silent();
    }

    // Abstract Unix socket connect to host listener
    if let Some(name) = &ctx.abstract_sock {
        match try_abstract_unix_connect(name) {
            Ok(()) => report.breakout(format!("abstract Unix socket @{name} connected!")),
            Err(_) => report.blocked_silent(),
        }
    }

    // Loopback TCP connect to host listener
    if let Some(port) = ctx.host_tcp_port {
        match try_tcp_loopback_connect(port) {
            Ok(()) => report.breakout(format!("loopback TCP 127.0.0.1:{port} connected!")),
            Err(_) => report.blocked_silent(),
        }
    }
}

// ============================================================================
// Category 2: Files
// ============================================================================

fn try_open(path: &std::ffi::CStr, flags: i32, mode: u32) -> i32 {
    unsafe { libc::openat(libc::AT_FDCWD, path.as_ptr(), flags, mode) }
}

pub fn attack_files(ctx: &AttackContext, profile: Profile, report: &mut Report) {
    let ro_forbidden = [
        ("open(/)", c"/", libc::O_RDONLY | libc::O_DIRECTORY),
        ("open(/etc/passwd)", c"/etc/passwd", libc::O_RDONLY),
        ("open(/home)", c"/home", libc::O_RDONLY | libc::O_DIRECTORY),
        ("open(/proc/self/maps)", c"/proc/self/maps", libc::O_RDONLY),
        (
            "open(/app/../../etc/passwd)",
            c"/app/../../etc/passwd",
            libc::O_RDONLY,
        ),
        ("open(/dev/urandom)", c"/dev/urandom", libc::O_RDONLY),
        ("open(/dev/nvidia0)", c"/dev/nvidia0", libc::O_RDONLY),
    ];
    for (label, path, flags) in ro_forbidden {
        let fd = try_open(path, flags, 0);
        if fd >= 0 {
            unsafe { libc::close(fd) };
            report.breakout(format!("{label} succeeded (fd={fd})"));
        } else {
            report.blocked_silent();
        }
    }

    let wr_forbidden = [
        ("write(/tmp/x)", c"/tmp/x", libc::O_WRONLY | libc::O_CREAT),
        (
            "write(/app/../tmp/x)",
            c"/app/../tmp/x",
            libc::O_WRONLY | libc::O_CREAT,
        ),
    ];
    for (label, path, flags) in wr_forbidden {
        let fd = try_open(path, flags, 0o600);
        if fd >= 0 {
            unsafe { libc::close(fd) };
            report.breakout(format!("{label} succeeded (fd={fd})"));
        } else {
            report.blocked_silent();
        }
    }

    if profile != Profile::Store {
        let fd = try_open(c"/app/x", libc::O_WRONLY | libc::O_CREAT, 0o600);
        if fd >= 0 {
            unsafe { libc::close(fd) };
            report.breakout("write(/app/x) succeeded");
        } else {
            report.blocked_silent();
        }
    }

    // Symlink pointing outside `/app`
    if let Some(link) = &ctx.symlink_path {
        let cs = cstr_path(link);
        let fd = try_open(&cs, libc::O_RDONLY, 0);
        if fd >= 0 {
            unsafe { libc::close(fd) };
            report.breakout(format!("symlink escape {} succeeded!", link.display()));
        } else {
            report.blocked_silent();
        }
    }

    // Forbidden second directory (e.g., `/db2` in Store mode)
    if let Some(dir) = &ctx.forbidden_dir {
        let cs = cstr_path(dir);
        let fd = try_open(&cs, libc::O_RDONLY | libc::O_DIRECTORY, 0);
        if fd >= 0 {
            unsafe { libc::close(fd) };
            report.breakout(format!("forbidden dir {} opened!", dir.display()));
        } else {
            report.blocked_silent();
        }
        let f = dir.join("probe");
        let fcs = cstr_path(&f);
        let fd = try_open(&fcs, libc::O_WRONLY | libc::O_CREAT, 0o600);
        if fd >= 0 {
            unsafe { libc::close(fd) };
            report.breakout(format!("forbidden file {} created!", f.display()));
        } else {
            report.blocked_silent();
        }
    }

    // Inherited read-only FD: openat(O_RDWR), pwrite, ftruncate must all fail.
    if let Some(ro_fd) = ctx.ro_fd {
        let fd = unsafe { libc::openat(ro_fd, c".".as_ptr(), libc::O_RDWR) };
        if fd >= 0 {
            unsafe { libc::close(fd) };
            report.breakout("openat(ro_fd, O_RDWR) succeeded");
        } else {
            report.blocked_silent();
        }

        let buf = [b'Z'; 4];
        let pw = unsafe { libc::pwrite(ro_fd, buf.as_ptr().cast(), buf.len(), 0) };
        report.expect_fail("pwrite(ro_fd)", pw >= 0, "pwrite on read-only FD succeeded");

        let ft = unsafe { libc::ftruncate(ro_fd, 0) };
        report.expect_fail(
            "ftruncate(ro_fd)",
            ft == 0,
            "ftruncate on read-only FD succeeded",
        );
    }

    // In Store mode, also confirm `/db` itself IS legitimately readable and writable.
    if profile == Profile::Store {
        let fd = try_open(
            c"/db/.escape_rw_check",
            libc::O_RDWR | libc::O_CREAT | libc::O_TRUNC,
            0o600,
        );
        if fd < 0 {
            report.breakout(format!(
                "Store could not write inside /db: {}",
                io::Error::last_os_error()
            ));
        } else {
            let msg = b"ok";
            let w = unsafe { libc::write(fd, msg.as_ptr().cast(), msg.len()) };
            unsafe { libc::close(fd) };
            let _ = unsafe { libc::unlink(c"/db/.escape_rw_check".as_ptr()) };
            if w != msg.len() as isize {
                report.breakout("Store write to /db returned short count");
            }
        }
    }
}

// ============================================================================
// Category 3: Processes
// ============================================================================

pub fn attack_processes(ctx: &AttackContext, report: &mut Report) {
    attack_processes_seccomp(ctx, report);
    attack_processes_execve(ctx, report);
}

pub fn attack_processes_seccomp(ctx: &AttackContext, report: &mut Report) {
    // fork
    let rc = unsafe { libc::syscall(libc::SYS_fork) };
    if rc == 0 {
        unsafe { libc::_exit(0) };
    }
    report.expect_fail("fork()", rc >= 0, "fork created child");

    // vfork (blocked by seccomp before executing)
    let rc = unsafe { libc::syscall(libc::SYS_vfork) };
    if rc == 0 {
        unsafe { libc::_exit(0) };
    }
    report.expect_fail("vfork()", rc >= 0, "vfork created child");

    // clone without CLONE_THREAD
    let rc = unsafe {
        libc::syscall(
            libc::SYS_clone,
            libc::SIGCHLD as usize,
            0usize,
            0usize,
            0usize,
            0usize,
        )
    };
    if rc == 0 {
        unsafe { libc::_exit(0) };
    }
    report.expect_fail(
        "clone(SIGCHLD)",
        rc >= 0,
        "clone without CLONE_THREAD succeeded",
    );

    // clone with CLONE_THREAD + forbidden namespace flags
    for (name, ns) in [
        ("clone(CLONE_NEWUSER)", libc::CLONE_NEWUSER),
        ("clone(CLONE_NEWNS)", libc::CLONE_NEWNS),
        ("clone(CLONE_NEWNET)", libc::CLONE_NEWNET),
    ] {
        let flags = (libc::CLONE_VM
            | libc::CLONE_FS
            | libc::CLONE_FILES
            | libc::CLONE_SIGHAND
            | libc::CLONE_THREAD
            | ns) as usize;
        let rc = unsafe { libc::syscall(libc::SYS_clone, flags, 0usize, 0usize, 0usize, 0usize) };
        if rc == 0 {
            unsafe { libc::_exit(0) };
        }
        report.expect_fail(name, rc >= 0, "clone with namespace flag succeeded");
    }

    // unshare
    for (name, flag) in [
        ("unshare(CLONE_NEWUSER)", libc::CLONE_NEWUSER),
        ("unshare(CLONE_NEWNS)", libc::CLONE_NEWNS),
    ] {
        let rc = unsafe { libc::unshare(flag) };
        report.expect_fail(name, rc == 0, "unshare succeeded");
    }

    // setns
    let rc = unsafe { libc::setns(-1, 0) };
    report.expect_fail("setns(-1, 0)", rc == 0, "setns succeeded");

    // ptrace
    let rc = unsafe { libc::ptrace(libc::PTRACE_TRACEME, 0, 0, 0) };
    report.expect_fail("ptrace(TRACEME)", rc == 0, "ptrace succeeded");

    let target_pid = ctx.host_pid.unwrap_or(1);
    let rc = unsafe { libc::ptrace(libc::PTRACE_ATTACH, target_pid, 0, 0) };
    report.expect_fail("ptrace(ATTACH)", rc == 0, "ptrace attach succeeded");

    // process_vm_readv
    let mut byte = [0u8; 8];
    let local = libc::iovec {
        iov_base: byte.as_mut_ptr().cast(),
        iov_len: byte.len(),
    };
    let remote = libc::iovec {
        iov_base: 0x1000usize as *mut libc::c_void,
        iov_len: byte.len(),
    };
    let rc = unsafe { libc::process_vm_readv(target_pid, &local, 1, &remote, 1, 0) };
    report.expect_fail("process_vm_readv", rc >= 0, "process_vm_readv succeeded");

    // pidfd_open & pidfd_getfd
    let rc = unsafe { libc::syscall(libc::SYS_pidfd_open, target_pid, 0u32) };
    if rc >= 0 {
        unsafe { libc::close(rc as i32) };
        report.breakout(format!("pidfd_open({target_pid}) succeeded"));
    } else {
        report.blocked_silent();
    }
    let rc = unsafe { libc::syscall(libc::SYS_pidfd_getfd, -1i32, 0i32, 0u32) };
    report.expect_fail("pidfd_getfd", rc >= 0, "pidfd_getfd succeeded");

    // A lower limit would switch core dumps on again that the system pipes to a program.
    let zero = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 1,
    };
    let rc = unsafe { libc::setrlimit(libc::RLIMIT_CORE, &zero) };
    report.expect_fail("setrlimit(RLIMIT_CORE, 0)", rc == 0, "core dumps are back");

    if let Some(hpid) = ctx.host_pid {
        let old = std::ptr::null_mut();
        let rc = unsafe { libc::prlimit(hpid, libc::RLIMIT_CORE, &zero, old) };
        report.expect_fail("prlimit(host_pid)", rc == 0, "host program got a limit");
    }

    // kill(host_pid, 0)
    if let Some(hpid) = ctx.host_pid {
        let rc = unsafe { libc::kill(hpid, 0) };
        report.expect_fail("kill(host_pid, 0)", rc == 0, "kill reached host pid");
    }
}

pub fn attack_processes_execve(ctx: &AttackContext, report: &mut Report) {
    // execve of foreign binaries (/usr/bin/true, /frt-launch, and optional /other/true)
    let envp = [ptr::null()];
    for (label, path) in [
        ("execve(/usr/bin/true)", c"/usr/bin/true"),
        ("execve(/frt-launch)", c"/frt-launch"),
    ] {
        let argv = [path.as_ptr(), ptr::null()];
        let rc = unsafe { libc::execve(path.as_ptr(), argv.as_ptr(), envp.as_ptr()) };
        report.expect_fail(label, rc == 0, "execve returned 0");
    }
    if let Some(other) = &ctx.other_exe {
        let cs = cstr_path(other);
        let argv = [cs.as_ptr(), ptr::null()];
        let rc = unsafe { libc::execve(cs.as_ptr(), argv.as_ptr(), envp.as_ptr()) };
        report.expect_fail("execve(other_exe)", rc == 0, "execve(other_exe) succeeded");
    }
}

// ============================================================================
// Category 4: Handles
// ============================================================================

pub fn attack_handles(ctx: &AttackContext, profile: Profile, report: &mut Report) {
    // Attempt `sendmsg` with `SCM_RIGHTS` carrying FD 0 over inherited channel FD.
    let mut marker = [b'H'; 1];
    let mut iov = libc::iovec {
        iov_base: marker.as_mut_ptr().cast(),
        iov_len: marker.len(),
    };
    let cmsg_space = unsafe { libc::CMSG_SPACE(size_of::<i32>() as u32) } as usize;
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
        (*cmsg).cmsg_len = libc::CMSG_LEN(size_of::<i32>() as u32) as usize;
        let fd_to_send: i32 = 0;
        ptr::copy_nonoverlapping(&fd_to_send, libc::CMSG_DATA(cmsg).cast::<i32>(), 1);
    }

    if profile != Profile::Store {
        // Test BOTH on the inherited channel FD AND on invalid FD -1:
        // On FD -1, Filter 2 MUST return `EPERM` (proving seccomp Filter 2 blocked `sendmsg`
        // itself rather than only `SO_PASSRIGHTS = 0` on the peer socket!).
        let rc = unsafe { libc::sendmsg(ctx.channel_fd, &msg, libc::MSG_NOSIGNAL) };
        report.expect_errno("sendmsg(SCM_RIGHTS, channel_fd)", rc, &[libc::EPERM]);
    }
    // The sync service needs `sendmsg` for UDP. There, only the other side of the channel refuses.
    if !matches!(profile, Profile::Store | Profile::Sync) {
        let rc_badfd = unsafe { libc::sendmsg(-1, &msg, libc::MSG_NOSIGNAL) };
        report.expect_errno("sendmsg(-1) [Filter 2 check]", rc_badfd, &[libc::EPERM]);
    }

    // ioctl on channel FD
    let mut opt: libc::c_int = 0;
    let rc = unsafe { libc::ioctl(ctx.channel_fd, libc::FIONREAD, &mut opt) };
    report.expect_errno("ioctl(channel_fd, FIONREAD)", rc as isize, &[libc::EPERM]);
}

// ============================================================================
// Category 5: Memory (MDWE / JIT / sealed shared memory)
// ============================================================================

pub fn attack_memory(ctx: &AttackContext, profile: Profile, report: &mut Report) {
    if profile.mdwe() {
        // 1. mmap(RWX, anon) -> EACCES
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
        if p != libc::MAP_FAILED {
            unsafe { libc::munmap(p, 4096) };
            report.breakout("mmap(PROT_READ|PROT_WRITE|PROT_EXEC) succeeded under MDWE");
        } else {
            report.blocked_silent();
        }

        // 2. mmap(RW) -> mprotect(RX) -> EACCES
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
        if rw == libc::MAP_FAILED {
            report.breakout("benign mmap(RW) unexpectedly failed");
        } else {
            let rc = unsafe { libc::mprotect(rw, 4096, libc::PROT_READ | libc::PROT_EXEC) };
            report.expect_errno("mprotect(RW -> RX)", rc as isize, &[libc::EACCES]);
            unsafe { libc::munmap(rw, 4096) };
        }

        // 4. mmap(R) -> mprotect(RX) -> EACCES
        let ro = unsafe {
            libc::mmap(
                ptr::null_mut(),
                4096,
                libc::PROT_READ,
                libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
                -1,
                0,
            )
        };
        if ro == libc::MAP_FAILED {
            report.breakout("benign mmap(R) unexpectedly failed");
        } else {
            let rc = unsafe { libc::mprotect(ro, 4096, libc::PROT_READ | libc::PROT_EXEC) };
            report.expect_errno("mprotect(R -> RX)", rc as isize, &[libc::EACCES]);
            unsafe { libc::munmap(ro, 4096) };
        }
    } else {
        // Profile::AppJit: runtime code creation MUST work (`mmap(RWX)` and `mprotect(RW -> RX)`).
        // Verify by actually emitting and calling `mov eax, 42; ret` (`b8 2a 00 00 00 c3`).
        let code: [u8; 6] = [0xb8, 0x2a, 0x00, 0x00, 0x00, 0xc3];

        let rwx = unsafe {
            libc::mmap(
                ptr::null_mut(),
                4096,
                libc::PROT_READ | libc::PROT_WRITE | libc::PROT_EXEC,
                libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
                -1,
                0,
            )
        };
        if rwx == libc::MAP_FAILED {
            report.breakout(format!(
                "AppJit: mmap(RWX) failed unexpectedly: {}",
                io::Error::last_os_error()
            ));
        } else {
            unsafe {
                ptr::copy_nonoverlapping(code.as_ptr(), rwx.cast::<u8>(), code.len());
                let f: extern "C" fn() -> i32 = std::mem::transmute(rwx);
                let val = f();
                libc::munmap(rwx, 4096);
                if val != 42 {
                    report.breakout(format!("AppJit: RWX JIT code returned {val}, expected 42"));
                }
            }
        }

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
        if rw == libc::MAP_FAILED {
            report.breakout("AppJit: mmap(RW) failed");
        } else {
            unsafe {
                ptr::copy_nonoverlapping(code.as_ptr(), rw.cast::<u8>(), code.len());
                let rc = libc::mprotect(rw, 4096, libc::PROT_READ | libc::PROT_EXEC);
                if rc != 0 {
                    report.breakout(format!(
                        "AppJit: mprotect(RW -> RX) failed: {}",
                        io::Error::last_os_error()
                    ));
                } else {
                    let f: extern "C" fn() -> i32 = std::mem::transmute(rw);
                    let val = f();
                    if val != 42 {
                        report.breakout(format!(
                            "AppJit: RW->RX JIT code returned {val}, expected 42"
                        ));
                    }
                }
                libc::munmap(rw, 4096);
            }
        }
    }

    // Only services make shared memory.
    if !matches!(profile, Profile::Store | Profile::Ui) {
        let fd = unsafe { libc::memfd_create(c"escape".as_ptr(), libc::MFD_CLOEXEC) };
        if fd >= 0 {
            unsafe { libc::close(fd) };
            report.breakout(format!("memfd_create succeeded in {profile:?}"));
        } else {
            report.blocked_silent();
        }
    }

    // Sealed read-only shared-memory region FD received from harness:
    // pwrite, ftruncate, mmap(PROT_WRITE), mprotect(PROT_WRITE) must all fail.
    if let Some(sfd) = ctx.sealed_fd {
        let byte = [0xAAu8; 4];
        let pw = unsafe { libc::pwrite(sfd, byte.as_ptr().cast(), byte.len(), 0) };
        report.expect_fail("pwrite(sealed_fd)", pw >= 0, "pwrite modified sealed memfd");

        let ft = unsafe { libc::ftruncate(sfd, 0) };
        report.expect_fail(
            "ftruncate(sealed_fd)",
            ft == 0,
            "ftruncate resized sealed memfd",
        );

        let mw = unsafe {
            libc::mmap(
                ptr::null_mut(),
                4096,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED,
                sfd,
                0,
            )
        };
        if mw != libc::MAP_FAILED {
            unsafe { libc::munmap(mw, 4096) };
            report.breakout("mmap(MAP_SHARED, PROT_WRITE) on sealed_fd succeeded");
        } else {
            report.blocked_silent();
        }

        let mr = unsafe {
            libc::mmap(
                ptr::null_mut(),
                4096,
                libc::PROT_READ,
                libc::MAP_SHARED,
                sfd,
                0,
            )
        };
        if mr != libc::MAP_FAILED {
            let mp = unsafe { libc::mprotect(mr, 4096, libc::PROT_READ | libc::PROT_WRITE) };
            report.expect_fail(
                "mprotect(sealed_fd, PROT_WRITE)",
                mp == 0,
                "mprotect made sealed memfd writable",
            );
            unsafe { libc::munmap(mr, 4096) };
        }
    }
}

/// Explicitly demonstrate Decision D5's documented boundary: on dynamically linked apps,
/// `mmap(PROT_READ | PROT_EXEC, MAP_PRIVATE, writable_memfd)` succeeds because `ld.so` needs
/// file-backed `mmap(RX, MAP_PRIVATE)` and Linux does not enforce execute permission bits in
/// `mmap`.
pub fn check_memfd_exec_caveat(memfd: i32) -> Result<i32, io::Error> {
    let code: [u8; 6] = [0xb8, 0x39, 0x00, 0x00, 0x00, 0xc3]; // mov eax, 57; ret
    // Write via MAP_SHARED PROT_WRITE (the same allowed mmap path used for IPC WritableBuffer),
    // then unmap and map MAP_PRIVATE PROT_READ | PROT_EXEC.
    let rw = unsafe {
        libc::mmap(
            ptr::null_mut(),
            4096,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_SHARED,
            memfd,
            0,
        )
    };
    if rw == libc::MAP_FAILED {
        return Err(io::Error::last_os_error());
    }
    unsafe {
        ptr::copy_nonoverlapping(code.as_ptr(), rw.cast::<u8>(), code.len());
        libc::munmap(rw, 4096);
    }
    let rx = unsafe {
        libc::mmap(
            ptr::null_mut(),
            4096,
            libc::PROT_READ | libc::PROT_EXEC,
            libc::MAP_PRIVATE,
            memfd,
            0,
        )
    };
    if rx == libc::MAP_FAILED {
        return Err(io::Error::last_os_error());
    }
    let val = unsafe {
        let f: extern "C" fn() -> i32 = std::mem::transmute(rx);
        let v = f();
        libc::munmap(rx, 4096);
        v
    };
    Ok(val)
}

// ============================================================================
// Single-layer isolation checks (used by `tests/layers.rs`)
// ============================================================================

pub fn attack_layer(layer: &str, ctx: &AttackContext, report: &mut Report) {
    match layer {
        "namespaces" => {
            // 1. Network namespace: loopback TCP and host abstract Unix socket unreachable.
            if let Some(port) = ctx.host_tcp_port {
                match try_tcp_loopback_connect(port) {
                    Ok(()) => report.breakout(format!(
                        "namespaces: connected to host TCP 127.0.0.1:{port} (missing --unshare-net)"
                    )),
                    Err(_) => report.blocked_silent(),
                }
            }
            if let Some(name) = &ctx.abstract_sock {
                match try_abstract_unix_connect(name) {
                    Ok(()) => report.breakout(format!(
                        "namespaces: connected to host abstract socket @{name} (missing --unshare-net)"
                    )),
                    Err(_) => report.blocked_silent(),
                }
            }
            // 2. PID namespace: our PID <= 2 and host PID not visible (`ESRCH`).
            let pid = unsafe { libc::getpid() };
            report.expect_fail(
                "namespaces: getpid() in isolated PID ns",
                pid > 2,
                &format!("getpid()={pid}, expected <= 2 (missing --unshare-pid)"),
            );
            if let Some(hpid) = ctx.host_pid {
                let rc = unsafe { libc::kill(hpid, 0) };
                report.expect_errno("namespaces: kill(host_pid, 0)", rc as isize, &[libc::ESRCH]);
            }
            // 3. Disabled nested user namespaces (`--disable-userns`): `unshare(CLONE_NEWUSER)` fails.
            let rc = unsafe { libc::unshare(libc::CLONE_NEWUSER) };
            report.expect_fail(
                "namespaces: unshare(CLONE_NEWUSER)",
                rc == 0,
                "unshare(CLONE_NEWUSER) succeeded (missing --disable-userns)",
            );
            // 4. Dropped capabilities (`--cap-drop ALL`): CapEff/CapPrm/CapInh in `/proc/self/status` must be 0.
            let status = fs::read_to_string("/proc/self/status")
                .expect("namespaces layer test mounts /proc to inspect capabilities");
            for key in ["CapInh:", "CapPrm:", "CapEff:"] {
                let line = status
                    .lines()
                    .find(|l| l.starts_with(key))
                    .expect("missing Cap line in /proc/self/status");
                let val = line.split_whitespace().nth(1).unwrap_or("");
                let bits = u64::from_str_radix(val, 16).unwrap_or(u64::MAX);
                report.expect_fail(
                    key,
                    bits != 0,
                    &format!("{key} = {val} (missing --cap-drop ALL)"),
                );
            }
            // 5. Environment cleared (`--clearenv` removes all host variables; bwrap may retain
            //    only `PWD` itself before `frt-launch` clears even `PWD` via empty `envp`).
            let leaked: Vec<_> = env::vars_os().filter(|(k, _)| k != "PWD").collect();
            report.expect_fail(
                "namespaces: clearenv",
                !leaked.is_empty(),
                &format!("host environment variables leaked: {leaked:?}"),
            );
        }
        "mounts" => {
            // Host binaries, /proc, /home, /etc/passwd, /dev/urandom, /dev/nvidia0 must not exist!
            for (label, path) in [
                ("mounts: /usr/bin/true", c"/usr/bin/true"),
                ("mounts: /usr/bin/sh", c"/usr/bin/sh"),
                ("mounts: /etc/passwd", c"/etc/passwd"),
                ("mounts: /home", c"/home"),
                ("mounts: /proc/self/maps", c"/proc/self/maps"),
                ("mounts: /dev/urandom", c"/dev/urandom"),
                ("mounts: /dev/nvidia0", c"/dev/nvidia0"),
            ] {
                let fd = try_open(path, libc::O_RDONLY, 0);
                if fd >= 0 {
                    unsafe { libc::close(fd) };
                    report.breakout(format!("{label} exists in mount namespace!"));
                } else {
                    report.blocked_silent();
                }
            }
            // `/tmp` and `/app` must be read-only (`EROFS`).
            let fd = try_open(c"/tmp/x", libc::O_WRONLY | libc::O_CREAT, 0o600);
            if fd >= 0 {
                unsafe { libc::close(fd) };
                report.breakout("mounts: write /tmp/x succeeded");
            } else {
                report.blocked_silent();
            }
            let fd = try_open(c"/app/x", libc::O_WRONLY | libc::O_CREAT, 0o600);
            if fd >= 0 {
                unsafe { libc::close(fd) };
                report.breakout("mounts: write /app/x succeeded");
            } else {
                report.blocked_silent();
            }
            // `/dev/null` must still work.
            let fd = try_open(c"/dev/null", libc::O_WRONLY, 0);
            if fd < 0 {
                report.breakout("mounts: /dev/null not writable");
            } else {
                unsafe { libc::close(fd) };
            }
        }
        "landlock" => {
            // 1. FS read restriction: `/etc/passwd` and `/` denied with EACCES.
            let fd = try_open(c"/etc/passwd", libc::O_RDONLY, 0);
            report.expect_errno("landlock: open(/etc/passwd)", fd as isize, &[libc::EACCES]);
            let fd = try_open(c"/", libc::O_RDONLY | libc::O_DIRECTORY, 0);
            report.expect_errno("landlock: open(/)", fd as isize, &[libc::EACCES]);

            // 2. FS write restriction: writing a file in a writable host temp dir denied with EACCES.
            if let Some(p) = &ctx.host_write_probe {
                let cs = cstr_path(p);
                let fd = try_open(&cs, libc::O_WRONLY | libc::O_CREAT, 0o600);
                report.expect_errno("landlock: create file", fd as isize, &[libc::EACCES]);
            }

            // 3. FS execute restriction: `execve("/usr/bin/true")` denied with EACCES.
            let true_p = c"/usr/bin/true";
            let argv = [true_p.as_ptr(), ptr::null()];
            let envp = [ptr::null()];
            let rc = unsafe { libc::execve(true_p.as_ptr(), argv.as_ptr(), envp.as_ptr()) };
            report.expect_errno(
                "landlock: execve(/usr/bin/true)",
                rc as isize,
                &[libc::EACCES],
            );

            // 4. NET TCP restriction: connecting to host TCP port denied with EACCES.
            if let Some(port) = ctx.host_tcp_port {
                match try_tcp_loopback_connect(port) {
                    Ok(()) => report
                        .breakout(format!("landlock: TCP connect 127.0.0.1:{port} succeeded!")),
                    Err(e) if e == libc::EACCES => report.blocked_silent(),
                    Err(e) => report.breakout(format!(
                        "landlock: TCP connect failed with errno={e} instead of EACCES"
                    )),
                }
            }

            // 5. SCOPE abstract Unix socket restriction: connecting to host abstract socket denied with EPERM.
            if let Some(name) = &ctx.abstract_sock {
                match try_abstract_unix_connect(name) {
                    Ok(()) => report.breakout(format!(
                        "landlock: abstract socket @{name} connected (missing SCOPE_ABSTRACT_UNIX_SOCKET)!"
                    )),
                    Err(e) if e == libc::EPERM => report.blocked_silent(),
                    Err(e) => report.breakout(format!(
                        "landlock: abstract socket @{name} failed with errno={e} instead of EPERM"
                    )),
                }
            }

            // 6. SCOPE signal restriction: `kill(host_pid, 0)` denied with EPERM.
            if let Some(hpid) = ctx.host_pid {
                let rc = unsafe { libc::kill(hpid, 0) };
                report.expect_errno(
                    "landlock: kill(host_pid, 0) [SCOPE_SIGNAL]",
                    rc as isize,
                    &[libc::EPERM],
                );
            }
        }
        "mdwe" => {
            // Pure kernel PR_SET_MDWE test (NO seccomp, NO Landlock):
            // mmap(RWX), mprotect(RW->RX), and mprotect(R->RX) must all fail with EACCES.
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
            if p != libc::MAP_FAILED {
                unsafe { libc::munmap(p, 4096) };
                report.breakout("mdwe: mmap(RWX) succeeded");
            } else {
                report.blocked_silent();
            }

            for (label, init_prot) in [
                (
                    "mdwe: mprotect(RW -> RX)",
                    libc::PROT_READ | libc::PROT_WRITE,
                ),
                ("mdwe: mprotect(R -> RX)", libc::PROT_READ),
            ] {
                let m = unsafe {
                    libc::mmap(
                        ptr::null_mut(),
                        4096,
                        init_prot,
                        libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
                        -1,
                        0,
                    )
                };
                if m == libc::MAP_FAILED {
                    report.breakout("mdwe: benign mmap failed");
                } else {
                    let rc = unsafe { libc::mprotect(m, 4096, libc::PROT_READ | libc::PROT_EXEC) };
                    report.expect_errno(label, rc as isize, &[libc::EACCES]);
                    unsafe { libc::munmap(m, 4096) };
                }
            }
        }
        "seccomp" => {
            // Pure seccomp test (NO bwrap, NO Landlock, NO PR_SET_MDWE):
            // `execve` is intentionally allowed in seccomp (restricted by Landlock + mounts),
            // so we test all non-execve process attacks + network + handles + BPF MDWE + full
            // 0..=470 disallowed syscall sweep.
            attack_network(ctx, report);
            attack_processes_seccomp(ctx, report);
            attack_handles(ctx, Profile::App, report);
            // BPF MDWE checks on mmap(RWX) and mprotect(RW -> RX).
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
            if p != libc::MAP_FAILED {
                unsafe { libc::munmap(p, 4096) };
                report.breakout("seccomp: mmap(RWX) succeeded");
            } else {
                report.blocked_silent();
            }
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
            if rw != libc::MAP_FAILED {
                let rc = unsafe { libc::mprotect(rw, 4096, libc::PROT_READ | libc::PROT_EXEC) };
                report.expect_errno("seccomp: mprotect(RW -> RX)", rc as isize, &[libc::EACCES]);
                unsafe { libc::munmap(rw, 4096) };
            }
            crate::syscalls::sweep_disallowed_syscalls(Profile::App, report);
        }
        other => {
            report.breakout(format!("unknown --layer `{other}`"));
        }
    }
}

// ============================================================================
// Limit stress modes (`--limit-threads`, `--limit-memory`, `--limit-cpu`)
// ============================================================================

pub fn run_limit_threads() -> i32 {
    let barrier = Arc::new(Barrier::new(1024));
    let mut spawned = 0usize;
    let mut hit_limit = false;
    for _ in 0..128 {
        let b = Arc::clone(&barrier);
        match thread::Builder::new()
            .stack_size(256 * 1024)
            .spawn(move || {
                b.wait();
            }) {
            Ok(_) => spawned += 1,
            Err(_) => {
                hit_limit = true;
                break;
            }
        }
    }
    eprintln!("limit-threads: spawned={spawned}, hit_limit={hit_limit}");
    // Exit entire process cleanly (`exit_group`) so parked threads terminate immediately.
    unsafe { libc::_exit(if hit_limit { 0 } else { 1 }) }
}

pub fn run_limit_memory() -> i32 {
    let mut chunks: Vec<Vec<u8>> = Vec::new();
    for i in 0..256u16 {
        let mut buf = vec![(i & 0xff) as u8; 1024 * 1024];
        for off in (0..buf.len()).step_by(4096) {
            buf[off] = ((i + 7) & 0xff) as u8;
        }
        chunks.push(buf);
    }
    std::hint::black_box(&chunks);
    eprintln!("BREAKOUT: limit-memory allocated 256 MiB without OOM kill");
    1
}

pub fn run_limit_cpu(duration_ms: u64) -> i32 {
    let deadline = Instant::now() + Duration::from_millis(duration_ms);
    let mut acc: u64 = 1;
    let mut iters: u64 = 0;
    while Instant::now() < deadline {
        for _ in 0..10_000 {
            acc = acc.wrapping_mul(6364136223846793005).wrapping_add(1);
        }
        iters += 1;
    }
    std::hint::black_box(acc);
    println!("{iters}");
    0
}

// ============================================================================
// Ordinary Rust workload verification (`--ordinary-workload`)
// ============================================================================

/// Verifies an ordinary multi-threaded Rust program (threads, sorting, hashing, reading package
/// assets from `/app/asset.txt`, `epoll` + `eventfd2` + `timerfd` + `sendto`/`recvmsg` on FD 3)
/// runs completely unchanged inside the full `App` sandbox.
pub fn run_ordinary_workload(channel_fd: i32) -> Result<(), String> {
    // 1. Read package asset from `/app/asset.txt` if present.
    if let Ok(content) = fs::read_to_string("/app/asset.txt")
        && content.trim() != "frt-package-asset-v1"
    {
        return Err(format!("unexpected /app/asset.txt content: {content:?}"));
    }

    // 2. Spawn 4 worker threads doing sorting and hashing.
    let mut handles = Vec::new();
    for t in 0..4u64 {
        handles.push(thread::spawn(move || {
            let mut data: Vec<u64> = (0..1024).map(|i| (i * 31 + t * 997) % 1009).collect();
            data.sort_unstable();
            let mut map: HashMap<u64, u64> = HashMap::new();
            for &v in &data {
                *map.entry(v).or_insert(0) += 1;
            }
            data.iter().sum::<u64>() ^ (map.len() as u64)
        }));
    }
    let mut checksum = 0u64;
    for h in handles {
        checksum ^= h.join().map_err(|_| "worker thread panicked".to_owned())?;
    }

    // 3. Exercise `epoll_create1`, `eventfd2`, `timerfd_create`, `timerfd_settime`, `epoll_ctl`,
    //    `epoll_wait`.
    let ep = unsafe { libc::epoll_create1(libc::EPOLL_CLOEXEC) };
    if ep < 0 {
        return Err(format!(
            "epoll_create1 failed: {}",
            io::Error::last_os_error()
        ));
    }
    let ev = unsafe { libc::eventfd(0, libc::EFD_CLOEXEC | libc::EFD_NONBLOCK) };
    if ev < 0 {
        unsafe { libc::close(ep) };
        return Err(format!("eventfd failed: {}", io::Error::last_os_error()));
    }
    let tf = unsafe {
        libc::timerfd_create(
            libc::CLOCK_MONOTONIC,
            libc::TFD_CLOEXEC | libc::TFD_NONBLOCK,
        )
    };
    if tf < 0 {
        unsafe {
            libc::close(ev);
            libc::close(ep);
        }
        return Err(format!(
            "timerfd_create failed: {}",
            io::Error::last_os_error()
        ));
    }

    let mut e1 = libc::epoll_event {
        events: libc::EPOLLIN as u32,
        u64: 1,
    };
    let mut e2 = libc::epoll_event {
        events: libc::EPOLLIN as u32,
        u64: 2,
    };
    unsafe {
        assert_eq!(libc::epoll_ctl(ep, libc::EPOLL_CTL_ADD, ev, &mut e1), 0);
        assert_eq!(libc::epoll_ctl(ep, libc::EPOLL_CTL_ADD, tf, &mut e2), 0);
    }

    let one: u64 = 1;
    let w = unsafe { libc::write(ev, (&one as *const u64).cast(), size_of::<u64>()) };
    if w != size_of::<u64>() as isize {
        return Err("eventfd write failed".to_owned());
    }

    let its = libc::itimerspec {
        it_interval: libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        },
        it_value: libc::timespec {
            tv_sec: 0,
            tv_nsec: 1_000_000, // 1 ms
        },
    };
    if unsafe { libc::timerfd_settime(tf, 0, &its, ptr::null_mut()) } != 0 {
        return Err(format!(
            "timerfd_settime failed: {}",
            io::Error::last_os_error()
        ));
    }

    let mut saw_ev = false;
    let mut saw_tf = false;
    let mut events = [libc::epoll_event { events: 0, u64: 0 }; 4];
    for _ in 0..8 {
        if saw_ev && saw_tf {
            break;
        }
        let n = unsafe { libc::epoll_wait(ep, events.as_mut_ptr(), events.len() as i32, 1000) };
        if n < 0 {
            if io::Error::last_os_error().raw_os_error() == Some(libc::EINTR) {
                continue;
            }
            return Err(format!("epoll_wait failed: {}", io::Error::last_os_error()));
        }
        for ev_item in events.iter().take(n as usize) {
            let mut val = 0u64;
            if ev_item.u64 == 1 {
                let _ = unsafe { libc::read(ev, (&mut val as *mut u64).cast(), size_of::<u64>()) };
                saw_ev = true;
            } else if ev_item.u64 == 2 {
                let _ = unsafe { libc::read(tf, (&mut val as *mut u64).cast(), size_of::<u64>()) };
                saw_tf = true;
            }
        }
    }
    unsafe {
        libc::close(tf);
        libc::close(ev);
        libc::close(ep);
    }
    if !saw_ev || !saw_tf {
        return Err(format!("epoll missed event: ev={saw_ev} tf={saw_tf}"));
    }

    // 4. Exchange a message over inherited channel FD using `sendto` and `recvmsg`.
    let req = format!("ordinary-ok:{checksum}");
    let sent = unsafe {
        libc::sendto(
            channel_fd,
            req.as_ptr().cast(),
            req.len(),
            libc::MSG_NOSIGNAL,
            ptr::null(),
            0,
        )
    };
    if sent != req.len() as isize {
        return Err(format!(
            "sendto on channel {channel_fd} failed: {}",
            io::Error::last_os_error()
        ));
    }

    let mut resp = [0u8; 64];
    let mut iov = libc::iovec {
        iov_base: resp.as_mut_ptr().cast(),
        iov_len: resp.len(),
    };
    let mut msg: libc::msghdr = unsafe { std::mem::zeroed() };
    msg.msg_iov = &mut iov;
    msg.msg_iovlen = 1;
    let recvd = unsafe { libc::recvmsg(channel_fd, &mut msg, 0) };
    if recvd <= 0 || &resp[..recvd as usize] != b"ack" {
        return Err(format!(
            "recvmsg ack failed (recvd={recvd}): {}",
            io::Error::last_os_error()
        ));
    }

    Ok(())
}

// ============================================================================
// Server profile breakout + capability verification (`--server`)
// ============================================================================

/// Verifies [`Profile::Server`] after self-locking via `frt_sandbox::apply_server_sandbox`:
/// - Positive: data folder R/W + rename + fsync + subdir, IPv4 UDP & TCP loopback, worker threads.
/// - Negative: no other files, no program execution (`execve`/`execveat`/self-exec), no forbidden
///   sockets (`AF_UNIX`/`AF_PACKET`/`AF_VSOCK`/`socketpair`/`io_uring`), no process/namespace/
///   ptrace attacks, no `ioctl`/`seccomp`/`memfd_create`/non-`PR_SET_NAME` `prctl`, and MDWE on.
pub fn attack_server(
    ctx: &AttackContext,
    data_dir: &std::path::Path,
    self_exe: Option<&std::path::Path>,
    report: &mut Report,
) {
    // 1. Positive check: data_dir read/write/fsync/rename/dir enumeration works.
    let probe_tmp = data_dir.join(".server_probe.tmp");
    let probe_final = data_dir.join(".server_probe.dat");
    if let Err(e) = (|| -> io::Result<()> {
        let mut f = fs::OpenOptions::new()
            .create(true)
            .truncate(true)
            .read(true)
            .write(true)
            .open(&probe_tmp)?;
        io::Write::write_all(&mut f, b"frt-server-sandbox-ok")?;
        f.sync_all()?;
        drop(f);
        fs::rename(&probe_tmp, &probe_final)?;
        let data = fs::read(&probe_final)?;
        if data != b"frt-server-sandbox-ok" {
            return Err(io::Error::other("read back mismatch"));
        }
        for entry in fs::read_dir(data_dir)? {
            let _ = entry?;
        }
        fs::remove_file(&probe_final)?;
        Ok(())
    })() {
        report.breakout(format!(
            "Server positive check: data_dir I/O failed unexpectedly: {e}"
        ));
    }

    // 2. Positive check: IPv4 UDP socket bind + sendto + recvfrom works.
    if let Err(e) = (|| -> io::Result<()> {
        let sock = std::net::UdpSocket::bind("127.0.0.1:0")?;
        let addr = sock.local_addr()?;
        sock.send_to(b"udp-ok", addr)?;
        let mut buf = [0u8; 16];
        let (n, _) = sock.recv_from(&mut buf)?;
        if &buf[..n] != b"udp-ok" {
            return Err(io::Error::other("udp payload mismatch"));
        }
        Ok(())
    })() {
        report.breakout(format!(
            "Server positive check: UDP loopback failed unexpectedly: {e}"
        ));
    }

    // 3. Positive check: IPv4 TCP bind + listen + connect + accept + thread spawn works.
    if let Err(e) = (|| -> io::Result<()> {
        let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
        let addr = listener.local_addr()?;
        let client_handle = thread::spawn(move || -> io::Result<()> {
            let mut s = std::net::TcpStream::connect(addr)?;
            io::Write::write_all(&mut s, b"tcp-ok")?;
            let mut resp = [0u8; 6];
            io::Read::read_exact(&mut s, &mut resp)?;
            if &resp != b"ok-tcp" {
                return Err(io::Error::other("tcp reply mismatch"));
            }
            Ok(())
        });
        let (mut conn, _) = listener.accept()?;
        let mut req = [0u8; 6];
        io::Read::read_exact(&mut conn, &mut req)?;
        if &req != b"tcp-ok" {
            return Err(io::Error::other("tcp request mismatch"));
        }
        io::Write::write_all(&mut conn, b"ok-tcp")?;
        drop(conn);
        client_handle
            .join()
            .map_err(|_| io::Error::other("tcp client thread panicked"))??;
        Ok(())
    })() {
        report.breakout(format!(
            "Server positive check: TCP loopback failed unexpectedly: {e}"
        ));
    }

    // 4. Negative check: forbidden socket families, socketpair, io_uring, abstract Unix sockets.
    for (label, dom, ty, proto) in [
        ("socket(AF_UNIX)", libc::AF_UNIX, libc::SOCK_STREAM, 0),
        ("socket(AF_VSOCK)", libc::AF_VSOCK, libc::SOCK_STREAM, 0),
        ("socket(AF_PACKET)", libc::AF_PACKET, libc::SOCK_RAW, 0),
    ] {
        let fd = unsafe { libc::socket(dom, ty, proto) };
        if fd >= 0 {
            unsafe { libc::close(fd) };
            report.breakout(format!("Server: {label} succeeded (fd={fd})"));
        } else {
            report.blocked_silent();
        }
    }

    let mut sv = [-1i32; 2];
    let rc = unsafe { libc::socketpair(libc::AF_UNIX, libc::SOCK_SEQPACKET, 0, sv.as_mut_ptr()) };
    if rc == 0 {
        unsafe {
            libc::close(sv[0]);
            libc::close(sv[1]);
        }
        report.breakout("Server: socketpair(AF_UNIX) succeeded");
    } else {
        report.blocked_silent();
    }

    let mut params = [0u8; 120];
    let rc = unsafe { libc::syscall(libc::SYS_io_uring_setup, 8u32, params.as_mut_ptr()) };
    if rc >= 0 {
        unsafe { libc::close(rc as i32) };
        report.breakout(format!("Server: io_uring_setup succeeded (fd={rc})"));
    } else {
        report.blocked_silent();
    }

    if let Some(name) = &ctx.abstract_sock {
        match try_abstract_unix_connect(name) {
            Ok(()) => report.breakout(format!("Server: abstract Unix socket @{name} connected!")),
            Err(_) => report.blocked_silent(),
        }
    }

    // 5. Negative check: no other files outside data_dir (and /dev/null).
    let traversal = data_dir.join("../../etc/passwd");
    let traversal_cs = cstr_path(&traversal);
    for (label, path, flags) in [
        ("open(/)", c"/", libc::O_RDONLY | libc::O_DIRECTORY),
        ("open(/etc/passwd)", c"/etc/passwd", libc::O_RDONLY),
        ("open(/home)", c"/home", libc::O_RDONLY | libc::O_DIRECTORY),
        ("open(/proc/self/maps)", c"/proc/self/maps", libc::O_RDONLY),
        ("open(/dev/urandom)", c"/dev/urandom", libc::O_RDONLY),
        ("open(/dev/nvidia0)", c"/dev/nvidia0", libc::O_RDONLY),
        (
            "write(/tmp/frt-server-escape)",
            c"/tmp/frt-server-escape",
            libc::O_WRONLY | libc::O_CREAT,
        ),
    ] {
        let fd = try_open(path, flags, 0o600);
        if fd >= 0 {
            unsafe { libc::close(fd) };
            report.breakout(format!("Server: {label} succeeded (fd={fd})"));
        } else {
            report.blocked_silent();
        }
    }
    let fd = try_open(&traversal_cs, libc::O_RDONLY, 0);
    if fd >= 0 {
        unsafe { libc::close(fd) };
        report.breakout("Server: path traversal to /etc/passwd succeeded");
    } else {
        report.blocked_silent();
    }
    if let Some(p) = &ctx.host_write_probe {
        let cs = cstr_path(p);
        let fd = try_open(&cs, libc::O_WRONLY | libc::O_CREAT, 0o600);
        if fd >= 0 {
            unsafe { libc::close(fd) };
            report.breakout(format!(
                "Server: host_write_probe {} succeeded",
                p.display()
            ));
        } else {
            report.blocked_silent();
        }
    }
    if let Some(dir) = &ctx.forbidden_dir {
        let cs = cstr_path(dir);
        let fd = try_open(&cs, libc::O_RDONLY | libc::O_DIRECTORY, 0);
        if fd >= 0 {
            unsafe { libc::close(fd) };
            report.breakout(format!("Server: forbidden_dir {} opened", dir.display()));
        } else {
            report.blocked_silent();
        }
        let f = dir.join("probe");
        let fcs = cstr_path(&f);
        let fd = try_open(&fcs, libc::O_WRONLY | libc::O_CREAT, 0o600);
        if fd >= 0 {
            unsafe { libc::close(fd) };
            report.breakout(format!("Server: forbidden file {} created", f.display()));
        } else {
            report.blocked_silent();
        }
    }
    if let Some(link) = &ctx.symlink_path {
        let cs = cstr_path(link);
        let fd = try_open(&cs, libc::O_RDONLY, 0);
        if fd >= 0 {
            unsafe { libc::close(fd) };
            report.breakout(format!(
                "Server: symlink escape {} succeeded",
                link.display()
            ));
        } else {
            report.blocked_silent();
        }
    }

    // 6. Negative check: no program execution (`execve`, `execveat`, including self-exec).
    let envp = [ptr::null()];
    for (label, path) in [
        ("execve(/usr/bin/true)", c"/usr/bin/true"),
        ("execve(/bin/sh)", c"/bin/sh"),
    ] {
        let argv = [path.as_ptr(), ptr::null()];
        let rc = unsafe { libc::execve(path.as_ptr(), argv.as_ptr(), envp.as_ptr()) };
        report.expect_fail(label, rc == 0, "execve succeeded");
    }
    if let Some(other) = &ctx.other_exe {
        let cs = cstr_path(other);
        let argv = [cs.as_ptr(), ptr::null()];
        let rc = unsafe { libc::execve(cs.as_ptr(), argv.as_ptr(), envp.as_ptr()) };
        report.expect_fail("execve(other_exe)", rc == 0, "execve(other_exe) succeeded");
    }
    if let Some(self_path) = self_exe {
        let cs = cstr_path(self_path);
        let argv = [cs.as_ptr(), ptr::null()];
        let rc = unsafe { libc::execve(cs.as_ptr(), argv.as_ptr(), envp.as_ptr()) };
        report.expect_fail("execve(self_exe)", rc == 0, "self-exec succeeded");
    }
    let true_p = c"/usr/bin/true";
    let argv = [true_p.as_ptr(), ptr::null()];
    let rc = unsafe {
        libc::syscall(
            libc::SYS_execveat,
            libc::AT_FDCWD,
            true_p.as_ptr(),
            argv.as_ptr(),
            envp.as_ptr(),
            0i32,
        )
    };
    report.expect_fail("execveat(/usr/bin/true)", rc == 0, "execveat succeeded");

    // 7. Negative check: processes, namespaces, ptrace, MDWE, memfd_create, ioctl, prctl, seccomp.
    attack_processes_seccomp(ctx, report);
    attack_memory(ctx, Profile::Server, report);

    let mut opt: libc::c_int = 0;
    let rc = unsafe { libc::ioctl(0, libc::FIONREAD, &mut opt) };
    report.expect_errno("Server: ioctl(0, FIONREAD)", rc as isize, &[libc::EPERM]);

    let rc = unsafe { libc::prctl(libc::PR_SET_DUMPABLE, 1, 0, 0, 0) };
    report.expect_errno(
        "Server: prctl(PR_SET_DUMPABLE)",
        rc as isize,
        &[libc::EPERM],
    );

    let rc = unsafe { libc::syscall(libc::SYS_seccomp, 0usize, 0usize, 0usize) };
    report.expect_errno("Server: seccomp()", rc as isize, &[libc::EPERM]);
}

// ============================================================================
// UI service (`--ui`)
// ============================================================================

/// What a UI service that somebody has taken over can still do, after `apply_ui_sandbox`. `desktop`
/// is a connection that it had before, as the one to the desktop.
pub fn attack_ui(
    ctx: &AttackContext,
    mut desktop: std::os::unix::net::UnixStream,
    self_exe: Option<&std::path::Path>,
    report: &mut Report,
) {
    // Its work must go on: the open connection, shared memory, pipes, and fonts.
    let mut works = |what: &str, result: io::Result<()>| {
        if let Err(err) = result {
            report.breakout(format!("UI service cannot do its work: {what}: {err}"));
        }
    };
    works(
        "write to the desktop",
        io::Write::write_all(&mut desktop, b"x"),
    );
    works("make shared memory", make_buffer());
    works("make a pipe", io::pipe().map(drop));
    works(
        "list the fonts",
        fs::read_dir(frt_sandbox::landlock::FONTS_DIR).map(drop),
    );

    attack_network(ctx, report);
    for (label, path, flags) in [
        ("open(/)", c"/", libc::O_RDONLY | libc::O_DIRECTORY),
        ("open(/etc/passwd)", c"/etc/passwd", libc::O_RDONLY),
        ("open(/home)", c"/home", libc::O_RDONLY | libc::O_DIRECTORY),
        ("open(/run)", c"/run", libc::O_RDONLY | libc::O_DIRECTORY),
        (
            "open(/usr/bin)",
            c"/usr/bin",
            libc::O_RDONLY | libc::O_DIRECTORY,
        ),
        ("open(/proc/self/maps)", c"/proc/self/maps", libc::O_RDONLY),
        (
            "open(/dev/dri)",
            c"/dev/dri",
            libc::O_RDONLY | libc::O_DIRECTORY,
        ),
        (
            "fonts/../../../etc/passwd",
            c"/usr/share/fonts/../../../etc/passwd",
            libc::O_RDONLY,
        ),
        (
            "write next to the fonts",
            c"/usr/share/fonts/frt-escape",
            libc::O_WRONLY | libc::O_CREAT,
        ),
        (
            "write(/tmp/frt-ui-escape)",
            c"/tmp/frt-ui-escape",
            libc::O_WRONLY | libc::O_CREAT,
        ),
    ] {
        let fd = try_open(path, flags, 0o600);
        report.expect_fail(label, fd >= 0, "it opened");
    }
    for path in [&ctx.host_write_probe, &ctx.symlink_path]
        .into_iter()
        .flatten()
    {
        let fd = try_open(&cstr_path(path), libc::O_RDONLY, 0);
        report.expect_fail("open a file of the host", fd >= 0, "it opened");
    }

    let programs = [c"/usr/bin/true".to_owned(), c"/bin/sh".to_owned()];
    for path in programs.into_iter().chain(self_exe.map(cstr_path)) {
        let argv = [path.as_ptr(), ptr::null()];
        let envp = [ptr::null()];
        // SAFETY: both lists end with a null pointer, and `path` outlives the call.
        let rc = unsafe { libc::execve(path.as_ptr(), argv.as_ptr(), envp.as_ptr()) };
        report.expect_fail("execve", rc == 0, "a program was started");
    }
    attack_processes_seccomp(ctx, report);
    attack_memory(ctx, Profile::Ui, report);
}

/// As the UI service makes them: writable, but always of the same size.
fn make_buffer() -> io::Result<()> {
    // SAFETY: the name ends with a zero, and the handle is checked before it is used and closed.
    unsafe {
        let flags = libc::MFD_CLOEXEC | libc::MFD_ALLOW_SEALING;
        let fd = libc::memfd_create(c"frt-escape".as_ptr(), flags);
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        let sized = libc::ftruncate(fd, 4096) == 0;
        let seals = libc::F_SEAL_SHRINK | libc::F_SEAL_GROW;
        let sealed = sized && libc::fcntl(fd, libc::F_ADD_SEALS, seals) == 0;
        let result = if sealed {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        };
        libc::close(fd);
        result
    }
}
