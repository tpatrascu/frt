//! Minimal, auditable x86_64 seccomp-BPF filter compiler and in-process BPF simulator.
//!
//! Emits classic BPF (`sock_filter`) directly from [`crate::profiles`] without `libseccomp`.
//!
//! Two stacked filters are supported so `frt-launch` can hand off a `SECCOMP_FILTER_FLAG_NEW_LISTENER`
//! file descriptor to the broker before locking down `sendmsg` and `seccomp`:
//!
//! 1. **Filter 1** ([`build_filter1`]):
//!    - Kills non-`AUDIT_ARCH_X86_64` calls (`SECCOMP_RET_KILL_PROCESS`).
//!    - Kills x32 ABI syscalls (`(nr & 0x4000_0000) != 0`) (`SECCOMP_RET_KILL_PROCESS`).
//!    - Returns `ENOSYS` for `clone3` (so glibc falls back to `clone`).
//!    - Restricts `clone` to thread creation (`arg0_hi == 0`, `(arg0_lo & CLONE_THREAD) != 0`, and
//!      `(arg0_lo & FORBIDDEN_CLONE_FLAGS) == 0`).
//!    - When `profile.mdwe()` is true, rejects `mprotect` with `prot & PROT_EXEC` and `mmap` with
//!      `prot & (PROT_WRITE | PROT_EXEC) == (PROT_WRITE | PROT_EXEC)` with `EACCES`.
//!    - Allows every `SyscallRule::Allow` entry in the profile, plus `SyscallRule::DenyInFilter2`
//!      entries when `allow_filter2_bootstrap` is true (so `frt-launch` can send the listener FD and
//!      install Filter 2).
//!    - Returns [`DefaultAction`] (`SECCOMP_RET_USER_NOTIF` or `SECCOMP_RET_ERRNO | EPERM`) for
//!      everything else.
//! 2. **Filter 2** ([`build_filter2`]):
//!    - Unconditionally blocks every `SyscallRule::DenyInFilter2` syscall for the profile with
//!      `SECCOMP_RET_ERRNO | EPERM` (5 instructions for `App`/`AppJit`: `sendmsg` + `seccomp`;
//!      4 instructions for `Store` and `Sync`: `seccomp`), and allows everything else (deferring to Filter 1).

use std::io;

use crate::profiles::{Profile, SyscallRule, profile_entries};

// Classic BPF opcodes.
const BPF_LD_W_ABS: u16 = 0x20; // BPF_LD | BPF_W | BPF_ABS
const BPF_ALU_AND_K: u16 = 0x54; // BPF_ALU | BPF_AND | BPF_K
const BPF_JMP_JA: u16 = 0x05; // BPF_JMP | BPF_JA
const BPF_JMP_JEQ_K: u16 = 0x15; // BPF_JMP | BPF_JEQ | BPF_K
const BPF_JMP_JSET_K: u16 = 0x45; // BPF_JMP | BPF_JSET | BPF_K
const BPF_RET_K: u16 = 0x06; // BPF_RET | BPF_K

// Offsets inside `struct seccomp_data` on little-endian x86_64.
const OFF_NR: u32 = 0;
const OFF_ARCH: u32 = 4;
const OFF_ARG0_LO: u32 = 16;
const OFF_ARG0_HI: u32 = 20;
const OFF_ARG1_LO: u32 = 24;
const OFF_ARG1_HI: u32 = 28;
const OFF_ARG2_LO: u32 = 32;
const OFF_ARG2_HI: u32 = 36;

/// `AUDIT_ARCH_X86_64` from `<linux/audit.h>`.
pub const AUDIT_ARCH_X86_64: u32 = 0xc000_003e;
/// Bit set on x32 ABI syscall numbers (`__X32_SYSCALL_BIT`).
pub const X32_SYSCALL_BIT: u32 = 0x4000_0000;

/// Seccomp return actions from `<linux/seccomp.h>`.
pub const SECCOMP_RET_KILL_PROCESS: u32 = 0x8000_0000;
pub const SECCOMP_RET_ERRNO: u32 = 0x0005_0000;
pub const SECCOMP_RET_USER_NOTIF: u32 = 0x7fc0_0000;
pub const SECCOMP_RET_ALLOW: u32 = 0x7fff_0000;
pub const SECCOMP_RET_ACTION_FULL: u32 = 0xffff_0000;

/// `SECCOMP_SET_MODE_FILTER` operation for `SYS_seccomp`.
pub const SECCOMP_SET_MODE_FILTER: libc::c_ulong = 1;
/// `SECCOMP_GET_NOTIF_SIZES` operation for `SYS_seccomp`.
pub const SECCOMP_GET_NOTIF_SIZES: libc::c_ulong = 3;
/// `SECCOMP_FILTER_FLAG_NEW_LISTENER`.
pub const SECCOMP_FILTER_FLAG_NEW_LISTENER: libc::c_ulong = 1 << 3;
/// `SECCOMP_FILTER_FLAG_WAIT_KILLABLE_RECV`.
pub const SECCOMP_FILTER_FLAG_WAIT_KILLABLE_RECV: libc::c_ulong = 1 << 5;

const CLONE_NEWTIME: u32 = 0x0000_0080;

/// `clone(2)` flags that are ALWAYS forbidden even when `CLONE_THREAD` is set.
///
/// Covers every `CLONE_NEW*` namespace flag, `CLONE_PTRACE`, `CLONE_UNTRACED`, `CLONE_VFORK`,
/// `CLONE_PARENT`, and `CLONE_PIDFD`. Does not overlap with standard `pthread_create` flags
/// (`CLONE_VM | CLONE_FS | CLONE_FILES | CLONE_SIGHAND | CLONE_THREAD | CLONE_SYSVSEM |
/// CLONE_SETTLS | CLONE_PARENT_SETTID | CLONE_CHILD_CLEARTID`).
pub const FORBIDDEN_CLONE_FLAGS: u32 = CLONE_NEWTIME
    | (libc::CLONE_NEWNS as u32)
    | (libc::CLONE_NEWCGROUP as u32)
    | (libc::CLONE_NEWUTS as u32)
    | (libc::CLONE_NEWIPC as u32)
    | (libc::CLONE_NEWUSER as u32)
    | (libc::CLONE_NEWPID as u32)
    | (libc::CLONE_NEWNET as u32)
    | (libc::CLONE_PTRACE as u32)
    | (libc::CLONE_UNTRACED as u32)
    | (libc::CLONE_VFORK as u32)
    | (libc::CLONE_PARENT as u32)
    | (libc::CLONE_PIDFD as u32);

/// Default action returned by Filter 1 for syscalls not permitted by the profile.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DefaultAction {
    /// Notify the broker's `SECCOMP_RET_USER_NOTIF` listener FD so it can count and deny.
    UserNotif,
    /// Return `EPERM` directly in-kernel (used in no-listener standalone and layer tests).
    ErrnoEperm,
}

impl DefaultAction {
    #[must_use]
    pub const fn to_seccomp_ret(self) -> u32 {
        match self {
            Self::UserNotif => SECCOMP_RET_USER_NOTIF,
            Self::ErrnoEperm => SECCOMP_RET_ERRNO | (libc::EPERM as u32),
        }
    }
}

/// Compiled classic BPF filter program ready to pass to `seccomp(2)`.
#[derive(Debug, Clone)]
pub struct BpfProgram {
    insns: Vec<libc::sock_filter>,
}

impl BpfProgram {
    /// Raw BPF instructions.
    #[must_use]
    pub fn instructions(&self) -> &[libc::sock_filter] {
        &self.insns
    }

    /// Number of instructions.
    #[must_use]
    pub fn len(&self) -> usize {
        self.insns.len()
    }

    /// Whether the program has zero instructions.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.insns.is_empty()
    }

    /// Install this filter on the current thread via `seccomp(SECCOMP_SET_MODE_FILTER, flags, ...)`.
    ///
    /// Caller must have already set `PR_SET_NO_NEW_PRIVS` (or hold `CAP_SYS_ADMIN`).
    pub fn install(&self, flags: libc::c_ulong) -> io::Result<i32> {
        let len = u16::try_from(self.insns.len())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "BPF program too long"))?;
        let prog = libc::sock_fprog {
            len,
            filter: self.insns.as_ptr().cast_mut(),
        };
        let rc = unsafe {
            libc::syscall(
                libc::SYS_seccomp,
                SECCOMP_SET_MODE_FILTER,
                flags,
                &prog as *const libc::sock_fprog,
            )
        };
        if rc < 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(rc as i32)
        }
    }

    /// Install this filter with `SECCOMP_FILTER_FLAG_NEW_LISTENER` (and
    /// `SECCOMP_FILTER_FLAG_WAIT_KILLABLE_RECV` when supported), returning the listener FD.
    pub fn install_with_listener(&self) -> io::Result<i32> {
        match self
            .install(SECCOMP_FILTER_FLAG_NEW_LISTENER | SECCOMP_FILTER_FLAG_WAIT_KILLABLE_RECV)
        {
            Ok(fd) => Ok(fd),
            Err(e) if e.raw_os_error() == Some(libc::EINVAL) => {
                self.install(SECCOMP_FILTER_FLAG_NEW_LISTENER)
            }
            Err(e) => Err(e),
        }
    }
}

/// Mirror of Linux `struct seccomp_data` used by the in-process BPF simulator.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SeccompData {
    pub nr: i32,
    pub arch: u32,
    pub instruction_pointer: u64,
    pub args: [u64; 6],
}

impl SeccompData {
    #[must_use]
    pub const fn x86_64(nr: u32, args: [u64; 6]) -> Self {
        Self {
            nr: nr as i32,
            arch: AUDIT_ARCH_X86_64,
            instruction_pointer: 0,
            args,
        }
    }

    fn load_word(&self, offset: u32) -> Option<u32> {
        let bytes = unsafe {
            std::slice::from_raw_parts(
                (self as *const Self).cast::<u8>(),
                std::mem::size_of::<Self>(),
            )
        };
        let off = offset as usize;
        if !off.is_multiple_of(4) || off + 4 > bytes.len() {
            return None;
        }
        Some(u32::from_ne_bytes(bytes[off..off + 4].try_into().ok()?))
    }
}

const fn stmt(code: u16, k: u32) -> libc::sock_filter {
    libc::sock_filter {
        code,
        jt: 0,
        jf: 0,
        k,
    }
}

const fn jump(code: u16, k: u32, jt: u8, jf: u8) -> libc::sock_filter {
    libc::sock_filter { code, jt, jf, k }
}

/// Tiny symbolic label assembler for classic BPF.
///
/// Supports forward jumps to named labels, emitting `BPF_JMP_JA` trampolines automatically if a
/// conditional jump distance would ever exceed `u8::MAX` (255).
struct BpfAsm {
    insns: Vec<libc::sock_filter>,
    labels: Vec<Option<usize>>,
    fixups: Vec<Fixup>,
}

#[derive(Clone, Copy)]
enum FixupKind {
    True,
    False,
}

struct Fixup {
    insn_idx: usize,
    kind: FixupKind,
    label: usize,
}

impl BpfAsm {
    fn new() -> Self {
        Self {
            insns: Vec::new(),
            labels: Vec::new(),
            fixups: Vec::new(),
        }
    }

    fn new_label(&mut self) -> usize {
        let id = self.labels.len();
        self.labels.push(None);
        id
    }

    fn bind(&mut self, label: usize) {
        assert!(self.labels[label].is_none(), "label bound twice");
        self.labels[label] = Some(self.insns.len());
    }

    fn emit(&mut self, insn: libc::sock_filter) {
        self.insns.push(insn);
    }

    fn ld_w(&mut self, offset: u32) {
        self.emit(stmt(BPF_LD_W_ABS, offset));
    }

    fn and_k(&mut self, mask: u32) {
        self.emit(stmt(BPF_ALU_AND_K, mask));
    }

    fn ret(&mut self, action: u32) {
        self.emit(stmt(BPF_RET_K, action));
    }

    /// Jump to `target` if `A == k`, otherwise fall through to the next instruction.
    fn jeq_to(&mut self, k: u32, target: usize) {
        let idx = self.insns.len();
        self.emit(jump(BPF_JMP_JEQ_K, k, 0, 0));
        self.fixups.push(Fixup {
            insn_idx: idx,
            kind: FixupKind::True,
            label: target,
        });
    }

    /// Jump to `target` if `A != k`, otherwise fall through to the next instruction.
    fn jne_to(&mut self, k: u32, target: usize) {
        let idx = self.insns.len();
        self.emit(jump(BPF_JMP_JEQ_K, k, 0, 0));
        self.fixups.push(Fixup {
            insn_idx: idx,
            kind: FixupKind::False,
            label: target,
        });
    }

    /// Jump to `target` if `(A & mask) != 0`, otherwise fall through.
    fn jset_to(&mut self, mask: u32, target: usize) {
        let idx = self.insns.len();
        self.emit(jump(BPF_JMP_JSET_K, mask, 0, 0));
        self.fixups.push(Fixup {
            insn_idx: idx,
            kind: FixupKind::True,
            label: target,
        });
    }

    /// Jump to `target` if `(A & mask) == 0`, otherwise fall through.
    fn jclear_to(&mut self, mask: u32, target: usize) {
        let idx = self.insns.len();
        self.emit(jump(BPF_JMP_JSET_K, mask, 0, 0));
        self.fixups.push(Fixup {
            insn_idx: idx,
            kind: FixupKind::False,
            label: target,
        });
    }

    fn finish(mut self) -> BpfProgram {
        for f in self.fixups {
            let target = self.labels[f.label].expect("unbound BPF label");
            assert!(
                target > f.insn_idx,
                "BPF jumps must be strictly forward (from {} to {})",
                f.insn_idx,
                target
            );
            let rel = target - (f.insn_idx + 1);
            match f.kind {
                FixupKind::True => {
                    self.insns[f.insn_idx].jt =
                        u8::try_from(rel).expect("BPF conditional jump distance exceeds 255");
                }
                FixupKind::False => {
                    self.insns[f.insn_idx].jf =
                        u8::try_from(rel).expect("BPF conditional jump distance exceeds 255");
                }
            }
        }
        BpfProgram { insns: self.insns }
    }
}

/// Build Filter 1 for `profile`.
///
/// Set `allow_filter2_bootstrap = true` when Filter 1 is installed with
/// `SECCOMP_FILTER_FLAG_NEW_LISTENER` and `frt-launch` will subsequently send the listener FD and
/// install [`build_filter2`]. Set `allow_filter2_bootstrap = false` for standalone single-filter
/// mode (e.g. unit/layer tests without a broker listener).
#[must_use]
pub fn build_filter1(
    profile: Profile,
    default_action: DefaultAction,
    allow_filter2_bootstrap: bool,
) -> BpfProgram {
    let entries = profile_entries(profile);
    let mdwe = profile.mdwe();

    let mut asm = BpfAsm::new();
    let lbl_kill = asm.new_label();
    let lbl_default = asm.new_label();
    let lbl_allow = asm.new_label();
    let lbl_eacces = asm.new_label();
    let lbl_clone = asm.new_label();
    let lbl_prctl = asm.new_label();
    let lbl_socket = asm.new_label();
    let lbl_ioctl = asm.new_label();
    let lbl_prlimit = asm.new_label();
    let lbl_mmap = asm.new_label();
    let lbl_mprotect = asm.new_label();

    // 1. Architecture check: only x86_64 is permitted; anything else (e.g. i386 / int 0x80) kills.
    asm.ld_w(OFF_ARCH);
    asm.jne_to(AUDIT_ARCH_X86_64, lbl_kill);

    // 2. Load syscall number and kill x32 ABI numbers (bit 30 set).
    asm.ld_w(OFF_NR);
    asm.jset_to(X32_SYSCALL_BIT, lbl_kill);

    // 3. Dedicated errno rules (e.g. clone3 -> ENOSYS).
    for e in &entries {
        if let SyscallRule::ErrNo(errno) = e.rule {
            let skip = asm.new_label();
            asm.jne_to(e.nr, skip);
            asm.ret(SECCOMP_RET_ERRNO | (errno as u32));
            asm.bind(skip);
        }
    }

    // 4. Conditional argument-checked syscalls.
    let has_clone = entries
        .iter()
        .any(|e| e.rule == SyscallRule::CloneThreadOnly);
    let has_prctl_set_name = entries
        .iter()
        .any(|e| e.rule == SyscallRule::PrctlSetNameOnly);
    let has_prlimit = entries
        .iter()
        .any(|e| e.rule == SyscallRule::PrlimitReadOnly);
    let has_socket_ip = entries
        .iter()
        .any(|e| e.rule == SyscallRule::SocketIpAndNetlink);
    let has_ioctl_server = entries
        .iter()
        .any(|e| e.rule == SyscallRule::IoctlServerNet);
    let has_socket_udp = entries
        .iter()
        .any(|e| e.rule == SyscallRule::SocketUdpAndRoute);
    let has_ioctl_non_blocking = entries
        .iter()
        .any(|e| e.rule == SyscallRule::IoctlNonBlockingOnly);
    if has_clone {
        asm.jeq_to(libc::SYS_clone as u32, lbl_clone);
    }
    if has_prctl_set_name {
        asm.jeq_to(libc::SYS_prctl as u32, lbl_prctl);
    }
    if has_prlimit {
        asm.jeq_to(libc::SYS_prlimit64 as u32, lbl_prlimit);
    }
    if has_socket_ip || has_socket_udp {
        asm.jeq_to(libc::SYS_socket as u32, lbl_socket);
    }
    if has_ioctl_server || has_ioctl_non_blocking {
        asm.jeq_to(libc::SYS_ioctl as u32, lbl_ioctl);
    }
    if mdwe {
        asm.jeq_to(libc::SYS_mmap as u32, lbl_mmap);
        asm.jeq_to(libc::SYS_mprotect as u32, lbl_mprotect);
    }

    // 5. Unconditional allowlist (plus temporary Filter-2 bootstrap calls if requested).
    for e in &entries {
        let should_allow = match e.rule {
            SyscallRule::Allow => {
                // Handled above with argument checks when `mdwe` is enabled.
                !(mdwe && (e.nr == libc::SYS_mmap as u32 || e.nr == libc::SYS_mprotect as u32))
            }
            SyscallRule::DenyInFilter2 => allow_filter2_bootstrap,
            SyscallRule::CloneThreadOnly
            | SyscallRule::PrctlSetNameOnly
            | SyscallRule::PrlimitReadOnly
            | SyscallRule::SocketIpAndNetlink
            | SyscallRule::IoctlServerNet
            | SyscallRule::SocketUdpAndRoute
            | SyscallRule::IoctlNonBlockingOnly
            | SyscallRule::ErrNo(_) => false,
        };
        if should_allow {
            asm.jeq_to(e.nr, lbl_allow);
        }
    }

    // 6. Fall-through default action for disallowed syscalls (USER_NOTIF or EPERM).
    asm.ret(default_action.to_seccomp_ret());

    // 7. `clone` flag check: arg0_hi == 0, CLONE_THREAD set, no forbidden flags.
    if has_clone {
        asm.bind(lbl_clone);
        asm.ld_w(OFF_ARG0_HI);
        asm.jne_to(0, lbl_default);
        asm.ld_w(OFF_ARG0_LO);
        asm.jclear_to(libc::CLONE_THREAD as u32, lbl_default);
        asm.jset_to(FORBIDDEN_CLONE_FLAGS, lbl_default);
        asm.ret(SECCOMP_RET_ALLOW);
    }

    // 7b. `prctl` check (Store & Server profiles): allow ONLY `PR_SET_NAME` (`arg0 == 15`).
    if has_prctl_set_name {
        asm.bind(lbl_prctl);
        asm.ld_w(OFF_ARG0_HI);
        asm.jne_to(0, lbl_default);
        asm.ld_w(OFF_ARG0_LO);
        asm.jne_to(libc::PR_SET_NAME as u32, lbl_default);
        asm.ret(SECCOMP_RET_ALLOW);
    }

    // 7b2. `prlimit64` check: the pointer to a new limit (`arg2`) must be null.
    if has_prlimit {
        asm.bind(lbl_prlimit);
        for half in [OFF_ARG2_LO, OFF_ARG2_HI] {
            asm.ld_w(half);
            asm.jne_to(0, lbl_default);
        }
        asm.ret(SECCOMP_RET_ALLOW);
    }

    // 7c. `socket` domain check (Server profile): allow ONLY AF_INET, AF_INET6, and AF_NETLINK.
    if has_socket_ip {
        asm.bind(lbl_socket);
        asm.ld_w(OFF_ARG0_HI);
        asm.jne_to(0, lbl_default);
        asm.ld_w(OFF_ARG0_LO);
        asm.jeq_to(libc::AF_INET as u32, lbl_allow);
        asm.jeq_to(libc::AF_INET6 as u32, lbl_allow);
        asm.jeq_to(libc::AF_NETLINK as u32, lbl_allow);
        asm.ret(default_action.to_seccomp_ret());
    }

    // 7d. `ioctl` request check (Server profile): allow ONLY FIONBIO, SIOCGIFINDEX, SIOCGIFMTU.
    if has_ioctl_server {
        asm.bind(lbl_ioctl);
        asm.ld_w(OFF_ARG1_HI);
        asm.jne_to(0, lbl_default);
        asm.ld_w(OFF_ARG1_LO);
        asm.jeq_to(libc::FIONBIO as u32, lbl_allow);
        asm.jeq_to(libc::SIOCGIFINDEX as u32, lbl_allow);
        asm.jeq_to(libc::SIOCGIFMTU as u32, lbl_allow);
        asm.ret(default_action.to_seccomp_ret());
    }

    // 7e. `socket` check (Sync profile): UDP over IPv4 and IPv6, and NETLINK_ROUTE.
    if has_socket_udp {
        let flags = (libc::SOCK_NONBLOCK | libc::SOCK_CLOEXEC) as u32;
        let lbl_route = asm.new_label();
        let lbl_udp = asm.new_label();
        asm.bind(lbl_socket);
        for high in [OFF_ARG0_HI, OFF_ARG1_HI, OFF_ARG2_HI] {
            asm.ld_w(high);
            asm.jne_to(0, lbl_default);
        }
        asm.ld_w(OFF_ARG0_LO);
        asm.jeq_to(libc::AF_INET as u32, lbl_udp);
        asm.jeq_to(libc::AF_INET6 as u32, lbl_udp);
        asm.jeq_to(libc::AF_NETLINK as u32, lbl_route);
        asm.ret(default_action.to_seccomp_ret());

        // Protocol 0 means UDP here. SOCK_DGRAM can also be ICMP.
        asm.bind(lbl_udp);
        let lbl_dgram = asm.new_label();
        asm.ld_w(OFF_ARG2_LO);
        asm.jeq_to(0, lbl_dgram);
        asm.jne_to(libc::IPPROTO_UDP as u32, lbl_default);
        asm.bind(lbl_dgram);
        asm.ld_w(OFF_ARG1_LO);
        asm.and_k(!flags);
        asm.jne_to(libc::SOCK_DGRAM as u32, lbl_default);
        asm.ret(SECCOMP_RET_ALLOW);

        // The kernel treats SOCK_RAW and SOCK_DGRAM alike here.
        asm.bind(lbl_route);
        asm.ld_w(OFF_ARG2_LO);
        asm.jne_to(libc::NETLINK_ROUTE as u32, lbl_default);
        asm.ld_w(OFF_ARG1_LO);
        asm.and_k(!flags);
        asm.jeq_to(libc::SOCK_RAW as u32, lbl_allow);
        asm.jeq_to(libc::SOCK_DGRAM as u32, lbl_allow);
        asm.ret(default_action.to_seccomp_ret());
    }

    // 7f. `ioctl` check (Sync profile): allow ONLY FIONBIO.
    if has_ioctl_non_blocking {
        asm.bind(lbl_ioctl);
        asm.ld_w(OFF_ARG1_HI);
        asm.jne_to(0, lbl_default);
        asm.ld_w(OFF_ARG1_LO);
        asm.jne_to(libc::FIONBIO as u32, lbl_default);
        asm.ret(SECCOMP_RET_ALLOW);
    }

    // 8. MDWE checks on `mmap` and `mprotect` (only reachable when `mdwe` is true).
    if mdwe {
        let rwx_mask = (libc::PROT_WRITE | libc::PROT_EXEC) as u32;
        asm.bind(lbl_mmap);
        asm.ld_w(OFF_ARG2_LO);
        asm.and_k(rwx_mask);
        asm.jeq_to(rwx_mask, lbl_eacces);
        asm.ret(SECCOMP_RET_ALLOW);

        asm.bind(lbl_mprotect);
        asm.ld_w(OFF_ARG2_LO);
        asm.jset_to(libc::PROT_EXEC as u32, lbl_eacces);
        asm.ret(SECCOMP_RET_ALLOW);

        asm.bind(lbl_eacces);
        asm.ret(SECCOMP_RET_ERRNO | (libc::EACCES as u32));
    }

    // 9. Terminal default, allow & kill blocks (strictly forward jump targets).
    asm.bind(lbl_default);
    asm.ret(default_action.to_seccomp_ret());

    asm.bind(lbl_allow);
    asm.ret(SECCOMP_RET_ALLOW);

    asm.bind(lbl_kill);
    asm.ret(SECCOMP_RET_KILL_PROCESS);

    asm.finish()
}

/// Build Filter 2 for `profile`, blocking every [`SyscallRule::DenyInFilter2`] call with `EPERM`.
///
/// - For `App` / `AppJit`: 5 instructions blocking `sendmsg` and `seccomp`.
/// - For `Store` and `Sync`: 4 instructions blocking `seccomp` (while leaving `sendmsg` allowed).
#[must_use]
pub fn build_filter2(profile: Profile) -> BpfProgram {
    let deny_nrs: Vec<u32> = profile_entries(profile)
        .into_iter()
        .filter(|e| e.rule == SyscallRule::DenyInFilter2)
        .map(|e| e.nr)
        .collect();

    let mut asm = BpfAsm::new();
    let lbl_deny = asm.new_label();
    let lbl_allow = asm.new_label();

    asm.ld_w(OFF_NR);
    for nr in deny_nrs {
        asm.jeq_to(nr, lbl_deny);
    }
    // Emit `allow` after `deny`? Wait: placing `deny` first makes the last JEQ fall through
    // cleanly to `allow` if we jump on false — OR placing `allow` first avoids any extra JA.
    // Specifically:
    //   0: LD nr
    //   1: JEQ sendmsg -> jt=2 (deny), jf=0 (next)
    //   2: JEQ seccomp -> jt=1 (deny), jf=0 (allow)
    //   3: RET ALLOW
    //   4: RET ERRNO(EPERM)
    // That is exactly 5 instructions for 2 denied calls, 4 for 1 denied call!
    asm.bind(lbl_allow);
    asm.ret(SECCOMP_RET_ALLOW);

    asm.bind(lbl_deny);
    asm.ret(SECCOMP_RET_ERRNO | (libc::EPERM as u32));

    asm.finish()
}

/// Evaluate a single classic BPF program over `data` (mirrors the Linux kernel verifier/interpreter
/// for the seccomp subset).
#[must_use]
pub fn eval_filter(prog: &BpfProgram, data: &SeccompData) -> u32 {
    let insns = prog.instructions();
    let mut pc: usize = 0;
    let mut acc: u32 = 0;
    let mut steps: usize = 0;
    while pc < insns.len() {
        steps += 1;
        assert!(steps <= insns.len() + 1, "BPF program looped");
        let insn = insns[pc];
        match insn.code {
            BPF_LD_W_ABS => {
                acc = data
                    .load_word(insn.k)
                    .expect("BPF load out of bounds of seccomp_data");
                pc += 1;
            }
            BPF_ALU_AND_K => {
                acc &= insn.k;
                pc += 1;
            }
            BPF_JMP_JA => {
                pc += 1 + (insn.k as usize);
            }
            BPF_JMP_JEQ_K => {
                let delta = if acc == insn.k { insn.jt } else { insn.jf };
                pc += 1 + (delta as usize);
            }
            BPF_JMP_JSET_K => {
                let delta = if (acc & insn.k) != 0 {
                    insn.jt
                } else {
                    insn.jf
                };
                pc += 1 + (delta as usize);
            }
            BPF_RET_K => return insn.k,
            other => panic!("unsupported BPF opcode 0x{other:04x} at pc={pc}"),
        }
    }
    panic!("BPF program fell off the end without BPF_RET");
}

/// Rank a seccomp return value using Linux's signed-action precedence (smaller wins).
///
/// Mirrors `seccomp_run_filters` in `kernel/seccomp.c`: actions are compared as signed 32-bit
/// values (`SECCOMP_RET_KILL_PROCESS = 0x8000_0000` is the most negative / highest priority;
/// `SECCOMP_RET_ALLOW = 0x7fff_0000` is the largest / lowest priority).
fn action_rank(ret: u32) -> i32 {
    (ret & SECCOMP_RET_ACTION_FULL) as i32
}

/// Evaluate a stack of seccomp filters installed in order (`filters[0]` installed first,
/// `filters[last]` installed most recently), returning the winning action.
#[must_use]
pub fn eval_stack(filters: &[&BpfProgram], data: &SeccompData) -> u32 {
    assert!(!filters.is_empty(), "empty seccomp filter stack");
    let mut best = SECCOMP_RET_ALLOW;
    // Linux runs filters most-recently-installed first and updates `ret` whenever a filter
    // produces a strictly lower action priority (preserving the most recent filter on ties).
    for prog in filters.iter().rev() {
        let r = eval_filter(prog, data);
        if action_rank(r) < action_rank(best) {
            best = r;
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profiles::disallowed_syscalls;

    const AUDIT_ARCH_I386: u32 = 0x4000_0003;
    const AUDIT_ARCH_AARCH64: u32 = 0xc000_00b7;

    /// Standard flags passed by glibc `pthread_create`.
    const PTHREAD_CLONE_FLAGS: u64 = (libc::CLONE_VM
        | libc::CLONE_FS
        | libc::CLONE_FILES
        | libc::CLONE_SIGHAND
        | libc::CLONE_THREAD
        | libc::CLONE_SYSVSEM
        | libc::CLONE_SETTLS
        | libc::CLONE_PARENT_SETTID
        | libc::CLONE_CHILD_CLEARTID) as u64;

    /// Arguments of `socket`, and whether the sync service may use them.
    fn socket_calls() -> Vec<([u64; 6], bool)> {
        use libc::{AF_INET, AF_INET6, AF_NETLINK, AF_PACKET, AF_UNIX, AF_VSOCK};
        use libc::{SOCK_DGRAM, SOCK_RAW, SOCK_SEQPACKET, SOCK_STREAM};
        let flags = libc::SOCK_NONBLOCK | libc::SOCK_CLOEXEC;
        let mut calls = Vec::new();
        for domain in [
            0, AF_UNIX, AF_INET, AF_INET6, AF_NETLINK, AF_PACKET, AF_VSOCK,
        ] {
            for ty in [0, SOCK_STREAM, SOCK_DGRAM, SOCK_RAW, SOCK_SEQPACKET, 1 << 8] {
                for protocol in [
                    0,
                    libc::IPPROTO_ICMP,
                    libc::IPPROTO_TCP,
                    libc::IPPROTO_UDP,
                    libc::IPPROTO_ICMPV6,
                    libc::NETLINK_NETFILTER,
                    libc::IPPROTO_UDPLITE,
                ] {
                    let allowed = match domain {
                        AF_INET | AF_INET6 => {
                            ty == SOCK_DGRAM && [0, libc::IPPROTO_UDP].contains(&protocol)
                        }
                        AF_NETLINK => [SOCK_DGRAM, SOCK_RAW].contains(&ty) && protocol == 0,
                        _ => false,
                    };
                    for ty in [ty, ty | flags] {
                        let args = [domain as u64, ty as u64, protocol as u64, 0, 0, 0];
                        calls.push((args, allowed));
                        for high in 0..3 {
                            let mut args = args;
                            args[high] |= 1 << 32;
                            calls.push((args, false));
                        }
                    }
                }
            }
        }
        calls
    }

    #[test]
    fn filter2_instruction_counts_are_minimal() {
        let app_f2 = build_filter2(Profile::App);
        let jit_f2 = build_filter2(Profile::AppJit);
        let store_f2 = build_filter2(Profile::Store);
        assert_eq!(app_f2.len(), 5, "App Filter 2 should be 5 instructions");
        assert_eq!(jit_f2.len(), 5, "AppJit Filter 2 should be 5 instructions");
        assert_eq!(store_f2.len(), 4, "Store Filter 2 should be 4 instructions");
        assert_eq!(build_filter2(Profile::Sync).len(), 4);
    }

    #[test]
    fn non_x86_64_and_x32_are_killed_for_every_profile() {
        for profile in [
            Profile::App,
            Profile::AppJit,
            Profile::Store,
            Profile::Server,
            Profile::Ui,
            Profile::Sync,
        ] {
            let f1 = build_filter1(profile, DefaultAction::UserNotif, true);
            let f2 = build_filter2(profile);

            // i386 / int 0x80 and foreign architectures.
            for arch in [AUDIT_ARCH_I386, AUDIT_ARCH_AARCH64, 0, 0xffff_ffff] {
                let d = SeccompData {
                    nr: libc::SYS_read as i32,
                    arch,
                    instruction_pointer: 0,
                    args: [0; 6],
                };
                assert_eq!(
                    eval_stack(&[&f1, &f2], &d),
                    SECCOMP_RET_KILL_PROCESS,
                    "arch 0x{arch:x} must be killed in {profile:?}"
                );
            }

            // x32 syscall bit on both allowed and disallowed numbers.
            for nr in [0u32, 1, 56, 59, 257, 435, 512] {
                let d = SeccompData::x86_64(nr | X32_SYSCALL_BIT, [0; 6]);
                assert_eq!(
                    eval_stack(&[&f1, &f2], &d),
                    SECCOMP_RET_KILL_PROCESS,
                    "x32 nr {nr} must be killed in {profile:?}"
                );
            }
        }
    }

    #[test]
    fn stacked_filters_agree_with_profiles_across_0_to_500() {
        for profile in [
            Profile::App,
            Profile::AppJit,
            Profile::Store,
            Profile::Server,
            Profile::Ui,
            Profile::Sync,
        ] {
            let f1_boot = build_filter1(profile, DefaultAction::UserNotif, true);
            let f2 = build_filter2(profile);
            let f1_standalone = build_filter1(profile, DefaultAction::ErrnoEperm, false);

            let entries = profile_entries(profile);

            for nr in 0..=500u32 {
                // Safe non-exec args for mmap/mprotect, thread flags for clone.
                let args = if nr == libc::SYS_clone as u32 {
                    [PTHREAD_CLONE_FLAGS, 0, 0, 0, 0, 0]
                } else {
                    [0; 6]
                };
                let data = SeccompData::x86_64(nr, args);

                let expected_rule = entries.iter().find(|e| e.nr == nr).map(|e| e.rule);

                let stacked_res = eval_stack(&[&f1_boot, &f2], &data);
                let standalone_res = eval_filter(&f1_standalone, &data);

                match expected_rule {
                    Some(SyscallRule::Allow | SyscallRule::CloneThreadOnly) => {
                        assert_eq!(
                            stacked_res, SECCOMP_RET_ALLOW,
                            "{profile:?} stacked should allow nr={nr}"
                        );
                        assert_eq!(
                            standalone_res, SECCOMP_RET_ALLOW,
                            "{profile:?} standalone should allow nr={nr}"
                        );
                    }
                    Some(SyscallRule::PrctlSetNameOnly) => {
                        // With arg0 == 0 (not PR_SET_NAME), prctl must be denied!
                        assert_eq!(stacked_res, SECCOMP_RET_USER_NOTIF);
                        assert_eq!(standalone_res, SECCOMP_RET_ERRNO | (libc::EPERM as u32));
                        // With arg0 == PR_SET_NAME, prctl must be allowed!
                        let set_name =
                            SeccompData::x86_64(nr, [libc::PR_SET_NAME as u64, 0, 0, 0, 0, 0]);
                        assert_eq!(eval_stack(&[&f1_boot, &f2], &set_name), SECCOMP_RET_ALLOW);
                        assert_eq!(eval_filter(&f1_standalone, &set_name), SECCOMP_RET_ALLOW);
                        // High 32 bits non-zero must still be denied.
                        let bad_hi = SeccompData::x86_64(
                            nr,
                            [(1u64 << 32) | (libc::PR_SET_NAME as u64), 0, 0, 0, 0, 0],
                        );
                        assert_eq!(
                            eval_stack(&[&f1_boot, &f2], &bad_hi),
                            SECCOMP_RET_USER_NOTIF
                        );
                    }
                    Some(SyscallRule::PrlimitReadOnly) => {
                        // Without a new limit, it only reads. Each half of the pointer counts.
                        assert_eq!(stacked_res, SECCOMP_RET_ALLOW);
                        assert_eq!(standalone_res, SECCOMP_RET_ALLOW);
                        let eperm = SECCOMP_RET_ERRNO | (libc::EPERM as u32);
                        for new in [1, 1 << 32, 0x7fff_1234_5678_u64] {
                            let set = SeccompData::x86_64(nr, [0, 4, new, 0, 0, 0]);
                            let stacked = eval_stack(&[&f1_boot, &f2], &set);
                            assert_eq!(stacked, SECCOMP_RET_USER_NOTIF);
                            assert_eq!(eval_filter(&f1_standalone, &set), eperm);
                        }
                    }
                    Some(SyscallRule::SocketIpAndNetlink) => {
                        // With arg0 == 0 (AF_UNSPEC) or AF_UNIX/AF_PACKET/AF_VSOCK, socket must be denied!
                        assert_eq!(stacked_res, SECCOMP_RET_USER_NOTIF);
                        assert_eq!(standalone_res, SECCOMP_RET_ERRNO | (libc::EPERM as u32));
                        for bad_dom in [libc::AF_UNIX, libc::AF_PACKET, libc::AF_VSOCK] {
                            let bad = SeccompData::x86_64(nr, [bad_dom as u64, 0, 0, 0, 0, 0]);
                            assert_eq!(eval_stack(&[&f1_boot, &f2], &bad), SECCOMP_RET_USER_NOTIF);
                            assert_eq!(
                                eval_filter(&f1_standalone, &bad),
                                SECCOMP_RET_ERRNO | (libc::EPERM as u32)
                            );
                        }
                        for ok_dom in [libc::AF_INET, libc::AF_INET6, libc::AF_NETLINK] {
                            let ok = SeccompData::x86_64(nr, [ok_dom as u64, 0, 0, 0, 0, 0]);
                            assert_eq!(eval_stack(&[&f1_boot, &f2], &ok), SECCOMP_RET_ALLOW);
                            assert_eq!(eval_filter(&f1_standalone, &ok), SECCOMP_RET_ALLOW);
                            let bad_hi = SeccompData::x86_64(
                                nr,
                                [(1u64 << 32) | (ok_dom as u64), 0, 0, 0, 0, 0],
                            );
                            assert_eq!(
                                eval_stack(&[&f1_boot, &f2], &bad_hi),
                                SECCOMP_RET_USER_NOTIF
                            );
                        }
                    }
                    Some(SyscallRule::IoctlServerNet) => {
                        // arg1 == 0, FIONREAD, TIOCSTI must be denied.
                        assert_eq!(stacked_res, SECCOMP_RET_USER_NOTIF);
                        assert_eq!(standalone_res, SECCOMP_RET_ERRNO | (libc::EPERM as u32));
                        for bad_req in [libc::FIONREAD, libc::TIOCSTI] {
                            let bad = SeccompData::x86_64(nr, [0, bad_req, 0, 0, 0, 0]);
                            assert_eq!(eval_stack(&[&f1_boot, &f2], &bad), SECCOMP_RET_USER_NOTIF);
                            assert_eq!(
                                eval_filter(&f1_standalone, &bad),
                                SECCOMP_RET_ERRNO | (libc::EPERM as u32)
                            );
                        }
                        for ok_req in [libc::FIONBIO, libc::SIOCGIFINDEX, libc::SIOCGIFMTU] {
                            let ok = SeccompData::x86_64(nr, [0, ok_req, 0, 0, 0, 0]);
                            assert_eq!(eval_stack(&[&f1_boot, &f2], &ok), SECCOMP_RET_ALLOW);
                            assert_eq!(eval_filter(&f1_standalone, &ok), SECCOMP_RET_ALLOW);
                            let bad_hi =
                                SeccompData::x86_64(nr, [0, (1u64 << 32) | ok_req, 0, 0, 0, 0]);
                            assert_eq!(
                                eval_stack(&[&f1_boot, &f2], &bad_hi),
                                SECCOMP_RET_USER_NOTIF
                            );
                        }
                    }
                    Some(SyscallRule::SocketUdpAndRoute) => {
                        for (args, allowed) in socket_calls() {
                            let call = SeccompData::x86_64(nr, args);
                            let (stacked, alone) = if allowed {
                                (SECCOMP_RET_ALLOW, SECCOMP_RET_ALLOW)
                            } else {
                                let eperm = SECCOMP_RET_ERRNO | (libc::EPERM as u32);
                                (SECCOMP_RET_USER_NOTIF, eperm)
                            };
                            let result = eval_stack(&[&f1_boot, &f2], &call);
                            assert_eq!(result, stacked, "socket{args:?}");
                            assert_eq!(eval_filter(&f1_standalone, &call), alone);
                        }
                    }
                    Some(SyscallRule::IoctlNonBlockingOnly) => {
                        assert_eq!(stacked_res, SECCOMP_RET_USER_NOTIF);
                        let ask = |request| {
                            let call = SeccompData::x86_64(nr, [0, request, 0, 0, 0, 0]);
                            eval_stack(&[&f1_boot, &f2], &call)
                        };
                        assert_eq!(ask(libc::FIONBIO), SECCOMP_RET_ALLOW);
                        let others = [
                            libc::FIONREAD,
                            libc::TIOCSTI,
                            libc::SIOCGIFINDEX,
                            libc::SIOCGIFMTU,
                            (1 << 32) | libc::FIONBIO,
                        ];
                        for other in others {
                            assert_eq!(ask(other), SECCOMP_RET_USER_NOTIF, "0x{other:x}");
                        }
                    }
                    Some(SyscallRule::ErrNo(errno)) => {
                        let exp = SECCOMP_RET_ERRNO | (errno as u32);
                        assert_eq!(stacked_res, exp, "{profile:?} stacked errno for nr={nr}");
                        assert_eq!(
                            standalone_res, exp,
                            "{profile:?} standalone errno for nr={nr}"
                        );
                    }
                    Some(SyscallRule::DenyInFilter2) => {
                        // Filter 1 alone allows it during bootstrap; Filter 1 + Filter 2 blocks with EPERM!
                        assert_eq!(
                            eval_filter(&f1_boot, &data),
                            SECCOMP_RET_ALLOW,
                            "{profile:?} Filter 1 bootstrap must allow nr={nr}"
                        );
                        assert_eq!(
                            stacked_res,
                            SECCOMP_RET_ERRNO | (libc::EPERM as u32),
                            "{profile:?} Filter 1 + Filter 2 must block nr={nr} with EPERM"
                        );
                        assert_eq!(
                            standalone_res,
                            SECCOMP_RET_ERRNO | (libc::EPERM as u32),
                            "{profile:?} standalone must block nr={nr} with EPERM"
                        );
                    }
                    None => {
                        assert_eq!(
                            stacked_res, SECCOMP_RET_USER_NOTIF,
                            "{profile:?} stacked must USER_NOTIF nr={nr}"
                        );
                        assert_eq!(
                            standalone_res,
                            SECCOMP_RET_ERRNO | (libc::EPERM as u32),
                            "{profile:?} standalone must EPERM nr={nr}"
                        );
                    }
                }
            }

            // Confirm disallowed_syscalls agrees with Filter 1 + Filter 2 on every nr in 0..=470.
            let disallowed = disallowed_syscalls(profile);
            for nr in 0..=crate::profiles::MAX_TESTED_SYSCALL_NR {
                let args = if nr == libc::SYS_clone as u32 {
                    [PTHREAD_CLONE_FLAGS, 0, 0, 0, 0, 0]
                } else {
                    [0; 6]
                };
                let res = eval_stack(&[&f1_boot, &f2], &SeccompData::x86_64(nr, args));
                let is_disallowed = disallowed.contains(&nr);
                if is_disallowed {
                    assert_ne!(
                        res, SECCOMP_RET_ALLOW,
                        "{profile:?} nr={nr} in disallowed_syscalls was allowed!"
                    );
                } else {
                    assert_eq!(
                        res, SECCOMP_RET_ALLOW,
                        "{profile:?} nr={nr} absent from disallowed_syscalls was denied!"
                    );
                }
            }
        }
    }

    #[test]
    fn clone_flags_enforced_exhaustively() {
        let f1 = build_filter1(Profile::App, DefaultAction::UserNotif, true);
        let f2 = build_filter2(Profile::App);

        // Standard pthread_create flags succeed.
        let ok = SeccompData::x86_64(libc::SYS_clone as u32, [PTHREAD_CLONE_FLAGS, 0, 0, 0, 0, 0]);
        assert_eq!(eval_stack(&[&f1, &f2], &ok), SECCOMP_RET_ALLOW);

        // Minimal CLONE_THREAD alone succeeds.
        let min_ok = SeccompData::x86_64(
            libc::SYS_clone as u32,
            [libc::CLONE_THREAD as u64, 0, 0, 0, 0, 0],
        );
        assert_eq!(eval_stack(&[&f1, &f2], &min_ok), SECCOMP_RET_ALLOW);

        // Fork-like calls without CLONE_THREAD fail.
        for bad in [
            0u64,
            libc::SIGCHLD as u64,
            (libc::CLONE_VM | libc::CLONE_VFORK) as u64,
            (libc::CLONE_VM | libc::CLONE_FILES) as u64,
        ] {
            let d = SeccompData::x86_64(libc::SYS_clone as u32, [bad, 0, 0, 0, 0, 0]);
            assert_eq!(
                eval_stack(&[&f1, &f2], &d),
                SECCOMP_RET_USER_NOTIF,
                "clone(0x{bad:x}) without CLONE_THREAD must be denied"
            );
        }

        // High 32 bits non-zero fail even with CLONE_THREAD set.
        for hi in [1u64 << 32, 1u64 << 63, 0xffff_ffff_0000_0000] {
            let d = SeccompData::x86_64(
                libc::SYS_clone as u32,
                [PTHREAD_CLONE_FLAGS | hi, 0, 0, 0, 0, 0],
            );
            assert_eq!(
                eval_stack(&[&f1, &f2], &d),
                SECCOMP_RET_USER_NOTIF,
                "clone with high bits 0x{hi:x} must be denied"
            );
        }

        // Every single bit in FORBIDDEN_CLONE_FLAGS is rejected even alongside PTHREAD_CLONE_FLAGS.
        for bit in 0..32u32 {
            let flag = 1u32 << bit;
            if (FORBIDDEN_CLONE_FLAGS & flag) != 0 {
                let combined = PTHREAD_CLONE_FLAGS | u64::from(flag);
                let d = SeccompData::x86_64(libc::SYS_clone as u32, [combined, 0, 0, 0, 0, 0]);
                assert_eq!(
                    eval_stack(&[&f1, &f2], &d),
                    SECCOMP_RET_USER_NOTIF,
                    "forbidden clone bit 0x{flag:08x} must be denied"
                );
            }
        }
    }

    #[test]
    fn mdwe_mmap_and_mprotect_checks_match_profile() {
        let eacces = SECCOMP_RET_ERRNO | (libc::EACCES as u32);
        let r = libc::PROT_READ as u64;
        let w = libc::PROT_WRITE as u64;
        let x = libc::PROT_EXEC as u64;

        for profile in [
            Profile::App,
            Profile::Store,
            Profile::Server,
            Profile::Ui,
            Profile::Sync,
        ] {
            let f1 = build_filter1(profile, DefaultAction::UserNotif, true);
            let f2 = build_filter2(profile);

            // mmap: RW, R, RX (for ld.so) allowed; WX and RWX rejected with EACCES.
            for prot in [0, r, w, x, r | w, r | x] {
                let d = SeccompData::x86_64(libc::SYS_mmap as u32, [0, 4096, prot, 0, 0, 0]);
                assert_eq!(eval_stack(&[&f1, &f2], &d), SECCOMP_RET_ALLOW);
            }
            for prot in [w | x, r | w | x] {
                let d = SeccompData::x86_64(libc::SYS_mmap as u32, [0, 4096, prot, 0, 0, 0]);
                assert_eq!(eval_stack(&[&f1, &f2], &d), eacces);
            }

            // mprotect: NONE, R, W, RW allowed; anything with PROT_EXEC rejected with EACCES.
            for prot in [0, r, w, r | w] {
                let d = SeccompData::x86_64(libc::SYS_mprotect as u32, [0, 4096, prot, 0, 0, 0]);
                assert_eq!(eval_stack(&[&f1, &f2], &d), SECCOMP_RET_ALLOW);
            }
            for prot in [x, r | x, w | x, r | w | x] {
                let d = SeccompData::x86_64(libc::SYS_mprotect as u32, [0, 4096, prot, 0, 0, 0]);
                assert_eq!(eval_stack(&[&f1, &f2], &d), eacces);
            }
        }

        // AppJit allows RWX mmap and RX/RWX mprotect while keeping everything else restricted.
        let jit_f1 = build_filter1(Profile::AppJit, DefaultAction::UserNotif, true);
        let jit_f2 = build_filter2(Profile::AppJit);
        for prot in [w | x, r | w | x] {
            let m = SeccompData::x86_64(libc::SYS_mmap as u32, [0, 4096, prot, 0, 0, 0]);
            let p = SeccompData::x86_64(libc::SYS_mprotect as u32, [0, 4096, prot, 0, 0, 0]);
            assert_eq!(eval_stack(&[&jit_f1, &jit_f2], &m), SECCOMP_RET_ALLOW);
            assert_eq!(eval_stack(&[&jit_f1, &jit_f2], &p), SECCOMP_RET_ALLOW);
        }
        // Still blocks socket and sendmsg in AppJit!
        assert_eq!(
            eval_stack(
                &[&jit_f1, &jit_f2],
                &SeccompData::x86_64(libc::SYS_socket as u32, [0; 6])
            ),
            SECCOMP_RET_USER_NOTIF
        );
        assert_eq!(
            eval_stack(
                &[&jit_f1, &jit_f2],
                &SeccompData::x86_64(libc::SYS_sendmsg as u32, [0; 6])
            ),
            SECCOMP_RET_ERRNO | (libc::EPERM as u32)
        );
    }
}
