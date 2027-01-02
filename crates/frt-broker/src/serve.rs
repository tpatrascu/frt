//! Single-threaded `epoll` loop multiplexing all `Broker` IPC channels, `StoreControl` channels,
//! `SECCOMP_RET_USER_NOTIF` listener FDs, the `pidfd` of every process, and one `CLOCK_REALTIME` `timerfd` for grant expiry.
//!
//! - Uses `epoll_wait(..., -1)` when idle -> 0 wakeups and 0 ns CPU while idle (even when a
//!   future `Date` grant has armed `timerfd`).
//! - Authorizes every request solely through [`GrantTable`] (D9).
//! - Bounds refused-syscall draining to `MAX_NOTIFS_PER_TICK` per pass, so a hostile app looping
//!   disallowed syscalls cannot starve honest apps, and kills it without waiting for its end.
//! - Watches every process through its `pidfd`. A process whose channel has closed is killed if it
//!   does not end by itself.
//! - Suspends and freezes hidden apps. Nothing here waits for an app, so messages to a frozen one stay
//!   in its socket.

mod lists;
mod sync;

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::sync::atomic::{AtomicI32, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use frt_ipc::handle::{ChannelFd, Handle, HandleSet};
use frt_ipc::socket::RecvBorrow;
use frt_ipc::{
    ChannelMode, ChannelPair, ChannelState, CloseReason, Error, MAX_FRAMES_PER_ROUND,
    ProtocolEvent, Socket,
};
use frt_sandbox::Limits;
use frt_sandbox::listener::{SeccompListener, SyscallTracker};
use frt_sandbox::profiles::syscall_name;

use crate::cgroups::{Order, Orders};
use crate::events::{AppEvents, AppStatus, EventLog};
use crate::grants::{
    AppId, ChannelNumber, DatabaseId, ExpiryTimer, GrantId, GrantTable, RevokeOutcome,
    now_unix_secs, synthetic_fixed_db_id,
};
use crate::install::Work;
use crate::life::{
    Action, AppAction, AppLife, AppPhase, Crashes, Phase, Restart, StoreLife, longest_hidden,
};
use crate::pressure::Memory;
use crate::process::{Exit, ExitReason, Process, ProcessTable, Times};
use crate::proto::broker::{
    Call as BrokerCall, Event as BrokerEvent, Reply as BrokerReply, VERSION as BROKER_VERSION,
};
use crate::proto::store_control::{Call as StoreControlCall, Reply as StoreControlReply};
use crate::proto::{
    BrokerRequestDatabaseReply, GrantObject, NetworkRecord, StoreControlAddAppReply,
};

pub(crate) use sync::{PairNews, PairOrder, Power, SyncSettings};

/// Upper bound on notifications drained from one listener FD per `epoll_wait` tick so a flooding
/// app can never monopolize the broker thread before honest IPC channels are serviced.
const MAX_NOTIFS_PER_TICK: usize = 4;
/// What a process has sent before it ended fits into the buffer of its socket. This is more than
/// that, and ends the reading if another process still holds the socket and goes on.
const MAX_LAST_FRAMES: usize = 4096;

const WAKE_TOKEN: u64 = 0;
const TIMER_TOKEN: u64 = 1;
const MEMORY_TOKEN: u64 = 2;

/// Weight of a hidden app that may go on.
const BACKGROUND_WEIGHT: u32 = 10;

// Encode epoll token kinds in the top 3 bits of u64.
const KIND_SHIFT: u32 = 61;
const KIND_APP_CH: u64 = 1 << KIND_SHIFT;
const KIND_STORE_CH: u64 = 2 << KIND_SHIFT;
const KIND_LISTENER: u64 = 3 << KIND_SHIFT;
const KIND_PROCESS: u64 = 4 << KIND_SHIFT;
const KIND_SYNC_CH: u64 = 5 << KIND_SHIFT;
const ID_MASK: u64 = (1 << KIND_SHIFT) - 1;

const HANGUP: u32 = (libc::EPOLLHUP | libc::EPOLLRDHUP | libc::EPOLLERR) as u32;

/// Snapshot of refused-syscall statistics for one sandboxed app or store.
#[derive(Debug, Clone, Default)]
pub struct AppRefusedStats {
    pub total: u64,
    pub distinct_count: usize,
    pub counts: BTreeMap<u32, u64>,
    pub warned_distinct: bool,
    pub stopped_for_flood: bool,
}

/// Identifies the owner of a `SECCOMP_RET_USER_NOTIF` listener FD.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ListenerOwner {
    App(u64),
    Store(String),
    Sync,
}

/// Initial channels, listeners, and grant table handed to [`BrokerLoop::spawn`].
pub struct InitialBrokerState {
    pub app_channels: Vec<(u64, Socket)>,
    pub store_channels: Vec<(String, Socket)>,
    pub listeners: Vec<(ListenerOwner, SeccompListener, SyscallTracker)>,
    pub processes: Arc<Mutex<ProcessTable>>,
    pub grants: GrantTable,
    pub db_name_map: HashMap<String, DatabaseId>,
}

type Response<T> = std::sync::mpsc::Sender<io::Result<T>>;

pub(crate) struct Launch {
    /// Stable for the pane. Only the first process has `run == id`.
    pub id: u64,
    /// Used for every channel, pending call and epoll token.
    pub run: u64,
    pub holder: AppId,
    pub package_hash: [u8; 32],
    pub names: HashMap<String, DatabaseId>,
    /// It goes on while it is hidden.
    pub background: bool,
    pub weight: u32,
}

enum Endpoint {
    Store { index: u64, db: Option<DatabaseId> },
    App(Launch),
    Sync { run: u64 },
}

/// The loop itself answers at once. Only a broken one takes longer.
pub(crate) const LOOP_TIMEOUT: Duration = Duration::from_secs(5);

/// Nonblocking commands into the loop. The management thread waits for stores, an offer for its
/// checker.
#[derive(Clone)]
pub(crate) struct LoopControl(Arc<SharedControl>);

impl LoopControl {
    fn request<T>(&self, cmd: impl FnOnce(Response<T>) -> ControlCmd) -> io::Result<T> {
        self.request_within(LOOP_TIMEOUT, cmd)
    }

    fn request_within<T>(
        &self,
        timeout: Duration,
        cmd: impl FnOnce(Response<T>) -> ControlCmd,
    ) -> io::Result<T> {
        let (tx, rx) = std::sync::mpsc::channel();
        self.0.push(cmd(tx));
        rx.recv_timeout(timeout).map_err(|e| match e {
            std::sync::mpsc::RecvTimeoutError::Timeout => io::Error::new(
                io::ErrorKind::TimedOut,
                format!("no answer within {timeout:?}"),
            ),
            _ => io::Error::other("broker or store channel closed"),
        })?
    }

    pub fn running(&self, app: u64) -> io::Result<Vec<[u8; 32]>> {
        self.request(|reply| ControlCmd::Running { app, reply })
    }

    pub fn package_hash(&self, id: u64) -> io::Result<Option<[u8; 32]>> {
        self.request(|reply| ControlCmd::PackageHash { id, reply })
    }

    pub fn attach_store(
        &self,
        index: u64,
        db: Option<DatabaseId>,
        process: Arc<Process>,
        socket: Socket,
        listener: SeccompListener,
    ) -> io::Result<()> {
        self.request(|reply| ControlCmd::Attach {
            endpoint: Endpoint::Store { index, db },
            process,
            socket,
            listener,
            reply,
        })
    }
    pub fn attach_app(
        &self,
        launch: Launch,
        process: Arc<Process>,
        socket: Socket,
        listener: SeccompListener,
    ) -> io::Result<()> {
        self.request(|reply| ControlCmd::Attach {
            endpoint: Endpoint::App(launch),
            process,
            socket,
            listener,
            reply,
        })
    }

    pub fn attach_sync(
        &self,
        run: u64,
        process: Arc<Process>,
        socket: Socket,
        listener: SeccompListener,
    ) -> io::Result<()> {
        self.request(|reply| ControlCmd::Attach {
            endpoint: Endpoint::Sync { run },
            process,
            socket,
            listener,
            reply,
        })
    }

    /// Starting has failed. If the process is attached, the loop ends it.
    pub fn sync_failed(&self, run: u64, reason: String) {
        self.0.push(ControlCmd::SyncFailed { run, reason });
    }

    pub fn sync_status(&self) -> io::Result<StoreStatus> {
        self.request(|reply| ControlCmd::SyncStatus { reply })
    }

    pub fn set_network(&self, network: NetworkRecord) {
        self.0.push(ControlCmd::SetNetwork(network));
    }

    pub fn set_power(&self, power: Power) {
        self.0.push(ControlCmd::SetPower(power));
    }

    /// Something for the connection with another device of the user, see [`crate::pairing`]. What comes
    /// of it arrives as [`Work::Pair`] with the same number.
    pub fn pair(&self, number: u64, order: PairOrder) {
        self.0.push(ControlCmd::Pair { number, order });
    }

    /// The list of spaces was changed by somebody else than a store.
    pub fn spaces_changed(&self) {
        self.0.push(ControlCmd::SpacesChanged);
    }

    /// How others can reach this computer. Starts the sync service for this if necessary. Empty if
    /// it does not find out in time.
    pub fn addresses(&self, timeout: Duration) -> io::Result<Vec<String>> {
        let until = Instant::now() + timeout;
        self.request_within(timeout + LOOP_TIMEOUT, |reply| ControlCmd::Addresses {
            until,
            reply,
        })
    }

    /// After a timeout, the store can still carry out the call.
    pub fn rpc(
        &self,
        index: u64,
        call: StoreControlCall,
        timeout: Duration,
    ) -> io::Result<StoreControlReply> {
        let (method, bytes, handles) = call
            .encode(1)
            .map_err(|e| io::Error::other(format!("store call: {e:?}")))?;
        self.request_within(timeout, |reply| ControlCmd::Rpc {
            index,
            method,
            bytes,
            handles,
            reply,
        })
    }

    pub fn publish(&self, grants: GrantTable) -> io::Result<()> {
        self.request(|reply| ControlCmd::Publish {
            grants: Box::new(grants),
            reply,
        })
    }

    pub fn notify(&self, outcome: RevokeOutcome) {
        self.0.push(ControlCmd::Notify(outcome));
    }

    /// The worker needs a store. [`Work::Served`] with the same number is the answer.
    pub fn need(&self, db: DatabaseId, number: u64) {
        self.0.push(ControlCmd::NeedStore { db, number });
    }

    /// The store is open and has the rights of the state.
    pub fn store_ready(&self, db: DatabaseId, run: u64) {
        self.0.push(ControlCmd::StoreReady { db, run });
    }

    /// Starting has failed. If the process is attached, the loop ends it.
    pub fn store_failed(&self, db: DatabaseId, run: u64, reason: String) {
        self.0.push(ControlCmd::StoreFailed { db, run, reason });
    }

    /// The store that serves this database now. Rights only have to be removed from this one: all
    /// others take them from the state before they serve anybody.
    pub fn serving(&self, db: DatabaseId) -> io::Result<Option<u64>> {
        self.request(|reply| ControlCmd::Serving { db, reply })
    }

    /// End this store. It counts as a crash.
    pub fn discard_store(&self, run: u64) {
        self.0.push(ControlCmd::DiscardStore { run });
    }

    /// Forget a database that was not installed after all, and end its store.
    pub fn forget(&self, db: DatabaseId) -> io::Result<()> {
        self.request(|reply| ControlCmd::Forget { db, reply })
    }

    pub fn store_status(&self, db: DatabaseId) -> io::Result<StoreStatus> {
        self.request(|reply| ControlCmd::StoreStatus { db, reply })
    }

    /// For all processes of an app.
    pub fn set_weight(&self, app: AppId, weight: u32) -> io::Result<()> {
        self.request(|reply| ControlCmd::SetWeight { app, weight, reply })
    }

    pub fn set_visible(&self, launch: u64, visible: bool) -> io::Result<()> {
        self.request(|reply| ControlCmd::SetVisible {
            launch,
            visible,
            reply,
        })
    }

    /// See [`BrokerLoop::revoke_grant`].
    pub fn revoke_grant(&self, grant_id: GrantId) -> RevokeOutcome {
        self.0
            .call(|reply| ControlCmd::RevokeGrant { grant_id, reply })
    }

    /// Does not wait until the app has read it.
    pub fn send_to_app(&self, launch: u64, event: BrokerEvent) {
        let event = Box::new(event);
        self.0.push(ControlCmd::SendToApp { launch, event });
    }

    /// Ask an app to save and end. It is killed if it takes too long.
    /// Returns true if the worker might already be starting a replacement.
    pub fn stop_app(&self, launch: u64, reason: ExitReason) -> io::Result<bool> {
        self.request(|reply| ControlCmd::StopApp {
            launch,
            reason,
            reply,
        })
    }

    pub fn restarting(&self, launch: u64) -> io::Result<bool> {
        self.request(|reply| ControlCmd::Restarting { launch, reply })
    }

    pub fn restart_failed(&self, launch: u64) {
        self.0.push(ControlCmd::RestartFailed(launch));
    }

    pub fn app_status(&self, launch: u64) -> io::Result<Option<AppStatus>> {
        self.request(|reply| ControlCmd::AppStatus { launch, reply })
    }

    pub fn app_statuses(&self) -> io::Result<HashMap<u64, AppStatus>> {
        self.request(|reply| ControlCmd::AppStatuses { reply })
    }

    /// The same for all apps at once. Returns when all have ended, or when their time is over.
    pub fn stop_apps(&self) -> io::Result<()> {
        self.request(|reply| ControlCmd::StopApps { reply })
    }
}

/// What the broker knows about the store of a database.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoreStatus {
    pub phase: Phase,
    /// Since the last healthy minute.
    pub failures: u32,
    pub last_failure: Option<String>,
}

/// The worker, and the numbers for stores and launches that it shares with the loop.
pub(crate) struct Management {
    pub steps: Option<crate::state::StepHook>,
    pub worker: std::sync::mpsc::Sender<Work>,
    pub numbers: Arc<AtomicU64>,
    pub memory: Memory,
    pub sync: SyncSettings,
}

/// Who waits for a store.
#[derive(Debug, Clone, Copy)]
enum Waiter {
    App {
        app_run: u64,
        call: u32,
        grant: GrantId,
        until: Instant,
    },
    /// With the number of its request.
    Worker(u64),
    /// The sync service.
    Sync,
}

enum ControlCmd {
    Attach {
        endpoint: Endpoint,
        process: Arc<Process>,
        socket: Socket,
        listener: SeccompListener,
        reply: Response<()>,
    },
    Rpc {
        index: u64,
        method: u16,
        bytes: Vec<u8>,
        handles: HandleSet,
        reply: Response<StoreControlReply>,
    },
    Publish {
        grants: Box<GrantTable>,
        reply: Response<()>,
    },
    Notify(RevokeOutcome),
    NeedStore {
        db: DatabaseId,
        number: u64,
    },
    StoreReady {
        db: DatabaseId,
        run: u64,
    },
    StoreFailed {
        db: DatabaseId,
        run: u64,
        reason: String,
    },
    SyncFailed {
        run: u64,
        reason: String,
    },
    SyncStatus {
        reply: Response<StoreStatus>,
    },
    SetNetwork(NetworkRecord),
    SetPower(Power),
    Pair {
        number: u64,
        order: PairOrder,
    },
    SpacesChanged,
    Addresses {
        until: Instant,
        reply: Response<Vec<String>>,
    },
    Serving {
        db: DatabaseId,
        reply: Response<Option<u64>>,
    },
    DiscardStore {
        run: u64,
    },
    Forget {
        db: DatabaseId,
        reply: Response<()>,
    },
    StoreStatus {
        db: DatabaseId,
        reply: Response<StoreStatus>,
    },
    SetWeight {
        app: AppId,
        weight: u32,
        reply: Response<()>,
    },
    SetVisible {
        launch: u64,
        visible: bool,
        reply: Response<()>,
    },
    /// The app gets it once it is connected. If it does not run, nobody does.
    SendToApp {
        launch: u64,
        event: Box<BrokerEvent>,
    },
    StopApp {
        launch: u64,
        reason: ExitReason,
        reply: Response<bool>,
    },
    Restarting {
        launch: u64,
        reply: Response<bool>,
    },
    RestartFailed(u64),
    AppStatus {
        launch: u64,
        reply: Response<Option<AppStatus>>,
    },
    AppStatuses {
        reply: Response<HashMap<u64, AppStatus>>,
    },
    StopApps {
        reply: Response<()>,
    },
    /// The packages from which the processes of an app were started.
    Running {
        app: u64,
        reply: Response<Vec<[u8; 32]>>,
    },
    PackageHash {
        id: u64,
        reply: Response<Option<[u8; 32]>>,
    },
    GetAppStats {
        app_id: u64,
        reply: Arc<(Mutex<Option<Option<AppRefusedStats>>>, Condvar)>,
    },
    GetStoreStats {
        name: String,
        reply: Arc<(Mutex<Option<Option<AppRefusedStats>>>, Condvar)>,
    },
    GetSyncStats {
        reply: Arc<(Mutex<Option<Option<AppRefusedStats>>>, Condvar)>,
    },
    RevokeGrant {
        grant_id: GrantId,
        reply: Arc<(Mutex<Option<RevokeOutcome>>, Condvar)>,
    },
    HasActiveGrant {
        app_id: AppId,
        db_id: DatabaseId,
        reply: Arc<(Mutex<Option<bool>>, Condvar)>,
    },
    TimerArmedSecs {
        reply: Arc<(Mutex<Option<Option<u64>>>, Condvar)>,
    },
    TimerKernelRemaining {
        reply: Arc<(Mutex<Option<Option<Duration>>>, Condvar)>,
    },
    OpenChannelCount {
        reply: Arc<(Mutex<Option<usize>>, Condvar)>,
    },
    Shutdown,
}

struct SharedControl {
    events: Arc<EventLog>,
    wake_fd: RawFd,
    /// `None` after the loop has ended, so that nobody waits for it.
    cmds: Mutex<Option<VecDeque<ControlCmd>>>,
    tid: AtomicI32,
}

impl SharedControl {
    fn push(&self, cmd: ControlCmd) {
        match &mut *self.cmds.lock().unwrap() {
            Some(cmds) => cmds.push_back(cmd),
            None => return,
        }
        let one: u64 = 1;
        unsafe {
            let _ = libc::write(
                self.wake_fd,
                (&one as *const u64).cast(),
                std::mem::size_of::<u64>(),
            );
        }
    }

    fn call<T>(&self, make_cmd: impl FnOnce(Arc<(Mutex<Option<T>>, Condvar)>) -> ControlCmd) -> T {
        let reply = Arc::new((Mutex::new(None), Condvar::new()));
        self.push(make_cmd(Arc::clone(&reply)));
        let (lock, cv) = &*reply;
        let mut g = lock.lock().unwrap();
        while g.is_none() {
            g = cv.wait(g).unwrap();
        }
        g.take().unwrap()
    }
}

/// Running single-threaded broker `epoll` loop.
pub struct BrokerLoop {
    shared: Arc<SharedControl>,
    thread: Option<JoinHandle<()>>,
}

impl BrokerLoop {
    pub fn spawn(initial: InitialBrokerState) -> io::Result<Self> {
        Self::spawn_managed(initial, None, Times::default())
    }

    pub(crate) fn control(&self) -> LoopControl {
        LoopControl(Arc::clone(&self.shared))
    }

    pub(crate) fn spawn_managed(
        initial: InitialBrokerState,
        management: Option<Management>,
        times: Times,
    ) -> io::Result<Self> {
        let ep_raw = unsafe { libc::epoll_create1(libc::EPOLL_CLOEXEC) };
        if ep_raw < 0 {
            return Err(io::Error::last_os_error());
        }
        let epfd = unsafe { OwnedFd::from_raw_fd(ep_raw) };

        let wake_raw = unsafe { libc::eventfd(0, libc::EFD_CLOEXEC | libc::EFD_NONBLOCK) };
        if wake_raw < 0 {
            return Err(io::Error::last_os_error());
        }
        let wakefd = unsafe { OwnedFd::from_raw_fd(wake_raw) };
        epoll_add(epfd.as_raw_fd(), wakefd.as_raw_fd(), WAKE_TOKEN, false)?;

        let timer = ExpiryTimer::new()?;
        epoll_add(epfd.as_raw_fd(), timer.as_raw_fd(), TIMER_TOKEN, false)?;

        let shared = Arc::new(SharedControl {
            events: Arc::default(),
            wake_fd: wakefd.as_raw_fd(),
            cmds: Mutex::new(Some(VecDeque::new())),
            tid: AtomicI32::new(0),
        });
        let bg_shared = Arc::clone(&shared);
        let (orders, writer) = Orders::spawn()?;
        let thread = thread::Builder::new()
            .name("frt-broker".into())
            .spawn(move || {
                run_broker_loop(
                    epfd, wakefd, timer, initial, bg_shared, management, times, orders,
                );
                // All that the loop has asked for happens before its end.
                let _ = writer.join();
            })?;

        Ok(Self {
            shared,
            thread: Some(thread),
        })
    }

    pub fn events(&self) -> AppEvents {
        self.shared.events.subscribe()
    }

    pub fn thread_tid(&self) -> Option<i32> {
        let t = self.shared.tid.load(Ordering::Acquire);
        (t > 0).then_some(t)
    }

    pub fn sync_stats(&self) -> Option<AppRefusedStats> {
        self.shared.call(|reply| ControlCmd::GetSyncStats { reply })
    }

    pub fn app_stats(&self, app_id: u64) -> Option<AppRefusedStats> {
        self.shared
            .call(|reply| ControlCmd::GetAppStats { app_id, reply })
    }

    pub fn store_stats(&self, name: &str) -> Option<AppRefusedStats> {
        self.shared.call(|reply| ControlCmd::GetStoreStats {
            name: name.to_owned(),
            reply,
        })
    }

    /// Revoke `grant_id` and its descendants immediately in the `epoll` loop's [`GrantTable`],
    /// emit `Broker::Revoked` to connected holders, re-arm `timerfd`, and return the outcome.
    pub fn revoke_grant(&self, grant_id: GrantId) -> RevokeOutcome {
        self.control().revoke_grant(grant_id)
    }

    /// Check whether `app_id` currently has an active grant for `db_id`.
    pub fn has_active_grant(&self, app_id: AppId, db_id: DatabaseId) -> bool {
        self.shared.call(|reply| ControlCmd::HasActiveGrant {
            app_id,
            db_id,
            reply,
        })
    }

    /// Return the absolute Unix timestamp currently armed in the broker's `timerfd`, if any.
    pub fn timer_armed_secs(&self) -> Option<u64> {
        self.shared
            .call(|reply| ControlCmd::TimerArmedSecs { reply })
    }

    /// Return the kernel's actual remaining duration on the broker's `timerfd`, if armed.
    pub fn timer_kernel_remaining(&self) -> Option<Duration> {
        self.shared
            .call(|reply| ControlCmd::TimerKernelRemaining { reply })
    }

    /// Return the current number of open channels recorded in the capability table.
    pub fn open_channel_count(&self) -> usize {
        self.shared
            .call(|reply| ControlCmd::OpenChannelCount { reply })
    }

    /// Hide or show an app, see [`Broker::set_visible`](crate::Broker::set_visible).
    pub fn set_visible(&self, launch: u64, visible: bool) -> io::Result<()> {
        self.control().set_visible(launch, visible)
    }

    pub fn app_phase(&self, launch: u64) -> io::Result<Option<AppPhase>> {
        Ok(self
            .control()
            .app_status(launch)?
            .map(|s| s.phase)
            .filter(|&phase| phase != AppPhase::Stopped))
    }

    pub fn shutdown(&mut self) {
        if let Some(join) = self.thread.take() {
            self.shared.push(ControlCmd::Shutdown);
            let _ = join.join();
        }
    }
}

impl Drop for BrokerLoop {
    fn drop(&mut self) {
        self.shutdown();
    }
}

impl AppChEntry {
    fn new(launch: Launch, socket: Socket, times: &Times) -> Self {
        let life = AppLife::new(times.app_save, times.app_start, launch.background);
        Self {
            launch,
            life,
            socket,
            pending_events: vec![],
            state: ChannelState::new(ChannelMode::ServiceToApp, BROKER_VERSION)
                .with_call_timeout(times.call),
            epoll_out_armed: false,
        }
    }
}
struct AppChEntry {
    launch: Launch,
    life: AppLife,
    // An app can already have received our Hello while its own is still in the epoll batch.
    pending_events: Vec<BrokerEvent>,
    socket: Socket,
    state: ChannelState,
    epoll_out_armed: bool,
}

struct PendingDbGrant {
    app_run: u64,
    app_call_id: u32,
    grant_id: GrantId,
    db_id: DatabaseId,
    until: Instant,
    channel_number: ChannelNumber,
    /// For the database and its live queries.
    app_ends: [Socket; 2],
}

impl StoreChEntry {
    fn new(db_id: Option<DatabaseId>, socket: Socket) -> Self {
        Self {
            db_id,
            socket,
            state: ChannelState::new(ChannelMode::ServiceToApp, 1),
            epoll_out_armed: false,
            pending: HashMap::new(),
            management: HashMap::new(),
        }
    }
}
struct StoreChEntry {
    db_id: Option<DatabaseId>,
    management: HashMap<u32, (u16, Response<StoreControlReply>)>,
    socket: Socket,
    state: ChannelState,
    epoll_out_armed: bool,
    pending: HashMap<u32, PendingDbGrant>,
}

struct ListenerEntry {
    owner: ListenerOwner,
    listener: Option<SeccompListener>,
    tracker: SyscallTracker,
    stopped_for_flood: bool,
}

fn events_mask(want_out: bool) -> u32 {
    let base = (libc::EPOLLIN | libc::EPOLLRDHUP) as u32;
    if want_out {
        base | (libc::EPOLLOUT as u32)
    } else {
        base
    }
}

fn epoll_add(epfd: RawFd, fd: RawFd, token: u64, want_out: bool) -> io::Result<()> {
    epoll_ctl_add(epfd, fd, token, events_mask(want_out))
}

fn epoll_ctl_add(epfd: RawFd, fd: RawFd, token: u64, events: u32) -> io::Result<()> {
    let mut ev = libc::epoll_event { events, u64: token };
    let rc = unsafe { libc::epoll_ctl(epfd, libc::EPOLL_CTL_ADD, fd, &mut ev) };
    if rc < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

fn epoll_mod(epfd: RawFd, fd: RawFd, token: u64, want_out: bool) {
    let mut ev = libc::epoll_event {
        events: events_mask(want_out),
        u64: token,
    };
    let _ = unsafe { libc::epoll_ctl(epfd, libc::EPOLL_CTL_MOD, fd, &mut ev) };
}

fn epoll_del(epfd: RawFd, fd: RawFd) {
    let _ = unsafe { libc::epoll_ctl(epfd, libc::EPOLL_CTL_DEL, fd, std::ptr::null_mut()) };
}

fn drain_eventfd(fd: RawFd) {
    let mut val = 0u64;
    loop {
        let n = unsafe {
            libc::read(
                fd,
                (&mut val as *mut u64).cast(),
                std::mem::size_of::<u64>(),
            )
        };
        if n <= 0 {
            break;
        }
    }
}

fn flush_app_channel(epfd: RawFd, app_id: u64, entry: &mut AppChEntry) -> bool {
    if entry.state.is_closed() {
        return false;
    }
    if let Some(ver) = entry.state.negotiated_version() {
        for event in entry.pending_events.drain(..) {
            if let Ok((id, payload, handles)) = event.encode(ver) {
                let _ = entry.state.send_event(id, &payload, handles, false);
            }
        }
    }
    if entry.state.flush_to_socket(&entry.socket).is_err() || entry.state.is_closed() {
        return false;
    }
    let want_out = entry.state.has_pending_outbound();
    if want_out != entry.epoll_out_armed {
        epoll_mod(
            epfd,
            entry.socket.as_raw_fd(),
            KIND_APP_CH | (app_id & ID_MASK),
            want_out,
        );
        entry.epoll_out_armed = want_out;
    }
    true
}

fn flush_store_channel(epfd: RawFd, store_idx: u64, entry: &mut StoreChEntry) -> bool {
    if entry.state.is_closed() {
        return false;
    }
    if entry.state.flush_to_socket(&entry.socket).is_err() || entry.state.is_closed() {
        return false;
    }
    let want_out = entry.state.has_pending_outbound();
    if want_out != entry.epoll_out_armed {
        epoll_mod(
            epfd,
            entry.socket.as_raw_fd(),
            KIND_STORE_CH | (store_idx & ID_MASK),
            want_out,
        );
        entry.epoll_out_armed = want_out;
    }
    true
}

/// Whose process a `pidfd` belongs to: the number of its channel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Who {
    App(u64),
    Store(u64),
    Sync(u64),
}

struct Watched {
    who: Who,
    process: Arc<Process>,
    pidfd: OwnedFd,
    listener: Option<u64>,
    /// Set once the channel has closed.
    kill_at: Option<Instant>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum AppRun {
    Process(u64),
    Restarting,
    WhenShown,
}

struct Active {
    holder: AppId,
    visible: bool,
    background: bool,
    run: AppRun,
}

/// The reason counts from now on, the process ends a moment later.
fn kill(orders: &Orders, process: &Arc<Process>, reason: ExitReason) {
    if process.note_kill(reason) {
        orders.send(Order::Kill(Arc::clone(process)));
    }
}

/// Everything the loop knows.
struct Loop {
    ep: RawFd,
    times: Times,
    /// Channels by process number. A launch survives the loss of its channel and process.
    apps: HashMap<u64, AppChEntry>,
    active: HashMap<u64, Active>,
    crashes: HashMap<AppId, Crashes>,
    statuses: HashMap<u64, AppStatus>,
    events: Arc<EventLog>,
    processes: Arc<Mutex<ProcessTable>>,
    stores: HashMap<u64, StoreChEntry>,
    /// Only for databases of a fixed configuration.
    store_by_db_id: HashMap<DatabaseId, u64>,
    listeners: HashMap<u64, ListenerEntry>,
    watched: HashMap<u64, Watched>,
    /// Last number of a listener or process.
    last_id: u64,
    grants: GrantTable,
    timer: ExpiryTimer,
    management: Option<Management>,
    /// The loop must not write to cgroup files itself.
    orders: Orders,
    /// Only for databases of packages. Those of a fixed configuration start once.
    lives: BTreeMap<DatabaseId, StoreLife<Waiter>>,
    /// `None` for a fixed configuration, whose spaces are never shared.
    sync: Option<sync::Sync>,
    /// Somebody waits until all apps have ended, but not longer than this.
    apps_end: Option<(Instant, Response<()>)>,
    recv_buf: Box<[u8; frt_ipc::MAX_MESSAGE_BYTES]>,
}

/// What a round of reading has left of a channel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Left {
    /// All that had arrived is read.
    Nothing,
    /// There may be more. `epoll` reports it again, after the others had their turn.
    More,
    /// The channel must be closed.
    Broken,
}

impl Left {
    /// Whether the channel stays open. A hangup counts only when everything before it is read.
    fn goes_on(self, mask: u32) -> bool {
        match self {
            Self::Nothing => mask & HANGUP == 0,
            Self::More => true,
            Self::Broken => false,
        }
    }
}

/// A frame from a channel, or whether the channel goes on.
enum Incoming {
    Event(ProtocolEvent),
    Empty,
    Broken,
}

fn receive(
    socket: &Socket,
    state: &mut ChannelState,
    buf: &mut [u8; frt_ipc::MAX_MESSAGE_BYTES],
    now: Instant,
) -> Incoming {
    match socket.recv_into(buf) {
        Ok(RecvBorrow::Frame {
            header,
            payload,
            handles,
        }) => match state.on_frame(header, payload.to_vec(), handles, now) {
            Ok(event) => Incoming::Event(event),
            Err(_) => Incoming::Broken,
        },
        Ok(RecvBorrow::WouldBlock) => Incoming::Empty,
        Ok(RecvBorrow::Closed) | Err(_) => Incoming::Broken,
    }
}

#[allow(clippy::too_many_arguments)]
fn run_broker_loop(
    epfd: OwnedFd,
    wakefd: OwnedFd,
    timer: ExpiryTimer,
    initial: InitialBrokerState,
    shared: Arc<SharedControl>,
    management: Option<Management>,
    times: Times,
    orders: Orders,
) {
    let tid = unsafe { libc::syscall(libc::SYS_gettid) } as i32;
    shared.tid.store(tid, Ordering::Release);

    let mut management = management;
    let sync = (management.as_mut())
        .map(|m| sync::Sync::new(m.sync.clone(), &times, Arc::clone(&m.numbers)));
    let mut state = Loop {
        ep: epfd.as_raw_fd(),
        times,
        apps: HashMap::new(),
        active: HashMap::new(),
        crashes: HashMap::new(),
        statuses: HashMap::new(),
        events: shared.events.clone(),
        processes: initial.processes.clone(),
        stores: HashMap::new(),
        store_by_db_id: HashMap::new(),
        listeners: HashMap::new(),
        watched: HashMap::new(),
        last_id: 0,
        grants: initial.grants,
        timer,
        management,
        orders,
        lives: BTreeMap::new(),
        sync,
        apps_end: None,
        recv_buf: Box::new([0u8; frt_ipc::MAX_MESSAGE_BYTES]),
    };
    let mut db_name_map = initial.db_name_map;

    // Register store control channels and flush their initial `Hello`.
    let mut processes = Vec::new();
    for (idx, (name, socket)) in initial.store_channels.into_iter().enumerate() {
        let index = (idx as u64) + 1;
        if let Some(process) = initial.processes.lock().unwrap().store(&name) {
            let owner = ListenerOwner::Store(name.clone());
            processes.push((Who::Store(index), process, owner));
        }
        let db = *db_name_map
            .entry(name)
            .or_insert_with_key(|k| synthetic_fixed_db_id(k));
        let _ = state.add_store(index, Some(db), socket);
    }

    // Register app broker channels.
    for (app_id, socket) in initial.app_channels {
        if let Some(process) = initial.processes.lock().unwrap().app(app_id) {
            processes.push((Who::App(app_id), process, ListenerOwner::App(app_id)));
        }
        let _ = state.add_app(
            Launch {
                id: app_id,
                run: app_id,
                holder: app_id,
                names: db_name_map.clone(),
                package_hash: [0; 32],
                background: false,
                weight: Limits::APP_DEFAULT.cpu_weight,
            },
            socket,
        );
    }

    // Register all seccomp listener FDs into the SAME epoll instance.
    for (owner, listener, tracker) in initial.listeners {
        let _ = state.add_listener(owner, listener, tracker);
    }
    for (who, process, owner) in processes {
        let listener = state.listeners.iter().find(|(_, l)| l.owner == owner);
        let listener = listener.map(|(&id, _)| id);
        if let Err(e) = state.watch(who, process, listener) {
            eprintln!("frt-broker: cannot watch {who:?}: {e}");
        }
    }

    // Expire any already-due `Date` grants and arm `timerfd` solely for the nearest future expiry.
    state.sync_timer(true);

    let mut events = [libc::epoll_event { events: 0, u64: 0 }; 64];
    'main: loop {
        // Everything that is due happens first, so what remains lies in the future.
        let now = Instant::now();
        // First the stores, so that an app that waits for one learns that it is unavailable.
        state.tick_stores(now);
        state.tick_sync(now);
        state.tell_visible();
        state.expire_calls(now);
        state.tick_apps(now);
        state.kill_silent(now);
        let timeout_ms = state.timeout_ms(Instant::now());

        let n = loop {
            let rc = unsafe {
                libc::epoll_wait(
                    state.ep,
                    events.as_mut_ptr(),
                    events.len() as i32,
                    timeout_ms,
                )
            };
            if rc < 0 {
                if io::Error::last_os_error().raw_os_error() == Some(libc::EINTR) {
                    continue;
                }
                break 'main;
            }
            break rc as usize;
        };

        let now = Instant::now();

        // Service control commands, timerfd expiries, and honest IPC channels BEFORE seccomp
        // user-notif listeners so a flooding app can never delay honest Broker replies.
        let (listeners, others): (Vec<_>, Vec<_>) = events[..n]
            .iter()
            .map(|ev| (ev.u64, ev.events))
            .partition(|(token, _)| token & !ID_MASK == KIND_LISTENER);
        for (token, mask) in others {
            let id = token & ID_MASK;
            match token & !ID_MASK {
                KIND_APP_CH => state.app_event(id, mask, now),
                KIND_STORE_CH => state.store_event(id, mask, now),
                KIND_SYNC_CH => state.sync_event(id, mask, now),
                KIND_PROCESS => state.process_ended(id, now),
                _ if token == MEMORY_TOKEN => {
                    if (state.management.as_mut()).is_some_and(|m| m.memory.event()) {
                        state.free_memory();
                    }
                }
                _ if token == TIMER_TOKEN => {
                    let due = state.timer.on_readable(&mut state.grants, now_unix_secs());
                    state.timer_set(due);
                }
                _ => {
                    drain_eventfd(wakefd.as_raw_fd());
                    let cmds = std::mem::take(shared.cmds.lock().unwrap().as_mut().unwrap());
                    for cmd in cmds {
                        if !state.command(cmd) {
                            break 'main;
                        }
                    }
                }
            }
        }
        for (token, mask) in listeners {
            state.listener_event(token & ID_MASK, mask, now);
        }
    }

    // Dropping the state closes all broker-side sockets and the timer, so child stores and apps see
    // the end. From here on, somebody who waits for a process has to look at it directly.
    shared.events.close();
    if let Some(sync) = &state.sync {
        sync.directory.log().close();
    }
    *shared.cmds.lock().unwrap() = None;
    for watched in state.watched.values() {
        watched.process.unwatch();
    }
}

impl Loop {
    fn next_id(&mut self) -> u64 {
        self.last_id += 1;
        self.last_id
    }

    fn add_store(&mut self, index: u64, db: Option<DatabaseId>, socket: Socket) -> io::Result<()> {
        epoll_add(self.ep, socket.as_raw_fd(), KIND_STORE_CH | index, false)?;
        let mut entry = StoreChEntry::new(db, socket);
        if !flush_store_channel(self.ep, index, &mut entry) {
            return Err(io::Error::other("store handshake failed"));
        }
        self.stores.insert(index, entry);
        if let Some(id) = db
            && self.management.is_none()
        {
            self.store_by_db_id.insert(id, index);
        }
        Ok(())
    }

    fn add_app(&mut self, launch: Launch, socket: Socket) -> io::Result<()> {
        let Launch {
            id,
            run,
            holder,
            background,
            ..
        } = launch;
        epoll_add(self.ep, socket.as_raw_fd(), KIND_APP_CH | run, false)?;
        let mut entry = AppChEntry::new(launch, socket, &self.times);
        // Even a process that dies before Hello has an exit to collect and count.
        let connected = flush_app_channel(self.ep, run, &mut entry);
        self.apps.insert(run, entry);
        let visible = if id == run {
            if let Some(history) = self.crashes.get_mut(&holder) {
                history.opened();
            }
            true
        } else {
            self.active[&id].visible
        };
        self.active.insert(
            id,
            Active {
                holder,
                visible,
                background,
                run: AppRun::Process(run),
            },
        );
        self.change(id, AppPhase::Starting, None);
        if !connected {
            self.close(Who::App(run));
        }
        Ok(())
    }

    fn add_listener(
        &mut self,
        owner: ListenerOwner,
        listener: SeccompListener,
        tracker: SyscallTracker,
    ) -> io::Result<u64> {
        let id = self.next_id();
        epoll_add(self.ep, listener.as_raw_fd(), KIND_LISTENER | id, false)?;
        let entry = ListenerEntry {
            owner,
            listener: Some(listener),
            tracker,
            stopped_for_flood: false,
        };
        self.listeners.insert(id, entry);
        Ok(id)
    }

    fn close_listener(&mut self, id: u64) {
        if let Some(listener) = self.listeners.get_mut(&id).and_then(|l| l.listener.take()) {
            epoll_del(self.ep, listener.as_raw_fd());
        }
    }

    fn watch(&mut self, who: Who, process: Arc<Process>, listener: Option<u64>) -> io::Result<()> {
        let Some(pidfd) = process.watch()? else {
            self.clean(&process);
            return Err(io::Error::other("the process has already ended"));
        };
        let id = self.next_id();
        if let Err(e) = epoll_add(self.ep, pidfd.as_raw_fd(), KIND_PROCESS | id, false) {
            process.unwatch();
            return Err(e);
        }
        // Nothing runs without a channel to the broker.
        let kill_at = match who {
            Who::App(id) if !self.apps.contains_key(&id) => Some(self.times.app_end),
            Who::Store(id) if !self.stores.contains_key(&id) => Some(self.times.store_end),
            Who::Sync(id) if !self.sync.as_ref().is_some_and(|sync| sync.has_channel(id)) => {
                Some(self.times.app_end)
            }
            _ => None,
        }
        .map(|grace| Instant::now() + grace);
        let watched = Watched {
            who,
            process,
            pidfd,
            listener,
            kill_at,
        };
        self.watched.insert(id, watched);
        Ok(())
    }

    fn attach(
        &mut self,
        endpoint: Endpoint,
        process: Arc<Process>,
        socket: Socket,
        listener: SeccompListener,
    ) -> io::Result<()> {
        let (who, owner) = match &endpoint {
            Endpoint::Store { index, db } => {
                let name = db.map_or("checker".into(), |id| frt_package::format_hex_32(&id));
                (Who::Store(*index), ListenerOwner::Store(name))
            }
            Endpoint::App(launch) => {
                if launch.run != launch.id && !self.restarting(launch.id) {
                    return Err(io::Error::other("app restart cancelled"));
                }
                (Who::App(launch.run), ListenerOwner::App(launch.id))
            }
            &Endpoint::Sync { run } => {
                if !self.sync_is_starting(run) {
                    return Err(io::Error::other("nobody waits for the sync service"));
                }
                (Who::Sync(run), ListenerOwner::Sync)
            }
        };
        // The database may no longer want this start.
        if let Endpoint::Store {
            index,
            db: Some(db),
        } = &endpoint
            && !(self.lives.get(db))
                .is_some_and(|l| l.run() == *index && l.phase() == Phase::Starting)
        {
            return Err(io::Error::other("nobody waits for this store"));
        }
        // Successive checkers and successive processes of a launch share one diagnostics slot.
        self.listeners
            .retain(|_, l| l.owner != owner || l.listener.is_some());
        let listener = self.add_listener(owner, listener, SyscallTracker::new())?;
        self.free_memory_if_very_low();
        let result = match endpoint {
            Endpoint::Store { index, db } => self
                .add_store(index, db, socket)
                .and_then(|()| self.watch(who, process, Some(listener))),
            Endpoint::Sync { run } => self
                .add_sync(run, socket)
                .and_then(|()| self.watch(who, process, Some(listener))),
            Endpoint::App(launch) => {
                let id = launch.id;
                self.add_app(launch, socket).and_then(|()| {
                    if let Err(e) = self.watch(who, process.clone(), Some(listener)) {
                        self.close(who);
                        self.finish_app(id, ExitReason::Crashed);
                        return Err(e);
                    }
                    self.processes.lock().unwrap().set_app(id, process);
                    if !self.active[&id].visible {
                        self.set_visible(id, false)?;
                    }
                    Ok(())
                })
            }
        };
        if result.is_err() {
            self.close_listener(listener);
        }
        result
    }

    /// Answer calls that have waited for too long.
    fn expire_calls(&mut self, now: Instant) {
        let mut broken = Vec::new();
        for (&id, app) in &mut self.apps {
            let expired = app.state.expire_deadlines(now);
            if expired.is_empty() {
                continue;
            }
            for store in self.stores.values_mut() {
                // An answer of the store that comes later must open nothing.
                store
                    .pending
                    .retain(|_, p| p.app_run != id || !expired.contains(&p.app_call_id));
            }
            if !flush_app_channel(self.ep, id, app) {
                broken.push(Who::App(id));
            }
        }
        for (&id, store) in &mut self.stores {
            if !store.state.expire_deadlines(now).is_empty()
                && !flush_store_channel(self.ep, id, store)
            {
                broken.push(Who::Store(id));
            }
        }
        for who in broken {
            self.close(who);
        }
    }

    /// Kill processes that go on although their channel closed some time ago.
    fn kill_silent(&mut self, now: Instant) {
        for w in self.watched.values_mut() {
            if w.kill_at.is_some_and(|at| at <= now) {
                w.kill_at = None;
                kill(&self.orders, &w.process, ExitReason::Closed);
            }
        }
    }

    /// The process has ended.
    fn clean(&self, process: &Process) {
        if let Some(rest) = process.report() {
            self.orders.send(Order::Clean(rest));
        }
    }

    /// Until the next call or process is due, rounded up. `-1` when idle (0 wakeups!). Grant `Date`
    /// expiries are driven solely by `timerfd` in the kernel, never by polling.
    fn timeout_ms(&self, now: Instant) -> libc::c_int {
        let apps = self.apps.values().filter_map(|a| a.state.next_deadline());
        let stores = self.stores.values().filter_map(|s| s.state.next_deadline());
        let kills = self.watched.values().filter_map(|w| w.kill_at);
        let lives = self.lives.values().filter_map(StoreLife::next_due);
        let saving = self.apps.values().filter_map(|a| a.life.next_due());
        apps.chain(stores)
            .chain(self.sync.as_ref().and_then(sync::Sync::next_due))
            .chain(kills)
            .chain(saving)
            .chain(self.apps_end.as_ref().map(|(until, _)| *until))
            .chain(lives)
            .min()
            .map_or(-1, |due| {
                let left = due.saturating_duration_since(now).as_micros();
                left.div_ceil(1000).min(i32::MAX as u128) as libc::c_int
            })
    }

    fn sync_timer(&mut self, force: bool) {
        let due = (self.timer).sync_with_grants(&mut self.grants, now_unix_secs(), force);
        self.timer_set(due);
    }

    /// The grants that are over, and whether the timer is set for the next one.
    fn timer_set(&mut self, (mut due, mut set): (RevokeOutcome, io::Result<()>)) {
        // The kernel refuses once if the clock has jumped since the last time. Then more can be due.
        for _ in 0..3 {
            self.expired(due);
            let Err(e) = set else { return };
            if e.raw_os_error() != Some(libc::ECANCELED) {
                eprintln!("frt-broker: the timer for grants: {e}");
                return;
            }
            (due, set) = (self.timer).sync_with_grants(&mut self.grants, now_unix_secs(), true);
        }
        self.expired(due);
    }

    /// Expire grants whose time is over, even if the timer has not fired yet.
    fn expire_due_grants(&mut self) {
        let now = now_unix_secs();
        if self.grants.next_expiry_secs().is_some_and(|t| t <= now) {
            self.sync_timer(true);
        }
    }

    fn expired(&mut self, outcome: RevokeOutcome) {
        if outcome.is_empty() {
            return;
        }
        if self.management.is_some() {
            self.tell(Work::Expired(outcome));
        } else {
            self.notify_revoked(&outcome);
        }
        self.recheck_waiting();
    }

    fn tell(&self, work: Work) {
        if let Some(management) = &self.management {
            let _ = management.worker.send(work);
        }
    }

    /// Nobody waits for a store without the right to it.
    fn recheck_waiting(&mut self) {
        let now = now_unix_secs();
        let grants = &self.grants;
        let revoked =
            |w: &Waiter| matches!(w, Waiter::App { grant, .. } if !grants.is_active(*grant, now));
        let waiting = self.lives.values_mut();
        let waiting: Vec<_> = waiting.flat_map(|l| l.withdraw(revoked)).collect();
        for waiter in waiting {
            if let Waiter::App { app_run, call, .. } = waiter {
                self.deny(app_run, call);
            }
        }
    }

    fn need_store(&mut self, db: DatabaseId, who: Waiter, until: Instant, now: Instant) {
        let Some(management) = &self.management else {
            return;
        };
        let life = (self.lives.entry(db))
            .or_insert_with(|| StoreLife::new(self.times.stores, management.numbers.clone()));
        let actions = life.request(who, until, now);
        self.act(db, actions);
    }

    fn act(&mut self, db: DatabaseId, actions: Vec<Action<Waiter>>) {
        for action in actions {
            match action {
                Action::Start(run) => self.tell(Work::StartStore { db, run }),
                Action::Stop(run) => self.close(Who::Store(run)),
                Action::Serve(run, who) => match who {
                    Waiter::App {
                        app_run,
                        call,
                        grant,
                        until,
                    } => {
                        if self
                            .add_channel(run, db, app_run, call, grant, until)
                            .is_none()
                        {
                            let reply = if self.grants.is_active(grant, now_unix_secs()) {
                                BrokerRequestDatabaseReply::Unavailable
                            } else {
                                BrokerRequestDatabaseReply::Denied
                            };
                            self.answer(app_run, call, reply);
                        }
                    }
                    Waiter::Worker(number) => self.tell(Work::Served {
                        number,
                        result: Ok(run),
                    }),
                    Waiter::Sync => self.serve_sync(db, run),
                },
                Action::Refuse(Waiter::App { app_run, call, .. }) => {
                    self.answer(app_run, call, BrokerRequestDatabaseReply::Unavailable);
                }
                Action::Refuse(Waiter::Sync) => self.refuse_sync(db),
                Action::Refuse(Waiter::Worker(number)) => {
                    let life = self.lives.get(&db);
                    let reason = life.and_then(|l| l.last_failure());
                    // A new store has to wait for everything that others write at the moment.
                    let reason = reason.unwrap_or(
                        "it does not start in time. Perhaps the disk is busy, so try again",
                    );
                    let result = Err(io::Error::other(format!("database unavailable: {reason}")));
                    self.tell(Work::Served { number, result });
                }
            }
        }
    }

    fn tick_stores(&mut self, now: Instant) {
        let due = self
            .lives
            .iter()
            .filter(|(_, l)| l.next_due().is_some_and(|t| t <= now));
        let due: Vec<_> = due.map(|(&db, _)| db).collect();
        for db in due {
            let actions = self.lives.get_mut(&db).unwrap().tick(now);
            self.act(db, actions);
        }
    }

    /// A store ends some time after its last channel and call.
    fn note_use(&mut self, run: u64, now: Instant) {
        if let Some(entry) = self.stores.get(&run)
            && let Some(db) = entry.db_id
            && let is_busy = self.is_busy_away(db)
            && let Some(life) = self.lives.get_mut(&db)
        {
            let used = !entry.pending.is_empty()
                || !entry.management.is_empty()
                || self.grants.has_channels(db)
                || is_busy;
            life.used(run, used, now);
        }
    }

    /// The process of a store has ended, or it could not be started.
    fn store_ended(&mut self, run: u64, reason: &str) {
        let Some((&db, life)) = self.lives.iter_mut().find(|(_, l)| l.run() == run) else {
            return;
        };
        let stopping = life.phase() != Phase::Stopped;
        let actions = life.ended(run, reason, Instant::now());
        if stopping && let Some(reason) = life.failure_of(run) {
            let (name, n) = (frt_package::format_hex_32(&db), life.failures());
            eprintln!("frt-broker: store {name} failed ({n}): {reason}");
        }
        self.act(db, actions);
    }

    fn kill_store(&mut self, run: u64) -> bool {
        let who = Who::Store(run);
        let Some(watched) = self.watched.values().find(|w| w.who == who) else {
            return false;
        };
        kill(&self.orders, &watched.process, ExitReason::Closed);
        self.close(who);
        true
    }

    fn notify_revoked(&mut self, outcome: &RevokeOutcome) {
        for revoked in &outcome.revoked_grants {
            for (&app_run, entry) in self
                .apps
                .iter_mut()
                .filter(|(_, a)| a.launch.holder == revoked.holder)
            {
                (entry.pending_events).push(BrokerEvent::Revoked { grant: revoked.id });
                let _ = flush_app_channel(self.ep, app_run, entry);
            }
        }
    }

    fn process_of(&self, who: Who) -> Option<&Arc<Process>> {
        let watched = self.watched.values().find(|w| w.who == who);
        watched.map(|w| &w.process)
    }

    /// Do what the rules for an app say.
    fn act_app(&mut self, app_run: u64, actions: Vec<AppAction>) {
        if let Some(entry) = self.apps.get(&app_run) {
            self.change(entry.launch.id, entry.life.phase(), None);
        }
        let deadline_ms = self.times.app_save.as_millis() as u32;
        for action in actions {
            let event = match action {
                AppAction::Suspend(number) => BrokerEvent::Suspend {
                    number,
                    deadline_ms,
                },
                AppAction::Resume => BrokerEvent::Resume,
                AppAction::Stop(number) => {
                    if let Some(process) = self.process_of(Who::App(app_run)) {
                        process.asked_to_end(ExitReason::Closed);
                    }
                    BrokerEvent::Stop {
                        number,
                        deadline_ms,
                    }
                }
                AppAction::Freeze => {
                    self.set_frozen(app_run, true);
                    self.free_memory_if_very_low();
                    continue;
                }
                AppAction::SetLow(_) => {
                    self.apply_weight(app_run);
                    continue;
                }
                AppAction::Thaw => {
                    self.set_frozen(app_run, false);
                    continue;
                }
                AppAction::Kill => {
                    self.kill_app(app_run, ExitReason::Closed);
                    continue;
                }
            };
            if let Some(entry) = self.apps.get_mut(&app_run) {
                entry.pending_events.push(event);
                let _ = flush_app_channel(self.ep, app_run, entry);
            }
        }
    }

    fn apply_weight(&self, app_run: u64) {
        let Some(entry) = self.apps.get(&app_run) else {
            return;
        };
        let own = entry.launch.weight;
        let low = entry.life.is_low();
        let weight = if low { own.min(BACKGROUND_WEIGHT) } else { own };
        if let Some(process) = self.process_of(Who::App(app_run)) {
            process.note_weight(weight);
            self.orders.send(Order::Weight(Arc::clone(process)));
            self.tell(Work::KeepWeight(Arc::clone(process)));
        }
    }

    /// End the frozen app that nobody has seen for longest.
    fn free_memory(&mut self) {
        let apps = self.apps.iter().map(|(&id, a)| (id, &a.life));
        if let Some(app_run) = longest_hidden(apps) {
            self.kill_app(app_run, ExitReason::MemoryNeeded);
        }
    }

    /// The kernel reports a quick shortage too late, so look at moments when one is likely.
    fn free_memory_if_very_low(&mut self) {
        if (self.management.as_ref()).is_some_and(|m| m.memory.is_very_low()) {
            self.free_memory();
        }
    }

    /// The kernel has something to watch only while there is an app to end.
    fn watch_memory(&mut self) {
        let frozen = |a: &AppChEntry| a.life.phase() == AppPhase::Frozen;
        let any = self.apps.values().any(frozen);
        if let Some(management) = &mut self.management
            && let Some(fd) = management.memory.watch(any)
        {
            let events = libc::EPOLLPRI as u32;
            if let Err(e) = epoll_ctl_add(self.ep, fd, MEMORY_TOKEN, events) {
                eprintln!("frt-broker: watching the memory pressure: {e}");
            }
        }
    }

    fn set_frozen(&self, app_run: u64, frozen: bool) {
        if let Some(process) = self.process_of(Who::App(app_run)) {
            let order = Order::Freeze(Arc::clone(process), frozen);
            self.orders.send(order);
        }
    }

    /// Without waiting for its end.
    fn kill_app(&mut self, app_run: u64, reason: ExitReason) {
        let who = Who::App(app_run);
        if let Some(process) = self.process_of(who) {
            kill(&self.orders, process, reason);
        }
        self.close(who);
    }

    /// Freeze and end the apps whose time is over, and close channels that have failed.
    fn tick_apps(&mut self, now: Instant) {
        // Nobody else notices a full queue of a frozen app.
        let broken = self.apps.iter().filter(|(_, a)| a.state.is_closed());
        let broken: Vec<_> = broken.map(|(&id, _)| id).collect();
        for id in broken {
            self.close(Who::App(id));
        }
        let due = |a: &AppChEntry| a.life.next_due().is_some_and(|t| t <= now);
        let due: Vec<_> = (self.apps.iter().filter(|(_, a)| due(a)))
            .map(|(&id, _)| id)
            .collect();
        for id in due {
            let actions = self.apps.get_mut(&id).unwrap().life.tick(now);
            self.act_app(id, actions);
        }
        self.watch_memory();
        let running = (self.watched.values()).any(|w| matches!(w.who, Who::App(_)));
        if let Some((_, reply)) = self
            .apps_end
            .take_if(|(until, _)| !running || *until <= now)
        {
            let _ = reply.send(Ok(()));
        }
    }

    fn change(&mut self, launch: u64, phase: AppPhase, reason: Option<ExitReason>) {
        let status = AppStatus { phase, reason };
        if self.statuses.insert(launch, status) != Some(status) {
            self.events.changed(launch, status);
        }
    }

    fn run_of(&self, launch: u64) -> Option<u64> {
        match self.active.get(&launch)?.run {
            AppRun::Process(run) => Some(run),
            _ => None,
        }
    }

    fn restarting(&self, launch: u64) -> bool {
        self.active
            .get(&launch)
            .is_some_and(|a| a.run == AppRun::Restarting)
    }

    fn restart(&mut self, launch: u64) {
        self.active.get_mut(&launch).unwrap().run = AppRun::Restarting;
        self.change(launch, AppPhase::Starting, None);
        self.tell(Work::Restart(launch));
    }

    fn finish_app(&mut self, launch: u64, reason: ExitReason) {
        self.active.remove(&launch);
        self.change(launch, AppPhase::Stopped, Some(reason));
        self.tell(Work::ForgetLaunch(launch));
    }

    fn app_ended(&mut self, run: u64, reason: ExitReason) {
        let Some((&launch, app)) = self
            .active
            .iter()
            .find(|(_, a)| a.run == AppRun::Process(run))
        else {
            return;
        };
        if reason != ExitReason::Crashed || self.management.is_none() {
            self.finish_app(launch, reason);
            return;
        }
        let holder = app.holder;
        let now = (self.times.crash_clock)();
        let restart =
            self.crashes
                .entry(holder)
                .or_default()
                .crashed(now, app.visible, app.background);
        self.change(launch, AppPhase::Stopped, Some(reason));
        match restart {
            Restart::Now => self.restart(launch),
            Restart::WhenShown => self.active.get_mut(&launch).unwrap().run = AppRun::WhenShown,
            Restart::StayClosed => {
                self.finish_app(launch, reason);
                // The lockout belongs to the app, including its other pending restarts.
                let pending: Vec<_> = self
                    .active
                    .iter()
                    .filter(|(_, a)| a.holder == holder && !matches!(a.run, AppRun::Process(_)))
                    .map(|(&id, _)| id)
                    .collect();
                for id in pending {
                    self.finish_app(id, reason);
                }
            }
        }
    }

    fn set_visible(&mut self, launch: u64, visible: bool) -> io::Result<()> {
        let app = self
            .active
            .get_mut(&launch)
            .ok_or_else(|| io::Error::other("the app is not running"))?;
        app.visible = visible;
        match app.run {
            AppRun::Process(run) => {
                if let Some(entry) = self.apps.get_mut(&run) {
                    let actions = entry.life.set_visible(visible, Instant::now());
                    self.act_app(run, actions);
                }
            }
            AppRun::WhenShown if visible => self.restart(launch),
            _ => {}
        }
        Ok(())
    }

    fn stop_app(&mut self, launch: u64, reason: ExitReason, now: Instant) -> bool {
        let Some(app) = self.active.get(&launch) else {
            return false;
        };
        let AppRun::Process(run) = app.run else {
            let restarting = app.run == AppRun::Restarting;
            self.finish_app(launch, reason);
            return restarting;
        };
        if reason == ExitReason::Closed
            && let Some(entry) = self.apps.get_mut(&run)
        {
            let actions = entry.life.stop(now);
            self.act_app(run, actions);
        } else {
            self.kill_app(run, reason);
        }
        false
    }

    /// Returns `false` for the last command.
    fn command(&mut self, cmd: ControlCmd) -> bool {
        match cmd {
            ControlCmd::Attach {
                endpoint,
                process,
                socket,
                listener,
                reply,
            } => {
                let _ = reply.send(self.attach(endpoint, process, socket, listener));
            }
            ControlCmd::Rpc {
                index,
                method,
                bytes,
                handles,
                reply,
            } => {
                let Some(entry) = self.stores.get_mut(&index) else {
                    let _ = reply.send(Err(io::Error::other("store offline")));
                    return true;
                };
                match entry.state.start_call(method, false, 0, &bytes, handles) {
                    Ok(id) if flush_store_channel(self.ep, index, entry) => {
                        entry.management.insert(id, (method, reply));
                    }
                    _ => {
                        let _ = reply.send(Err(io::Error::other("cannot send store call")));
                    }
                }
                self.note_use(index, Instant::now());
            }
            ControlCmd::Publish {
                grants: next,
                reply,
            } => {
                let outcome = self.grants.publish(*next);
                self.notify_revoked(&outcome);
                self.recheck_waiting();
                self.sync_timer(true);
                let _ = reply.send(Ok(()));
            }
            ControlCmd::Notify(outcome) => self.notify_revoked(&outcome),
            ControlCmd::NeedStore { db, number } => {
                let now = Instant::now();
                let until = now + self.times.command;
                self.need_store(db, Waiter::Worker(number), until, now);
            }
            ControlCmd::StoreReady { db, run } => {
                let now = Instant::now();
                if let Some(life) = self.lives.get_mut(&db) {
                    let actions = life.ready(run, now);
                    self.act(db, actions);
                    self.note_use(run, now);
                    self.sync_store_ready(db, run, now);
                }
            }
            ControlCmd::StoreFailed { db, run, reason } => {
                if let Some(life) = self.lives.get_mut(&db) {
                    let actions = life.failed(run, reason);
                    self.act(db, actions);
                    if !self.kill_store(run) {
                        self.store_ended(run, "");
                    }
                }
            }
            ControlCmd::SyncFailed { run, reason } => self.sync_failed(run, reason),
            ControlCmd::SyncStatus { reply } => {
                let _ = reply.send(Ok(self.sync_status()));
            }
            ControlCmd::SetNetwork(network) => self.set_network(network),
            ControlCmd::SetPower(power) => self.set_power(power),
            ControlCmd::Pair { number, order } => self.pair(number, order),
            ControlCmd::SpacesChanged => self.sync_changed(Instant::now()),
            ControlCmd::Addresses { until, reply } => self.ask_addresses(until, reply),
            ControlCmd::Serving { db, reply } => {
                let life = self.lives.get(&db);
                let running = life.filter(|l| l.phase() == Phase::Running);
                let _ = reply.send(Ok(running.map(StoreLife::run)));
                // It may never have closed the channels of its apps.
                if let Some(run) = life.filter(|l| l.is_lost()).map(StoreLife::run) {
                    self.kill_store(run);
                }
            }
            ControlCmd::DiscardStore { run } => {
                self.kill_store(run);
            }
            ControlCmd::Forget { db, reply } => {
                self.sync_forget(db);
                if let Some(mut life) = self.lives.remove(&db) {
                    let waiting = life.withdraw(|_| true);
                    self.act(db, waiting.into_iter().map(Action::Refuse).collect());
                    self.kill_store(life.run());
                }
                let _ = reply.send(Ok(()));
            }
            ControlCmd::StoreStatus { db, reply } => {
                let _ = reply.send(Ok(sync::status(self.lives.get(&db))));
            }
            ControlCmd::SetWeight { app, weight, reply } => {
                let mut runs = Vec::new();
                for (&app_run, entry) in &mut self.apps {
                    if entry.launch.holder == app {
                        entry.launch.weight = weight;
                        runs.push(app_run);
                    }
                }
                for app_run in runs {
                    self.apply_weight(app_run);
                }
                let _ = reply.send(Ok(()));
            }
            ControlCmd::SetVisible {
                launch,
                visible,
                reply,
            } => {
                let _ = reply.send(self.set_visible(launch, visible));
            }
            ControlCmd::SendToApp { launch, event } => {
                if let Some(run) = self.run_of(launch)
                    && let Some(entry) = self.apps.get_mut(&run)
                {
                    entry.pending_events.push(*event);
                    let _ = flush_app_channel(self.ep, run, entry);
                }
            }
            ControlCmd::StopApp {
                launch,
                reason,
                reply,
            } => {
                let pending = self.stop_app(launch, reason, Instant::now());
                let _ = reply.send(Ok(pending));
            }
            ControlCmd::StopApps { reply } => {
                let now = Instant::now();
                let apps: Vec<_> = self.active.keys().copied().collect();
                for launch in apps {
                    self.stop_app(launch, ExitReason::Closed, now);
                }
                self.apps_end = Some((now + self.times.app_save, reply));
            }
            ControlCmd::Restarting { launch, reply } => {
                let _ = reply.send(Ok(self.restarting(launch)));
            }
            ControlCmd::RestartFailed(launch) => {
                if self.restarting(launch) {
                    self.finish_app(launch, ExitReason::Crashed);
                }
            }
            ControlCmd::AppStatus { launch, reply } => {
                let _ = reply.send(Ok(self.statuses.get(&launch).copied()));
            }
            ControlCmd::AppStatuses { reply } => {
                let _ = reply.send(Ok(self.statuses.clone()));
            }
            ControlCmd::Running { app, reply } => {
                let launches = self.apps.values().map(|it| &it.launch);
                let launches = launches.filter(|it| it.holder == app);
                let mut packages: Vec<_> = launches.map(|it| it.package_hash).collect();
                packages.sort_unstable();
                packages.dedup();
                let _ = reply.send(Ok(packages));
            }
            ControlCmd::PackageHash { id, reply } => {
                let entry = self.run_of(id).and_then(|run| self.apps.get(&run));
                let _ = reply.send(Ok(entry.map(|app| app.launch.package_hash)));
            }
            ControlCmd::GetAppStats { app_id, reply } => {
                send_reply(&reply, self.refused(&ListenerOwner::App(app_id)));
            }
            ControlCmd::GetStoreStats { name, reply } => {
                send_reply(&reply, self.refused(&ListenerOwner::Store(name)));
            }
            ControlCmd::GetSyncStats { reply } => {
                send_reply(&reply, self.refused(&ListenerOwner::Sync));
            }
            ControlCmd::RevokeGrant { grant_id, reply } => {
                let outcome = self.grants.revoke(grant_id);
                if !outcome.is_empty() {
                    if self.management.is_none() {
                        self.notify_revoked(&outcome);
                    }
                    self.recheck_waiting();
                    self.sync_timer(false);
                }
                send_reply(&reply, outcome);
            }
            ControlCmd::HasActiveGrant {
                app_id,
                db_id,
                reply,
            } => {
                let grant = (self.grants).active_database_grant(app_id, &db_id, now_unix_secs());
                send_reply(&reply, grant.is_some());
            }
            ControlCmd::TimerArmedSecs { reply } => {
                send_reply(&reply, self.timer.armed_unix_secs());
            }
            ControlCmd::TimerKernelRemaining { reply } => {
                send_reply(&reply, self.timer.kernel_remaining().ok().flatten());
            }
            ControlCmd::OpenChannelCount { reply } => {
                send_reply(&reply, self.grants.open_channel_count());
            }
            ControlCmd::Shutdown => return false,
        }
        true
    }

    fn refused(&self, owner: &ListenerOwner) -> Option<AppRefusedStats> {
        let l = self.listeners.values().find(|l| l.owner == *owner)?;
        Some(AppRefusedStats {
            total: l.tracker.total(),
            distinct_count: l.tracker.distinct_count(),
            counts: l.tracker.counts().clone(),
            warned_distinct: l.tracker.warned_distinct(),
            stopped_for_flood: l.stopped_for_flood,
        })
    }

    fn app_event(&mut self, id: u64, mask: u32, now: Instant) {
        // Read before handling EPOLLHUP/EPOLLRDHUP so final messages arrive.
        let left = match mask & libc::EPOLLIN as u32 {
            0 => Left::Nothing,
            _ => self.read_app(id, MAX_FRAMES_PER_ROUND, now),
        };
        let open = left.goes_on(mask)
            && (mask & libc::EPOLLOUT as u32 == 0
                || self
                    .apps
                    .get_mut(&id)
                    .is_none_or(|e| flush_app_channel(self.ep, id, e)));
        if !open {
            self.close(Who::App(id));
        }
    }

    /// Handle what has arrived, but no more than `limit` messages.
    fn read_app(&mut self, id: u64, limit: usize, now: Instant) -> Left {
        for _ in 0..limit {
            let Some(entry) = self.apps.get_mut(&id) else {
                return Left::Nothing;
            };
            match receive(&entry.socket, &mut entry.state, &mut self.recv_buf, now) {
                Incoming::Event(ProtocolEvent::IncomingCall {
                    call_id,
                    method,
                    payload,
                    handles,
                    ..
                }) => self.broker_call(id, call_id, method, &payload, handles, now),
                Incoming::Event(ProtocolEvent::HandshakeComplete { .. }) => {
                    let actions = entry.life.connected(now);
                    self.act_app(id, actions);
                }
                // Apps have nothing to report to the broker.
                Incoming::Event(ProtocolEvent::Event { .. }) => return Left::Broken,
                Incoming::Event(_) => {}
                Incoming::Empty => return Left::Nothing,
                Incoming::Broken => return Left::Broken,
            }
            if let Some(entry) = self.apps.get_mut(&id)
                && !flush_app_channel(self.ep, id, entry)
            {
                return Left::Broken;
            }
        }
        Left::More
    }

    fn store_event(&mut self, id: u64, mask: u32, now: Instant) {
        let left = match mask & libc::EPOLLIN as u32 {
            0 => Left::Nothing,
            _ => self.read_store(id, MAX_FRAMES_PER_ROUND, now),
        };
        let open = left.goes_on(mask)
            && (mask & libc::EPOLLOUT as u32 == 0
                || self
                    .stores
                    .get_mut(&id)
                    .is_none_or(|e| flush_store_channel(self.ep, id, e)));
        if !open {
            self.close(Who::Store(id));
        }
        self.note_use(id, now);
    }

    /// See [`Self::read_app`].
    fn read_store(&mut self, id: u64, limit: usize, now: Instant) -> Left {
        for _ in 0..limit {
            let Some(entry) = self.stores.get_mut(&id) else {
                return Left::Nothing;
            };
            match receive(&entry.socket, &mut entry.state, &mut self.recv_buf, now) {
                Incoming::Event(ProtocolEvent::ReplyFinal {
                    call_id,
                    payload,
                    handles,
                }) => self.store_reply(id, call_id, Ok((payload, handles))),
                Incoming::Event(ProtocolEvent::ReplyError { call_id, error }) => {
                    self.store_reply(id, call_id, Err(error));
                }
                Incoming::Event(ProtocolEvent::Event {
                    event_id,
                    payload,
                    handles,
                }) => {
                    use crate::proto::store_control::Event;
                    let event = Event::decode(1, event_id, &payload, handles);
                    match (entry.db_id, event) {
                        (Some(db), Ok(Event::ChannelClosed { number })) => {
                            self.grants.remove_channel(db, number);
                        }
                        (Some(db), Ok(event)) => self.store_says(db, id, event, now),
                        _ => {}
                    }
                }
                Incoming::Event(_) => {}
                Incoming::Empty => return Left::Nothing,
                Incoming::Broken => return Left::Broken,
            }
            if let Some(entry) = self.stores.get_mut(&id)
                && !flush_store_channel(self.ep, id, entry)
            {
                return Left::Broken;
            }
        }
        Left::More
    }

    /// Forget a channel, and give its process some time to end by itself.
    fn close(&mut self, who: Who) {
        let grace = match who {
            Who::Sync(run) => {
                if !self.sync.as_ref().is_some_and(|sync| sync.has_channel(run)) {
                    return;
                }
                self.sync_closed(run);
                self.times.app_end
            }
            Who::App(id) => {
                let Some(mut entry) = self.apps.remove(&id) else {
                    return;
                };
                epoll_del(self.ep, entry.socket.as_raw_fd());
                entry.state.close(CloseReason::PeerClosed);
                let own = |w: &Waiter| matches!(w, Waiter::App { app_run, .. } if *app_run == id);
                for life in self.lives.values_mut() {
                    life.withdraw(own);
                }
                // A late AddApp must neither reach the replacement nor restart a dead store.
                let mut changed = Vec::new();
                for (&run, store) in &mut self.stores {
                    let before = store.pending.len();
                    store.pending.retain(|_, p| p.app_run != id);
                    if store.pending.len() != before {
                        changed.push(run);
                    }
                }
                for run in changed {
                    self.note_use(run, Instant::now());
                }
                self.change(entry.launch.id, AppPhase::Stopping, None);
                let holder = entry.launch.holder;
                // The app itself has closed only when none of its processes is left.
                if self.apps.values().all(|a| a.launch.holder != holder) {
                    let outcome = self.grants.revoke_app_closes(holder);
                    if !outcome.is_empty() {
                        self.expired(outcome);
                        self.sync_timer(false);
                    }
                }
                // A frozen app could not end by itself.
                if entry.life.phase() == AppPhase::Frozen {
                    self.set_frozen(id, false);
                }
                // Closing the channel gives a stopping app no more time.
                let stopping = entry.life.phase() == AppPhase::Stopping;
                let left = entry.life.next_due().filter(|_| stopping);
                left.map_or(self.times.app_end, |due| {
                    due.saturating_duration_since(Instant::now())
                })
            }
            Who::Store(id) => {
                let Some(mut entry) = self.stores.remove(&id) else {
                    return;
                };
                epoll_del(self.ep, entry.socket.as_raw_fd());
                entry.state.close(CloseReason::PeerClosed);
                if let Some(db) = entry.db_id {
                    self.store_by_db_id.remove(&db);
                    // A database has only one store at a time, so all channels were from this one.
                    self.grants.forget_store(db);
                    let now = Instant::now();
                    if let Some(life) = self.lives.get_mut(&db) {
                        let actions = life.closed(id, now);
                        self.act(db, actions);
                    }
                    self.sync_store_closed(db, id);
                    for (_, p) in entry.pending.drain() {
                        if self.management.is_some() {
                            let who = Waiter::App {
                                app_run: p.app_run,
                                call: p.app_call_id,
                                grant: p.grant_id,
                                until: p.until,
                            };
                            self.need_store(db, who, p.until, now);
                        } else {
                            self.deny(p.app_run, p.app_call_id);
                        }
                    }
                }
                self.times.store_end
            }
        };
        if let Some(watched) = self.watched.values_mut().find(|w| w.who == who) {
            watched.kill_at = Some(Instant::now() + grace);
        }
    }

    fn process_ended(&mut self, id: u64, now: Instant) {
        let Some(watched) = self.watched.remove(&id) else {
            return;
        };
        epoll_del(self.ep, watched.pidfd.as_raw_fd());
        // The last messages of a process still count.
        match watched.who {
            Who::App(id) => self.read_app(id, MAX_LAST_FRAMES, now),
            Who::Store(id) => self.read_store(id, MAX_LAST_FRAMES, now),
            Who::Sync(id) => self.read_sync(id, MAX_LAST_FRAMES, now),
        };
        self.close(watched.who);
        if let Some(listener) = watched.listener {
            self.close_listener(listener);
        }
        self.clean(&watched.process);
        let exit = watched.process.exit();
        match watched.who {
            Who::Store(run) => self.store_ended(run, &why_ended(exit)),
            Who::Sync(run) => self.sync_ended(run, &why_ended(exit)),
            Who::App(run) => self.app_ended(run, exit.map_or(ExitReason::Closed, |e| e.reason)),
        }
    }

    fn listener_event(&mut self, id: u64, mask: u32, now: Instant) {
        let Some(entry) = self.listeners.get_mut(&id) else {
            return;
        };
        let Some(listener) = &entry.listener else {
            return;
        };
        let mut close = mask & (libc::EPOLLHUP | libc::EPOLLERR) as u32 != 0;
        if mask & libc::EPOLLIN as u32 != 0 {
            match listener.drain_and_deny(&mut entry.tracker, now, MAX_NOTIFS_PER_TICK) {
                Ok(outcome) => {
                    if outcome.warn_distinct {
                        eprintln!(
                            "frt-broker: warning: {:?} tried {} distinct refused syscalls ({:?})",
                            entry.owner,
                            entry.tracker.distinct_count(),
                            entry
                                .tracker
                                .counts()
                                .keys()
                                .map(|&nr| (nr, syscall_name(nr)))
                                .collect::<Vec<_>>()
                        );
                    }
                    if outcome.flood_exceeded {
                        entry.stopped_for_flood = true;
                        close = true;
                        if let ListenerOwner::App(app) = entry.owner
                            && let Some(run) = self.run_of(app)
                        {
                            self.kill_app(run, ExitReason::Flooded);
                        }
                    }
                }
                Err(_) => close = true,
            }
        }
        if close {
            self.close_listener(id);
        }
    }

    fn deny(&mut self, app_run: u64, call_id: u32) {
        self.answer(app_run, call_id, BrokerRequestDatabaseReply::Denied);
    }

    fn answer(&mut self, app_run: u64, call_id: u32, reply: BrokerRequestDatabaseReply) {
        let Some(entry) = self.apps.get_mut(&app_run) else {
            return;
        };
        let ver = entry.state.negotiated_version().unwrap_or(1);
        let reply = BrokerReply::RequestDatabase(reply);
        if let Ok((_method, bytes, handles)) = reply.encode(ver) {
            let _ = entry.state.send_reply_final(call_id, &bytes, handles);
            let _ = flush_app_channel(self.ep, app_run, entry);
        }
    }

    fn broker_call(
        &mut self,
        app_run: u64,
        call_id: u32,
        method: u16,
        payload: &[u8],
        handles: HandleSet,
        now: Instant,
    ) {
        let Some(entry) = self.apps.get_mut(&app_run) else {
            return;
        };
        let ver = entry.state.negotiated_version().unwrap_or(1);
        match BrokerCall::decode(ver, method, payload, handles) {
            Ok(BrokerCall::RequestDatabase { name }) => {
                let denied = self
                    .request_database(app_run, call_id, &name, now)
                    .is_none();
                if denied {
                    self.deny(app_run, call_id);
                }
                if let Some(step) = self.management.as_ref().and_then(|m| m.steps.as_ref()) {
                    step(if denied {
                        "database denied"
                    } else {
                        "database requested"
                    });
                }
            }
            Ok(BrokerCall::Ready { number }) => {
                let reply = BrokerReply::Ready;
                if let Ok((_method, bytes, handles)) = reply.encode(ver) {
                    let _ = entry.state.send_reply_final(call_id, &bytes, handles);
                    let _ = flush_app_channel(self.ep, app_run, entry);
                }
                let actions = entry.life.ready(number);
                self.act_app(app_run, actions);
            }
            Err(_) => {
                let _ = entry.state.send_reply_error(call_id, Error::Invalid);
                let _ = flush_app_channel(self.ep, app_run, entry);
            }
        }
    }

    /// `None` if the app has no right to this database. Nothing starts then.
    fn request_database(
        &mut self,
        app_run: u64,
        call_id: u32,
        name: &str,
        received: Instant,
    ) -> Option<()> {
        self.expire_due_grants();
        let now = now_unix_secs();
        let launch = &self.apps.get(&app_run)?.launch;
        let own = launch.names.get(name).and_then(|&db_id| {
            let grant = (self.grants).active_database_grant(launch.holder, &db_id, now)?;
            Some((grant.id, db_id))
        });
        let (grant_id, db_id) = own.or_else(|| {
            let grant = (self.grants).find_passed_on_by_name(launch.holder, name, now)?;
            let GrantObject::Database(db_id) = grant.object;
            Some((grant.id, db_id))
        })?;
        // The same moment at which the call itself expires.
        let until = received + self.times.call;
        if self.management.is_some() {
            let who = Waiter::App {
                app_run,
                call: call_id,
                grant: grant_id,
                until,
            };
            self.need_store(db_id, who, until, received);
            return Some(());
        }
        let index = *self.store_by_db_id.get(&db_id)?;
        self.add_channel(index, db_id, app_run, call_id, grant_id, until)
    }

    /// Ask the store to serve a new channel. `None` if the app must not get one.
    fn add_channel(
        &mut self,
        index: u64,
        db_id: DatabaseId,
        app_run: u64,
        call_id: u32,
        grant_id: GrantId,
        until: Instant,
    ) -> Option<()> {
        if !self.grants.is_active(grant_id, now_unix_secs()) {
            return None;
        }
        let launch = &self.apps.get(&app_run)?.launch;
        let (holder, package) = (launch.holder, launch.package_hash);

        // Direct `service_to_app` channels (`SO_PASSRIGHTS = 0` on the store end!). The sandbox of the
        // store does not let it make the second one itself.
        let (store_sock, app_sock) = ChannelPair::service_to_app().ok()?;
        let (store_live, app_live) = ChannelPair::service_to_app().ok()?;
        let channel = ChannelFd::from_received(store_sock.into_owned_fd()).ok()?;
        let live = ChannelFd::from_received(store_live.into_owned_fd()).ok()?;
        let channel_number = self.grants.next_channel_number();
        let call = StoreControlCall::AddApp {
            grant_id,
            number: channel_number,
            app_id: holder,
            run: app_run,
            package,
            channel,
            live,
        };
        let (method, payload, handles) = call.encode(1).ok()?;
        let store = self.stores.get_mut(&index)?;
        let id = (store.state)
            .start_call(method, false, 0, &payload, handles)
            .ok()?;
        store.pending.insert(
            id,
            PendingDbGrant {
                app_run,
                app_call_id: call_id,
                grant_id,
                db_id,
                until,
                channel_number,
                app_ends: [app_sock, app_live],
            },
        );
        let _ = flush_store_channel(self.ep, index, store);
        self.note_use(index, Instant::now());
        if let Some(step) = self.management.as_ref().and_then(|m| m.steps.as_ref()) {
            step("AddApp sent");
        }
        Some(())
    }

    fn store_reply(
        &mut self,
        index: u64,
        call_id: u32,
        result: Result<(Vec<u8>, HandleSet), Error>,
    ) {
        let Some(store) = self.stores.get_mut(&index) else {
            return;
        };
        if let Some((method, reply)) = store.management.remove(&call_id) {
            let decoded = result
                .map_err(|e| io::Error::other(format!("store RPC: {e:?}")))
                .and_then(|(bytes, handles)| {
                    StoreControlReply::decode(1, method, &bytes, handles).map_err(io::Error::other)
                });
            let _ = reply.send(decoded);
            return;
        }
        let Some(pending) = store.pending.remove(&call_id) else {
            return;
        };
        let (app_run, app_call_id) = (pending.app_run, pending.app_call_id);
        let added = result.is_ok_and(|(payload, handles)| {
            let method = crate::proto::store_control::METHOD_ADD_APP;
            matches!(
                StoreControlReply::decode(1, method, &payload, handles),
                Ok(StoreControlReply::AddApp(StoreControlAddAppReply::Ok))
            )
        });
        if !added || self.grant_channel(pending).is_none() {
            self.deny(app_run, app_call_id);
        }
    }

    /// Hand out the app's end of a channel that the store has accepted. `None` if the app must not
    /// get it.
    fn grant_channel(&mut self, pending: PendingDbGrant) -> Option<()> {
        // Re-check grant liveness after the store replied (guards against concurrent revocation).
        self.expire_due_grants();
        let now = now_unix_secs();
        if !self.grants.is_active(pending.grant_id, now) {
            return None;
        }
        let entry = self.apps.get_mut(&pending.app_run)?;
        let ends = pending.app_ends;
        let [channel, live] = ends.map(|end| ChannelFd::from_received(end.into_owned_fd()));
        let (channel, live) = (channel.ok()?, live.ok()?);
        let ver = entry.state.negotiated_version().unwrap_or(1);
        let reply =
            BrokerReply::RequestDatabase(BrokerRequestDatabaseReply::Granted { channel, live });
        let (_method, bytes, handles) = reply.encode(ver).ok()?;
        if entry
            .state
            .send_reply_final(pending.app_call_id, &bytes, handles)
            .is_err()
            || !flush_app_channel(self.ep, pending.app_run, entry)
        {
            // The channel is broken. Its event closes it.
            return Some(());
        }
        let recorded = self.grants.record_channel(
            pending.grant_id,
            pending.db_id,
            pending.channel_number,
            now,
        );
        if let Ok(Some(once)) = recorded {
            self.expired(once);
            self.sync_timer(false);
        }
        Some(())
    }
}

fn why_ended(exit: Option<Exit>) -> String {
    match exit {
        Some(e) if e.status.code() == Some(crate::store_host::REOPEN_EXIT_CODE) => {
            "it asked to be opened again".into()
        }
        Some(e) => format!("{:?}, {}", e.reason, e.status),
        None => "its process is gone".into(),
    }
}

fn send_reply<T>(cell: &Arc<(Mutex<Option<T>>, Condvar)>, value: T) {
    let (lock, cv) = &**cell;
    *lock.lock().unwrap() = Some(value);
    cv.notify_all();
}
