//! Single source of truth for FRT system-call allowlists.
//!
//! The seccomp-BPF filter builder ([`crate::bpf`]), generated profile documentation
//! ([`render_profile_markdown`]), and the hostile breakout test suite (`frt-escape`, via
//! [`disallowed_syscalls`]) all read directly from the tables in this file so they can never
//! drift apart.
//!
//! Every entry carries a concrete reason. Adding a new system call requires both a reason and a
//! test showing why the workload needs it.

use std::fmt::Write as _;

/// Upper bound (inclusive) of x86_64 Linux syscall numbers tested by `frt-escape` and unit tests.
pub const MAX_TESTED_SYSCALL_NR: u32 = 470;

/// Sandbox profile applied to a launched process.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Profile {
    /// Standard untrusted application: 53-call allowlist + thread-only `clone` and `prlimit64` that
    /// only reads, `PR_SET_MDWE` on,
    /// no `sendmsg`, read-only package mounts.
    App,
    /// Application explicitly granted the `jit` right: identical syscall, filesystem, namespace,
    /// and handle restrictions as [`Profile::App`], but leaves out `PR_SET_MDWE` and the BPF
    /// `PROT_EXEC` checks so runtime code generation works.
    AppJit,
    /// Database store service wrapping `frt-store`: no network, read-write access only on `/db`,
    /// allows `sendmsg` and `memfd_create` for IPC shared-memory handles plus the minimal file I/O
    /// calls needed by `fdb` and `frt-store`.
    Store,
    /// Standalone mailbox and relay server (`frt-server`): locks itself after startup to its data
    /// directory plus UDP and TCP networking (`AF_INET`/`AF_INET6`/`AF_NETLINK` only), with no
    /// program execution (`execve`/`execveat` denied), no other files, no Unix/packet sockets,
    /// and `PR_SET_MDWE` enabled.
    Server,
    /// The UI service (`frt-shell`): connects to the desktop and the broker, then locks itself. No new
    /// connection, no program, and no files but fonts and libraries. Unlike an app, it may send
    /// handles and make shared memory and pipes.
    Ui,
    /// The sync service (`frt-net`): UDP to other devices and questions about the own network
    /// (`NETLINK_ROUTE`), its own small folder at `/sync`, and nothing else. No TCP, no other
    /// sockets, and it can send handles to nobody, because its channels do not accept any.
    Sync,
}

impl Profile {
    /// Whether memory-deny-write-execute (`PR_SET_MDWE` + BPF `mmap`/`mprotect` `PROT_EXEC`
    /// checks) is enforced for this profile.
    #[must_use]
    pub const fn mdwe(self) -> bool {
        match self {
            Self::App | Self::Store | Self::Server | Self::Ui | Self::Sync => true,
            Self::AppJit => false,
        }
    }

    /// Stable CLI / display name for this profile.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::App => "app",
            Self::AppJit => "app-jit",
            Self::Store => "store",
            Self::Server => "server",
            Self::Ui => "ui",
            Self::Sync => "sync",
        }
    }

    /// Parse a CLI profile name (`app`, `app-jit`, `store`, `server`, `ui`, `sync`).
    #[must_use]
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "app" => Some(Self::App),
            "app-jit" => Some(Self::AppJit),
            "store" => Some(Self::Store),
            "server" => Some(Self::Server),
            "ui" => Some(Self::Ui),
            "sync" => Some(Self::Sync),
            _ => None,
        }
    }
}

/// Functional grouping matching `specs/frt_sandbox.md#5-system-calls-for-apps`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SyscallGroup {
    Handles,
    Files,
    Channels,
    Waiting,
    Memory,
    Threads,
    Signals,
    Other,
    Bootstrap,
    StoreFiles,
    ServerNet,
    UiHandles,
    SyncNet,
}

impl SyscallGroup {
    #[must_use]
    pub const fn title(self) -> &'static str {
        match self {
            Self::Handles => "Reading and writing open handles",
            Self::Files => "Files (limited by Landlock)",
            Self::Channels => "Channels",
            Self::Waiting => "Waiting",
            Self::Memory => "Memory",
            Self::Threads => "Threads",
            Self::Signals => "Signals",
            Self::Other => "Other",
            Self::Bootstrap => "Launcher bootstrap (blocked in Filter 2)",
            Self::StoreFiles => "Store database I/O and handle creation",
            Self::ServerNet => "Server UDP and TCP networking",
            Self::UiHandles => "Buffers, handles and pipes of the UI service",
            Self::SyncNet => "UDP to other devices, and the own folder",
        }
    }
}

/// How the seccomp filter stack handles a listed system call.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SyscallRule {
    /// Allowed unconditionally (subject to `mdwe` argument checks for `mmap`/`mprotect`).
    Allow,
    /// Allowed only for thread creation (`CLONE_THREAD` set, high 32 bits zero, no forbidden flags).
    CloneThreadOnly,
    /// Allowed only for `prctl(PR_SET_NAME, ...)` (`arg0 == 15`); all other `prctl` operations
    /// are rejected. Used by all services for the names of their threads.
    PrctlSetNameOnly,
    /// Allowed only for `prlimit64(pid, resource, NULL, old)`, which reads a limit. An app that
    /// lowers its `RLIMIT_CORE` from 1 to 0 gets its core dumps back if the system pipes them to a
    /// program, and a service without a PID namespace could limit other programs of the user.
    PrlimitReadOnly,
    /// Allowed only for `socket(domain, ...)` where `domain` is `AF_INET`, `AF_INET6`, or
    /// `AF_NETLINK` (high 32 bits zero). Blocks `AF_UNIX`, `AF_PACKET`, `AF_VSOCK`, etc.
    SocketIpAndNetlink,
    /// Allowed only for `ioctl(fd, req, ...)` where `req` is `FIONBIO`, `SIOCGIFINDEX`, or
    /// `SIOCGIFMTU` (high 32 bits zero) for non-blocking sockets and interface MTU queries in
    /// `iroh`/`noq-udp`. All other `ioctl` commands (including device driver ioctls) are denied.
    IoctlServerNet,
    /// Allowed only for UDP (`AF_INET` or `AF_INET6` with `SOCK_DGRAM` and protocol 0 or
    /// `IPPROTO_UDP`) and for `AF_NETLINK` with `NETLINK_ROUTE`. So there is no TCP, no raw socket,
    /// no ICMP (which `SOCK_DGRAM` also offers), and nothing local.
    SocketUdpAndRoute,
    /// Allowed only for `ioctl(fd, FIONBIO, ...)`.
    IoctlNonBlockingOnly,
    /// Rejected in-kernel with a specific `errno` (e.g. `ENOSYS` for `clone3`).
    ErrNo(i32),
    /// Allowed temporarily in Filter 1 when handing off a `NEW_LISTENER` FD, then unconditionally
    /// denied with `EPERM` in Filter 2 before `execve`. Effectively disallowed for the child.
    DenyInFilter2,
}

/// One documented system call entry in a sandbox profile.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SyscallEntry {
    pub nr: u32,
    pub name: &'static str,
    pub group: SyscallGroup,
    pub rule: SyscallRule,
    pub reason: &'static str,
}

const fn entry(
    nr: i64,
    name: &'static str,
    group: SyscallGroup,
    rule: SyscallRule,
    reason: &'static str,
) -> SyscallEntry {
    SyscallEntry {
        nr: nr as u32,
        name,
        group,
        rule,
        reason,
    }
}

/// Base table for [`Profile::App`] and [`Profile::AppJit`]: the exact 53 unconditional system
/// calls from `specs/frt_sandbox.md#5`, plus thread-only `clone`, `clone3 -> ENOSYS`, and the two
/// launcher bootstrap calls (`sendmsg`, `seccomp`) that Filter 2 blocks before `execve`.
pub const APP_ENTRIES: &[SyscallEntry] = &[
    // Reading and writing open handles (10)
    entry(
        libc::SYS_read,
        "read",
        SyscallGroup::Handles,
        SyscallRule::Allow,
        "Read from open package files, pipes, and eventfds",
    ),
    entry(
        libc::SYS_write,
        "write",
        SyscallGroup::Handles,
        SyscallRule::Allow,
        "Write to stdout/stderr pipes and eventfds",
    ),
    entry(
        libc::SYS_readv,
        "readv",
        SyscallGroup::Handles,
        SyscallRule::Allow,
        "Vectored reads used by libc and Rust standard I/O",
    ),
    entry(
        libc::SYS_writev,
        "writev",
        SyscallGroup::Handles,
        SyscallRule::Allow,
        "Vectored writes used by libc and Rust standard I/O",
    ),
    entry(
        libc::SYS_pread64,
        "pread64",
        SyscallGroup::Handles,
        SyscallRule::Allow,
        "Positional reads from shared libraries and read-only package assets",
    ),
    entry(
        libc::SYS_lseek,
        "lseek",
        SyscallGroup::Handles,
        SyscallRule::Allow,
        "Seek within open read-only package files",
    ),
    entry(
        libc::SYS_close,
        "close",
        SyscallGroup::Handles,
        SyscallRule::Allow,
        "Close open file descriptors",
    ),
    entry(
        libc::SYS_fcntl,
        "fcntl",
        SyscallGroup::Handles,
        SyscallRule::Allow,
        "Inspect memfd seals (F_GET_SEALS) and manage O_NONBLOCK/FD_CLOEXEC",
    ),
    entry(
        libc::SYS_fstat,
        "fstat",
        SyscallGroup::Handles,
        SyscallRule::Allow,
        "Query metadata of open handles (dynamic loader, handle validation, files)",
    ),
    entry(
        libc::SYS_newfstatat,
        "newfstatat",
        SyscallGroup::Handles,
        SyscallRule::Allow,
        "Stat shared libraries and read-only package paths",
    ),
    // Files (limited by Landlock) (2)
    entry(
        libc::SYS_openat,
        "openat",
        SyscallGroup::Files,
        SyscallRule::Allow,
        "Open shared libraries and package files (confined by mounts and Landlock)",
    ),
    entry(
        libc::SYS_access,
        "access",
        SyscallGroup::Files,
        SyscallRule::Allow,
        "Used by ld.so during dynamic loader startup to probe /etc/ld.so.preload",
    ),
    // Channels (3)
    entry(
        libc::SYS_recvmsg,
        "recvmsg",
        SyscallGroup::Channels,
        SyscallRule::Allow,
        "Receive IPC frames and service-provided handles over inherited channels",
    ),
    entry(
        libc::SYS_recvfrom,
        "recvfrom",
        SyscallGroup::Channels,
        SyscallRule::Allow,
        "Receive plain IPC frames without ancillary data",
    ),
    entry(
        libc::SYS_sendto,
        "sendto",
        SyscallGroup::Channels,
        SyscallRule::Allow,
        "Send plain IPC frames (cannot pass file descriptors; no socket syscall exists)",
    ),
    // Waiting (11)
    entry(
        libc::SYS_poll,
        "poll",
        SyscallGroup::Waiting,
        SyscallRule::Allow,
        "Wait on open channels and pipes",
    ),
    entry(
        libc::SYS_ppoll,
        "ppoll",
        SyscallGroup::Waiting,
        SyscallRule::Allow,
        "Wait on open channels with nanosecond timeouts",
    ),
    entry(
        libc::SYS_epoll_create1,
        "epoll_create1",
        SyscallGroup::Waiting,
        SyscallRule::Allow,
        "Create epoll instance for the app IPC event loop",
    ),
    entry(
        libc::SYS_epoll_ctl,
        "epoll_ctl",
        SyscallGroup::Waiting,
        SyscallRule::Allow,
        "Register, update, and remove channel/timer/event FDs in epoll",
    ),
    entry(
        libc::SYS_epoll_wait,
        "epoll_wait",
        SyscallGroup::Waiting,
        SyscallRule::Allow,
        "Block with zero idle wakeups until an IPC channel or timer is ready",
    ),
    entry(
        libc::SYS_eventfd2,
        "eventfd2",
        SyscallGroup::Waiting,
        SyscallRule::Allow,
        "Cross-thread wakeups inside the app IPC loop",
    ),
    entry(
        libc::SYS_timerfd_create,
        "timerfd_create",
        SyscallGroup::Waiting,
        SyscallRule::Allow,
        "Create deadline timers for IPC call timeouts",
    ),
    entry(
        libc::SYS_timerfd_settime,
        "timerfd_settime",
        SyscallGroup::Waiting,
        SyscallRule::Allow,
        "Arm or disarm IPC deadline timers",
    ),
    entry(
        libc::SYS_timerfd_gettime,
        "timerfd_gettime",
        SyscallGroup::Waiting,
        SyscallRule::Allow,
        "Query remaining time on IPC deadline timers",
    ),
    entry(
        libc::SYS_nanosleep,
        "nanosleep",
        SyscallGroup::Waiting,
        SyscallRule::Allow,
        "Thread sleeping via Rust std::thread::sleep",
    ),
    entry(
        libc::SYS_clock_nanosleep,
        "clock_nanosleep",
        SyscallGroup::Waiting,
        SyscallRule::Allow,
        "Clock-specific sleeping used by glibc",
    ),
    // Memory (7)
    entry(
        libc::SYS_mmap,
        "mmap",
        SyscallGroup::Memory,
        SyscallRule::Allow,
        "Map heap, stacks, libraries, and IPC shared memory (W+X rejected unless JIT)",
    ),
    entry(
        libc::SYS_munmap,
        "munmap",
        SyscallGroup::Memory,
        SyscallRule::Allow,
        "Release memory mappings and unmap sealed IPC buffers",
    ),
    entry(
        libc::SYS_mremap,
        "mremap",
        SyscallGroup::Memory,
        SyscallRule::Allow,
        "Resize large heap allocations efficiently",
    ),
    entry(
        libc::SYS_mprotect,
        "mprotect",
        SyscallGroup::Memory,
        SyscallRule::Allow,
        "Set RELRO read-only segments and thread guard pages (PROT_EXEC rejected unless JIT)",
    ),
    entry(
        libc::SYS_madvise,
        "madvise",
        SyscallGroup::Memory,
        SyscallRule::Allow,
        "Set MADV_DONTFORK on IPC buffers and return unused heap pages",
    ),
    entry(
        libc::SYS_brk,
        "brk",
        SyscallGroup::Memory,
        SyscallRule::Allow,
        "Program break heap growth used by glibc malloc",
    ),
    entry(
        libc::SYS_membarrier,
        "membarrier",
        SyscallGroup::Memory,
        SyscallRule::Allow,
        "Process-wide memory barrier used by concurrency primitives",
    ),
    // Threads (10 unconditional + clone + clone3)
    entry(
        libc::SYS_clone,
        "clone",
        SyscallGroup::Threads,
        SyscallRule::CloneThreadOnly,
        "Spawn worker threads only (requires CLONE_THREAD; forbids namespaces, ptrace, fork)",
    ),
    entry(
        libc::SYS_clone3,
        "clone3",
        SyscallGroup::Threads,
        SyscallRule::ErrNo(libc::ENOSYS),
        "Return ENOSYS so glibc falls back to clone whose flags seccomp can inspect",
    ),
    entry(
        libc::SYS_futex,
        "futex",
        SyscallGroup::Threads,
        SyscallRule::Allow,
        "Mutexes, condition variables, and thread parking",
    ),
    entry(
        libc::SYS_set_robust_list,
        "set_robust_list",
        SyscallGroup::Threads,
        SyscallRule::Allow,
        "Register robust futex list on thread startup",
    ),
    entry(
        libc::SYS_rseq,
        "rseq",
        SyscallGroup::Threads,
        SyscallRule::Allow,
        "Register restartable sequence area during glibc thread startup",
    ),
    entry(
        libc::SYS_sched_yield,
        "sched_yield",
        SyscallGroup::Threads,
        SyscallRule::Allow,
        "Yield processor time during lock contention",
    ),
    entry(
        libc::SYS_sched_getaffinity,
        "sched_getaffinity",
        SyscallGroup::Threads,
        SyscallRule::Allow,
        "Query available CPUs for thread-pool sizing",
    ),
    entry(
        libc::SYS_gettid,
        "gettid",
        SyscallGroup::Threads,
        SyscallRule::Allow,
        "Retrieve caller thread ID",
    ),
    entry(
        libc::SYS_getpid,
        "getpid",
        SyscallGroup::Threads,
        SyscallRule::Allow,
        "Retrieve process ID (always 1 inside the PID namespace)",
    ),
    entry(
        libc::SYS_exit,
        "exit",
        SyscallGroup::Threads,
        SyscallRule::Allow,
        "Exit a single worker thread",
    ),
    entry(
        libc::SYS_exit_group,
        "exit_group",
        SyscallGroup::Threads,
        SyscallRule::Allow,
        "Terminate the process cleanly",
    ),
    entry(
        libc::SYS_tgkill,
        "tgkill",
        SyscallGroup::Threads,
        SyscallRule::Allow,
        "Deliver abort/panic signal within the process thread group",
    ),
    // Signals (5)
    entry(
        libc::SYS_rt_sigaction,
        "rt_sigaction",
        SyscallGroup::Signals,
        SyscallRule::Allow,
        "Install Rust panic and stack-overflow signal handlers",
    ),
    entry(
        libc::SYS_rt_sigprocmask,
        "rt_sigprocmask",
        SyscallGroup::Signals,
        SyscallRule::Allow,
        "Manage signal masks during thread startup and abort handling",
    ),
    entry(
        libc::SYS_rt_sigreturn,
        "rt_sigreturn",
        SyscallGroup::Signals,
        SyscallRule::Allow,
        "Return from a signal handler frame",
    ),
    entry(
        libc::SYS_sigaltstack,
        "sigaltstack",
        SyscallGroup::Signals,
        SyscallRule::Allow,
        "Install alternate stack for stack-overflow detection",
    ),
    entry(
        libc::SYS_restart_syscall,
        "restart_syscall",
        SyscallGroup::Signals,
        SyscallRule::Allow,
        "Kernel-restarted interruptible sleeps and waits",
    ),
    // Other (6)
    entry(
        libc::SYS_clock_gettime,
        "clock_gettime",
        SyscallGroup::Other,
        SyscallRule::Allow,
        "Read monotonic and realtime clocks (fallback when not served by vDSO)",
    ),
    entry(
        libc::SYS_getrandom,
        "getrandom",
        SyscallGroup::Other,
        SyscallRule::Allow,
        "Obtain random bytes for hash seeding and crypto without /dev/urandom",
    ),
    entry(
        libc::SYS_prlimit64,
        "prlimit64",
        SyscallGroup::Other,
        SyscallRule::PrlimitReadOnly,
        "Query stack size limit during Rust and glibc initialization",
    ),
    entry(
        libc::SYS_arch_prctl,
        "arch_prctl",
        SyscallGroup::Other,
        SyscallRule::Allow,
        "Configure x86_64 FS base for thread-local storage in ld.so",
    ),
    entry(
        libc::SYS_set_tid_address,
        "set_tid_address",
        SyscallGroup::Other,
        SyscallRule::Allow,
        "Register clear-tid address during thread and process startup",
    ),
    entry(
        libc::SYS_execve,
        "execve",
        SyscallGroup::Other,
        SyscallRule::Allow,
        "Used by frt-launch to execute the target; Landlock restricts execution to self",
    ),
    // Launcher bootstrap calls (allowed temporarily in Filter 1 when listener handoff is active,
    // unconditionally blocked with EPERM in Filter 2 before execve)
    entry(
        libc::SYS_sendmsg,
        "sendmsg",
        SyscallGroup::Bootstrap,
        SyscallRule::DenyInFilter2,
        "Temporarily used by frt-launch to pass the seccomp listener FD; blocked in Filter 2",
    ),
    entry(
        libc::SYS_seccomp,
        "seccomp",
        SyscallGroup::Bootstrap,
        SyscallRule::DenyInFilter2,
        "Temporarily used by frt-launch to install Filter 2; blocked in Filter 2",
    ),
];

/// Additional system calls permitted for [`Profile::Store`] beyond [`Profile::App`].
///
/// Empirically verified under `strace -f -c` against a real `frt-store` + `fdb` workload
/// (open with `sync_on_commit=true`, install, key & SQL change batches, queries, background index
/// build, `VACUUM`, WAL checkpoint, close, and reopen) plus `frt-ipc` shared-memory handle
/// transfer. Zero network, socket, `ioctl`, `io_uring`, or `ptrace` calls are permitted.
pub const STORE_EXTRA_ENTRIES: &[SyscallEntry] = &[
    entry(
        libc::SYS_sendmsg,
        "sendmsg",
        SyscallGroup::StoreFiles,
        SyscallRule::Allow,
        "Pass sealed shared-memory region, buffer, and staging FDs to apps over IPC",
    ),
    entry(
        libc::SYS_memfd_create,
        "memfd_create",
        SyscallGroup::StoreFiles,
        SyscallRule::Allow,
        "Allocate anonymous shared-memory regions and buffers for zero-copy IPC",
    ),
    entry(
        libc::SYS_ftruncate,
        "ftruncate",
        SyscallGroup::StoreFiles,
        SyscallRule::Allow,
        "Size memfd shared-memory regions and truncate fdb database/WAL files inside /db",
    ),
    entry(
        libc::SYS_pwrite64,
        "pwrite64",
        SyscallGroup::StoreFiles,
        SyscallRule::Allow,
        "Positional writes to fdb database and WAL files inside /db (strace verified)",
    ),
    entry(
        libc::SYS_fsync,
        "fsync",
        SyscallGroup::StoreFiles,
        SyscallRule::Allow,
        "Sync database files and /db directory on durable commit and checkpoint (strace verified)",
    ),
    entry(
        libc::SYS_fdatasync,
        "fdatasync",
        SyscallGroup::StoreFiles,
        SyscallRule::Allow,
        "Flush database page and WAL data on durable commit (strace verified)",
    ),
    entry(
        libc::SYS_sync_file_range,
        "sync_file_range",
        SyscallGroup::StoreFiles,
        SyscallRule::Allow,
        "Begin writing evicted and checkpointed database pages early; fdb stops writing if refused",
    ),
    entry(
        libc::SYS_rename,
        "rename",
        SyscallGroup::StoreFiles,
        SyscallRule::Allow,
        "Atomically swap fdb manifest and checkpointed WAL files inside /db (strace verified)",
    ),
    entry(
        libc::SYS_mkdir,
        "mkdir",
        SyscallGroup::StoreFiles,
        SyscallRule::Allow,
        "Create /db/cdc subdirectory during fdb initialization (strace verified)",
    ),
    entry(
        libc::SYS_unlink,
        "unlink",
        SyscallGroup::StoreFiles,
        SyscallRule::Allow,
        "Remove obsolete WAL or temporary files inside /db via std::fs::remove_file",
    ),
    entry(
        libc::SYS_getdents64,
        "getdents64",
        SyscallGroup::StoreFiles,
        SyscallRule::Allow,
        "Enumerate files inside /db during store startup, recovery, and checkpointing (strace verified)",
    ),
    entry(
        libc::SYS_flock,
        "flock",
        SyscallGroup::StoreFiles,
        SyscallRule::Allow,
        "Acquire exclusive advisory lock on /db lock file (strace verified)",
    ),
    entry(
        libc::SYS_statx,
        "statx",
        SyscallGroup::StoreFiles,
        SyscallRule::Allow,
        "Query extended file metadata via Rust std::fs on /db files (strace verified)",
    ),
    entry(
        libc::SYS_readlink,
        "readlink",
        SyscallGroup::StoreFiles,
        SyscallRule::Allow,
        "Used by std::fs::canonicalize(/db) during fdb open (strace verified)",
    ),
    entry(
        libc::SYS_prctl,
        "prctl",
        SyscallGroup::StoreFiles,
        SyscallRule::PrctlSetNameOnly,
        "Allow ONLY prctl(PR_SET_NAME) for fdb/frt-store worker thread names (strace verified)",
    ),
];

/// Additional networking and event-loop system calls permitted for [`Profile::Server`] beyond
/// [`Profile::App`] and [`STORE_EXTRA_ENTRIES`] (excluding `execve`, `seccomp`, and
/// `memfd_create`).
///
/// `frt-server` locks itself after startup so no program execution (`execve`/`execveat`) is
/// permitted, `socket` is restricted to `AF_INET`, `AF_INET6`, and `AF_NETLINK` (blocking
/// `AF_UNIX`, `AF_PACKET`, `AF_VSOCK`, etc.), and Landlock restricts filesystem access strictly
/// to the server's data folder and `/dev/null`.
pub const SERVER_EXTRA_ENTRIES: &[SyscallEntry] = &[
    entry(
        libc::SYS_socket,
        "socket",
        SyscallGroup::ServerNet,
        SyscallRule::SocketIpAndNetlink,
        "Create IPv4/IPv6 UDP and TCP sockets plus netlink route sockets for iroh; blocks AF_UNIX/AF_PACKET/AF_VSOCK",
    ),
    entry(
        libc::SYS_bind,
        "bind",
        SyscallGroup::ServerNet,
        SyscallRule::Allow,
        "Bind UDP QUIC and TCP relay/monitoring sockets",
    ),
    entry(
        libc::SYS_listen,
        "listen",
        SyscallGroup::ServerNet,
        SyscallRule::Allow,
        "Listen on TCP sockets for relay and monitoring",
    ),
    entry(
        libc::SYS_accept,
        "accept",
        SyscallGroup::ServerNet,
        SyscallRule::Allow,
        "Accept incoming TCP and pre-bound local admin connections",
    ),
    entry(
        libc::SYS_accept4,
        "accept4",
        SyscallGroup::ServerNet,
        SyscallRule::Allow,
        "Accept incoming TCP and pre-bound local admin connections with SOCK_NONBLOCK/SOCK_CLOEXEC",
    ),
    entry(
        libc::SYS_connect,
        "connect",
        SyscallGroup::ServerNet,
        SyscallRule::Allow,
        "Probe local route with UDP connect in iroh and connect TCP sockets when needed",
    ),
    entry(
        libc::SYS_shutdown,
        "shutdown",
        SyscallGroup::ServerNet,
        SyscallRule::Allow,
        "Half-close TCP and admin sockets cleanly",
    ),
    entry(
        libc::SYS_getsockname,
        "getsockname",
        SyscallGroup::ServerNet,
        SyscallRule::Allow,
        "Query bound local socket address and ephemeral port",
    ),
    entry(
        libc::SYS_getpeername,
        "getpeername",
        SyscallGroup::ServerNet,
        SyscallRule::Allow,
        "Query connected peer socket address",
    ),
    entry(
        libc::SYS_setsockopt,
        "setsockopt",
        SyscallGroup::ServerNet,
        SyscallRule::Allow,
        "Configure QUIC UDP ECN/GSO/GRO/PKTINFO/buffer sizes and TCP socket options",
    ),
    entry(
        libc::SYS_getsockopt,
        "getsockopt",
        SyscallGroup::ServerNet,
        SyscallRule::Allow,
        "Query socket errors, buffer sizes, and QUIC UDP options",
    ),
    entry(
        libc::SYS_sendmmsg,
        "sendmmsg",
        SyscallGroup::ServerNet,
        SyscallRule::Allow,
        "Batched UDP datagram sends in iroh/quinn-udp",
    ),
    entry(
        libc::SYS_recvmmsg,
        "recvmmsg",
        SyscallGroup::ServerNet,
        SyscallRule::Allow,
        "Batched UDP datagram receives in iroh/quinn-udp",
    ),
    entry(
        libc::SYS_epoll_pwait,
        "epoll_pwait",
        SyscallGroup::ServerNet,
        SyscallRule::Allow,
        "Wait on socket and timer readiness in tokio/mio",
    ),
    entry(
        libc::SYS_ioctl,
        "ioctl",
        SyscallGroup::ServerNet,
        SyscallRule::IoctlServerNet,
        "Allow ONLY FIONBIO, SIOCGIFINDEX, and SIOCGIFMTU for non-blocking sockets and iroh MTU queries (strace verified)",
    ),
];

/// What [`Profile::Ui`] may do beyond [`Profile::App`].
///
/// It has opened its connections before it locks itself, so there is no `socket`, `connect` or
/// `ioctl`, and neither `execve` nor `seccomp` of the app profile is needed anymore.
pub const UI_EXTRA_ENTRIES: &[SyscallEntry] = &[
    entry(
        libc::SYS_sendmsg,
        "sendmsg",
        SyscallGroup::UiHandles,
        SyscallRule::Allow,
        "Hand buffers and pipes to the desktop, and buffers, pastes and fonts to apps",
    ),
    entry(
        libc::SYS_memfd_create,
        "memfd_create",
        SyscallGroup::UiHandles,
        SyscallRule::Allow,
        "Make the shared memory that apps draw into and the desktop reads",
    ),
    entry(
        libc::SYS_ftruncate,
        "ftruncate",
        SyscallGroup::UiHandles,
        SyscallRule::Allow,
        "Give that memory its size, before it is sealed against changing it",
    ),
    entry(
        libc::SYS_pipe2,
        "pipe2",
        SyscallGroup::UiHandles,
        SyscallRule::Allow,
        "Read the clipboard, which the other program writes into a pipe",
    ),
    entry(
        libc::SYS_epoll_pwait,
        "epoll_pwait",
        SyscallGroup::Waiting,
        SyscallRule::Allow,
        "Wait for screen readers: the library for their bus does not use `epoll_wait`",
    ),
];

/// Additional system calls permitted for [`Profile::Sync`] beyond [`Profile::App`].
///
/// All but two of them were seen under `strace -f` of the running service, with connections,
/// announcements and a change of address in a network namespace of its own. `rename` needs a new port,
/// and `prctl` more work than there was: the tests with two brokers found it.
pub const SYNC_EXTRA_ENTRIES: &[SyscallEntry] = &[
    entry(
        libc::SYS_socket,
        "socket",
        SyscallGroup::SyncNet,
        SyscallRule::SocketUdpAndRoute,
        "Open UDP sockets for QUIC and announcements, and ask the kernel for the own addresses",
    ),
    entry(
        libc::SYS_bind,
        "bind",
        SyscallGroup::SyncNet,
        SyscallRule::Allow,
        "Choose the UDP port, and hear of changes of the network (Landlock refuses TCP)",
    ),
    entry(
        libc::SYS_connect,
        "connect",
        SyscallGroup::SyncNet,
        SyscallRule::Allow,
        "Find out which own address leads to a UDP address (Landlock refuses TCP)",
    ),
    entry(
        libc::SYS_getsockname,
        "getsockname",
        SyscallGroup::SyncNet,
        SyscallRule::Allow,
        "Learn the UDP port that the kernel has chosen",
    ),
    entry(
        libc::SYS_setsockopt,
        "setsockopt",
        SyscallGroup::SyncNet,
        SyscallRule::Allow,
        "Buffer sizes, ECN, segments and packet information for QUIC, and multicast groups",
    ),
    entry(
        libc::SYS_getsockopt,
        "getsockopt",
        SyscallGroup::SyncNet,
        SyscallRule::Allow,
        "Read back which of these options the kernel has accepted",
    ),
    entry(
        libc::SYS_sendmsg,
        "sendmsg",
        SyscallGroup::SyncNet,
        SyscallRule::Allow,
        "Send UDP packets with ECN and segments (no channel of the service accepts handles)",
    ),
    entry(
        libc::SYS_recvmmsg,
        "recvmmsg",
        SyscallGroup::SyncNet,
        SyscallRule::Allow,
        "Receive several UDP packets at once",
    ),
    entry(
        libc::SYS_ioctl,
        "ioctl",
        SyscallGroup::SyncNet,
        SyscallRule::IoctlNonBlockingOnly,
        "Allow ONLY FIONBIO, with which Rust makes a socket non-blocking",
    ),
    entry(
        libc::SYS_uname,
        "uname",
        SyscallGroup::SyncNet,
        SyscallRule::Allow,
        "iroh asks for the version of the kernel, and without it sends only one packet per call",
    ),
    entry(
        libc::SYS_rename,
        "rename",
        SyscallGroup::SyncNet,
        SyscallRule::Allow,
        "Replace the file with the last port inside /sync",
    ),
    entry(
        libc::SYS_prctl,
        "prctl",
        SyscallGroup::SyncNet,
        SyscallRule::PrctlSetNameOnly,
        "Allow ONLY prctl(PR_SET_NAME) for the names of threads",
    ),
    entry(
        libc::SYS_statx,
        "statx",
        SyscallGroup::SyncNet,
        SyscallRule::Allow,
        "iroh looks whether a network card is wireless (says no more than newfstatat and fstat)",
    ),
];

/// Return the full ordered syscall table for `profile`.
///
/// For [`Profile::Store`], `sendmsg` is upgraded from [`SyscallRule::DenyInFilter2`] to
/// [`SyscallRule::Allow`] so the store can send shared-memory FDs to apps, while `seccomp` stays
/// [`SyscallRule::DenyInFilter2`] so the store cannot install additional filters.
///
/// For [`Profile::Server`], the server locks itself after startup so `execve`, `seccomp`, and
/// `memfd_create` are omitted entirely; database I/O calls from [`STORE_EXTRA_ENTRIES`] and
/// restricted UDP/TCP networking calls from [`SERVER_EXTRA_ENTRIES`] are included.
///
/// [`Profile::Ui`] locks itself as well, and has [`UI_EXTRA_ENTRIES`].
/// For [`Profile::Sync`], `sendmsg` is allowed as for the store, because UDP needs it.
#[must_use]
pub fn profile_entries(profile: Profile) -> Vec<SyscallEntry> {
    match profile {
        Profile::App | Profile::AppJit => APP_ENTRIES.to_vec(),
        Profile::Store => {
            let mut out = Vec::with_capacity(APP_ENTRIES.len() + STORE_EXTRA_ENTRIES.len());
            for &e in APP_ENTRIES {
                if e.nr == libc::SYS_sendmsg as u32 {
                    // Replaced by the Store `Allow` entry in STORE_EXTRA_ENTRIES.
                    continue;
                }
                out.push(e);
            }
            out.extend_from_slice(STORE_EXTRA_ENTRIES);
            out
        }
        Profile::Server => {
            let mut out = Vec::with_capacity(
                APP_ENTRIES.len() + STORE_EXTRA_ENTRIES.len() + SERVER_EXTRA_ENTRIES.len(),
            );
            for &e in APP_ENTRIES {
                if e.nr == libc::SYS_sendmsg as u32
                    || e.nr == libc::SYS_execve as u32
                    || e.nr == libc::SYS_seccomp as u32
                {
                    continue;
                }
                out.push(e);
            }
            for &e in STORE_EXTRA_ENTRIES {
                if e.nr == libc::SYS_memfd_create as u32 {
                    continue;
                }
                out.push(e);
            }
            out.extend_from_slice(SERVER_EXTRA_ENTRIES);
            out
        }
        Profile::Ui => {
            let replaced = [libc::SYS_sendmsg, libc::SYS_execve, libc::SYS_seccomp];
            let of_app = APP_ENTRIES.iter().copied();
            let mut out: Vec<_> = of_app
                .filter(|e| !replaced.contains(&i64::from(e.nr)))
                .collect();
            out.extend_from_slice(UI_EXTRA_ENTRIES);
            out
        }
        Profile::Sync => {
            let base = APP_ENTRIES.iter();
            // Replaced by the entry in SYNC_EXTRA_ENTRIES.
            let mut out: Vec<_> = base
                .filter(|e| e.nr != libc::SYS_sendmsg as u32)
                .copied()
                .collect();
            out.extend_from_slice(SYNC_EXTRA_ENTRIES);
            out
        }
    }
}

/// Iterate every x86_64 syscall number in `0..=MAX_TESTED_SYSCALL_NR` that is NOT permitted by
/// `profile` (after both filters are installed).
///
/// Entries with [`SyscallRule::ErrNo`] (such as `clone3`) and [`SyscallRule::DenyInFilter2`]
/// (such as `sendmsg` and `seccomp`) ARE included here so `frt-escape` verifies every one of them
/// fails with `EPERM` or `ENOSYS`. Entries with [`SyscallRule::Allow`] and
/// [`SyscallRule::CloneThreadOnly`] are excluded (`clone` is tested with disallowed flags
/// separately).
#[must_use]
pub fn disallowed_syscalls(profile: Profile) -> Vec<u32> {
    let entries = profile_entries(profile);
    let mut allowed = [false; (MAX_TESTED_SYSCALL_NR as usize) + 1];
    for e in entries {
        if matches!(
            e.rule,
            SyscallRule::Allow | SyscallRule::CloneThreadOnly | SyscallRule::PrlimitReadOnly
        ) && (e.nr as usize) < allowed.len()
        {
            allowed[e.nr as usize] = true;
        }
    }
    (0..=MAX_TESTED_SYSCALL_NR)
        .filter(|&nr| !allowed[nr as usize])
        .collect()
}

/// Count the unconditional [`SyscallRule::Allow`] entries in a profile.
#[must_use]
pub fn unconditional_allow_count(profile: Profile) -> usize {
    profile_entries(profile)
        .into_iter()
        .filter(|e| e.rule == SyscallRule::Allow)
        .count()
}

/// Best-effort human-readable name for a Linux x86_64 syscall number (for logs and diagnostics).
#[must_use]
pub fn syscall_name(nr: u32) -> &'static str {
    for e in APP_ENTRIES {
        if e.nr == nr {
            return e.name;
        }
    }
    for e in STORE_EXTRA_ENTRIES {
        if e.nr == nr {
            return e.name;
        }
    }
    for e in SERVER_EXTRA_ENTRIES.iter().chain(SYNC_EXTRA_ENTRIES) {
        if e.nr == nr {
            return e.name;
        }
    }
    match i64::from(nr) {
        libc::SYS_socket => "socket",
        libc::SYS_connect => "connect",
        libc::SYS_accept => "accept",
        libc::SYS_bind => "bind",
        libc::SYS_listen => "listen",
        libc::SYS_socketpair => "socketpair",
        libc::SYS_setsockopt => "setsockopt",
        libc::SYS_getsockopt => "getsockopt",
        libc::SYS_ioctl => "ioctl",
        libc::SYS_fork => "fork",
        libc::SYS_vfork => "vfork",
        libc::SYS_kill => "kill",
        libc::SYS_ptrace => "ptrace",
        libc::SYS_mount => "mount",
        libc::SYS_unshare => "unshare",
        libc::SYS_setns => "setns",
        libc::SYS_bpf => "bpf",
        libc::SYS_perf_event_open => "perf_event_open",
        libc::SYS_keyctl => "keyctl",
        libc::SYS_userfaultfd => "userfaultfd",
        libc::SYS_process_vm_readv => "process_vm_readv",
        libc::SYS_process_vm_writev => "process_vm_writev",
        libc::SYS_pidfd_open => "pidfd_open",
        libc::SYS_pidfd_getfd => "pidfd_getfd",
        libc::SYS_pidfd_send_signal => "pidfd_send_signal",
        libc::SYS_io_uring_setup => "io_uring_setup",
        libc::SYS_io_uring_enter => "io_uring_enter",
        libc::SYS_io_uring_register => "io_uring_register",
        libc::SYS_close_range => "close_range",
        libc::SYS_landlock_create_ruleset => "landlock_create_ruleset",
        libc::SYS_landlock_add_rule => "landlock_add_rule",
        libc::SYS_landlock_restrict_self => "landlock_restrict_self",
        libc::SYS_prctl => "prctl",
        libc::SYS_execveat => "execveat",
        libc::SYS_open => "open",
        libc::SYS_stat => "stat",
        libc::SYS_lstat => "lstat",
        libc::SYS_readlink => "readlink",
        libc::SYS_readlinkat => "readlinkat",
        libc::SYS_getcwd => "getcwd",
        libc::SYS_getuid => "getuid",
        libc::SYS_geteuid => "geteuid",
        libc::SYS_getgid => "getgid",
        libc::SYS_getegid => "getegid",
        libc::SYS_uname => "uname",
        libc::SYS_dup => "dup",
        libc::SYS_dup2 => "dup2",
        libc::SYS_dup3 => "dup3",
        libc::SYS_pipe => "pipe",
        libc::SYS_pipe2 => "pipe2",
        libc::SYS_fchmod => "fchmod",
        libc::SYS_fchown => "fchown",
        libc::SYS_fallocate => "fallocate",
        libc::SYS_memfd_secret => "memfd_secret",
        335 => "uretprobe",
        336 => "uprobe",
        _ => "unknown",
    }
}

/// Render a Markdown summary table for `profile` directly from [`profile_entries`].
#[must_use]
pub fn render_profile_markdown(profile: Profile) -> String {
    let entries = profile_entries(profile);
    let mut out = String::new();
    let _ = writeln!(
        out,
        "### Profile `{}` (MDWE: {})\n",
        profile.as_str(),
        if profile.mdwe() { "on" } else { "off" }
    );
    let _ = writeln!(out, "| # | Syscall | Group | Rule | Reason |");
    let _ = writeln!(out, "| --- | --- | --- | --- | --- |");
    for e in entries {
        let rule_str = match e.rule {
            SyscallRule::Allow => "Allow".to_owned(),
            SyscallRule::CloneThreadOnly => "Allow (CLONE_THREAD only)".to_owned(),
            SyscallRule::PrctlSetNameOnly => "Allow (PR_SET_NAME only)".to_owned(),
            SyscallRule::PrlimitReadOnly => "Allow (without a new limit)".to_owned(),
            SyscallRule::SocketIpAndNetlink => {
                "Allow (AF_INET/AF_INET6/AF_NETLINK only)".to_owned()
            }
            SyscallRule::IoctlServerNet => {
                "Allow (FIONBIO/SIOCGIFINDEX/SIOCGIFMTU only)".to_owned()
            }
            SyscallRule::SocketUdpAndRoute => "Allow (UDP and NETLINK_ROUTE only)".to_owned(),
            SyscallRule::IoctlNonBlockingOnly => "Allow (FIONBIO only)".to_owned(),
            SyscallRule::ErrNo(errno) => format!("ErrNo({errno})"),
            SyscallRule::DenyInFilter2 => "Deny in Filter 2 (EPERM)".to_owned(),
        };
        let _ = writeln!(
            out,
            "| {} | `{}` | {} | {} | {} |",
            e.nr,
            e.name,
            e.group.title(),
            rule_str,
            e.reason
        );
    }
    out
}
