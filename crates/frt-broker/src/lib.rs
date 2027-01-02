//! FRT broker: persistent state, grant tree & capability table, startup checks, sandboxed store &
//! app launching, direct channel brokering (`RequestDatabase -> Granted | Denied`), single-`epoll`
//! refused-syscall monitoring, and `CLOCK_REALTIME` `timerfd` grant expiry.

#![cfg(all(target_os = "linux", target_arch = "x86_64"))]

mod ask;
mod devices;
pub use devices::{Kept, OwnDevice, Removed};
mod cgroups;
mod events;
pub mod flow;
pub use events::{AppEvent, AppEvents, AppStatus};
mod govern;
pub mod grants;
pub mod install;
pub mod life;
pub mod mailbox;
mod names;
pub mod offer;
mod page;
mod pairing;
pub use pairing::PairingState;
mod reconcile;
mod sharing;
pub use sharing::{CannotUse, InvitationText, Joining, Looked, Obstacle, Preview, ServerState};
mod space_sync;
mod spaces;
mod status;
pub use install::{Choices, DatabaseChoice};
pub use offer::{Offer, Update};
pub use spaces::{SpaceEvent, SpaceEvents};
pub mod person;
mod pressure;
pub mod process;
pub mod queries_file;
pub mod reader;
pub mod serve;
pub mod shell;
pub mod state;
pub mod store_host;
pub mod ui_life;

#[allow(clippy::all, dead_code)]
pub mod proto {
    include!(concat!(env!("OUT_DIR"), "/ipc_broker.rs"));
}

/// Between the UI service and the broker.
#[allow(clippy::all, dead_code)]
pub mod shell_proto {
    include!(concat!(env!("OUT_DIR"), "/ipc_shell.rs"));
}

/// What the sync service says.
#[allow(clippy::all, dead_code)]
pub mod sync_proto {
    include!(concat!(env!("OUT_DIR"), "/ipc_sync.rs"));
}

use std::collections::HashMap;
use std::ffi::OsString;
use std::fmt;
use std::io;
use std::path::PathBuf;
use std::process::ExitStatus;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use frt_sandbox::Limits;
use frt_sandbox::bwrap::{DEFAULT_BWRAP_PATH, MountLayout};
use frt_sandbox::checks::{StartupCheckConfig, StartupCheckError, StartupChecks, StartupReport};
use frt_sandbox::listener::{
    DEFAULT_DISTINCT_WARN_THRESHOLD, DEFAULT_MAX_REFUSED_PER_SEC, SyscallTracker,
};
use frt_sandbox::systemd::{KILL_TIMEOUT, StdioMode};

use crate::grants::{GrantTable, synthetic_fixed_db_id};
pub use crate::life::AppPhase;
pub use crate::process::{Exit, ExitReason, Times};
use crate::process::{ProcessTable, spawn_app, spawn_store, wait_app_until};
pub use crate::serve::StoreStatus;
use crate::serve::{AppRefusedStats, BrokerLoop, InitialBrokerState, ListenerOwner};

/// Paths to the trusted runtime binaries used by the broker.
#[derive(Debug, Clone)]
pub struct BrokerPaths {
    pub bwrap_path: PathBuf,
    pub launch_bin: PathBuf,
    pub escape_bin: PathBuf,
    pub store_host_bin: PathBuf,
    /// The sync service. It starts only when a space has a second device.
    pub sync_bin: PathBuf,
    /// Only for tests.
    #[doc(hidden)]
    pub sync_args: Vec<OsString>,
    #[doc(hidden)]
    pub sync_stdio: StdioMode,
    /// Reports that the computer needs memory. Tests use the file of a small group.
    pub pressure_file: PathBuf,
    /// Says how much is left.
    pub meminfo_file: PathBuf,
    /// Without it, apps run but have no windows.
    pub ui: Option<shell::UiPaths>,
}

impl BrokerPaths {
    #[must_use]
    pub fn with_defaults(
        launch_bin: impl Into<PathBuf>,
        escape_bin: impl Into<PathBuf>,
        store_host_bin: impl Into<PathBuf>,
        sync_bin: impl Into<PathBuf>,
    ) -> Self {
        Self {
            bwrap_path: PathBuf::from(DEFAULT_BWRAP_PATH),
            launch_bin: launch_bin.into(),
            escape_bin: escape_bin.into(),
            store_host_bin: store_host_bin.into(),
            sync_bin: sync_bin.into(),
            sync_args: Vec::new(),
            sync_stdio: StdioMode::Null,
            pressure_file: "/proc/pressure/memory".into(),
            meminfo_file: "/proc/meminfo".into(),
            ui: None,
        }
    }
}

/// Fixed B1 store configuration entry.
#[derive(Debug, Clone)]
pub struct StoreEntry {
    pub name: String,
    pub db_dir: PathBuf,
    pub limits: Limits,
    /// Whether to seed the B1 demo database with visible & hidden rows on startup.
    pub seed_demo: bool,
    pub stdio: StdioMode,
}

/// Fixed B1 application configuration entry.
#[derive(Debug, Clone)]
pub struct AppEntry {
    pub app_id: u64,
    pub layout: MountLayout,
    pub jit: bool,
    pub limits: Limits,
    pub granted_databases: Vec<String>,
    pub args: Vec<OsString>,
    pub extra_ro_binds: Vec<(PathBuf, PathBuf)>,
    pub stdio: StdioMode,
    /// Per-second refused-syscall limit (`Some(1000)` by default; `None` for `frt-escape --full`).
    pub max_refused_per_sec: Option<u32>,
    pub distinct_warn_threshold: usize,
}

impl AppEntry {
    #[must_use]
    pub fn binary(app_id: u64, host_binary: impl Into<PathBuf>) -> Self {
        Self {
            app_id,
            layout: MountLayout::AppBinary {
                host_binary: host_binary.into(),
            },
            jit: false,
            limits: Limits::APP_DEFAULT,
            granted_databases: Vec::new(),
            args: Vec::new(),
            extra_ro_binds: Vec::new(),
            stdio: StdioMode::Null,
            max_refused_per_sec: Some(DEFAULT_MAX_REFUSED_PER_SEC),
            distinct_warn_threshold: DEFAULT_DISTINCT_WARN_THRESHOLD,
        }
    }
}

/// Complete fixed configuration for Broker B1 sandbox tests (D9: populates an in-memory
/// [`GrantTable`] and is never written to disk).
#[derive(Debug, Clone)]
pub struct FixedConfig {
    pub paths: BrokerPaths,
    pub stores: Vec<StoreEntry>,
    pub apps: Vec<AppEntry>,
    pub quick_escape_timeout: Duration,
}

/// Error returned when starting the broker fails.
#[derive(Debug)]
pub enum BrokerError {
    StartupCheck(StartupCheckError),
    SpawnStore { name: String, source: io::Error },
    SpawnApp { app_id: u64, source: io::Error },
    EventLoop(io::Error),
}

impl fmt::Display for BrokerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::StartupCheck(e) => write!(f, "broker startup self-check failed: {e}"),
            Self::SpawnStore { name, source } => {
                write!(f, "failed to launch store `{name}`: {source}")
            }
            Self::SpawnApp { app_id, source } => {
                write!(f, "failed to launch app {app_id}: {source}")
            }
            Self::EventLoop(e) => write!(f, "failed to start broker epoll loop: {e}"),
        }
    }
}

impl std::error::Error for BrokerError {}

/// Live broker daemon handle. Dropping it stops the event loop and every transient `.scope`
/// unit so zero child processes remain.
pub struct Broker {
    worker: Option<install::Worker>,
    ui: Option<shell::UiThread>,
    offers: Option<offer::Offers>,
    report: StartupReport,
    event_loop: BrokerLoop,
    processes: Arc<Mutex<ProcessTable>>,
    /// Who is in which space. `None` for a fixed configuration.
    directory: Option<Arc<spaces::Directory>>,
}

impl Broker {
    /// Run mandatory startup checks (`bwrap`, userns, Landlock ABI >= 6, `systemd --user`, and
    /// `frt-escape --quick`), then start every configured store and app in its sandbox.
    pub fn start(cfg: FixedConfig) -> Result<Self, BrokerError> {
        let report = StartupChecks::run(&StartupCheckConfig {
            bwrap_path: cfg.paths.bwrap_path.clone(),
            launch_bin: Some(cfg.paths.launch_bin.clone()),
            escape_bin: Some(cfg.paths.escape_bin.clone()),
            quick_escape_timeout: cfg.quick_escape_timeout,
        })
        .map_err(BrokerError::StartupCheck)?;

        let processes = Arc::new(Mutex::new(ProcessTable::default()));
        let mut store_channels = Vec::with_capacity(cfg.stores.len());
        let mut app_channels = Vec::with_capacity(cfg.apps.len());
        let mut listeners = Vec::with_capacity(cfg.stores.len() + cfg.apps.len());
        let mut db_name_map = HashMap::with_capacity(cfg.stores.len());
        let mut fixed_grants = Vec::with_capacity(cfg.apps.len());

        // Launch stores first so apps can connect immediately.
        for store in &cfg.stores {
            let (proc, ctrl_sock, lfd) = spawn_store(
                &cfg.paths.bwrap_path,
                &cfg.paths.launch_bin,
                &cfg.paths.store_host_bin,
                &store.name,
                &store.db_dir,
                store.limits,
                store.seed_demo,
                store.stdio,
            )
            .map_err(|source| {
                processes.lock().unwrap().stop_all();
                BrokerError::SpawnStore {
                    name: store.name.clone(),
                    source,
                }
            })?;
            processes
                .lock()
                .unwrap()
                .insert_store(store.name.clone(), proc);
            db_name_map.insert(store.name.clone(), synthetic_fixed_db_id(&store.name));
            store_channels.push((store.name.clone(), ctrl_sock));
            listeners.push((
                ListenerOwner::Store(store.name.clone()),
                lfd,
                SyscallTracker::new(),
            ));
        }

        // Launch apps.
        for app in &cfg.apps {
            let (proc, broker_sock, lfd) = spawn_app(
                &cfg.paths.bwrap_path,
                &cfg.paths.launch_bin,
                app.app_id,
                app.layout.clone(),
                app.jit,
                app.limits,
                &app.args,
                &app.extra_ro_binds,
                app.stdio,
            )
            .map_err(|source| {
                processes.lock().unwrap().stop_all();
                BrokerError::SpawnApp {
                    app_id: app.app_id,
                    source,
                }
            })?;
            processes.lock().unwrap().insert_app(app.app_id, proc);
            fixed_grants.push((app.app_id, app.granted_databases.clone()));
            app_channels.push((app.app_id, broker_sock));
            listeners.push((
                ListenerOwner::App(app.app_id),
                lfd,
                SyscallTracker::with_limits(app.distinct_warn_threshold, app.max_refused_per_sec),
            ));
        }

        let grants = GrantTable::populate_fixed(&fixed_grants);

        let event_loop = BrokerLoop::spawn(InitialBrokerState {
            app_channels,
            store_channels,
            listeners,
            processes: Arc::clone(&processes),
            grants,
            db_name_map,
        })
        .map_err(|e| {
            processes.lock().unwrap().stop_all();
            BrokerError::EventLoop(e)
        })?;

        Ok(Self {
            worker: None,
            ui: None,
            offers: None,
            report,
            event_loop,
            processes,
            directory: None,
        })
    }

    #[must_use]
    pub fn startup_report(&self) -> &StartupReport {
        &self.report
    }

    #[must_use]
    pub fn app_stats(&self, app_id: u64) -> Option<AppRefusedStats> {
        self.event_loop.app_stats(app_id)
    }

    #[must_use]
    pub fn store_stats(&self, name: &str) -> Option<AppRefusedStats> {
        self.event_loop.store_stats(name)
    }

    /// `None` if the app is not running.
    #[must_use]
    pub fn app_pid(&self, app_id: u64) -> Option<u32> {
        self.processes.lock().unwrap().app(app_id)?.pid()
    }

    /// `None` if the store is not running.
    #[must_use]
    pub fn store_pid(&self, name: &str) -> Option<u32> {
        self.processes.lock().unwrap().store(name)?.pid()
    }

    /// The user has opened FRT. The windows from the last time come back, or one with a page on which an
    /// app can be chosen. Returns false if this broker has no UI service.
    pub fn open_ui(&self) -> bool {
        self.ui.as_ref().map(|ui| ui.ui.show()).is_some()
    }

    /// Ask the user, for tests. `None` if this broker has no UI service, or if the prompt is too long.
    #[doc(hidden)]
    pub fn ask(&self, prompt: shell_proto::Prompt) -> Option<shell::Question> {
        self.ui.as_ref()?.ui.ask(prompt)
    }

    /// The process of the UI service. `None` while it does not run.
    #[must_use]
    pub fn ui_pid(&self) -> Option<u32> {
        self.ui.as_ref()?.pid()
    }

    #[must_use]
    pub fn broker_thread_tid(&self) -> Option<i32> {
        self.event_loop.thread_tid()
    }

    /// Wait for the process currently associated with this launch, up to `timeout`.
    /// A crash ends this wait even when the launch will restart. Use [`Broker::events`]
    /// to follow a launch across restarts.
    pub fn wait_app(&self, app_id: u64, timeout: Duration) -> io::Result<Option<ExitStatus>> {
        Ok(self.wait_exit(app_id, timeout)?.map(|exit| exit.status))
    }

    /// The same with the reason. All that the app has sent before is handled by then.
    pub fn wait_exit(&self, app_id: u64, timeout: Duration) -> io::Result<Option<Exit>> {
        wait_app_until(&self.processes, app_id, timeout)
    }

    /// Tell the broker whether anybody can see this launch. Showing a hidden launch can restart it
    /// after a crash. The last call counts, also while the
    /// app is still starting. A hidden app can save for 100 ms and is then frozen, and a visible one
    /// goes on at once. This does not wait for the app.
    pub fn set_visible(&self, launch: u64, visible: bool) -> io::Result<()> {
        self.event_loop.set_visible(launch, visible)
    }

    /// Subscribe before taking a snapshot. If more than 1,024 changes accumulate, the next
    /// read returns [`AppEvent::Resync`]. Take another snapshot with [`Broker::app_statuses`].
    pub fn events(&self) -> AppEvents {
        self.event_loop.events()
    }

    /// The current state, including the reason a launch stopped. Unknown launches return `None`.
    pub fn app_status(&self, launch: u64) -> io::Result<Option<AppStatus>> {
        self.event_loop.control().app_status(launch)
    }

    /// A snapshot of all launches, including those that have ended.
    pub fn app_statuses(&self) -> io::Result<HashMap<u64, AppStatus>> {
        self.event_loop.control().app_statuses()
    }

    /// `None` if the app is not running.
    pub fn app_phase(&self, launch: u64) -> io::Result<Option<AppPhase>> {
        self.event_loop.app_phase(launch)
    }

    /// End an app, and return when it has ended. It can save for 100 ms. A frozen app has already
    /// done so and ends at once.
    pub fn close_app(&self, launch: u64) -> io::Result<()> {
        if self
            .event_loop
            .control()
            .stop_app(launch, ExitReason::Closed)?
        {
            // An in-flight sandbox start must have noticed cancellation and cleaned up.
            self.manage(|_| Ok(()))?;
        }
        let process = self.processes.lock().unwrap().app(launch);
        let process = process.ok_or_else(|| io::Error::other("unknown launch"))?;
        match process.wait(KILL_TIMEOUT)? {
            Some(_) => Ok(()),
            None => Err(io::Error::new(
                io::ErrorKind::TimedOut,
                format!("{} did not end", process.unit_name()),
            )),
        }
    }

    /// Read captured stdout and stderr of the latest process of this launch up to its end (only when
    /// `StdioMode::Piped` was used).
    pub fn take_app_output(&self, app_id: u64) -> (String, String) {
        // Not locked while reading, because the app may still be running.
        let process = self.processes.lock().unwrap().app(app_id);
        process.map(|p| p.take_output()).unwrap_or_default()
    }

    /// Let all apps save for 100 ms, then shut down the broker event loop and stop every managed store and app scope.
    pub fn shutdown(mut self) {
        self.shutdown_inner();
    }

    fn shutdown_inner(&mut self) {
        // First the apps, while their stores still save. They also end together with the worker,
        // because the thread that started a sandbox must not end before it.
        let _ = self.event_loop.control().stop_apps();
        // It asks the worker, so it ends before.
        self.ui = None;
        // Keep the exclusive home lock until every scope has stopped.
        let mut stopped = self.worker.take().and_then(install::Worker::stop);
        self.event_loop.shutdown();
        self.processes.lock().unwrap().stop_all();
        if let Some(stopped) = &mut stopped {
            stopped.join_starts();
        }
    }
}

impl Drop for Broker {
    fn drop(&mut self) {
        self.shutdown_inner();
    }
}
