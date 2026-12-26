//! Linux process sandboxing for FRT apps and services.
//!
//! This crate intentionally depends only on `libc` (no database engine, no async runtime, no D-Bus
//! client) so the trusted launcher and broker stay small and easy to audit.

#![cfg(all(target_os = "linux", target_arch = "x86_64"))]

pub mod bpf;
pub mod profiles;

#[cfg(test)]
mod doc_check;

pub use bpf::{
    AUDIT_ARCH_X86_64, BpfProgram, DefaultAction, FORBIDDEN_CLONE_FLAGS, SECCOMP_RET_ALLOW,
    SECCOMP_RET_ERRNO, SECCOMP_RET_KILL_PROCESS, SECCOMP_RET_USER_NOTIF, SeccompData,
    X32_SYSCALL_BIT, build_filter1, build_filter2, eval_filter, eval_stack,
};
pub use profiles::{
    MAX_TESTED_SYSCALL_NR, Profile, SyscallEntry, SyscallGroup, SyscallRule, disallowed_syscalls,
    profile_entries, render_profile_markdown, syscall_name,
};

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
