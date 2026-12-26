//! Single-threaded `epoll` loop multiplexing all `Broker` IPC channels, `StoreControl` channels,
//! `SECCOMP_RET_USER_NOTIF` listener FDs, and one `CLOCK_REALTIME` `timerfd` for grant expiry.
//!
//! - Uses `epoll_wait(..., -1)` when idle -> 0 wakeups and 0 ns CPU while idle (even when a
//!   future `Date` grant has armed `timerfd`).
//! - Authorizes every request solely through [`GrantTable`] (D9).
//! - Bounds refused-syscall draining to `MAX_NOTIFS_PER_TICK` per pass and stops flooders off the
//!   `epoll` thread so a hostile app looping disallowed syscalls cannot starve honest apps.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use frt_ipc::handle::{ChannelFd, Handle, HandleSet};
use frt_ipc::socket::RecvBorrow;
use frt_ipc::{ChannelMode, ChannelPair, ChannelState, CloseReason, Error, ProtocolEvent, Socket};
use frt_sandbox::listener::{SeccompListener, SyscallTracker};
use frt_sandbox::profiles::syscall_name;

use crate::grants::{
    AppId, ChannelNumber, DatabaseId, ExpiryTimer, GrantId, GrantTable, RevokeOutcome,
    now_unix_secs, synthetic_fixed_db_id,
};
use crate::process::{ProcessTable, stop_flooder_async};
use crate::proto::broker::{
    Call as BrokerCall, Event as BrokerEvent, Reply as BrokerReply, VERSION as BROKER_VERSION,
};
use crate::proto::store_control::{Call as StoreControlCall, Reply as StoreControlReply};
use crate::proto::{BrokerRequestDatabaseReply, GrantObject, StoreControlAddAppReply};

/// Upper bound on notifications drained from one listener FD per `epoll_wait` tick so a flooding
/// app can never monopolize the broker thread before honest IPC channels are serviced.
const MAX_NOTIFS_PER_TICK: usize = 4;

const WAKE_TOKEN: u64 = 0;
const TIMER_TOKEN: u64 = 1;

// Encode epoll token kinds in the top 2 bits of u64.
const KIND_SHIFT: u32 = 62;
const KIND_APP_CH: u64 = 1 << KIND_SHIFT;
const KIND_STORE_CH: u64 = 2 << KIND_SHIFT;
const KIND_LISTENER: u64 = 3 << KIND_SHIFT;
const ID_MASK: u64 = (1 << KIND_SHIFT) - 1;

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
    pub id: u64,
    pub holder: AppId,
    pub package_hash: [u8; 32],
    pub names: HashMap<String, DatabaseId>,
}

enum Endpoint {
    Store { index: u64, db: Option<DatabaseId> },
    App(Launch),
}

/// Nonblocking commands into the loop. Only the management thread waits on a store.
pub(crate) struct LoopControl(Arc<SharedControl>);

impl LoopControl {
    fn request<T>(&self, cmd: impl FnOnce(Response<T>) -> ControlCmd) -> io::Result<T> {
        let (tx, rx) = std::sync::mpsc::channel();
        self.0.push(cmd(tx));
        rx.recv_timeout(Duration::from_secs(5))
            .map_err(|e| match e {
                std::sync::mpsc::RecvTimeoutError::Timeout => io::Error::new(
                    io::ErrorKind::TimedOut,
                    "store did not confirm within 5 seconds",
                ),
                _ => io::Error::other("broker or store channel closed"),
            })?
    }

    pub fn package_hash(&self, id: u64) -> io::Result<Option<[u8; 32]>> {
        self.request(|reply| ControlCmd::PackageHash { id, reply })
    }

    pub fn attach_store(
        &self,
        index: u64,
        db: Option<DatabaseId>,
        socket: Socket,
        listener: SeccompListener,
    ) -> io::Result<()> {
        self.request(|reply| ControlCmd::Attach {
            endpoint: Endpoint::Store { index, db },
            socket,
            listener,
            reply,
        })
    }
    pub fn attach_app(
        &self,
        launch: Launch,
        socket: Socket,
        listener: SeccompListener,
    ) -> io::Result<()> {
        self.request(|reply| ControlCmd::Attach {
            endpoint: Endpoint::App(launch),
            socket,
            listener,
            reply,
        })
    }

    pub fn rpc(&self, index: u64, call: StoreControlCall) -> io::Result<StoreControlReply> {
        let (method, bytes, handles) = call
            .encode(1)
            .map_err(|e| io::Error::other(format!("store call: {e:?}")))?;
        self.request(|reply| ControlCmd::Rpc {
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
}

type Management = Option<std::sync::mpsc::Sender<crate::install::Work>>;

enum ControlCmd {
    Attach {
        endpoint: Endpoint,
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
    wake_fd: RawFd,
    cmds: Mutex<VecDeque<ControlCmd>>,
    tid: AtomicI32,
}

impl SharedControl {
    fn push(&self, cmd: ControlCmd) {
        self.cmds.lock().unwrap().push_back(cmd);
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
        Self::spawn_managed(initial, None)
    }

    pub(crate) fn control(&self) -> LoopControl {
        LoopControl(Arc::clone(&self.shared))
    }

    pub(crate) fn spawn_managed(
        initial: InitialBrokerState,
        management: Management,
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
            wake_fd: wakefd.as_raw_fd(),
            cmds: Mutex::new(VecDeque::new()),
            tid: AtomicI32::new(0),
        });
        let bg_shared = Arc::clone(&shared);
        let thread = thread::Builder::new()
            .name("frt-broker".into())
            .spawn(move || run_broker_loop(epfd, wakefd, timer, initial, bg_shared, management))?;

        Ok(Self {
            shared,
            thread: Some(thread),
        })
    }

    pub fn thread_tid(&self) -> Option<i32> {
        let t = self.shared.tid.load(Ordering::Acquire);
        (t > 0).then_some(t)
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
    /// emit `Broker::Revoked` to connected v2 holders, re-arm `timerfd`, and return the outcome.
    pub fn revoke_grant(&self, grant_id: GrantId) -> RevokeOutcome {
        self.shared
            .call(|reply| ControlCmd::RevokeGrant { grant_id, reply })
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
    fn new(launch: Launch, socket: Socket) -> Self {
        Self {
            launch,
            socket,
            pending_revocations: vec![],
            state: ChannelState::new(ChannelMode::ServiceToApp, BROKER_VERSION),
            epoll_out_armed: false,
        }
    }
}
struct AppChEntry {
    launch: Launch,
    // An app can already have received our Hello while its own is still in the epoll batch.
    pending_revocations: Vec<GrantId>,
    socket: Socket,
    state: ChannelState,
    epoll_out_armed: bool,
}

struct PendingDbGrant {
    launch_id: u64,
    app_call_id: u32,
    grant_id: GrantId,
    db_id: DatabaseId,
    channel_number: ChannelNumber,
    app_end: Option<Socket>,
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
    let mut ev = libc::epoll_event {
        events: events_mask(want_out),
        u64: token,
    };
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
        for grant in entry.pending_revocations.drain(..) {
            if ver >= 2
                && let Ok((id, payload, handles)) = (BrokerEvent::Revoked { grant }).encode(ver)
            {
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

fn notify_revoked_apps(epfd: RawFd, outcome: &RevokeOutcome, apps: &mut HashMap<u64, AppChEntry>) {
    for revoked in &outcome.revoked_grants {
        for (&launch, entry) in apps
            .iter_mut()
            .filter(|(_, a)| a.launch.holder == revoked.holder)
        {
            entry.pending_revocations.push(revoked.id);
            let _ = flush_app_channel(epfd, launch, entry);
        }
    }
}

fn expire(
    ep: RawFd,
    outcome: RevokeOutcome,
    apps: &mut HashMap<u64, AppChEntry>,
    management: &Management,
) {
    if outcome.is_empty() {
        return;
    }
    if let Some(worker) = management {
        let _ = worker.send(crate::install::Work::Expired(outcome));
    } else {
        notify_revoked_apps(ep, &outcome, apps);
    }
}

fn run_broker_loop(
    epfd: OwnedFd,
    wakefd: OwnedFd,
    mut timer: ExpiryTimer,
    initial: InitialBrokerState,
    shared: Arc<SharedControl>,
    management: Management,
) {
    let tid = unsafe { libc::syscall(libc::SYS_gettid) } as i32;
    shared.tid.store(tid, Ordering::Release);

    let ep = epfd.as_raw_fd();
    let processes = initial.processes;
    let mut grants = initial.grants;
    let mut db_name_map = initial.db_name_map;

    let mut apps: HashMap<u64, AppChEntry> = HashMap::new();
    let mut stores: HashMap<u64, StoreChEntry> = HashMap::new();
    let mut store_by_db_id: HashMap<DatabaseId, u64> = HashMap::new();
    let mut listeners: HashMap<u64, ListenerEntry> = HashMap::new();

    // Register store control channels and flush their initial `Hello`.
    for (idx, (name, socket)) in initial.store_channels.into_iter().enumerate() {
        let store_idx = (idx as u64) + 1;
        let db_id = *db_name_map
            .entry(name)
            .or_insert_with_key(|k| synthetic_fixed_db_id(k));
        let fd = socket.as_raw_fd();
        let mut entry = StoreChEntry::new(Some(db_id), socket);
        let _ = epoll_add(ep, fd, KIND_STORE_CH | (store_idx & ID_MASK), false);
        if flush_store_channel(ep, store_idx, &mut entry) {
            store_by_db_id.insert(db_id, store_idx);
            stores.insert(store_idx, entry);
        } else {
            epoll_del(ep, fd);
        }
    }

    // Register app broker channels (`Broker @2`; B1 clients negotiate version 1 automatically).
    for (app_id, socket) in initial.app_channels {
        let fd = socket.as_raw_fd();
        let mut entry = AppChEntry::new(
            Launch {
                id: app_id,
                holder: app_id,
                names: db_name_map.clone(),
                package_hash: [0; 32],
            },
            socket,
        );
        let _ = epoll_add(ep, fd, KIND_APP_CH | (app_id & ID_MASK), false);
        if flush_app_channel(ep, app_id, &mut entry) {
            apps.insert(app_id, entry);
        } else {
            epoll_del(ep, fd);
        }
    }

    // Register all seccomp listener FDs into the SAME epoll instance.
    for (idx, (owner, listener, tracker)) in initial.listeners.into_iter().enumerate() {
        let lid = (idx as u64) + 1;
        let _ = epoll_add(
            ep,
            listener.as_raw_fd(),
            KIND_LISTENER | (lid & ID_MASK),
            false,
        );
        listeners.insert(
            lid,
            ListenerEntry {
                owner,
                listener: Some(listener),
                tracker,
                stopped_for_flood: false,
            },
        );
    }

    // Expire any already-due `Date` grants and arm `timerfd` solely for the nearest future expiry.
    let mut next_listener = listeners.len() as u64;
    if let Ok(expired) = timer.sync_with_grants(&mut grants, now_unix_secs(), true) {
        expire(ep, expired, &mut apps, &management);
    }

    let mut recv_buf = Box::new([0u8; frt_ipc::MAX_MESSAGE_BYTES]);
    let mut events = [libc::epoll_event { events: 0, u64: 0 }; 64];

    'main: loop {
        // Compute nearest IPC call deadline across open channels; `-1` when idle (0 wakeups!).
        // Grant `Date` expiries are driven solely by `timerfd` in the kernel, never by polling.
        let now = Instant::now();
        let mut earliest: Option<Instant> = None;
        for entry in apps.values() {
            if let Some(d) = entry.state.next_deadline() {
                earliest = Some(earliest.map_or(d, |e| e.min(d)));
            }
        }
        for entry in stores.values() {
            if let Some(d) = entry.state.next_deadline() {
                earliest = Some(earliest.map_or(d, |e| e.min(d)));
            }
        }
        let timeout_ms: libc::c_int = match earliest {
            None => -1,
            Some(d) => d
                .saturating_duration_since(now)
                .as_millis()
                .min(i32::MAX as u128) as libc::c_int,
        };

        let n = loop {
            let rc = unsafe {
                libc::epoll_wait(ep, events.as_mut_ptr(), events.len() as i32, timeout_ms)
            };
            if rc < 0 {
                if io::Error::last_os_error().raw_os_error() == Some(libc::EINTR) {
                    continue;
                }
                break 'main;
            }
            break rc as usize;
        };

        let tick_now = Instant::now();

        // Service control commands, timerfd expiries, and honest IPC channels BEFORE seccomp
        // user-notif listeners so a flooding app can never delay honest Broker replies.
        for pass in 0..2u8 {
            for ev in events.iter().take(n) {
                let token = ev.u64;
                let mask = ev.events;
                let is_listener = token != WAKE_TOKEN
                    && token != TIMER_TOKEN
                    && (token & !ID_MASK) == KIND_LISTENER;
                if (pass == 0 && is_listener) || (pass == 1 && !is_listener) {
                    continue;
                }

                if token == WAKE_TOKEN {
                    drain_eventfd(wakefd.as_raw_fd());
                    let cmds: Vec<ControlCmd> = {
                        let mut q = shared.cmds.lock().unwrap();
                        q.drain(..).collect()
                    };
                    for cmd in cmds {
                        match cmd {
                            ControlCmd::Attach {
                                endpoint,
                                socket,
                                listener,
                                reply,
                            } => {
                                next_listener += 1;
                                let lid = next_listener;
                                let result = (|| {
                                    epoll_add(
                                        ep,
                                        listener.as_raw_fd(),
                                        KIND_LISTENER | lid,
                                        false,
                                    )?;
                                    let fd = socket.as_raw_fd();
                                    let owner = match endpoint {
                                        Endpoint::Store { index, db } => {
                                            epoll_add(ep, fd, KIND_STORE_CH | index, false)?;
                                            let mut entry = StoreChEntry::new(db, socket);
                                            if !flush_store_channel(ep, index, &mut entry) {
                                                return Err(io::Error::other(
                                                    "store handshake failed",
                                                ));
                                            }
                                            stores.insert(index, entry);
                                            if let Some(id) = db {
                                                store_by_db_id.insert(id, index);
                                                ListenerOwner::Store(frt_package::format_hex_32(
                                                    &id,
                                                ))
                                            } else {
                                                ListenerOwner::Store("checker".into())
                                            }
                                        }
                                        Endpoint::App(launch) => {
                                            let id = launch.id;
                                            epoll_add(ep, fd, KIND_APP_CH | id, false)?;
                                            let mut entry = AppChEntry::new(launch, socket);
                                            if !flush_app_channel(ep, id, &mut entry) {
                                                return Err(io::Error::other(
                                                    "app handshake failed",
                                                ));
                                            }
                                            apps.insert(id, entry);
                                            ListenerOwner::App(id)
                                        }
                                    };
                                    // Successive checkers share one diagnostics slot.
                                    if matches!(owner, ListenerOwner::Store(_)) {
                                        listeners.retain(|_, l| {
                                            l.owner != owner || l.listener.is_some()
                                        });
                                    }
                                    listeners.insert(
                                        lid,
                                        ListenerEntry {
                                            owner,
                                            listener: Some(listener),
                                            tracker: SyscallTracker::new(),
                                            stopped_for_flood: false,
                                        },
                                    );
                                    Ok(())
                                })();
                                let _ = reply.send(result);
                            }
                            ControlCmd::Rpc {
                                index,
                                method,
                                bytes,
                                handles,
                                reply,
                            } => {
                                let Some(entry) = stores.get_mut(&index) else {
                                    let _ = reply.send(Err(io::Error::other("store offline")));
                                    continue;
                                };
                                match entry.state.start_call(method, false, 0, &bytes, handles) {
                                    Ok(id) if flush_store_channel(ep, index, entry) => {
                                        entry.management.insert(id, (method, reply));
                                    }
                                    _ => {
                                        let _ = reply
                                            .send(Err(io::Error::other("cannot send store call")));
                                    }
                                }
                            }
                            ControlCmd::Publish {
                                grants: next,
                                reply,
                            } => {
                                let outcome = grants.publish(*next);
                                notify_revoked_apps(ep, &outcome, &mut apps);
                                let result = timer
                                    .sync_with_grants(&mut grants, now_unix_secs(), true)
                                    .map(|expired| expire(ep, expired, &mut apps, &management));
                                let _ = reply.send(result);
                            }
                            ControlCmd::Notify(outcome) => {
                                notify_revoked_apps(ep, &outcome, &mut apps)
                            }

                            ControlCmd::PackageHash { id, reply } => {
                                let _ = reply
                                    .send(Ok(apps.get(&id).map(|app| app.launch.package_hash)));
                            }
                            ControlCmd::GetAppStats { app_id, reply } => {
                                let target = ListenerOwner::App(app_id);
                                let stat =
                                    listeners.values().find(|l| l.owner == target).map(|l| {
                                        AppRefusedStats {
                                            total: l.tracker.total(),
                                            distinct_count: l.tracker.distinct_count(),
                                            counts: l.tracker.counts().clone(),
                                            warned_distinct: l.tracker.warned_distinct(),
                                            stopped_for_flood: l.stopped_for_flood,
                                        }
                                    });
                                send_reply(&reply, stat);
                            }
                            ControlCmd::GetStoreStats { name, reply } => {
                                let target = ListenerOwner::Store(name);
                                let stat =
                                    listeners.values().find(|l| l.owner == target).map(|l| {
                                        AppRefusedStats {
                                            total: l.tracker.total(),
                                            distinct_count: l.tracker.distinct_count(),
                                            counts: l.tracker.counts().clone(),
                                            warned_distinct: l.tracker.warned_distinct(),
                                            stopped_for_flood: l.stopped_for_flood,
                                        }
                                    });
                                send_reply(&reply, stat);
                            }
                            ControlCmd::RevokeGrant { grant_id, reply } => {
                                let outcome = grants.revoke(grant_id);
                                if !outcome.is_empty() {
                                    if management.is_none() {
                                        notify_revoked_apps(ep, &outcome, &mut apps);
                                    }
                                    if let Ok(expired) =
                                        timer.sync_with_grants(&mut grants, now_unix_secs(), false)
                                    {
                                        expire(ep, expired, &mut apps, &management);
                                    }
                                }
                                send_reply(&reply, outcome);
                            }
                            ControlCmd::HasActiveGrant {
                                app_id,
                                db_id,
                                reply,
                            } => {
                                let active = grants
                                    .active_database_grant(app_id, &db_id, now_unix_secs())
                                    .is_some();
                                send_reply(&reply, active);
                            }
                            ControlCmd::TimerArmedSecs { reply } => {
                                send_reply(&reply, timer.armed_unix_secs());
                            }
                            ControlCmd::TimerKernelRemaining { reply } => {
                                send_reply(&reply, timer.kernel_remaining().ok().flatten());
                            }
                            ControlCmd::OpenChannelCount { reply } => {
                                send_reply(&reply, grants.open_channel_count());
                            }
                            ControlCmd::Shutdown => break 'main,
                        }
                    }
                    continue;
                }

                if token == TIMER_TOKEN {
                    if let Ok(outcome) = timer.on_readable(&mut grants, now_unix_secs())
                        && !outcome.is_empty()
                    {
                        expire(ep, outcome, &mut apps, &management);
                    }
                    continue;
                }

                let kind = token & !ID_MASK;
                let id = token & ID_MASK;

                match kind {
                    KIND_APP_CH => {
                        let mut remove_app = false;
                        // Drain EPOLLIN before handling EPOLLHUP/EPOLLRDHUP so final messages arrive.
                        if (mask & (libc::EPOLLIN as u32)) != 0 {
                            while let Some(entry) = apps.get(&id) {
                                let recv_res = entry.socket.recv_into(&mut recv_buf);
                                match recv_res {
                                    Ok(RecvBorrow::Frame {
                                        header,
                                        payload,
                                        handles,
                                    }) => {
                                        let payload = payload.to_vec();
                                        let proto_ev = {
                                            let entry = apps.get_mut(&id).unwrap();
                                            entry.state.on_frame(header, payload, handles, tick_now)
                                        };
                                        match proto_ev {
                                            Ok(ProtocolEvent::IncomingCall {
                                                call_id,
                                                method,
                                                payload,
                                                handles,
                                                ..
                                            }) => {
                                                handle_broker_call(
                                                    ep,
                                                    id,
                                                    call_id,
                                                    method,
                                                    &payload,
                                                    handles,
                                                    &mut apps,
                                                    &mut stores,
                                                    &store_by_db_id,
                                                    &management,
                                                    &mut grants,
                                                    &mut timer,
                                                );
                                            }
                                            Ok(_) => {}
                                            Err(_) => {
                                                remove_app = true;
                                                break;
                                            }
                                        }
                                        if let Some(entry) = apps.get_mut(&id)
                                            && !flush_app_channel(ep, id, entry)
                                        {
                                            remove_app = true;
                                            break;
                                        }
                                    }
                                    Ok(RecvBorrow::WouldBlock) => break,
                                    Ok(RecvBorrow::Closed) | Err(_) => {
                                        remove_app = true;
                                        break;
                                    }
                                }
                            }
                        }

                        if !remove_app
                            && (mask & (libc::EPOLLOUT as u32)) != 0
                            && let Some(entry) = apps.get_mut(&id)
                            && !flush_app_channel(ep, id, entry)
                        {
                            remove_app = true;
                        }

                        if !remove_app
                            && (mask
                                & ((libc::EPOLLHUP | libc::EPOLLRDHUP | libc::EPOLLERR) as u32))
                                != 0
                        {
                            remove_app = true;
                        }

                        if remove_app && let Some(mut entry) = apps.remove(&id) {
                            epoll_del(ep, entry.socket.as_raw_fd());
                            entry.state.close(CloseReason::PeerClosed);
                            let outcome = grants.revoke_app_closes(entry.launch.holder);
                            if !outcome.is_empty() {
                                expire(ep, outcome, &mut apps, &management);
                                if let Ok(expired) =
                                    timer.sync_with_grants(&mut grants, now_unix_secs(), false)
                                {
                                    expire(ep, expired, &mut apps, &management);
                                }
                            }
                        }
                    }
                    KIND_STORE_CH => {
                        let mut remove_store = false;
                        if (mask & (libc::EPOLLIN as u32)) != 0 {
                            while let Some(entry) = stores.get(&id) {
                                let recv_res = entry.socket.recv_into(&mut recv_buf);
                                match recv_res {
                                    Ok(RecvBorrow::Frame {
                                        header,
                                        payload,
                                        handles,
                                    }) => {
                                        let payload = payload.to_vec();
                                        let proto_ev = {
                                            let entry = stores.get_mut(&id).unwrap();
                                            entry.state.on_frame(header, payload, handles, tick_now)
                                        };
                                        match proto_ev {
                                            Ok(ProtocolEvent::ReplyFinal {
                                                call_id,
                                                payload,
                                                handles,
                                            }) => {
                                                handle_store_control_reply(
                                                    ep,
                                                    id,
                                                    call_id,
                                                    Ok((payload, handles)),
                                                    &mut stores,
                                                    &mut apps,
                                                    &management,
                                                    &mut grants,
                                                    &mut timer,
                                                );
                                            }
                                            Ok(ProtocolEvent::ReplyError { call_id, error }) => {
                                                handle_store_control_reply(
                                                    ep,
                                                    id,
                                                    call_id,
                                                    Err(error),
                                                    &mut stores,
                                                    &mut apps,
                                                    &management,
                                                    &mut grants,
                                                    &mut timer,
                                                );
                                            }
                                            Ok(ProtocolEvent::Event {
                                                event_id,
                                                payload,
                                                handles,
                                            }) => {
                                                use crate::proto::store_control::Event;
                                                if let Some(db) = stores[&id].db_id
                                                    && let Ok(Event::ChannelClosed { number }) =
                                                        Event::decode(
                                                            1, event_id, &payload, handles,
                                                        )
                                                {
                                                    grants.remove_channel(db, number);
                                                }
                                            }
                                            Ok(_) => {}
                                            Err(_) => {
                                                remove_store = true;
                                                break;
                                            }
                                        }
                                        if let Some(entry) = stores.get_mut(&id)
                                            && !flush_store_channel(ep, id, entry)
                                        {
                                            remove_store = true;
                                            break;
                                        }
                                    }
                                    Ok(RecvBorrow::WouldBlock) => break,
                                    Ok(RecvBorrow::Closed) | Err(_) => {
                                        remove_store = true;
                                        break;
                                    }
                                }
                            }
                        }

                        if !remove_store
                            && (mask & (libc::EPOLLOUT as u32)) != 0
                            && let Some(entry) = stores.get_mut(&id)
                            && !flush_store_channel(ep, id, entry)
                        {
                            remove_store = true;
                        }

                        if !remove_store
                            && (mask
                                & ((libc::EPOLLHUP | libc::EPOLLRDHUP | libc::EPOLLERR) as u32))
                                != 0
                        {
                            remove_store = true;
                        }

                        if remove_store && let Some(mut entry) = stores.remove(&id) {
                            epoll_del(ep, entry.socket.as_raw_fd());
                            if let Some(db) = entry.db_id
                                && store_by_db_id.get(&db) == Some(&id)
                            {
                                store_by_db_id.remove(&db);
                                grants.forget_store(db);
                            }
                            // Deny any apps waiting on this store.
                            for (_, pending) in entry.pending.drain() {
                                if let Some(app_entry) = apps.get_mut(&pending.launch_id) {
                                    send_broker_denied(
                                        ep,
                                        pending.launch_id,
                                        pending.app_call_id,
                                        app_entry,
                                    );
                                }
                            }
                            entry.state.close(CloseReason::PeerClosed);
                        }
                    }
                    KIND_LISTENER => {
                        let mut flood_app: Option<u64> = None;
                        let mut close_listener = false;

                        if let Some(entry) = listeners.get_mut(&id) {
                            if let Some(listener) = &entry.listener {
                                if (mask & (libc::EPOLLIN as u32)) != 0 {
                                    match listener.drain_and_deny(
                                        &mut entry.tracker,
                                        tick_now,
                                        MAX_NOTIFS_PER_TICK,
                                    ) {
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
                                                close_listener = true;
                                                if let ListenerOwner::App(app_id) = entry.owner {
                                                    flood_app = Some(app_id);
                                                }
                                            }
                                        }
                                        Err(_) => {
                                            close_listener = true;
                                        }
                                    }
                                }
                                if (mask & ((libc::EPOLLHUP | libc::EPOLLERR) as u32)) != 0 {
                                    close_listener = true;
                                }
                            }

                            if close_listener && let Some(l) = entry.listener.take() {
                                epoll_del(ep, l.as_raw_fd());
                                drop(l);
                            }
                        }

                        if let Some(app_id) = flood_app {
                            if let Some(mut app_entry) = apps.remove(&app_id) {
                                epoll_del(ep, app_entry.socket.as_raw_fd());
                                app_entry.state.close(CloseReason::LocalClose);
                                let outcome = grants.revoke_app_closes(app_entry.launch.holder);
                                if !outcome.is_empty() {
                                    expire(ep, outcome, &mut apps, &management);
                                    if let Ok(expired) =
                                        timer.sync_with_grants(&mut grants, now_unix_secs(), false)
                                    {
                                        expire(ep, expired, &mut apps, &management);
                                    }
                                }
                            }
                            stop_flooder_async(Arc::clone(&processes), app_id);
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    // Close all broker-side sockets and timer cleanly before returning so child stores/apps see EOF.
    epoll_del(ep, timer.as_raw_fd());
    for (_, entry) in apps.drain() {
        epoll_del(ep, entry.socket.as_raw_fd());
    }
    for (_, entry) in stores.drain() {
        epoll_del(ep, entry.socket.as_raw_fd());
    }
    for (_, mut entry) in listeners.drain() {
        if let Some(l) = entry.listener.take() {
            epoll_del(ep, l.as_raw_fd());
        }
    }
}

fn send_reply<T>(cell: &Arc<(Mutex<Option<T>>, Condvar)>, value: T) {
    let (lock, cv) = &**cell;
    *lock.lock().unwrap() = Some(value);
    cv.notify_all();
}

#[allow(clippy::too_many_arguments)]
fn handle_broker_call(
    epfd: RawFd,
    launch_id: u64,
    call_id: u32,
    method: u16,
    payload: &[u8],
    handles: HandleSet,
    apps: &mut HashMap<u64, AppChEntry>,
    stores: &mut HashMap<u64, StoreChEntry>,
    store_by_db_id: &HashMap<DatabaseId, u64>,
    management: &Management,
    grants: &mut GrantTable,
    timer: &mut ExpiryTimer,
) {
    let ver = apps
        .get(&launch_id)
        .and_then(|e| e.state.negotiated_version())
        .unwrap_or(1);

    let call = match BrokerCall::decode(ver, method, payload, handles) {
        Ok(c) => c,
        Err(_) => {
            if let Some(entry) = apps.get_mut(&launch_id) {
                let _ = entry.state.send_reply_error(call_id, Error::Invalid);
                let _ = flush_app_channel(epfd, launch_id, entry);
            }
            return;
        }
    };

    match call {
        BrokerCall::RequestDatabase { name } => {
            let now_secs = now_unix_secs();
            if grants.next_expiry_secs().is_some_and(|t| t <= now_secs)
                && let Ok(expired) = timer.sync_with_grants(grants, now_secs, true)
                && !expired.is_empty()
            {
                expire(epfd, expired, apps, management);
            }

            let launch = &apps[&launch_id].launch;
            let resolved = launch
                .names
                .get(&name)
                .copied()
                .and_then(|db_id| {
                    grants
                        .active_database_grant(launch.holder, &db_id, now_secs)
                        .map(|g| (g.id, db_id))
                })
                .or_else(|| {
                    grants
                        .find_passed_on_by_name(launch.holder, &name, now_secs)
                        .map(|g| {
                            let GrantObject::Database(db_id) = g.object;
                            (g.id, db_id)
                        })
                });

            let Some((grant_id, db_id)) = resolved else {
                if let Some(entry) = apps.get_mut(&launch_id) {
                    send_broker_denied(epfd, launch_id, call_id, entry);
                }
                return;
            };

            let Some(&store_idx) = store_by_db_id.get(&db_id) else {
                if let Some(entry) = apps.get_mut(&launch_id) {
                    send_broker_denied(epfd, launch_id, call_id, entry);
                }
                return;
            };

            // Create a direct `service_to_app` channel (`SO_PASSRIGHTS = 0` on the store end!).
            let (store_sock, app_sock) = match ChannelPair::service_to_app() {
                Ok(pair) => pair,
                Err(_) => {
                    if let Some(entry) = apps.get_mut(&launch_id) {
                        send_broker_denied(epfd, launch_id, call_id, entry);
                    }
                    return;
                }
            };

            let store_fd = match ChannelFd::from_received(store_sock.into_owned_fd()) {
                Ok(fd) => fd,
                Err(_) => {
                    if let Some(entry) = apps.get_mut(&launch_id) {
                        send_broker_denied(epfd, launch_id, call_id, entry);
                    }
                    return;
                }
            };

            let channel_number = grants.next_channel_number();
            let add_app_call = StoreControlCall::AddApp {
                grant_id,
                number: channel_number,
                app_id: launch.holder,
                channel: store_fd,
            };
            let Ok((ctrl_method, ctrl_payload, ctrl_handles)) = add_app_call.encode(1) else {
                if let Some(entry) = apps.get_mut(&launch_id) {
                    send_broker_denied(epfd, launch_id, call_id, entry);
                }
                return;
            };

            let Some(store_entry) = stores.get_mut(&store_idx) else {
                if let Some(entry) = apps.get_mut(&launch_id) {
                    send_broker_denied(epfd, launch_id, call_id, entry);
                }
                return;
            };

            match store_entry
                .state
                .start_call(ctrl_method, false, 0, &ctrl_payload, ctrl_handles)
            {
                Ok(ctrl_call_id) => {
                    store_entry.pending.insert(
                        ctrl_call_id,
                        PendingDbGrant {
                            launch_id,
                            app_call_id: call_id,
                            grant_id,
                            db_id,
                            channel_number,
                            app_end: Some(app_sock),
                        },
                    );
                    let _ = flush_store_channel(epfd, store_idx, store_entry);
                }
                Err(_) => {
                    if let Some(entry) = apps.get_mut(&launch_id) {
                        send_broker_denied(epfd, launch_id, call_id, entry);
                    }
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn handle_store_control_reply(
    epfd: RawFd,
    store_idx: u64,
    ctrl_call_id: u32,
    result: Result<(Vec<u8>, HandleSet), Error>,
    stores: &mut HashMap<u64, StoreChEntry>,
    apps: &mut HashMap<u64, AppChEntry>,
    management: &Management,
    grants: &mut GrantTable,
    timer: &mut ExpiryTimer,
) {
    if let Some((method, reply)) = stores
        .get_mut(&store_idx)
        .and_then(|s| s.management.remove(&ctrl_call_id))
    {
        let decoded = result
            .map_err(|e| io::Error::other(format!("store RPC: {e:?}")))
            .and_then(|(bytes, handles)| {
                StoreControlReply::decode(1, method, &bytes, handles).map_err(io::Error::other)
            });
        let _ = reply.send(decoded);
        return;
    }
    let Some(pending) = stores
        .get_mut(&store_idx)
        .and_then(|s| s.pending.remove(&ctrl_call_id))
    else {
        return;
    };

    let now_secs = now_unix_secs();
    if grants.next_expiry_secs().is_some_and(|t| t <= now_secs)
        && let Ok(expired) = timer.sync_with_grants(grants, now_secs, true)
        && !expired.is_empty()
    {
        expire(epfd, expired, apps, management);
    }

    let ok = match result {
        Ok((payload, handles)) => {
            matches!(
                StoreControlReply::decode(
                    1,
                    crate::proto::store_control::METHOD_ADD_APP,
                    &payload,
                    handles
                ),
                Ok(StoreControlReply::AddApp(StoreControlAddAppReply::Ok))
            )
        }
        Err(_) => false,
    };

    // Re-check grant liveness after the store replied (guards against concurrent revocation).
    let still_active = ok && grants.is_active(pending.grant_id, now_secs);

    let Some(app_entry) = apps.get_mut(&pending.launch_id) else {
        return;
    };

    if still_active
        && let Some(app_sock) = pending.app_end
        && let Ok(ch_fd) = ChannelFd::from_received(app_sock.into_owned_fd())
    {
        let ver = app_entry.state.negotiated_version().unwrap_or(1);
        let reply =
            BrokerReply::RequestDatabase(BrokerRequestDatabaseReply::Granted { channel: ch_fd });
        if let Ok((_method, bytes, handles)) = reply.encode(ver) {
            if app_entry
                .state
                .send_reply_final(pending.app_call_id, &bytes, handles)
                .is_err()
                || !flush_app_channel(epfd, pending.launch_id, app_entry)
            {
                return;
            }

            if let Ok(Some(once_outcome)) = grants.record_channel(
                pending.grant_id,
                pending.db_id,
                pending.channel_number,
                now_secs,
            ) {
                expire(epfd, once_outcome, apps, management);
                if let Ok(expired) = timer.sync_with_grants(grants, now_secs, false) {
                    expire(epfd, expired, apps, management);
                }
            }
            return;
        }
    }

    send_broker_denied(epfd, pending.launch_id, pending.app_call_id, app_entry);
}

fn send_broker_denied(epfd: RawFd, launch_id: u64, call_id: u32, app_entry: &mut AppChEntry) {
    let ver = app_entry.state.negotiated_version().unwrap_or(1);
    let reply = BrokerReply::RequestDatabase(BrokerRequestDatabaseReply::Denied);
    if let Ok((_method, bytes, handles)) = reply.encode(ver) {
        let _ = app_entry.state.send_reply_final(call_id, &bytes, handles);
        let _ = flush_app_channel(epfd, launch_id, app_entry);
    }
}
