//! `systemd` user scope launcher (`systemd-run --user --scope --slice=frt.slice`) and cleanup.
//!
//! Zero D-Bus dependencies in B1 (Decision D4): spawns transient scopes with `MemoryMax`,
//! `MemorySwapMax=0`, `TasksMax`, `CPUWeight`, and `CollectMode=inactive-or-failed`, preserves inherited
//! `SOCK_SEQPACKET` file descriptors cleanly into `bwrap`, and stops units thoroughly on drop.
//! A running scope is controlled through its cgroup ([`Scope`]). `systemctl` is only needed for one
//! that has none yet, or whose process is unknown.

use std::ffi::OsString;
use std::fmt;
use std::fs;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use crate::Limits;
use crate::scope::Scope;

/// Slice holding every transient FRT app and service scope.
pub const FRT_SLICE: &str = "frt.slice";

/// By default, `systemd-run` replaces `$NAME` and `$$` in the command, with the variables of the
/// broker. A path of the user can contain such a text. Needs systemd 254, which the check at the
/// start notices.
const NO_EXPANSION: &str = "--expand-environment=no";

static UNIT_COUNTER: AtomicU64 = AtomicU64::new(1);

/// Generate a unique transient unit base name (without `.scope`) under `frt-`.
#[must_use]
pub fn unique_unit_name(prefix: &str) -> String {
    let clean: String = prefix
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect();
    let seq = UNIT_COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("frt-{clean}-{}-{seq}", std::process::id())
}

/// How stdout and stderr of the sandboxed process are wired (stdin is always `/dev/null`; the host
/// TTY is never inherited).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StdioMode {
    /// Redirect stdout and stderr to `/dev/null`.
    Null,
    /// Capture stdout and stderr via pipes on the returned `Child`.
    Piped,
}

/// Error returned when `systemd --user` is unavailable or cannot create a scope in `frt.slice`.
#[derive(Debug)]
pub enum SystemdError {
    ExecFailed {
        cmd: &'static str,
        source: io::Error,
    },
    NotRunning {
        state: String,
    },
    ScopeProbeFailed {
        details: String,
    },
}

impl fmt::Display for SystemdError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ExecFailed { cmd, source } => write!(f, "failed to run `{cmd}`: {source}"),
            Self::NotRunning { state } => {
                write!(
                    f,
                    "systemd --user is not running (state: {state:?}); FRT requires a running user systemd instance"
                )
            }
            Self::ScopeProbeFailed { details } => {
                write!(f, "failed to start a probe scope in {FRT_SLICE}: {details}")
            }
        }
    }
}

impl std::error::Error for SystemdError {}

/// Verify `systemd --user` is running (accepting `"running"` or `"degraded"`) and that starting a
/// trivial transient scope in `frt.slice` succeeds.
pub fn check_systemd() -> Result<String, SystemdError> {
    let out = Command::new("systemctl")
        .args(["--user", "is-system-running"])
        .output()
        .map_err(|source| SystemdError::ExecFailed {
            cmd: "systemctl --user is-system-running",
            source,
        })?;
    let state = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    if state != "running" && state != "degraded" {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_owned();
        let detail = if state.is_empty() { stderr } else { state };
        return Err(SystemdError::NotRunning { state: detail });
    }

    let probe_unit = unique_unit_name("probe");
    let probe = Command::new("systemd-run")
        .args([
            "--user",
            "--scope",
            "--quiet",
            NO_EXPANSION,
            "--slice",
            FRT_SLICE,
            "--unit",
            &probe_unit,
            "-p",
            "CollectMode=inactive-or-failed",
            "--",
            "/usr/bin/true",
        ])
        .stdin(Stdio::null())
        .output()
        .map_err(|source| SystemdError::ExecFailed {
            cmd: "systemd-run --user --scope",
            source,
        })?;
    if !probe.status.success() {
        return Err(SystemdError::ScopeProbeFailed {
            details: format!(
                "exit {}: {}",
                probe.status,
                String::from_utf8_lossy(&probe.stderr).trim()
            ),
        });
    }

    Ok(state)
}

/// A child process running inside a transient `systemd` user scope (`frt.slice/<unit>.scope`).
///
/// Stopping or dropping `ScopedChild` stops the scope unit and ensures no descendant thread or
/// process can outlive it.
#[derive(Debug)]
pub struct ScopedChild {
    child: Child,
    unit_name: String,
    reaped: bool,
    pidfd: OwnedFd,
    scope: Option<Arc<Scope>>,
}

/// How long to wait for the end of a killed process. Only a slow disk should need more than some
/// milliseconds.
pub const KILL_TIMEOUT: Duration = Duration::from_secs(10);

fn pidfd_open(pid: u32) -> io::Result<OwnedFd> {
    let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid as libc::pid_t, 0) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { OwnedFd::from_raw_fd(fd as RawFd) })
}

/// Wait until the process of this `pidfd` has ended.
pub fn has_exited(pidfd: &OwnedFd, timeout: Duration) -> io::Result<bool> {
    let deadline = Instant::now() + timeout;
    loop {
        let mut fd = libc::pollfd {
            fd: pidfd.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // Rounded up, so that the last round does not spin.
        let left = deadline.saturating_duration_since(Instant::now());
        let ms = left.as_micros().div_ceil(1000).min(i32::MAX as u128) as libc::c_int;
        match unsafe { libc::poll(&mut fd, 1, ms) } {
            0 if left.is_zero() => return Ok(false),
            0 => {}
            n if n > 0 => return Ok(true),
            _ => {
                let e = io::Error::last_os_error();
                if e.kind() != io::ErrorKind::Interrupted {
                    return Err(e);
                }
            }
        }
    }
}

impl ScopedChild {
    #[must_use]
    pub fn unit_name(&self) -> &str {
        &self.unit_name
    }

    #[must_use]
    pub fn scope_unit(&self) -> String {
        format!("{}.scope", self.unit_name)
    }

    #[must_use]
    pub fn pid(&self) -> u32 {
        self.child.id()
    }

    /// Access the underlying `std::process::Child` (e.g. to read piped stdout/stderr).
    pub fn child_mut(&mut self) -> &mut Child {
        &mut self.child
    }

    /// Locate this scope's cgroup directory under `/sys/fs/cgroup`.
    pub fn cgroup_dir(&self) -> io::Result<PathBuf> {
        scope_cgroup_dir(&self.unit_name, Some(self.child.id()))
    }

    /// Becomes readable when the direct child process ends.
    #[must_use]
    pub fn pidfd(&self) -> &OwnedFd {
        &self.pidfd
    }

    /// Wait until the direct child process has ended, without collecting its status.
    pub fn has_exited(&self, timeout: Duration) -> io::Result<bool> {
        has_exited(&self.pidfd, timeout)
    }

    /// The scope's cgroup. `None` until `systemd-run` has moved the process there.
    pub fn scope(&mut self) -> Option<&Arc<Scope>> {
        if self.scope.is_none() && !self.reaped {
            self.scope = cgroup_of(&self.unit_name, self.child.id())
                .and_then(|path| Scope::open(path).ok())
                .map(Arc::new);
        }
        self.scope.as_ref()
    }

    /// `SIGKILL` for every process of the scope, without waiting.
    pub fn kill(&mut self) -> io::Result<()> {
        if let Some(scope) = self.scope() {
            scope.kill()?;
        }
        if !self.reaped {
            // Also if there is no scope yet.
            self.child.kill()?;
        }
        Ok(())
    }

    /// Non-blocking wait check on the direct child process.
    pub fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
        let res = self.child.try_wait()?;
        if res.is_some() {
            self.reaped = true;
        }
        Ok(res)
    }

    /// Wait for the direct child process to exit and ensure the scope has been collected.
    pub fn wait(&mut self) -> io::Result<ExitStatus> {
        let status = self.child.wait()?;
        self.reaped = true;
        let _ = self.end_scope(Duration::from_secs(2));
        Ok(status)
    }

    /// Kill what is left in the scope after its first process has ended, and wait until it is gone.
    fn end_scope(&mut self, timeout: Duration) -> io::Result<()> {
        match &self.scope {
            Some(scope) => {
                scope.kill()?;
                scope.wait_gone(timeout)
            }
            None => ensure_scope_gone(&self.unit_name, timeout),
        }
    }

    /// Kill every process inside the scope, reap the child, and confirm the cgroup is gone.
    pub fn stop(&mut self) -> io::Result<()> {
        if self.scope().is_none() && !self.reaped {
            // Too early for a cgroup. Only systemd knows whether there will be one.
            let stopped = stop_scope(&self.unit_name);
            let _ = self.child.kill();
            self.child.wait()?;
            self.reaped = true;
            return stopped;
        }
        self.kill()?;
        if !self.reaped {
            if !self.has_exited(KILL_TIMEOUT)? {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    format!("{} did not end after SIGKILL", self.unit_name),
                ));
            }
            self.child.wait()?;
            self.reaped = true;
        }
        self.end_scope(KILL_TIMEOUT)
    }
}

impl Drop for ScopedChild {
    fn drop(&mut self) {
        if !self.reaped {
            let _ = self.stop();
        } else if let Some(scope) = &self.scope {
            // Nothing survives this, and systemd removes the empty scope by itself.
            let _ = scope.kill();
        } else {
            let _ = ensure_scope_gone(&self.unit_name, Duration::from_millis(500));
        }
    }
}

fn validate_unit_name(unit_name: &str) -> io::Result<()> {
    if unit_name.is_empty()
        || !unit_name.starts_with("frt-")
        || !unit_name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("invalid frt systemd unit name `{unit_name}`"),
        ));
    }
    Ok(())
}

/// Remap `keep_fds[0..n]` onto child file descriptors `3..3+n` without `FD_CLOEXEC`, safely
/// avoiding any aliasing collisions between source and destination FD numbers.
///
/// # Safety
/// Must be called only inside `CommandExt::pre_exec` (async-signal-safe syscalls only: `fcntl`,
/// `dup2`, `close`).
pub(crate) unsafe fn remap_keep_fds_in_pre_exec(keep_fds: &[RawFd]) -> io::Result<()> {
    if keep_fds.is_empty() {
        return Ok(());
    }
    let min_tmp = 3 + keep_fds.len() as RawFd;
    // Stack buffer avoids heap allocation inside `pre_exec` after `fork()`.
    if keep_fds.len() > 16 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "at most 16 inherited FDs supported",
        ));
    }
    let mut temps = [-1i32; 16];
    for (i, &src) in keep_fds.iter().enumerate() {
        let dup_fd = unsafe { libc::fcntl(src, libc::F_DUPFD_CLOEXEC, min_tmp) };
        if dup_fd < 0 {
            return Err(io::Error::last_os_error());
        }
        temps[i] = dup_fd;
    }
    for (i, &tmp_fd) in temps.iter().enumerate().take(keep_fds.len()) {
        let target = 3 + i as RawFd;
        // `tmp_fd >= min_tmp > target`, so `dup2` always clears `FD_CLOEXEC` on `target`.
        if unsafe { libc::dup2(tmp_fd, target) } < 0 {
            return Err(io::Error::last_os_error());
        }
        unsafe {
            libc::close(tmp_fd);
        }
    }
    Ok(())
}

/// Spawn `program` with `args` inside a new transient `systemd` user scope in `frt.slice`, with
/// `limits`, redirecting stdin to `/dev/null` and remapping `keep_fds` to child FDs `3, 4, ...`.
pub fn spawn_in_scope(
    unit_name: &str,
    limits: Limits,
    program: &Path,
    args: &[OsString],
    keep_fds: &[RawFd],
    stdio: StdioMode,
) -> io::Result<ScopedChild> {
    validate_unit_name(unit_name)?;
    if limits.memory_max_bytes == 0 || limits.tasks_max == 0 || limits.cpu_weight == 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "scope limits must all be non-zero",
        ));
    }

    let mut cmd = Command::new("systemd-run");
    cmd.args([
        "--user",
        "--scope",
        "--quiet",
        NO_EXPANSION,
        "--slice",
        FRT_SLICE,
        "--unit",
        unit_name,
        "-p",
        &format!("MemoryMax={}", limits.memory_max_bytes),
        "-p",
        // Without this, the kernel moves what is above the limit to the swap of the computer.
        "MemorySwapMax=0",
        "-p",
        &format!("TasksMax={}", limits.tasks_max),
        "-p",
        &format!("CPUWeight={}", limits.cpu_weight),
        "-p",
        "CollectMode=inactive-or-failed",
        "--",
    ]);
    cmd.arg(program);
    cmd.args(args);

    cmd.stdin(Stdio::null());
    match stdio {
        StdioMode::Null => {
            cmd.stdout(Stdio::null());
            cmd.stderr(Stdio::null());
        }
        StdioMode::Piped => {
            cmd.stdout(Stdio::piped());
            cmd.stderr(Stdio::piped());
        }
    }

    let fds_copy: Vec<RawFd> = keep_fds.to_vec();
    // SAFETY: `remap_keep_fds_in_pre_exec` invokes only async-signal-safe `fcntl`, `dup2`, `close`.
    unsafe {
        cmd.pre_exec(move || remap_keep_fds_in_pre_exec(&fds_copy));
    }

    let mut child = cmd.spawn()?;
    // Nobody has waited for the child yet, so its number cannot belong to another process.
    let pidfd = match pidfd_open(child.id()) {
        Ok(fd) => fd,
        Err(e) => {
            let _ = child.kill();
            let _ = child.wait();
            let _ = stop_scope(unit_name);
            return Err(e);
        }
    };
    Ok(ScopedChild {
        child,
        unit_name: unit_name.to_owned(),
        reaped: false,
        pidfd,
        scope: None,
    })
}

/// The cgroup of `pid`, if it is already the one of this scope.
fn cgroup_of(unit_name: &str, pid: u32) -> Option<PathBuf> {
    let content = fs::read_to_string(format!("/proc/{pid}/cgroup")).ok()?;
    let rel = content.lines().find_map(|l| l.strip_prefix("0::"))?;
    let path = PathBuf::from("/sys/fs/cgroup").join(rel.trim_start_matches('/'));
    (path.file_name()?.to_str()? == format!("{unit_name}.scope")).then_some(path)
}

/// Tell systemd the weight of a running scope, which takes about 8 ms. Without that, a
/// `daemon-reload` replaces a weight that was only written to the cgroup.
pub fn set_scope_weight(unit_name: &str, weight: u32) -> io::Result<()> {
    validate_unit_name(unit_name)?;
    let out = Command::new("systemctl")
        .args(["--user", "set-property", "--runtime"])
        .arg(format!("{unit_name}.scope"))
        .arg(format!("CPUWeight={weight}"))
        .output()?;
    if out.status.success() {
        Ok(())
    } else {
        let text = String::from_utf8_lossy(&out.stderr);
        Err(io::Error::other(text.trim().to_owned()))
    }
}

/// What `systemctl --user` prints. An error if it fails, for example because the bus of the user
/// cannot be reached. It then prints nothing, which must not look like a scope that is gone.
fn systemctl(args: &[&str]) -> io::Result<String> {
    let out = Command::new("systemctl")
        .arg("--user")
        .args(args)
        .stdin(Stdio::null())
        .output()?;
    if out.status.success() {
        return Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned());
    }
    let text = String::from_utf8_lossy(&out.stderr);
    Err(io::Error::other(format!(
        "systemctl --user {}: {} ({})",
        args.join(" "),
        text.trim(),
        out.status
    )))
}

/// Resolve the `/sys/fs/cgroup/...` path for a scope unit.
pub fn scope_cgroup_dir(unit_name: &str, pid: Option<u32>) -> io::Result<PathBuf> {
    let scope = format!("{unit_name}.scope");
    if let Some(path) = pid.and_then(|p| cgroup_of(unit_name, p)) {
        return Ok(path);
    }

    let rel = systemctl(&["show", &scope, "-p", "ControlGroup", "--value"])?;
    if rel.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            format!("no cgroup found for {scope}"),
        ));
    }
    Ok(PathBuf::from("/sys/fs/cgroup").join(rel.trim_start_matches('/')))
}

/// Stop `unit_name.scope` and wait until its cgroup directory is completely gone.
pub fn stop_scope(unit_name: &str) -> io::Result<()> {
    validate_unit_name(unit_name)?;
    let scope = format!("{unit_name}.scope");
    let cg = scope_cgroup_dir(unit_name, None).ok();

    let _ = Command::new("systemctl")
        .args(["--user", "stop", &scope])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();

    ensure_scope_gone_with_hint(unit_name, cg.as_deref(), Duration::from_secs(3))
}

fn ensure_scope_gone(unit_name: &str, timeout: Duration) -> io::Result<()> {
    let cg = scope_cgroup_dir(unit_name, None).ok();
    ensure_scope_gone_with_hint(unit_name, cg.as_deref(), timeout)
}

fn ensure_scope_gone_with_hint(
    unit_name: &str,
    cg_hint: Option<&Path>,
    timeout: Duration,
) -> io::Result<()> {
    let scope = format!("{unit_name}.scope");
    let deadline = Instant::now() + timeout;
    loop {
        let cg_exists = cg_hint.is_some_and(Path::exists);
        // `show` also succeeds for a scope that systemd does not know, and says `inactive`.
        let state = systemctl(&["show", &scope, "-p", "ActiveState", "--value"])?;

        if state == "failed" {
            let _ = Command::new("systemctl")
                .args(["--user", "reset-failed", &scope])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }

        if !cg_exists && (state == "inactive" || state == "failed") {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                format!("scope {scope} did not finish stopping (ActiveState={state:?})"),
            ));
        }
        thread::sleep(Duration::from_millis(15));
    }
}

/// List all `frt-*.scope` units currently known to `systemd --user`.
pub fn list_active_frt_scopes() -> io::Result<Vec<String>> {
    let text = systemctl(&[
        "list-units",
        "frt-*.scope",
        "--no-legend",
        "--plain",
        "--all",
    ])?;
    let mut units = Vec::new();
    for line in text.lines() {
        if let Some(unit) = line.split_whitespace().next()
            && !unit.is_empty()
        {
            units.push(unit.to_owned());
        }
    }
    Ok(units)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn systemd_user_and_frt_slice_work() {
        let state = check_systemd().expect("systemd --user must be running");
        assert!(state == "running" || state == "degraded");
    }

    #[test]
    fn without_the_bus_of_the_user_nothing_counts_as_stopped() {
        const CHILD: &str = "FRT_TEST_WITHOUT_BUS";
        if std::env::var_os(CHILD).is_some() {
            // No such scope exists, but systemd cannot be asked.
            assert!(stop_scope("frt-never-started").is_err());
            assert!(list_active_frt_scopes().is_err());
            return;
        }
        assert!(stop_scope("frt-never-started").is_ok());
        let name = "systemd::tests::without_the_bus_of_the_user_nothing_counts_as_stopped";
        let status = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", name])
            .env(CHILD, "1")
            .env("XDG_RUNTIME_DIR", "/nonexistent")
            .env_remove("DBUS_SESSION_BUS_ADDRESS")
            .status()
            .unwrap();
        assert!(status.success());
    }

    #[test]
    fn a_program_gets_its_arguments_unchanged() {
        let args = ["$HOME", "${HOME}", "a$$b", "$FRT_NOT_SET", "last"];
        let mut command = vec![OsString::from("%s\\n")];
        command.extend(args.map(OsString::from));
        let limits = Limits {
            memory_max_bytes: 64 << 20,
            tasks_max: 8,
            cpu_weight: 100,
        };
        let mut child = spawn_in_scope(
            &unique_unit_name("arguments"),
            limits,
            Path::new("/usr/bin/printf"),
            &command,
            &[],
            StdioMode::Piped,
        )
        .unwrap();
        let mut out = String::new();
        let mut stdout = child.child_mut().stdout.take().unwrap();
        io::Read::read_to_string(&mut stdout, &mut out).unwrap();
        assert!(child.wait().unwrap().success());
        assert_eq!(out.lines().collect::<Vec<_>>(), args);
    }
}
