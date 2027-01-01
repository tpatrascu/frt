//! `frt-server`: optional encrypted mailbox and relay server. `docs/server.md` says how to run one.
//!
//! The parts:
//! - Three-table `fdb` mailbox persistence (`disk.rs`) with durable group-commit batching
//!   (`engine.rs`) that sends `Ok` only after `fdatasync` commit.
//! - Separate on-disk connection/IP log + 30-day per-account daily counters (`connlog.rs`) with
//!   automatic retention pruning (D9), kept completely out of `mailbox/`.
//! - First-start key creation and checksummed setup code + terminal QR code (`setup.rs`).
//! - Invite-only default + configurable open self-registration (`CreateAccount`, D5) and
//!   `frt-server account new|list|limit|remove` (`admin.rs`).
//! - Per-account fair-use buckets for traffic, requests, and open connections (`fair.rs`).
//! - `iroh 1.7.0` (`presets::Minimal`, `RelayMode::Disabled`, `ALPN frt/box/1`) networking and
//!   coalesced `News` push streams (`node.rs`, `wire.rs`).
//! - Self-locking into `frt_sandbox::Profile::Server` after startup (`main.rs`).
//! - Numbers for monitoring on a port of this computer (`watch.rs`).
//! - `frt-server check`, which does what two devices do (`check.rs`).

pub mod admin;
pub mod check;
pub mod client;
pub mod config;
pub mod connlog;
pub mod disk;
pub mod engine;
pub mod fair;
pub mod node;
pub mod setup;
pub mod watch;
pub mod wire;

use std::fs;
use std::net::SocketAddr;
use std::os::unix::net::UnixListener as StdUnixListener;
use std::sync::Arc;
use std::time::Duration;

use frt_box::{AccountSecret, ServerKey, ServerSecret};
use tokio::task::JoinHandle;

use crate::config::ServerConfig;
use crate::connlog::ConnLog;
use crate::disk::MailboxDisk;
use crate::engine::{EngineStats, ShelfEngine, ShelfEngineHandle, now_ms};
use crate::fair::FairUse;
use crate::node::ConnectionRegistry;
use crate::setup::{SetupCode, load_or_create_server_key};
use crate::watch::{Monitor, Refusals};

/// Information produced on first start when a brand-new server key and first account are created.
#[derive(Debug, Clone)]
pub struct FirstStartInfo {
    pub setup_code: SetupCode,
    pub encoded_code: String,
    pub qr_terminal: String,
    pub first_account_key: frt_box::AccountKey,
}

/// Running `frt-server` instance (usable both from `main.rs` and in-process integration tests).
pub struct RunningServer {
    pub server_key: ServerKey,
    pub bound_addr: SocketAddr,
    /// Where the numbers for monitoring are, if there is a port for them.
    pub monitoring_addr: Option<SocketAddr>,
    pub first_start: Option<FirstStartInfo>,
    pub engine: ShelfEngine,
    pub fair: FairUse,
    pub registry: Arc<ConnectionRegistry>,
    shutdown_tx: tokio::sync::watch::Sender<bool>,
    net_task: Option<JoinHandle<()>>,
    admin_task: Option<JoinHandle<()>>,
    maint_task: Option<JoinHandle<()>>,
    monitor_task: Option<JoinHandle<()>>,
    engine_handle: Option<ShelfEngineHandle>,
    admin_sock_path: Option<std::path::PathBuf>,
}

impl RunningServer {
    /// Start `frt-server` using already-loaded/created `server_secret`, optional pre-bound admin
    /// listener, and `cfg`.
    ///
    /// Note: in the `frt-server` binary, `frt_sandbox::apply_server_sandbox(&cfg.data_dir)` is
    /// called BEFORE this function (while still single-threaded) so every thread in `fdb`,
    /// `tokio`, and `iroh` inherits `Profile::Server`.
    pub async fn start_prepared(
        cfg: &ServerConfig,
        server_secret: ServerSecret,
        is_first_start: bool,
        admin_listener: Option<StdUnixListener>,
    ) -> Result<Self, String> {
        cfg.validate().map_err(|e| e.to_string())?;
        fs::create_dir_all(cfg.mailbox_dir()).map_err(|e| format!("create mailbox dir: {e}"))?;
        fs::create_dir_all(cfg.connlog_dir()).map_err(|e| format!("create connlog dir: {e}"))?;

        let server_key = server_secret.public();
        let disk =
            MailboxDisk::open(&cfg.mailbox_dir()).map_err(|e| format!("open mailbox fdb: {e}"))?;
        let connlog = ConnLog::open(&cfg.connlog_dir(), cfg.conn_log_retention_ms())
            .map_err(|e| format!("open connlog: {e}"))?;

        let registry = ConnectionRegistry::new();
        let engine_handle = ShelfEngineHandle::start(
            disk,
            connlog,
            cfg.registration,
            cfg.checkpoint_every_commits,
            Arc::clone(&registry) as Arc<dyn crate::engine::SideEffectSink>,
        )
        .map_err(|e| format!("start mailbox engine: {e}"))?;
        let engine = engine_handle.engine.clone();
        let fair = FairUse::new(cfg.fair_use);

        let (endpoint, bound_addr) = node::bind_endpoint(&server_secret, cfg).await?;
        let monitoring = match cfg.monitoring_port {
            0 => None,
            port => Some(crate::watch::bind(port).await?),
        };
        // What `account new` needs for a code, in addition to the secret of the account.
        let public_code = SetupCode {
            server_key,
            addresses: cfg.addresses(bound_addr),
            account_seed: None,
        };

        // On first start (brand-new server.key and no accounts yet), create the first admin
        // account and build the one-time setup code + terminal QR code.
        let first_start = if is_first_start && engine.list_accounts().await?.is_empty() {
            let first_acct = AccountSecret::generate()
                .map_err(|e| format!("generate first account key: {e}"))?;
            let first_acct_key = first_acct.public();
            engine
                .add_account(first_acct_key, cfg.contact.clone(), cfg.default_limits)
                .await
                .map_err(|e| format!("add first account: {e}"))?;

            let setup_code = SetupCode {
                account_seed: Some(first_acct.to_seed()),
                ..public_code.clone()
            };
            let encoded_code = setup_code
                .encode()
                .map_err(|e| format!("encode setup code: {e}"))?;
            let qr_terminal = setup::render_terminal_qr(&encoded_code)
                .map_err(|e| format!("render setup QR: {e:?}"))?;
            Some(FirstStartInfo {
                setup_code,
                encoded_code,
                qr_terminal,
                first_account_key: first_acct_key,
            })
        } else {
            None
        };

        let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);

        let refusals = Arc::new(Refusals::default());
        let monitoring_addr = monitoring.as_ref().map(|(_, addr)| *addr);
        let monitor_task = monitoring.map(|(listener, _)| {
            let monitor = Monitor {
                started_ms: now_ms(),
                engine: engine.clone(),
                registry: Arc::clone(&registry),
                refusals: Arc::clone(&refusals),
            };
            tokio::spawn(monitor.serve(listener, shutdown_rx.clone()))
        });

        let net_task = tokio::spawn(node::serve_endpoint(
            endpoint,
            engine.clone(),
            fair.clone(),
            Arc::clone(&registry),
            refusals,
            shutdown_rx.clone(),
        ));

        let admin_sock_path = admin_listener.as_ref().map(|_| cfg.admin_socket_path());
        let admin_task = admin_listener.map(|listener| {
            tokio::spawn(admin::serve_admin_socket(
                listener,
                engine.clone(),
                fair.clone(),
                public_code,
                shutdown_rx.clone(),
            ))
        });

        // Periodic maintenance task: expire 30-day shelf items and auto-prune connection logs.
        let maint_engine = engine.clone();
        let mut maint_shutdown = shutdown_rx;
        let maint_period = Duration::from_secs(cfg.conn_log_retention_secs.clamp(1, 60));
        let maint_task = tokio::spawn(async move {
            let mut interval = tokio::time::interval(maint_period);
            interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            // Skip immediate first tick (startup already pruned).
            interval.tick().await;
            loop {
                tokio::select! {
                    _ = maint_shutdown.changed() => {
                        if *maint_shutdown.borrow() {
                            break;
                        }
                    }
                    _ = interval.tick() => {
                        let _ = maint_engine.run_maintenance(None).await;
                    }
                }
            }
        });

        Ok(Self {
            server_key,
            bound_addr,
            monitoring_addr,
            first_start,
            engine,
            fair,
            registry,
            shutdown_tx,
            net_task: Some(net_task),
            admin_task,
            maint_task: Some(maint_task),
            monitor_task,
            engine_handle: Some(engine_handle),
            admin_sock_path,
        })
    }

    /// Convenience helper for in-process tests (prepares dirs, key, and admin socket without
    /// locking the test runner process itself).
    pub async fn start_in_process(cfg: &ServerConfig) -> Result<Self, String> {
        fs::create_dir_all(&cfg.data_dir).map_err(|e| format!("create data_dir: {e}"))?;
        let (secret, created) = load_or_create_server_key(&cfg.server_key_path())
            .map_err(|e| format!("load/create server.key: {e}"))?;
        let admin_listener = admin::bind_admin_socket(&cfg.admin_socket_path())
            .map_err(|e| format!("bind admin.sock: {e}"))?;
        Self::start_prepared(cfg, secret, created, Some(admin_listener)).await
    }

    /// Query current engine/storage stats.
    pub async fn stats(&self) -> Result<EngineStats, String> {
        self.engine.stats().await
    }

    /// Gracefully stop network, admin socket, maintenance task, flush/checkpoint `fdb`, prune
    /// expired connection logs, and remove `admin.sock`.
    pub async fn shutdown(mut self) {
        let _ = self.shutdown_tx.send(true);
        if let Some(t) = self.maint_task.take() {
            let _ = t.await;
        }
        if let Some(t) = self.admin_task.take() {
            let _ = t.await;
        }
        if let Some(t) = self.monitor_task.take() {
            let _ = t.await;
        }
        if let Some(t) = self.net_task.take() {
            let _ = t.await;
        }
        if let Some(eh) = self.engine_handle.take() {
            eh.shutdown().await;
        }
        if let Some(p) = self.admin_sock_path.take() {
            let _ = fs::remove_file(p);
        }
    }
}
