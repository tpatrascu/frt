//! Process launching, tracking, and deterministic scope cleanup for `frt-broker`.

use std::collections::HashMap;
use std::ffi::OsString;
use std::io;
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::process::ExitStatus;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use frt_ipc::{ChannelPair, Socket};
use frt_sandbox::bwrap::{BwrapSpec, MountLayout};
use frt_sandbox::checks::spawn_sandboxed;
use frt_sandbox::listener::SeccompListener;
use frt_sandbox::systemd::{ScopedChild, StdioMode, stop_scope, unique_unit_name};
use frt_sandbox::{Limits, Profile};

/// One launched sandboxed store or app managed by the broker.
pub struct ManagedProcess {
    pub unit_name: String,
    pub scoped: ScopedChild,
    pub pid: u32,
}

impl ManagedProcess {
    /// Immediately send `SIGKILL` to the direct child process (non-blocking, < 1 µs) so flooder
    /// termination never stalls the broker's single `epoll` thread.
    pub fn kill_fast(&self) {
        let _ = unsafe { libc::kill(self.pid as libc::pid_t, libc::SIGKILL) };
    }
}

/// Thread-safe registry of all live store and app processes owned by a `Broker`.
#[derive(Default)]
pub struct ProcessTable {
    stores: HashMap<String, ManagedProcess>,
    apps: HashMap<u64, ManagedProcess>,
}

impl ProcessTable {
    pub fn insert_store(&mut self, name: String, proc: ManagedProcess) {
        self.stores.insert(name, proc);
    }

    pub fn insert_app(&mut self, app_id: u64, proc: ManagedProcess) {
        self.apps.insert(app_id, proc);
    }

    pub(crate) fn take_store(&mut self, name: &str) -> Option<ManagedProcess> {
        self.stores.remove(name)
    }

    pub(crate) fn take_app(&mut self, launch: u64) -> Option<ManagedProcess> {
        self.apps.remove(&launch)
    }

    pub fn app_pid(&self, app_id: u64) -> Option<u32> {
        self.apps.get(&app_id).map(|p| p.pid)
    }

    pub fn store_pid(&self, name: &str) -> Option<u32> {
        self.stores.get(name).map(|p| p.pid)
    }

    pub fn try_wait_app(&mut self, app_id: u64) -> io::Result<Option<ExitStatus>> {
        match self.apps.get_mut(&app_id) {
            Some(p) => p.scoped.try_wait(),
            None => Ok(None),
        }
    }

    pub fn app_mut(&mut self, app_id: u64) -> Option<&mut ManagedProcess> {
        self.apps.get_mut(&app_id)
    }

    /// Kill an offending app immediately without blocking and return its systemd unit name for
    /// out-of-band scope cleanup.
    pub fn kill_app_fast(&mut self, app_id: u64) -> Option<String> {
        let proc = self.apps.get(&app_id)?;
        proc.kill_fast();
        Some(proc.unit_name.clone())
    }

    /// Stop every running app and store scope deterministically (apps first, then stores).
    pub fn stop_all(&mut self) {
        for (_id, mut proc) in self.apps.drain() {
            let _ = proc.scoped.stop();
        }
        for (_name, mut proc) in self.stores.drain() {
            let _ = proc.scoped.stop();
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

/// Stop an offending flooder scope asynchronously on a short-lived thread so the broker's single
/// `epoll` loop never blocks on `systemctl --user stop`.
pub fn stop_flooder_async(processes: Arc<Mutex<ProcessTable>>, app_id: u64) {
    let _ = thread::Builder::new()
        .name(format!("frt-stop-{app_id}"))
        .spawn(move || {
            let unit = processes.lock().unwrap().kill_app_fast(app_id);
            let Some(unit_name) = unit else { return };
            let _ = stop_scope(&unit_name);
            if let Ok(mut tbl) = processes.lock()
                && let Some(p) = tbl.app_mut(app_id)
            {
                let _ = p.scoped.try_wait();
            }
        });
}

/// Wait up to `timeout` for an app to exit, polling `try_wait` briefly.
pub fn wait_app_until(
    processes: &Arc<Mutex<ProcessTable>>,
    app_id: u64,
    timeout: Duration,
) -> io::Result<Option<ExitStatus>> {
    let deadline = Instant::now() + timeout;
    loop {
        {
            let mut tbl = processes.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(st) = tbl.try_wait_app(app_id)? {
                return Ok(Some(st));
            }
        }
        if Instant::now() >= deadline {
            return Ok(None);
        }
        thread::sleep(Duration::from_millis(5));
    }
}
