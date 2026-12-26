//! Linux process sandboxing for FRT apps and services.
//!
//! This crate intentionally depends only on `libc` (no database engine, no async runtime, no D-Bus
//! client) so the trusted launcher and broker stay small and easy to audit.

#![cfg(all(target_os = "linux", target_arch = "x86_64"))]

use std::io;

pub mod bpf;
pub mod bwrap;
pub mod checks;
pub mod landlock;
pub mod listener;
pub mod profiles;
pub mod scope;
pub mod systemd;

#[cfg(test)]
mod doc_check;

pub use bpf::{
    AUDIT_ARCH_X86_64, BpfProgram, DefaultAction, FORBIDDEN_CLONE_FLAGS, SECCOMP_RET_ALLOW,
    SECCOMP_RET_ERRNO, SECCOMP_RET_KILL_PROCESS, SECCOMP_RET_USER_NOTIF, SeccompData,
    X32_SYSCALL_BIT, build_filter1, build_filter2, eval_filter, eval_stack,
};
pub use bwrap::{
    BwrapError, BwrapInfo, BwrapSpec, BwrapVersion, DEFAULT_BWRAP_PATH, MIN_UNWARNED_BWRAP_VERSION,
    MountLayout, check_bwrap, parse_bwrap_version,
};
pub use checks::{
    SandboxedProcess, StartupCheckConfig, StartupCheckError, StartupChecks, StartupReport,
    spawn_sandboxed,
};
pub use landlock::{LandlockConfig, MIN_LANDLOCK_ABI};
pub use listener::{
    DEFAULT_DISTINCT_WARN_THRESHOLD, DEFAULT_MAX_REFUSED_PER_SEC, DrainOutcome, SeccompListener,
    SeccompNotif, SeccompNotifResp, SeccompNotifSizes, SyscallAction, SyscallTracker,
};
pub use profiles::{
    MAX_TESTED_SYSCALL_NR, Profile, SyscallEntry, SyscallGroup, SyscallRule, disallowed_syscalls,
    profile_entries, render_profile_markdown, syscall_name,
};
pub use scope::Scope;
pub use systemd::{
    FRT_SLICE, ScopedChild, StdioMode, SystemdError, check_systemd, list_active_frt_scopes,
    scope_cgroup_dir, spawn_in_scope, stop_scope, unique_unit_name,
};

/// `PR_SET_MDWE` from `<linux/prctl.h>`.
pub const PR_SET_MDWE: libc::c_int = 65;
/// `PR_MDWE_REFUSE_EXEC_GAIN` from `<linux/prctl.h>`.
pub const PR_MDWE_REFUSE_EXEC_GAIN: libc::c_ulong = 1 << 0;

/// Resource limits applied to a sandboxed process via its transient `systemd` scope in `frt.slice`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Hard memory ceiling (`MemoryMax=`), in bytes.
    pub memory_max_bytes: u64,
    /// Maximum tasks (processes + threads) (`TasksMax=`).
    pub tasks_max: u32,
    /// Relative CPU scheduling weight (`CPUWeight=`, 1..=10000).
    pub cpu_weight: u32,
}

impl Limits {
    /// Default visible app limits from `specs/frt_broker.md#63-limits-and-ending`.
    pub const APP_DEFAULT: Self = Self {
        memory_max_bytes: 1024 * 1024 * 1024, // 1 GiB
        tasks_max: 64,
        cpu_weight: 100,
    };

    /// Default store limits from `specs/frt_broker.md#63-limits-and-ending`.
    pub const STORE_DEFAULT: Self = Self {
        memory_max_bytes: 1024 * 1024 * 1024, // 1 GiB
        tasks_max: 64,
        cpu_weight: 200,
    };
}

/// Set `PR_SET_NO_NEW_PRIVS` on the calling thread (required for unprivileged Landlock,
/// `PR_SET_MDWE`, and seccomp).
pub fn set_no_new_privs() -> io::Result<()> {
    let rc = unsafe { libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) };
    if rc < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

/// Enable `PR_SET_MDWE(PR_MDWE_REFUSE_EXEC_GAIN)` on the calling thread so the kernel refuses
/// `mmap(PROT_WRITE | PROT_EXEC)` and `mprotect` adding `PROT_EXEC`.
pub fn enable_mdwe() -> io::Result<()> {
    set_no_new_privs()?;
    let rc = unsafe { libc::prctl(PR_SET_MDWE, PR_MDWE_REFUSE_EXEC_GAIN, 0, 0, 0) };
    if rc < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

/// Apply `PR_SET_MDWE` when required by `profile` (`App` and `Store`, skipped for `AppJit`).
///
/// Called by both `frt-launch` and single-layer MDWE tests so any regression disabling MDWE for
/// `Profile::App` is caught independently of seccomp.
pub fn apply_mdwe_for_profile(profile: Profile) -> io::Result<()> {
    if profile.mdwe() {
        enable_mdwe()?;
    }
    Ok(())
}

/// Close every file descriptor in the inclusive range `[first, last]` using Linux `close_range(2)`.
pub fn close_fd_range(first: u32, last: u32) -> io::Result<()> {
    if first > last {
        return Ok(());
    }
    let rc = unsafe {
        libc::syscall(
            libc::SYS_close_range,
            first as libc::c_uint,
            last as libc::c_uint,
            0 as libc::c_uint,
        )
    };
    if rc < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}
