//! Broker startup self-checks and end-to-end sandbox spawning helpers.
//!
//! Before launching any app, the broker runs [`StartupChecks::run`]:
//! 1. Verifies `bwrap` exists, is NOT setuid/setgid (CVE-2026-41163), and records CVE-2026-87766
//!    warning if `< 0.12.0`.
//! 2. Verifies unprivileged user namespaces work under `bwrap --unshare-all --unshare-user
//!    --disable-userns`.
//! 3. Verifies kernel Landlock ABI >= 6 (`SCOPE`).
//! 4. Verifies `systemd --user` is running and can create a scope in `frt.slice`.
//! 5. When `escape_bin` and `launch_bin` are configured, runs `frt-escape --quick` inside a full
//!    App sandbox, next to it `frt-escape --sync-quick` inside the one of the sync service, and
//!    refuses startup if any breakout succeeds or a check fails.

use std::ffi::OsString;
use std::fmt;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use crate::Limits;
use crate::bwrap::{
    BwrapError, BwrapInfo, BwrapSpec, DEFAULT_BWRAP_PATH, MountLayout, check_bwrap,
};
use crate::landlock::{self, MIN_LANDLOCK_ABI};
use crate::listener::{SeccompListener, SyscallTracker, recv_listener_fd};
use crate::profiles::Profile;
use crate::systemd::{self, ScopedChild, StdioMode, SystemdError, unique_unit_name};

/// Configuration for [`StartupChecks::run`].
#[derive(Debug, Clone)]
pub struct StartupCheckConfig {
    pub bwrap_path: PathBuf,
    /// Path to `frt-launch` (required when `escape_bin` is `Some`).
    pub launch_bin: Option<PathBuf>,
    /// Path to `frt-escape` (when `Some`, runs `frt-escape --quick` inside a real App sandbox).
    pub escape_bin: Option<PathBuf>,
    /// Timeout for the `frt-escape --quick` startup check.
    pub quick_escape_timeout: Duration,
}

impl Default for StartupCheckConfig {
    fn default() -> Self {
        Self {
            bwrap_path: PathBuf::from(DEFAULT_BWRAP_PATH),
            launch_bin: None,
            escape_bin: None,
            quick_escape_timeout: Duration::from_secs(5),
        }
    }
}

/// Summary of a passing [`StartupChecks::run`].
#[derive(Debug, Clone)]
pub struct StartupReport {
    pub bwrap: BwrapInfo,
    pub landlock_abi: u32,
    pub systemd_state: String,
    pub quick_escape_ran: bool,
    pub quick_escape_duration: Option<Duration>,
    pub warnings: Vec<String>,
}

/// Fatal reason why the runtime refuses to start sandboxed apps.
#[derive(Debug)]
pub enum StartupCheckError {
    Bwrap(BwrapError),
    UserNamespacesUnavailable(String),
    LandlockUnavailable(String),
    Systemd(SystemdError),
    QuickEscapeMissingLauncher,
    QuickEscapeFailed(String),
}

impl fmt::Display for StartupCheckError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Bwrap(e) => write!(f, "bubblewrap check failed: {e}"),
            Self::UserNamespacesUnavailable(msg) => {
                write!(f, "unprivileged user namespaces unavailable: {msg}")
            }
            Self::LandlockUnavailable(msg) => write!(f, "Landlock check failed: {msg}"),
            Self::Systemd(e) => write!(f, "systemd --user check failed: {e}"),
            Self::QuickEscapeMissingLauncher => {
                write!(f, "escape_bin configured without launch_bin")
            }
            Self::QuickEscapeFailed(msg) => {
                write!(f, "frt-escape startup check failed: {msg}")
            }
        }
    }
}

impl std::error::Error for StartupCheckError {}

/// Entrypoint for running all mandatory broker startup sandbox checks.
pub struct StartupChecks;

impl StartupChecks {
    pub fn run(cfg: &StartupCheckConfig) -> Result<StartupReport, StartupCheckError> {
        // 1. Check `bwrap` (no setuid/setgid, parse version).
        let bwrap = check_bwrap(&cfg.bwrap_path).map_err(StartupCheckError::Bwrap)?;
        let mut warnings = bwrap.warnings.clone();

        // 2. Check unprivileged user namespaces work with `bwrap --unshare-all --unshare-user
        //    --disable-userns`.
        check_userns(&cfg.bwrap_path)?;

        // 3. Check Landlock ABI >= 6.
        let landlock_abi = landlock::query_abi().map_err(|e| {
            StartupCheckError::LandlockUnavailable(format!("landlock_create_ruleset failed: {e}"))
        })?;
        if landlock_abi < MIN_LANDLOCK_ABI {
            return Err(StartupCheckError::LandlockUnavailable(format!(
                "kernel Landlock ABI is {landlock_abi}, need at least {MIN_LANDLOCK_ABI}"
            )));
        }

        // 4. Check `systemd --user` and `frt.slice`.
        let systemd_state = systemd::check_systemd().map_err(StartupCheckError::Systemd)?;

        // 5. Run `frt-escape --quick` if configured.
        let (quick_escape_ran, quick_escape_duration) = if let Some(escape_bin) = &cfg.escape_bin {
            let launch_bin = cfg
                .launch_bin
                .as_ref()
                .ok_or(StartupCheckError::QuickEscapeMissingLauncher)?;
            let t0 = Instant::now();
            let run = |sandbox| {
                run_quick_escape(
                    &cfg.bwrap_path,
                    launch_bin,
                    escape_bin,
                    cfg.quick_escape_timeout,
                    sandbox,
                )
            };
            // At the same time, because every start of the broker waits for both. Each thread lives
            // as long as its process.
            thread::scope(|scope| {
                let sync = scope.spawn(|| run(QuickEscape::Sync));
                run(QuickEscape::App)?;
                let sync = sync.join();
                sync.unwrap_or_else(|_| Err(failed("the check has panicked".to_owned())))
            })?;
            (true, Some(t0.elapsed()))
        } else {
            warnings.push("frt-escape --quick skipped (no escape_bin configured)".to_owned());
            (false, None)
        };

        Ok(StartupReport {
            bwrap,
            landlock_abi,
            systemd_state,
            quick_escape_ran,
            quick_escape_duration,
            warnings,
        })
    }
}

fn check_userns(bwrap_path: &Path) -> Result<(), StartupCheckError> {
    let mut cmd = Command::new(bwrap_path);
    cmd.args([
        "--unshare-all",
        "--unshare-user",
        "--disable-userns",
        "--cap-drop",
        "ALL",
        "--die-with-parent",
        "--clearenv",
        "--ro-bind",
        "/usr/lib",
        "/usr/lib",
        "--symlink",
        "usr/lib",
        "/lib",
    ]);
    if Path::new("/usr/lib64").exists() {
        cmd.args([
            "--ro-bind",
            "/usr/lib64",
            "/usr/lib64",
            "--symlink",
            "usr/lib64",
            "/lib64",
        ]);
    }
    if Path::new("/etc/ld.so.cache").exists() {
        cmd.args(["--ro-bind", "/etc/ld.so.cache", "/etc/ld.so.cache"]);
    }
    cmd.args(["--ro-bind", "/usr/bin/true", "/true", "--", "/true"]);
    cmd.stdin(Stdio::null());

    let out = cmd.output().map_err(|e| {
        StartupCheckError::UserNamespacesUnavailable(format!("failed to invoke bwrap: {e}"))
    })?;
    if !out.status.success() {
        return Err(StartupCheckError::UserNamespacesUnavailable(format!(
            "bwrap probe exited with {}: {}",
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        )));
    }
    Ok(())
}

fn create_boot_socketpair() -> io::Result<(OwnedFd, OwnedFd)> {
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

/// Spawned sandboxed process together with its received `SECCOMP_RET_USER_NOTIF` listener FD.
#[derive(Debug)]
pub struct SandboxedProcess {
    pub scoped: ScopedChild,
    pub listener: SeccompListener,
}

/// Launch a process inside a transient `systemd` scope (`frt.slice`) + `bwrap` + `frt-launch`,
/// passing `app_fds` as FDs `3..3+app_fds.len()` and performing the `SECCOMP_RET_USER_NOTIF`
/// listener handoff over a temporary bootstrap socket.
pub fn spawn_sandboxed(
    unit_name: &str,
    limits: Limits,
    spec: &BwrapSpec,
    app_fds: &[RawFd],
    stdio: StdioMode,
    handoff_timeout: Duration,
) -> io::Result<SandboxedProcess> {
    let expected_max_keep = 2 + app_fds.len() as u32;
    let boot_fd_num = (expected_max_keep + 1) as i32;
    let mut effective_spec = spec.clone();
    effective_spec.max_keep_fd = expected_max_keep;
    effective_spec.boot_fd = Some(boot_fd_num);

    let bwrap_args = effective_spec.build_args()?;
    let (parent_boot, child_boot) = create_boot_socketpair()?;

    let mut all_fds = Vec::with_capacity(app_fds.len() + 1);
    all_fds.extend_from_slice(app_fds);
    all_fds.push(child_boot.as_raw_fd());

    let mut scoped = systemd::spawn_in_scope(
        unit_name,
        limits,
        &effective_spec.bwrap_path,
        &bwrap_args,
        &all_fds,
        stdio,
    )?;
    // Close child end of bootstrap socket in parent so EOF is visible if launcher aborts early.
    drop(child_boot);

    let listener = match recv_listener_fd(parent_boot.as_raw_fd(), handoff_timeout) {
        Ok(l) => l,
        Err(e) => {
            let _ = scoped.stop();
            return Err(e);
        }
    };
    drop(parent_boot);
    // The process now runs in its scope. Remember it while the process certainly still exists.
    let _ = scoped.scope();

    Ok(SandboxedProcess { scoped, listener })
}

/// The sandbox that is tried.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum QuickEscape {
    App,
    Sync,
}

fn failed(text: String) -> StartupCheckError {
    StartupCheckError::QuickEscapeFailed(text)
}

/// An empty folder that is removed again.
struct EmptyDir(PathBuf);

impl EmptyDir {
    fn new(name: &str) -> io::Result<Self> {
        let dir = std::env::temp_dir().join(name);
        std::fs::create_dir(&dir)?;
        Ok(Self(dir))
    }
}

impl Drop for EmptyDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn run_quick_escape(
    bwrap_path: &Path,
    launch_bin: &Path,
    escape_bin: &Path,
    timeout: Duration,
    sandbox: QuickEscape,
) -> Result<(), StartupCheckError> {
    // Give `frt-escape --quick` a dummy channel on FD 3 (with SO_PASSRIGHTS=0 on parent end) so
    // it can also test handle-sending and ioctl attacks on FD 3.
    let (parent_ch, child_ch) = create_boot_socketpair()
        .map_err(|e| StartupCheckError::QuickEscapeFailed(format!("socketpair failed: {e}")))?;
    let zero: libc::c_int = 0;
    const SO_PASSRIGHTS: libc::c_int = 83;
    let _ = unsafe {
        libc::setsockopt(
            parent_ch.as_raw_fd(),
            libc::SOL_SOCKET,
            SO_PASSRIGHTS,
            (&zero as *const libc::c_int).cast(),
            std::mem::size_of::<libc::c_int>() as libc::socklen_t,
        )
    };

    let unit = unique_unit_name(match sandbox {
        QuickEscape::App => "escape-quick",
        QuickEscape::Sync => "escape-sync",
    });
    let host_binary = escape_bin.to_path_buf();
    // Lives until the process has ended.
    let mut own_dir = None;
    let (profile, layout, mode) = match sandbox {
        QuickEscape::App => {
            let layout = MountLayout::AppBinary { host_binary };
            (Profile::App, layout, "--quick")
        }
        QuickEscape::Sync => {
            let dir = EmptyDir::new(&unit).map_err(|e| failed(format!("no folder: {e}")))?;
            let sync_dir = own_dir.insert(dir).0.clone();
            let layout = MountLayout::Sync {
                host_binary,
                sync_dir,
            };
            (Profile::Sync, layout, "--sync-quick")
        }
    };
    let spec = BwrapSpec {
        bwrap_path: bwrap_path.to_path_buf(),
        launch_bin: launch_bin.to_path_buf(),
        profile,
        layout,
        max_keep_fd: 3,
        boot_fd: Some(4),
        extra_ro_binds: Vec::new(),
        target_args: vec![OsString::from(mode)],
    };

    let limits = Limits {
        memory_max_bytes: 128 * 1024 * 1024,
        tasks_max: 16,
        cpu_weight: 100,
    };

    let mut proc = spawn_sandboxed(
        &unit,
        limits,
        &spec,
        &[child_ch.as_raw_fd()],
        StdioMode::Piped,
        timeout,
    )
    .map_err(|e| StartupCheckError::QuickEscapeFailed(format!("spawn failed: {e}")))?;
    drop(child_ch);

    // Pump seccomp listener until the quick check exits or times out.
    let listener = proc.listener;
    let listener_handle = thread::spawn(move || {
        let mut tracker = SyscallTracker::with_limits(usize::MAX, None);
        let mut pfd = libc::pollfd {
            fd: listener.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        let deadline = Instant::now() + timeout;
        loop {
            let now = Instant::now();
            if now >= deadline {
                break;
            }
            let rem_ms = deadline.saturating_duration_since(now).as_millis().min(200) as i32;
            pfd.revents = 0;
            let rc = unsafe { libc::poll(&mut pfd, 1, rem_ms) };
            if rc < 0 {
                if io::Error::last_os_error().raw_os_error() == Some(libc::EINTR) {
                    continue;
                }
                break;
            }
            if (pfd.revents & libc::POLLIN) != 0 {
                let _ = listener.drain_and_deny(&mut tracker, Instant::now(), 128);
            }
            if (pfd.revents & libc::POLLHUP) != 0 {
                let _ = listener.drain_and_deny(&mut tracker, Instant::now(), 128);
                break;
            }
        }
        tracker
    });

    // Wait up to `timeout` for `frt-escape --quick` to complete.
    let deadline = Instant::now() + timeout;
    let status = loop {
        match proc.scoped.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = proc.scoped.stop();
                    let _ = listener_handle.join();
                    return Err(StartupCheckError::QuickEscapeFailed(format!(
                        "frt-escape {mode} timed out"
                    )));
                }
                thread::sleep(Duration::from_millis(2));
            }
            Err(e) => {
                let _ = proc.scoped.stop();
                let _ = listener_handle.join();
                return Err(StartupCheckError::QuickEscapeFailed(format!(
                    "wait error: {e}"
                )));
            }
        }
    };

    let mut stdout_str = String::new();
    let mut stderr_str = String::new();
    if let Some(mut out) = proc.scoped.child_mut().stdout.take() {
        let _ = io::Read::read_to_string(&mut out, &mut stdout_str);
    }
    if let Some(mut err) = proc.scoped.child_mut().stderr.take() {
        let _ = io::Read::read_to_string(&mut err, &mut stderr_str);
    }
    drop(parent_ch);
    let _ = listener_handle.join();
    drop(own_dir);

    if !status.success() || !stdout_str.contains("0 breakouts") {
        return Err(StartupCheckError::QuickEscapeFailed(format!(
            "{mode} exited with {status}; stdout={stdout_str:?}; stderr={stderr_str:?}"
        )));
    }
    Ok(())
}
