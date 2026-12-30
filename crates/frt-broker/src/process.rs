//! Launching processes, watching them and ending them.

use std::collections::HashMap;
use std::ffi::OsString;
use std::io;
use std::os::fd::{AsRawFd, OwnedFd};
use std::path::{Path, PathBuf};
use std::process::{ChildStderr, ChildStdout, ExitStatus};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use frt_ipc::{ChannelPair, DEFAULT_CALL_TIMEOUT, Socket};
use frt_sandbox::bwrap::{BwrapSpec, MountLayout};
use frt_sandbox::checks::spawn_sandboxed;
use frt_sandbox::listener::SeccompListener;
use frt_sandbox::systemd::{
    KILL_TIMEOUT, ScopedChild, StdioMode, has_exited, set_scope_weight, unique_unit_name,
};
use frt_sandbox::{Limits, Profile, Scope};

use crate::life::Rules;

/// How long the broker waits for others. Tests use shorter times.
#[derive(Debug, Clone, Copy)]
pub struct Times {
    /// For the answer to a call of an app.
    pub call: Duration,
    /// For opening a store, and for the checker. Slow disks need long.
    pub open: Duration,
    /// For any other command to a store.
    pub command: Duration,
    /// For an app to save after `Suspend` or `Stop`. Then it is frozen or killed.
    pub app_save: Duration,
    /// For a hidden app to connect after its start. Then it is frozen without `Suspend`.
    pub app_start: Duration,
    /// For an app to end after its channel to the broker has closed.
    pub app_end: Duration,
    /// The same for a store, which may still be saving.
    pub store_end: Duration,
    /// Monotonic time for the crash window. Tests can advance it between exits.
    pub crash_clock: fn() -> Instant,
    pub stores: Rules,
}

impl Default for Times {
    fn default() -> Self {
        Self {
            call: DEFAULT_CALL_TIMEOUT,
            open: Duration::from_secs(60),
            command: Duration::from_secs(5),
            app_save: Duration::from_millis(100),
            app_start: Duration::from_secs(10),
            app_end: Duration::from_secs(1),
            store_end: Duration::from_secs(10),
            crash_clock: Instant::now,
            stores: Rules::default(),
        }
    }
}

/// One launched sandboxed store or app that nobody watches yet.
pub struct ManagedProcess {
    pub unit_name: String,
    pub scoped: ScopedChild,
    pub pid: u32,
}

/// Why a process has ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExitReason {
    /// By itself and without an error, or because its channel to the broker was closed.
    Closed,
    Crashed,
    /// The kernel ended it because it was over its memory limit.
    OutOfMemory,
    /// The broker ended it because of too many refused system calls.
    Flooded,
    /// The broker ended it because the app was removed.
    Revoked,
    /// The broker ended it because it was hidden and the computer needed its memory.
    MemoryNeeded,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Exit {
    pub status: ExitStatus,
    pub reason: ExitReason,
}

#[derive(Default)]
struct Progress {
    /// Why the broker has killed it or asked it to end.
    killed: Option<ExitReason>,
    exit: Option<Exit>,
    /// The loop reports the exit after it has read the last messages.
    watched: bool,
    reported: bool,
}

/// A process that the loop, the worker and waiting callers share.
pub struct Process {
    unit_name: String,
    pid: u32,
    scope_path: Option<PathBuf>,
    /// `None` after the exit, so that an ended process holds no handles.
    child: Mutex<Option<ScopedChild>>,
    output: Mutex<(Option<ChildStdout>, Option<ChildStderr>)>,
    progress: Mutex<Progress>,
    reported: Condvar,
    /// The last weight that was set, and whether systemd knows it.
    weight: Mutex<(u32, bool)>,
}

/// `oom_kill` of the slice at the last exit. The slice is the same for all brokers.
static SLICE_OOM_KILLS: Mutex<Option<u64>> = Mutex::new(None);

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// The scope knows best, but systemd may already have removed it. Then a higher number of the slice
/// counts, which can also come from another process that ended at the same moment.
fn was_out_of_memory(scope: &Scope) -> bool {
    let mut last = lock(&SLICE_OOM_KILLS);
    let own = scope.oom_kills().ok().flatten();
    let slice = scope.slice_oom_kills();
    let rose = matches!((slice, *last), (Some(now), Some(last)) if now > last);
    *last = slice.or(*last);
    own.map_or(rose, |n| n > 0)
}

impl Process {
    #[must_use]
    pub fn new(process: ManagedProcess) -> Arc<Self> {
        let ManagedProcess {
            unit_name,
            mut scoped,
            pid,
        } = process;
        let output = (
            scoped.child_mut().stdout.take(),
            scoped.child_mut().stderr.take(),
        );
        let scope = scoped.scope();
        if let Some(scope) = scope {
            let mut last = lock(&SLICE_OOM_KILLS);
            *last = last.or_else(|| scope.slice_oom_kills());
        }
        Arc::new(Self {
            unit_name,
            pid,
            scope_path: scope.map(|s| s.path().to_owned()),
            child: Mutex::new(Some(scoped)),
            output: Mutex::new(output),
            progress: Mutex::default(),
            reported: Condvar::new(),
            weight: Mutex::new((0, true)),
        })
    }

    #[must_use]
    pub fn unit_name(&self) -> &str {
        &self.unit_name
    }

    /// `None` after the exit, because another process can get the same number.
    #[must_use]
    pub fn pid(&self) -> Option<u32> {
        self.exit().is_none().then_some(self.pid)
    }

    #[must_use]
    pub fn exit(&self) -> Option<Exit> {
        lock(&self.progress).exit
    }

    fn pidfd(&self) -> io::Result<Option<OwnedFd>> {
        lock(&self.child)
            .as_ref()
            .map(|c| c.pidfd().try_clone())
            .transpose()
    }

    /// The loop calls this before anybody can wait. Afterwards it must call [`Process::report`].
    /// `None` if the process has already been collected.
    pub(crate) fn watch(&self) -> io::Result<Option<OwnedFd>> {
        let fd = self.pidfd()?;
        lock(&self.progress).watched = true;
        Ok(fd)
    }

    /// Its files can be written without the lock of the child, for which the loop would have to wait.
    /// `None` after the exit.
    fn scope(&self) -> Option<Arc<Scope>> {
        let mut child = lock(&self.child);
        child.as_mut().and_then(|c| c.scope().cloned())
    }

    /// Kill every process of the scope without waiting for the end. The first reason counts.
    pub fn kill(&self, reason: ExitReason) -> io::Result<()> {
        if self.note_kill(reason) {
            self.kill_now()?;
        }
        Ok(())
    }

    /// Whether there is still something to kill. Then [`Process::kill_now`] must follow.
    pub(crate) fn note_kill(&self, reason: ExitReason) -> bool {
        let child = lock(&self.child);
        if child.is_some() {
            lock(&self.progress).killed.get_or_insert(reason);
        }
        child.is_some()
    }

    pub(crate) fn kill_now(&self) -> io::Result<()> {
        if let Some(scope) = self.scope() {
            scope.kill()?;
        }
        // Also if there is no scope yet.
        lock(&self.child)
            .as_mut()
            .map_or(Ok(()), |c| c.child_mut().kill())
    }

    /// The process was asked to end. However it does so, this is the reason, unless there is one
    /// already.
    pub(crate) fn asked_to_end(&self, reason: ExitReason) {
        lock(&self.progress).killed.get_or_insert(reason);
    }

    /// Freeze every process of the scope, or let all go on. Nothing happens after the exit.
    pub(crate) fn set_frozen(&self, frozen: bool) -> io::Result<()> {
        if let Some(scope) = self.scope() {
            if frozen {
                scope.freeze()?;
            } else {
                scope.thaw()?;
            }
        }
        Ok(())
    }

    /// Note the share of the processor. Then [`Process::write_weight`] must follow, so that it counts
    /// at once, and [`Process::keep_weight`].
    pub(crate) fn note_weight(&self, weight: u32) {
        *lock(&self.weight) = (weight, false);
    }

    /// Always the last one, so that a late write brings back no old weight.
    pub(crate) fn write_weight(&self) -> io::Result<()> {
        if let Some(scope) = self.scope() {
            let weight = lock(&self.weight).0;
            scope.set_weight(weight)?;
        }
        Ok(())
    }

    /// Tell systemd the last weight, so that it does not bring back the old one.
    pub(crate) fn keep_weight(&self) -> io::Result<()> {
        let (weight, known) = {
            let mut weight = lock(&self.weight);
            let known = std::mem::replace(&mut weight.1, true);
            (weight.0, known)
        };
        if known || self.exit().is_some() {
            return Ok(());
        }
        match set_scope_weight(&self.unit_name, weight) {
            // It has ended meanwhile.
            Err(_) if self.wait(Duration::ZERO)?.is_some() => Ok(()),
            result => result,
        }
    }

    /// Note the status and the reason if the process has ended, and kill what is left of it.
    fn collect(&self) -> io::Result<Option<Exit>> {
        drop(self.note_exit()?);
        Ok(self.exit())
    }

    /// The same without killing. That happens when the result is dropped, which can take some time.
    fn note_exit(&self) -> io::Result<Option<ScopedChild>> {
        let mut slot = lock(&self.child);
        if let Some(child) = slot.as_mut() {
            let Some(status) = child.try_wait()? else {
                return Ok(None);
            };
            let no_memory = child.scope().is_some_and(|s| was_out_of_memory(s));
            let mut progress = lock(&self.progress);
            let reason = match progress.killed {
                Some(reason) => reason,
                None if status.success() => ExitReason::Closed,
                None if no_memory => ExitReason::OutOfMemory,
                None => ExitReason::Crashed,
            };
            progress.exit = Some(Exit { status, reason });
        }
        Ok(slot.take())
    }

    /// The loop has seen the end and read the last messages. Dropping the result kills what is left
    /// of the process, which can take some time.
    #[must_use]
    pub(crate) fn report(&self) -> Option<ScopedChild> {
        let rest = self.note_exit().unwrap_or_else(|e| {
            eprintln!("frt-broker: collecting {}: {e}", self.unit_name);
            None
        });
        lock(&self.progress).reported = true;
        self.reported.notify_all();
        rest
    }

    /// The loop has ended. From here on, waiting looks at the process itself.
    pub(crate) fn unwatch(&self) {
        lock(&self.progress).watched = false;
        self.reported.notify_all();
    }

    /// Wait until the process has ended and the loop has handled it.
    pub fn wait(&self, timeout: Duration) -> io::Result<Option<Exit>> {
        let deadline = Instant::now() + timeout;
        let mut progress = lock(&self.progress);
        while progress.watched && !progress.reported {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Ok(None);
            }
            let woken = self.reported.wait_timeout(progress, left);
            progress = woken.unwrap_or_else(|e| e.into_inner()).0;
        }
        drop(progress);
        if let Some(fd) = self.pidfd()?
            && !has_exited(&fd, deadline.saturating_duration_since(Instant::now()))?
        {
            return Ok(None);
        }
        self.collect()
    }

    /// Sleep until the process has ended, however long that takes.
    pub(crate) fn wait_end(&self) {
        const DAY: Duration = Duration::from_secs(24 * 60 * 60);
        while matches!(self.wait(DAY), Ok(None)) {}
    }

    /// Kill the process and wait until its scope is gone, also if it has already ended.
    pub fn stop(&self, reason: ExitReason) -> io::Result<()> {
        let unfinished = || {
            io::Error::new(
                io::ErrorKind::TimedOut,
                format!("{} did not end after SIGKILL", self.unit_name),
            )
        };
        self.kill(reason)?;
        if let Some(fd) = self.pidfd()?
            && !has_exited(&fd, KILL_TIMEOUT)?
        {
            return Err(unfinished());
        }
        self.collect()?;
        let deadline = Instant::now() + KILL_TIMEOUT;
        while self.scope_path.as_ref().is_some_and(|p| p.exists()) {
            if Instant::now() >= deadline {
                return Err(unfinished());
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        Ok(())
    }

    /// What the process has written to its pipes, up to its end. Empty the second time.
    pub fn take_output(&self) -> (String, String) {
        let (out, err) = std::mem::take(&mut *lock(&self.output));
        let mut text = (String::new(), String::new());
        if let Some(mut out) = out {
            let _ = io::Read::read_to_string(&mut out, &mut text.0);
        }
        if let Some(mut err) = err {
            let _ = io::Read::read_to_string(&mut err, &mut text.1);
        }
        text
    }
}

/// All store and app processes of a `Broker`. Apps stay after their end, for their exit and output.
#[derive(Default)]
pub struct ProcessTable {
    stores: HashMap<String, Arc<Process>>,
    sync: Option<Arc<Process>>,
    apps: HashMap<u64, Arc<Process>>,
}

impl ProcessTable {
    pub fn insert_store(&mut self, name: String, process: ManagedProcess) -> Arc<Process> {
        let process = Process::new(process);
        self.stores.insert(name, Arc::clone(&process));
        process
    }

    pub fn insert_app(&mut self, app_id: u64, process: ManagedProcess) -> Arc<Process> {
        let process = Process::new(process);
        self.apps.insert(app_id, Arc::clone(&process));
        process
    }

    pub(crate) fn insert_sync(&mut self, process: ManagedProcess) -> Arc<Process> {
        Arc::clone(self.sync.insert(Process::new(process)))
    }

    /// The last sync service.
    #[must_use]
    pub fn sync(&self) -> Option<Arc<Process>> {
        self.sync.clone()
    }

    #[must_use]
    pub fn store(&self, name: &str) -> Option<Arc<Process>> {
        self.stores.get(name).cloned()
    }

    #[must_use]
    pub fn app(&self, app_id: u64) -> Option<Arc<Process>> {
        self.apps.get(&app_id).cloned()
    }

    pub(crate) fn take_store(&mut self, name: &str) -> Option<Arc<Process>> {
        self.stores.remove(name)
    }

    pub(crate) fn set_app(&mut self, launch: u64, process: Arc<Process>) {
        self.apps.insert(launch, process);
    }

    /// Kill everything at once, then wait until every scope is gone.
    pub fn stop_all(&mut self) {
        let all: Vec<_> = (self.apps.drain().map(|(_, p)| p))
            .chain(self.stores.drain().map(|(_, p)| p))
            .chain(self.sync.take())
            .collect();
        for process in &all {
            let _ = process.kill(ExitReason::Closed);
        }
        for process in &all {
            if let Err(e) = process.stop(ExitReason::Closed) {
                eprintln!("frt-broker: {e}");
            }
        }
    }
}

/// Spawn a store process inside `Profile::Store` with a `StoreControl` `SOCK_SEQPACKET` channel
/// (`SO_PASSRIGHTS = 0` on the broker end so the store cannot pass handles back to the broker).
#[allow(clippy::too_many_arguments)]
pub fn spawn_store(
    bwrap_path: &Path,
    launch_bin: &Path,
    store_bin: &Path,
    name: &str,
    db_dir: &Path,
    limits: Limits,
    seed_demo: bool,
    stdio: StdioMode,
) -> io::Result<(ManagedProcess, Socket, SeccompListener)> {
    launch_store(
        bwrap_path,
        launch_bin,
        store_bin,
        name,
        db_dir,
        limits,
        Some(seed_demo),
        stdio,
    )
}

/// Start a store that waits for Open before touching the database.
pub fn spawn_package_store(
    paths: &crate::BrokerPaths,
    name: &str,
    db_dir: &Path,
    limits: Limits,
    stdio: StdioMode,
) -> io::Result<(ManagedProcess, Socket, SeccompListener)> {
    launch_store(
        &paths.bwrap_path,
        &paths.launch_bin,
        &paths.store_host_bin,
        name,
        db_dir,
        limits,
        None,
        stdio,
    )
}

/// Start the sync service, which waits for `Configure` before it uses the network. It sees nothing but
/// its own folder.
pub fn spawn_sync(
    paths: &crate::BrokerPaths,
    dir: &Path,
) -> io::Result<(ManagedProcess, Socket, SeccompListener)> {
    let (broker_sock, sync_sock) = ChannelPair::service_to_app()?;
    let mut target_args = vec![OsString::from("--serve"), OsString::from("/sync")];
    target_args.extend_from_slice(&paths.sync_args);
    let spec = BwrapSpec {
        bwrap_path: paths.bwrap_path.clone(),
        launch_bin: paths.launch_bin.clone(),
        profile: Profile::Sync,
        layout: MountLayout::Sync {
            host_binary: paths.sync_bin.clone(),
            sync_dir: dir.to_path_buf(),
        },
        max_keep_fd: 3,
        boot_fd: Some(4),
        extra_ro_binds: Vec::new(),
        target_args,
    };
    let unit = unique_unit_name("sync");
    let launched = spawn_sandboxed(
        &unit,
        Limits::SYNC_DEFAULT,
        &spec,
        &[sync_sock.as_raw_fd()],
        paths.sync_stdio,
        Duration::from_secs(10),
    )?;
    let pid = launched.scoped.pid();
    let process = ManagedProcess {
        unit_name: unit,
        scoped: launched.scoped,
        pid,
    };
    Ok((process, broker_sock, launched.listener))
}

/// The checker gets only the executable mount and FD 3, with no database access.
pub fn spawn_checker(
    paths: &crate::BrokerPaths,
    stdio: StdioMode,
) -> io::Result<(ManagedProcess, Socket, SeccompListener)> {
    spawn_app(
        &paths.bwrap_path,
        &paths.launch_bin,
        0,
        MountLayout::AppBinary {
            host_binary: paths.store_host_bin.clone(),
        },
        false,
        Limits::APP_DEFAULT,
        &[OsString::from("--check")],
        &[],
        stdio,
    )
}

#[allow(clippy::too_many_arguments)]
fn launch_store(
    bwrap_path: &Path,
    launch_bin: &Path,
    store_bin: &Path,
    name: &str,
    db_dir: &Path,
    limits: Limits,
    demo: Option<bool>,
    stdio: StdioMode,
) -> io::Result<(ManagedProcess, Socket, SeccompListener)> {
    // `service_to_app()` sets `SO_PASSRIGHTS = 0` on `broker_sock`, allowing broker -> store
    // handle transfer (`AddApp`) while blocking store -> broker handle transfer.
    let (broker_sock, store_sock) = ChannelPair::service_to_app()?;

    let mut target_args = vec![OsString::from("--serve"), OsString::from("/db")];
    if let Some(seed) = demo {
        target_args.push(OsString::from(if seed { "--seed-demo" } else { "--demo" }));
    }

    let spec = BwrapSpec {
        bwrap_path: bwrap_path.to_path_buf(),
        launch_bin: launch_bin.to_path_buf(),
        profile: Profile::Store,
        layout: MountLayout::Store {
            host_binary: store_bin.to_path_buf(),
            db_dir: db_dir.to_path_buf(),
        },
        max_keep_fd: 3,
        boot_fd: Some(4),
        extra_ro_binds: Vec::new(),
        target_args,
    };

    let unit = unique_unit_name(&format!("store-{name}"));
    let launched = spawn_sandboxed(
        &unit,
        limits,
        &spec,
        &[store_sock.as_raw_fd()],
        stdio,
        Duration::from_secs(10),
    )?;
    drop(store_sock);

    let pid = launched.scoped.pid();
    Ok((
        ManagedProcess {
            unit_name: unit,
            scoped: launched.scoped,
            pid,
        },
        broker_sock,
        launched.listener,
    ))
}

/// Spawn an app process inside `Profile::App` or `Profile::AppJit` with its `Broker` channel on
/// FD 3 (`SO_PASSRIGHTS = 0` on the broker end).
#[allow(clippy::too_many_arguments)]
pub fn spawn_app(
    bwrap_path: &Path,
    launch_bin: &Path,
    app_id: u64,
    layout: MountLayout,
    jit: bool,
    limits: Limits,
    args: &[OsString],
    extra_ro_binds: &[(PathBuf, PathBuf)],
    stdio: StdioMode,
) -> io::Result<(ManagedProcess, Socket, SeccompListener)> {
    let (broker_sock, app_sock) = ChannelPair::service_to_app()?;

    let spec = BwrapSpec {
        bwrap_path: bwrap_path.to_path_buf(),
        launch_bin: launch_bin.to_path_buf(),
        profile: if jit { Profile::AppJit } else { Profile::App },
        layout,
        max_keep_fd: 3,
        boot_fd: Some(4),
        extra_ro_binds: extra_ro_binds.to_vec(),
        target_args: args.to_vec(),
    };

    let unit = unique_unit_name(&format!("app-{app_id}"));
    let launched = spawn_sandboxed(
        &unit,
        limits,
        &spec,
        &[app_sock.as_raw_fd()],
        stdio,
        Duration::from_secs(10),
    )?;
    drop(app_sock);

    let pid = launched.scoped.pid();
    Ok((
        ManagedProcess {
            unit_name: unit,
            scoped: launched.scoped,
            pid,
        },
        broker_sock,
        launched.listener,
    ))
}

/// Wait up to `timeout` for an app to end. `None` also for an unknown app.
pub fn wait_app_until(
    processes: &Mutex<ProcessTable>,
    app_id: u64,
    timeout: Duration,
) -> io::Result<Option<Exit>> {
    // Not locked while waiting.
    let process = lock(processes).app(app_id);
    process.map_or(Ok(None), |p| p.wait(timeout))
}
