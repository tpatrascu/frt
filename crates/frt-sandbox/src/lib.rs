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

    /// Limits of the sync service from `specs/frt_broker.md#63-limits-and-ending`.
    pub const SYNC_DEFAULT: Self = Self {
        memory_max_bytes: 256 * 1024 * 1024, // 256 MiB
        tasks_max: 32,
        cpu_weight: 50,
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

/// Apply `PR_SET_MDWE` when required by `profile` (all but `AppJit`).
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

/// Lock the calling process into [`Profile::Server`] after startup.
///
/// Must be called while the server is still single-threaded (before starting `tokio` worker
/// threads or opening `fdb` background threads) so every subsequently spawned thread inherits
/// Landlock, `PR_SET_MDWE`, and the seccomp filter:
/// 1. Disables core dumps (`RLIMIT_CORE = 1`, matching `frt-launch`).
/// 2. Sets `PR_SET_NO_NEW_PRIVS`.
/// 3. Applies Landlock ABI >= 6 restricting filesystem access exclusively to `data_dir` (read/write,
///    zero `FS_EXECUTE`) and `/dev/null`, allowing UDP and TCP, and scoping abstract Unix sockets
///    and external signals.
/// 4. Enables `PR_SET_MDWE(PR_MDWE_REFUSE_EXEC_GAIN)`.
/// 5. Installs the standalone [`Profile::Server`] seccomp-BPF filter (`EPERM` default, x32/i386
///    killed, `execve`/`execveat`/`fork`/`vfork`/`seccomp`/`ptrace`/`ioctl`/`io_uring`/
///    `memfd_create`/`socket(AF_UNIX)` all refused).
///
/// Returns the enforced kernel Landlock ABI version.
pub fn apply_server_sandbox(data_dir: &std::path::Path) -> io::Result<u32> {
    let canonical = std::fs::canonicalize(data_dir)?;
    if !canonical.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("server data_dir {} is not a directory", canonical.display()),
        ));
    }

    lock_self(&LandlockConfig::for_server(&canonical))
}

/// Lock the calling process into [`Profile::Ui`], after it has connected to the desktop and the broker.
///
/// Call it while there is only one thread, as with [`apply_server_sandbox`]. Returns the version of
/// Landlock.
pub fn apply_ui_sandbox() -> io::Result<u32> {
    lock_self(&LandlockConfig::for_ui())
}

fn lock_self(files: &LandlockConfig) -> io::Result<u32> {
    // Disable core dumps (`core(5)` recommends 1 to also block pipe-to-program handlers).
    let one = libc::rlimit {
        rlim_cur: 1,
        rlim_max: 1,
    };
    if unsafe { libc::setrlimit(libc::RLIMIT_CORE, &one) } != 0 {
        let err = io::Error::last_os_error();
        if err.raw_os_error() != Some(libc::EPERM) {
            return Err(err);
        }
    }

    set_no_new_privs()?;
    let abi = landlock::apply(files)?;
    apply_mdwe_for_profile(files.profile)?;
    let filter = build_filter1(files.profile, DefaultAction::ErrnoEperm, false);
    filter.install(0)?;
    Ok(abi)
}
