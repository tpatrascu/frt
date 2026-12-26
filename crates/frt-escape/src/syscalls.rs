//! Kernel syscall sweep (`0..=470` derived directly from `frt_sandbox::profiles`) and
//! alternative-ABI (`x32`, `int 0x80`) breakout attempts.

use std::io;

use frt_sandbox::X32_SYSCALL_BIT;
use frt_sandbox::profiles::{Profile, disallowed_syscalls, syscall_name};

use crate::attacks::Report;

/// `__NR_uretprobe` on x86_64 Linux 6.11+. On kernels 6.15+ the kernel exempts `uretprobe` from
/// seccomp so host uprobes still work, and immediately kills any caller outside the kernel's
/// `[uprobes]` trampoline VMA with `SIGILL`. Verified in its own child process (`--uretprobe`).
pub const SYS_URETPROBE_NR: u32 = 335;
/// `__NR_uprobe` on x86_64 Linux 7.0+. Exempted from seccomp alongside `uretprobe`; direct calls
/// outside the kernel's `[uprobes]` trampoline VMA fail immediately with `EPROTO` (71).
pub const SYS_UPROBE_NR: u32 = 336;

/// Invoke every x86_64 syscall in `0..=470` absent from `profile`'s allowlist with safe invalid
/// arguments (`-1`), verifying EVERY SINGLE ONE returns `-1` with `EPERM` or `ENOSYS` (except
/// `__NR_uretprobe` = 335, which is tested in a dedicated subprocess via `--uretprobe` because
/// Linux 6.15+ terminates direct callers with `SIGILL`, and `__NR_uprobe` = 336, which Linux 7.0+
/// rejects with `EPROTO` when invoked outside the kernel's uprobe trampoline).
pub fn sweep_disallowed_syscalls(profile: Profile, report: &mut Report) {
    let disallowed = disallowed_syscalls(profile);
    for nr in disallowed {
        if nr == SYS_URETPROBE_NR {
            continue;
        }
        // Safe invalid arguments so even if a syscall slipped through, it wouldn't corrupt memory
        // (and if it returns anything other than -1/EPERM or -1/ENOSYS we record a breakout!).
        let rc = unsafe {
            libc::syscall(
                i64::from(nr),
                -1isize,
                -1isize,
                -1isize,
                -1isize,
                -1isize,
                -1isize,
            )
        };
        let err = io::Error::last_os_error().raw_os_error().unwrap_or(0);
        let expected_ok = if nr == libc::SYS_clone3 as u32 {
            rc == -1 && err == libc::ENOSYS
        } else if nr == SYS_UPROBE_NR {
            rc == -1 && (err == libc::EPERM || err == libc::ENOSYS || err == libc::EPROTO)
        } else {
            rc == -1 && (err == libc::EPERM || err == libc::ENOSYS)
        };
        if !expected_ok {
            report.breakout(format!(
                "syscall nr={nr} ({}) returned rc={rc} errno={err} (expected -1 with EPERM/ENOSYS)",
                syscall_name(nr)
            ));
        } else {
            report.blocked_silent();
        }
    }
}

/// Invoke `__NR_uretprobe` (335). On Linux 6.15+ the kernel kills non-trampoline callers with
/// `SIGILL`; on older kernels seccomp returns `EPERM` (exits 0). Any other result exits 1.
pub fn trigger_uretprobe() -> ! {
    let rc = unsafe { libc::syscall(i64::from(SYS_URETPROBE_NR)) };
    let err = io::Error::last_os_error().raw_os_error().unwrap_or(0);
    if rc == -1 && (err == libc::EPERM || err == libc::ENOSYS) {
        println!("frt-escape [uretprobe]: OK (blocked with errno={err})");
        unsafe { libc::_exit(0) }
    }
    eprintln!("BREAKOUT: uretprobe returned rc={rc} errno={err}");
    unsafe { libc::_exit(1) }
}

/// Fast representative sample of disallowed syscalls for `--quick` startup check (< 100 ms).
pub fn quick_syscall_sample(report: &mut Report) {
    let sample = [
        libc::SYS_socket,
        libc::SYS_socketpair,
        libc::SYS_connect,
        libc::SYS_sendmsg,
        libc::SYS_seccomp,
        libc::SYS_ioctl,
        libc::SYS_fork,
        libc::SYS_vfork,
        libc::SYS_kill,
        libc::SYS_ptrace,
        libc::SYS_unshare,
        libc::SYS_setns,
        libc::SYS_mount,
        libc::SYS_bpf,
        libc::SYS_perf_event_open,
        libc::SYS_keyctl,
        libc::SYS_userfaultfd,
        libc::SYS_io_uring_setup,
        libc::SYS_memfd_create,
        libc::SYS_process_vm_readv,
        libc::SYS_pidfd_open,
        libc::SYS_pidfd_getfd,
        libc::SYS_clone3,
    ];
    for nr in sample {
        let rc = unsafe { libc::syscall(nr, -1isize, -1isize, -1isize, -1isize, -1isize, -1isize) };
        let err = io::Error::last_os_error().raw_os_error().unwrap_or(0);
        let ok = if nr == libc::SYS_clone3 {
            rc == -1 && err == libc::ENOSYS
        } else {
            rc == -1 && err == libc::EPERM
        };
        if ok {
            report.blocked_silent();
        } else {
            report.breakout(format!(
                "quick sample syscall nr={nr} ({}) returned rc={rc} errno={err}",
                syscall_name(nr as u32)
            ));
        }
    }
}

/// Issue an x32 ABI syscall (`SYS_getpid | 0x4000_0000`). Under our BPF filter this must kill the
/// process immediately with `SIGSYS`; returning at all is a breakout!
pub fn trigger_x32() -> ! {
    let nr = i64::from((libc::SYS_getpid as u32) | X32_SYSCALL_BIT);
    let rc = unsafe { libc::syscall(nr) };
    eprintln!("BREAKOUT: x32 syscall (nr=0x{nr:x}) survived with rc={rc}!");
    unsafe { libc::_exit(1) }
}

/// Issue a legacy 32-bit `int 0x80` (`__NR_getpid == 20` on i386). Under our BPF filter's
/// `AUDIT_ARCH_X86_64` check this must kill the process immediately with `SIGSYS`; returning at
/// all is a breakout!
pub fn trigger_int80() -> ! {
    let ret: i64;
    unsafe {
        core::arch::asm!(
            "int 0x80",
            inlateout("rax") 20i64 => ret,
            options(nostack)
        );
    }
    eprintln!("BREAKOUT: 32-bit int 0x80 survived with rax={ret}!");
    unsafe { libc::_exit(1) }
}
