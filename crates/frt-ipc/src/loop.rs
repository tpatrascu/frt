//! Single-threaded `epoll` + `eventfd2` event loops for services and apps.
//!
//! - **Service thread (`ServiceLoop`)**: multiplexes all client channels via `epoll`, using
//!   `EPOLLOUT` only while outbound frames are buffered and setting `epoll_wait` timeout to `-1`
//!   when no active call has a deadline (0 wakeups and 0 CPU time while idle).
//! - **App thread (`AppLoop`)**: multiplexes open app channels using only calls from the 54-call
//!   app sandbox allowlist (`epoll_*`, `eventfd2`, `read`, `write`, `sendto`, `recvmsg`, `close`).
//! - **Draining rule**: a channel is closed on `EPOLLHUP` / `EPOLLRDHUP` only after `recv_into` has
//!   returned `WouldBlock` or `Closed`, so a peer's final message sent immediately before `close()`
//!   is never dropped.
//! - **Fairness**: each round reads at most [`MAX_FRAMES_PER_ROUND`] frames of a channel. `epoll` is
//!   level triggered and reports the rest again, so a peer that never stops sending cannot keep the
//!   thread for itself.

use std::collections::{HashMap, VecDeque};
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::channel::{
    ChannelMode, ChannelState, CloseReason, DEFAULT_CALL_TIMEOUT, MAX_OUTBOUND_BYTES,
    MAX_OUTBOUND_HANDLES, ProtocolEvent,
};
use crate::frame::{CallError, Error, FrameKind, HEADER_LEN, MAX_MESSAGE_BYTES};
use crate::handle::HandleSet;
use crate::socket::{RecvBorrow, Socket};
use crate::transport::{ClientStream, ClientTransport};
use crate::wire::Malformed;

/// How many frames of one channel are read before the others get their turn.
pub const MAX_FRAMES_PER_ROUND: usize = 64;
/// How long a service tries to send the last replies after it has closed a channel.
const MAX_TIME_AFTER_CLOSE: Duration = Duration::from_secs(1);
/// How many closed channels can wait for that at once.
const MAX_CLOSING: usize = 64;

const WAKE_TOKEN: u64 = 0;
/// The handle of [`ServiceHandler::watched`].
const WATCHED_TOKEN: u64 = u64::MAX - 1;

/// Identifier of one connected client channel inside a [`ServiceLoop`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ChannelId(pub u64);

/// Incoming call delivered to a [`ServiceHandler`].
#[derive(Debug)]
pub struct IncomingCall {
    pub call_id: u32,
    pub method: u16,
    pub initial_credit: u32,
    pub payload: Vec<u8>,
    pub handles: HandleSet,
}

/// Incoming server-to-client event received on an [`AppChannel`].
#[derive(Debug)]
pub struct IncomingEvent {
    pub event_id: u16,
    pub payload: Vec<u8>,
    pub handles: HandleSet,
}

/// Epoll + eventfd helper shared by service and app threads.
struct Poller {
    epfd: OwnedFd,
    /// Shared with the handles of other threads, which can outlive the loop. Its number must not be
    /// used again for another file while one of them can still write to it.
    wakefd: Arc<OwnedFd>,
}

impl Poller {
    fn new() -> io::Result<Self> {
        let ep_raw = unsafe { libc::epoll_create1(libc::EPOLL_CLOEXEC) };
        if ep_raw < 0 {
            return Err(io::Error::last_os_error());
        }
        let epfd = unsafe { OwnedFd::from_raw_fd(ep_raw) };

        let ev_raw = unsafe { libc::eventfd(0, libc::EFD_CLOEXEC | libc::EFD_NONBLOCK) };
        if ev_raw < 0 {
            return Err(io::Error::last_os_error());
        }
        let wakefd = Arc::new(unsafe { OwnedFd::from_raw_fd(ev_raw) });

        let poller = Self { epfd, wakefd };
        poller.add(poller.wakefd.as_raw_fd(), WAKE_TOKEN, false)?;
        Ok(poller)
    }

    fn add(&self, fd: RawFd, token: u64, want_out: bool) -> io::Result<()> {
        let mut ev = libc::epoll_event {
            events: events_mask(want_out),
            u64: token,
        };
        let rc =
            unsafe { libc::epoll_ctl(self.epfd.as_raw_fd(), libc::EPOLL_CTL_ADD, fd, &mut ev) };
        if rc < 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    }

    fn modify(&self, fd: RawFd, token: u64, want_out: bool) -> io::Result<()> {
        self.set(fd, token, events_mask(want_out))
    }

    fn set(&self, fd: RawFd, token: u64, events: u32) -> io::Result<()> {
        let mut ev = libc::epoll_event { events, u64: token };
        let rc =
            unsafe { libc::epoll_ctl(self.epfd.as_raw_fd(), libc::EPOLL_CTL_MOD, fd, &mut ev) };
        if rc < 0 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    }

    /// Wait only until something can be sent.
    fn only_to_send(&self, fd: RawFd, token: u64) -> io::Result<()> {
        self.set(fd, token, libc::EPOLLOUT as u32)
    }

    fn remove(&self, fd: RawFd) {
        let _ = unsafe {
            libc::epoll_ctl(
                self.epfd.as_raw_fd(),
                libc::EPOLL_CTL_DEL,
                fd,
                std::ptr::null_mut(),
            )
        };
    }

    fn wait(&self, events: &mut [libc::epoll_event], timeout_ms: libc::c_int) -> io::Result<usize> {
        loop {
            let n = unsafe {
                libc::epoll_wait(
                    self.epfd.as_raw_fd(),
                    events.as_mut_ptr(),
                    events.len() as libc::c_int,
                    timeout_ms,
                )
            };
            if n < 0 {
                let err = io::Error::last_os_error();
                if err.raw_os_error() == Some(libc::EINTR) {
                    continue;
                }
                return Err(err);
            }
            return Ok(n as usize);
        }
    }

    fn drain_wake(&self) {
        let mut buf = 0u64;
        loop {
            let n = unsafe {
                libc::read(
                    self.wakefd.as_raw_fd(),
                    (&mut buf as *mut u64).cast(),
                    std::mem::size_of::<u64>(),
                )
            };
            if n <= 0 {
                break;
            }
        }
    }
}

fn events_mask(want_out: bool) -> u32 {
    let base = (libc::EPOLLIN | libc::EPOLLRDHUP) as u32;
    if want_out {
        base | (libc::EPOLLOUT as u32)
    } else {
        base
    }
}

/// What other threads ask a loop to do. After the end of the loop it takes nothing anymore.
struct Commands<T> {
    wakefd: Arc<OwnedFd>,
    /// `None` after the end.
    queue: Mutex<Option<VecDeque<T>>>,
}

impl<T> Commands<T> {
    fn new(poller: &Poller) -> Self {
        Self {
            wakefd: Arc::clone(&poller.wakefd),
            queue: Mutex::new(Some(VecDeque::new())),
        }
    }

    /// Gives the command back if the loop has ended.
    fn push(&self, cmd: T) -> Result<(), T> {
        match &mut *self.queue.lock().unwrap() {
            Some(queue) => queue.push_back(cmd),
            None => return Err(cmd),
        }
        self.wake();
        Ok(())
    }

    fn wake(&self) {
        let one: u64 = 1;
        let _ = unsafe {
            libc::write(
                self.wakefd.as_raw_fd(),
                (&one as *const u64).cast(),
                std::mem::size_of::<u64>(),
            )
        };
    }

    /// What has come so far. Others can add more at any time, so a loop does not wait for the end
    /// of it.
    fn take(&self) -> VecDeque<T> {
        let mut queue = self.queue.lock().unwrap();
        queue.as_mut().map(std::mem::take).unwrap_or_default()
    }

    /// Take no more commands, and return those that nobody has read.
    fn end(&self) -> VecDeque<T> {
        self.queue.lock().unwrap().take().unwrap_or_default()
    }
}

fn deadline_to_timeout_ms(deadline: Option<Instant>) -> libc::c_int {
    let Some(dl) = deadline else {
        return -1;
    };
    let now = Instant::now();
    if dl <= now {
        return 0;
    }
    let rem = dl.duration_since(now);
    let ms = rem.as_millis();
    if ms == 0 {
        1
    } else {
        ms.min(i32::MAX as u128) as libc::c_int
    }
}

// ---------------------------------------------------------------------------
// Service event loop
// ---------------------------------------------------------------------------

/// Configuration for a [`ServiceLoop`].
#[derive(Debug, Clone, Copy)]
pub struct ServiceConfig {
    pub interface_version: u16,
    pub call_timeout: Duration,
}

impl ServiceConfig {
    pub fn new(interface_version: u16) -> Self {
        Self {
            interface_version,
            call_timeout: DEFAULT_CALL_TIMEOUT,
        }
    }
}

/// What a service waits for besides its channels. See [`ServiceHandler::before_wait`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Wait {
    /// Wake up at this time, even if nothing has happened.
    pub until: Option<Instant>,
    /// Also wake up when the handle of [`ServiceHandler::watched`] can be written to.
    pub to_write: bool,
}

/// Callback trait implemented by services running on a [`ServiceLoop`].
pub trait ServiceHandler: Send + 'static {
    fn on_connected(
        &mut self,
        _channel: ChannelId,
        _negotiated_version: u16,
        _ctx: &mut ServiceContext<'_>,
    ) {
    }

    fn on_call(&mut self, channel: ChannelId, call: IncomingCall, ctx: &mut ServiceContext<'_>);

    fn on_cancel(&mut self, channel: ChannelId, call_id: u32, ctx: &mut ServiceContext<'_>) {
        let _ = ctx.reply_cancelled(channel, call_id);
    }

    fn on_credit(
        &mut self,
        _channel: ChannelId,
        _call_id: u32,
        _delta: u32,
        _total_credit: i64,
        _ctx: &mut ServiceContext<'_>,
    ) {
    }

    fn on_timeout(&mut self, _channel: ChannelId, _call_id: u32, _ctx: &mut ServiceContext<'_>) {}

    /// An item from [`ServiceHandle::send_stream_item`] could not be sent, because its call was over
    /// when it was its turn, or had no credit. The client will never see it.
    fn on_unsent(&mut self, _channel: ChannelId, _payload: Vec<u8>, _ctx: &mut ServiceContext<'_>) {
    }

    fn on_closed(&mut self, _channel: ChannelId, _ctx: &mut ServiceContext<'_>) {}

    /// One more handle that the loop waits for, such as the connection to the desktop. It is asked
    /// for once, and stays open for as long as the service.
    fn watched(&self) -> Option<RawFd> {
        None
    }

    /// The watched handle can be read or written, or its other end is gone.
    fn on_watched(&mut self, _ctx: &mut ServiceContext<'_>) {}

    /// Called each time before the loop sleeps. Whatever is due is done here, and whatever has been
    /// collected is sent.
    fn before_wait(&mut self, _ctx: &mut ServiceContext<'_>) -> Wait {
        Wait::default()
    }
}

struct ServiceChannelEntry {
    socket: Socket,
    state: ChannelState,
    epoll_out_armed: bool,
}

enum ServiceCmd {
    AddChannel {
        id: ChannelId,
        socket: Socket,
        mode: ChannelMode,
    },
    ReplyFinal {
        channel: ChannelId,
        call_id: u32,
        payload: Vec<u8>,
        handles: HandleSet,
    },
    ReplyError {
        channel: ChannelId,
        call_id: u32,
        error: Error,
    },
    ReplyCancelled {
        channel: ChannelId,
        call_id: u32,
    },
    StreamItem {
        channel: ChannelId,
        call_id: u32,
        payload: Vec<u8>,
        handles: HandleSet,
    },
    SendEvent {
        channel: ChannelId,
        event_id: u16,
        payload: Vec<u8>,
        handles: HandleSet,
        coalesce: bool,
    },
    RearmCoalesced {
        channel: ChannelId,
        event_id: u16,
    },
    CloseChannel(ChannelId),
    Shutdown,
}

struct ServiceShared {
    cmds: Commands<ServiceCmd>,
    next_id: AtomicU64,
    open_channels: AtomicUsize,
}

impl ServiceShared {
    fn new(poller: &Poller) -> Arc<Self> {
        Arc::new(Self {
            cmds: Commands::new(poller),
            next_id: AtomicU64::new(1),
            open_channels: AtomicUsize::new(0),
        })
    }

    fn push(&self, cmd: ServiceCmd) {
        if let Err(cmd) = self.cmds.push(cmd) {
            self.drop_unread(cmd);
        }
    }

    /// Nobody will carry this out. The other side of a channel sees that it is closed.
    fn drop_unread(&self, cmd: ServiceCmd) {
        if let ServiceCmd::AddChannel { .. } = cmd {
            self.open_channels.fetch_sub(1, Ordering::Relaxed);
        }
    }
}

/// Context passed into [`ServiceHandler`] callbacks on the service `epoll` thread.
pub struct ServiceContext<'a> {
    poller: &'a Poller,
    channels: &'a mut HashMap<ChannelId, ServiceChannelEntry>,
    /// Closed here, with replies that the other side has not taken yet, and until when they wait.
    closing: &'a mut HashMap<ChannelId, (ServiceChannelEntry, Instant)>,
    closed_queue: &'a mut Vec<ChannelId>,
    shared: &'a Arc<ServiceShared>,
    config: ServiceConfig,
}

impl<'a> ServiceContext<'a> {
    /// Register immediately, so even the next frame of this drain can close the socket.
    /// As with ServiceHandle, registration failures are reported through on_closed.
    pub fn add_channel(&mut self, socket: Socket, mode: ChannelMode) -> ChannelId {
        let id = ChannelId(self.shared.next_id.fetch_add(1, Ordering::Relaxed));
        self.shared.open_channels.fetch_add(1, Ordering::Relaxed);
        self.register(id, socket, mode);
        id
    }

    fn register(&mut self, id: ChannelId, socket: Socket, mode: ChannelMode) {
        let mut state = ChannelState::new(mode, self.config.interface_version)
            .with_call_timeout(self.config.call_timeout);
        let flush_ok = state.flush_to_socket(&socket).is_ok() && !state.is_closed();
        if !flush_ok {
            state.close(CloseReason::PeerClosed);
            self.shared.open_channels.fetch_sub(1, Ordering::Relaxed);
            self.closed_queue.push(id);
            return;
        }
        let want_out = state.has_pending_outbound();
        if self.poller.add(socket.as_raw_fd(), id.0, want_out).is_err() {
            state.close(CloseReason::IoError);
            self.shared.open_channels.fetch_sub(1, Ordering::Relaxed);
            self.closed_queue.push(id);
            return;
        }
        self.channels.insert(
            id,
            ServiceChannelEntry {
                socket,
                state,
                epoll_out_armed: want_out,
            },
        );
    }

    /// For other threads that answer calls later.
    pub fn handle(&self) -> ServiceHandle {
        ServiceHandle {
            shared: Arc::clone(self.shared),
        }
    }

    pub fn negotiated_version(&self, channel: ChannelId) -> Option<u16> {
        self.channels
            .get(&channel)
            .and_then(|e| e.state.negotiated_version())
    }

    pub fn active_call_count(&self, channel: ChannelId) -> usize {
        self.channels
            .get(&channel)
            .map_or(0, |e| e.state.active_inbound_count())
    }

    pub fn set_call_deadline(
        &mut self,
        channel: ChannelId,
        call_id: u32,
        deadline: Instant,
    ) -> bool {
        self.channels
            .get_mut(&channel)
            .is_some_and(|e| e.state.set_call_deadline(call_id, deadline))
    }

    pub fn reply_final(
        &mut self,
        channel: ChannelId,
        call_id: u32,
        payload: &[u8],
        handles: HandleSet,
    ) -> Result<bool, Error> {
        let Some(entry) = self.channels.get_mut(&channel) else {
            return Err(Error::Closed);
        };
        let res = entry.state.send_reply_final(call_id, payload, handles);
        self.flush_or_mark_closed(channel);
        res
    }

    pub fn reply_error(
        &mut self,
        channel: ChannelId,
        call_id: u32,
        error: Error,
    ) -> Result<bool, Error> {
        let Some(entry) = self.channels.get_mut(&channel) else {
            return Err(Error::Closed);
        };
        let res = entry.state.send_reply_error(call_id, error);
        self.flush_or_mark_closed(channel);
        res
    }

    pub fn reply_cancelled(&mut self, channel: ChannelId, call_id: u32) -> Result<bool, Error> {
        let Some(entry) = self.channels.get_mut(&channel) else {
            return Err(Error::Closed);
        };
        let res = entry.state.send_reply_cancelled(call_id);
        self.flush_or_mark_closed(channel);
        res
    }

    pub fn send_stream_item(
        &mut self,
        channel: ChannelId,
        call_id: u32,
        payload: &[u8],
        handles: HandleSet,
    ) -> Result<bool, Error> {
        let Some(entry) = self.channels.get_mut(&channel) else {
            return Err(Error::Closed);
        };
        let res = entry.state.send_stream_item(call_id, payload, handles);
        self.flush_or_mark_closed(channel);
        res
    }

    /// The other side has not read what it was sent before.
    pub fn is_behind(&self, channel: ChannelId) -> bool {
        let entry = self.channels.get(&channel);
        entry.is_some_and(|entry| entry.state.has_pending_outbound())
    }

    pub fn send_event(
        &mut self,
        channel: ChannelId,
        event_id: u16,
        payload: &[u8],
        handles: HandleSet,
        coalesce: bool,
    ) -> Result<bool, Error> {
        let Some(entry) = self.channels.get_mut(&channel) else {
            return Err(Error::Closed);
        };
        let res = entry.state.send_event(event_id, payload, handles, coalesce);
        self.flush_or_mark_closed(channel);
        res
    }

    pub fn rearm_coalesced_event(&mut self, channel: ChannelId, event_id: u16) {
        if let Some(entry) = self.channels.get_mut(&channel) {
            entry.state.rearm_coalesced_event(event_id);
        }
    }

    /// Nothing is read or sent on this channel anymore. Replies from before still go out, if the
    /// other side takes them soon.
    pub fn close_channel(&mut self, channel: ChannelId) {
        let Some(mut entry) = self.channels.remove(&channel) else {
            return;
        };
        self.shared.open_channels.fetch_sub(1, Ordering::Relaxed);
        self.closed_queue.push(channel);
        let fd = entry.socket.as_raw_fd();
        let _ = entry.state.flush_to_socket(&entry.socket);
        if entry.state.has_pending_outbound()
            && self.closing.len() < MAX_CLOSING
            && self.poller.only_to_send(fd, channel.0).is_ok()
        {
            let until = Instant::now() + MAX_TIME_AFTER_CLOSE;
            self.closing.insert(channel, (entry, until));
        } else {
            self.poller.remove(fd);
            entry.state.close(CloseReason::LocalClose);
        }
    }

    /// Like [`ServiceContext::close_channel`], but what still waits is never sent, with its handles.
    /// For an app that may not have it anymore. What the socket has already taken cannot come back.
    pub fn cut_channel(&mut self, channel: ChannelId) {
        let Some(mut entry) = self.channels.remove(&channel) else {
            return;
        };
        self.shared.open_channels.fetch_sub(1, Ordering::Relaxed);
        self.closed_queue.push(channel);
        self.poller.remove(entry.socket.as_raw_fd());
        entry.state.close(CloseReason::LocalClose);
    }

    fn flush_or_mark_closed(&mut self, channel: ChannelId) {
        let should_close = if let Some(entry) = self.channels.get_mut(&channel) {
            if entry.state.is_closed() {
                true
            } else {
                let flush_res = entry.state.flush_to_socket(&entry.socket);
                if flush_res.is_err() || entry.state.is_closed() {
                    true
                } else {
                    let want_out = entry.state.has_pending_outbound();
                    if want_out != entry.epoll_out_armed {
                        let _ = self
                            .poller
                            .modify(entry.socket.as_raw_fd(), channel.0, want_out);
                        entry.epoll_out_armed = want_out;
                    }
                    false
                }
            }
        } else {
            false
        };
        if should_close && let Some(mut entry) = self.channels.remove(&channel) {
            self.poller.remove(entry.socket.as_raw_fd());
            entry.state.close(CloseReason::OutboundOverflow);
            self.shared.open_channels.fetch_sub(1, Ordering::Relaxed);
            self.closed_queue.push(channel);
        }
    }
}

/// Thread-safe handle to submit channels, replies, events, and shutdown to a [`ServiceLoop`].
#[derive(Clone)]
pub struct ServiceHandle {
    shared: Arc<ServiceShared>,
}

impl ServiceHandle {
    pub fn add_channel(&self, socket: Socket, mode: ChannelMode) -> ChannelId {
        let id = ChannelId(self.shared.next_id.fetch_add(1, Ordering::Relaxed));
        self.shared.open_channels.fetch_add(1, Ordering::Relaxed);
        self.shared
            .push(ServiceCmd::AddChannel { id, socket, mode });
        id
    }

    pub fn reply_final(
        &self,
        channel: ChannelId,
        call_id: u32,
        payload: Vec<u8>,
        handles: HandleSet,
    ) {
        self.shared.push(ServiceCmd::ReplyFinal {
            channel,
            call_id,
            payload,
            handles,
        });
    }

    pub fn reply_error(&self, channel: ChannelId, call_id: u32, error: Error) {
        self.shared.push(ServiceCmd::ReplyError {
            channel,
            call_id,
            error,
        });
    }

    pub fn reply_cancelled(&self, channel: ChannelId, call_id: u32) {
        self.shared
            .push(ServiceCmd::ReplyCancelled { channel, call_id });
    }

    pub fn send_stream_item(
        &self,
        channel: ChannelId,
        call_id: u32,
        payload: Vec<u8>,
        handles: HandleSet,
    ) {
        self.shared.push(ServiceCmd::StreamItem {
            channel,
            call_id,
            payload,
            handles,
        });
    }

    pub fn send_event(
        &self,
        channel: ChannelId,
        event_id: u16,
        payload: Vec<u8>,
        handles: HandleSet,
        coalesce: bool,
    ) {
        self.shared.push(ServiceCmd::SendEvent {
            channel,
            event_id,
            payload,
            handles,
            coalesce,
        });
    }

    pub fn rearm_coalesced_event(&self, channel: ChannelId, event_id: u16) {
        self.shared
            .push(ServiceCmd::RearmCoalesced { channel, event_id });
    }

    pub fn close_channel(&self, channel: ChannelId) {
        self.shared.push(ServiceCmd::CloseChannel(channel));
    }

    /// Let the loop go round once, so that [`ServiceHandler::before_wait`] is called.
    pub fn wake(&self) {
        self.shared.cmds.wake();
    }

    /// End the loop. Whatever was sent before is still handed to the channels.
    pub fn stop(&self) {
        self.shared.push(ServiceCmd::Shutdown);
    }

    pub fn open_channel_count(&self) -> usize {
        self.shared.open_channels.load(Ordering::Relaxed)
    }
}

/// Owned service `epoll` thread. Dropping it shuts down cleanly and joins the thread.
pub struct ServiceLoop {
    handle: ServiceHandle,
    thread: Option<JoinHandle<()>>,
}

impl ServiceLoop {
    /// Serve on this thread, until [`ServiceHandle::stop`]. `start` makes the service.
    pub fn run<H: ServiceHandler>(
        config: ServiceConfig,
        start: impl FnOnce(ServiceHandle) -> H,
    ) -> io::Result<()> {
        let poller = Poller::new()?;
        let shared = ServiceShared::new(&poller);
        let handler = start(ServiceHandle {
            shared: Arc::clone(&shared),
        });
        if let Some(fd) = handler.watched() {
            poller.add(fd, WATCHED_TOKEN, false)?;
        }
        run_service_loop(poller, config, handler, shared);
        Ok(())
    }

    pub fn spawn<H: ServiceHandler>(config: ServiceConfig, handler: H) -> io::Result<Self> {
        let poller = Poller::new()?;
        if let Some(fd) = handler.watched() {
            poller.add(fd, WATCHED_TOKEN, false)?;
        }
        let shared = ServiceShared::new(&poller);
        let thread_shared = Arc::clone(&shared);
        let thread = thread::Builder::new()
            .name("frt-ipc-service".into())
            .spawn(move || run_service_loop(poller, config, handler, thread_shared))?;
        Ok(Self {
            handle: ServiceHandle { shared },
            thread: Some(thread),
        })
    }

    pub fn handle(&self) -> ServiceHandle {
        self.handle.clone()
    }

    pub fn add_channel(&self, socket: Socket, mode: ChannelMode) -> ChannelId {
        self.handle.add_channel(socket, mode)
    }

    pub fn open_channel_count(&self) -> usize {
        self.handle.open_channel_count()
    }

    pub fn shutdown(mut self) {
        self.shutdown_inner();
    }

    fn shutdown_inner(&mut self) {
        if let Some(join) = self.thread.take() {
            self.handle.shared.push(ServiceCmd::Shutdown);
            let _ = join.join();
        }
    }
}

impl Drop for ServiceLoop {
    fn drop(&mut self) {
        self.shutdown_inner();
    }
}

fn run_service_loop<H: ServiceHandler>(
    poller: Poller,
    config: ServiceConfig,
    mut handler: H,
    shared: Arc<ServiceShared>,
) {
    let mut channels: HashMap<ChannelId, ServiceChannelEntry> = HashMap::new();
    let mut closing: HashMap<ChannelId, (ServiceChannelEntry, Instant)> = HashMap::new();
    let mut closed_queue: Vec<ChannelId> = Vec::new();
    let mut events = [libc::epoll_event { events: 0, u64: 0 }; 64];
    let mut recv_buf = vec![0u8; MAX_MESSAGE_BYTES];
    let recv_array: &mut [u8; MAX_MESSAGE_BYTES] = recv_buf.as_mut_slice().try_into().unwrap();
    let mut running = true;
    let mut pending = VecDeque::new();

    macro_rules! context {
        () => {
            ServiceContext {
                poller: &poller,
                channels: &mut channels,
                closing: &mut closing,
                closed_queue: &mut closed_queue,
                shared: &shared,
                config,
            }
        };
    }

    let watched = handler.watched();
    let mut to_write = false;

    while running {
        let wait = handler.before_wait(&mut context!());
        if let Some(fd) = watched
            && wait.to_write != to_write
            && poller.modify(fd, WATCHED_TOKEN, wait.to_write).is_ok()
        {
            to_write = wait.to_write;
        }
        let deadlines = channels.values().filter_map(|e| e.state.next_deadline());
        let closings = closing.values().map(|(_, until)| *until);
        let nearest = deadlines.chain(closings).chain(wait.until).min();
        // A channel that the handler has just closed is reported now, and not after the next event.
        let timeout_ms = if closed_queue.is_empty() {
            deadline_to_timeout_ms(nearest)
        } else {
            0
        };
        let Ok(n) = poller.wait(&mut events, timeout_ms) else {
            break;
        };

        let now = Instant::now();
        let mut wake_triggered = false;

        for ev in &events[..n] {
            if ev.u64 == WAKE_TOKEN {
                wake_triggered = true;
                continue;
            }
            if ev.u64 == WATCHED_TOKEN {
                handler.on_watched(&mut context!());
                continue;
            }
            let cid = ChannelId(ev.u64);
            let flags = ev.events as i32;

            if let Some((entry, _)) = closing.get_mut(&cid) {
                let is_over = entry.state.flush_to_socket(&entry.socket).is_err()
                    || !entry.state.has_pending_outbound()
                    || (flags & (libc::EPOLLHUP | libc::EPOLLERR)) != 0;
                if is_over {
                    poller.remove(entry.socket.as_raw_fd());
                    closing.remove(&cid);
                }
                continue;
            }

            // 1. Handle writability first if armed.
            if (flags & libc::EPOLLOUT) != 0 {
                let mut ctx = context!();
                ctx.flush_or_mark_closed(cid);
            }

            // 2. Read what has arrived, but not forever. A hangup waits until all of it is read.
            let mut peer_closed = false;
            let mut is_read = false;
            if (flags & (libc::EPOLLIN | libc::EPOLLHUP | libc::EPOLLRDHUP | libc::EPOLLERR)) != 0 {
                for _ in 0..MAX_FRAMES_PER_ROUND {
                    let Some(entry) = channels.get(&cid) else {
                        break;
                    };
                    let recv = entry.socket.recv_into(recv_array);
                    match recv {
                        Ok(RecvBorrow::Frame {
                            header,
                            payload,
                            handles,
                        }) => {
                            let payload_owned = payload.to_vec();
                            let proto_res = {
                                let Some(entry) = channels.get_mut(&cid) else {
                                    break;
                                };
                                entry.state.on_frame(header, payload_owned, handles, now)
                            };
                            match proto_res {
                                Ok(proto_ev) => {
                                    let mut ctx = context!();
                                    match proto_ev {
                                        ProtocolEvent::HandshakeComplete { negotiated_version } => {
                                            handler.on_connected(cid, negotiated_version, &mut ctx);
                                        }
                                        ProtocolEvent::IncomingCall {
                                            call_id,
                                            method,
                                            initial_credit,
                                            payload,
                                            handles,
                                        } => {
                                            handler.on_call(
                                                cid,
                                                IncomingCall {
                                                    call_id,
                                                    method,
                                                    initial_credit,
                                                    payload,
                                                    handles,
                                                },
                                                &mut ctx,
                                            );
                                        }
                                        ProtocolEvent::CallRejectedBusy { .. } => {
                                            ctx.flush_or_mark_closed(cid);
                                        }
                                        ProtocolEvent::CallCancelled { call_id } => {
                                            handler.on_cancel(cid, call_id, &mut ctx);
                                        }
                                        ProtocolEvent::StreamCredit {
                                            call_id,
                                            delta,
                                            total_credit,
                                            ..
                                        } => {
                                            handler.on_credit(
                                                cid,
                                                call_id,
                                                delta,
                                                total_credit,
                                                &mut ctx,
                                            );
                                        }
                                        ProtocolEvent::IgnoredLateControl { .. }
                                        | ProtocolEvent::ReplyItem { .. }
                                        | ProtocolEvent::ReplyFinal { .. }
                                        | ProtocolEvent::ReplyError { .. }
                                        | ProtocolEvent::ReplyCancelled { .. }
                                        | ProtocolEvent::Event { .. } => {}
                                    }
                                }
                                Err(_) => {
                                    if let Some(mut entry) = channels.remove(&cid) {
                                        poller.remove(entry.socket.as_raw_fd());
                                        entry.state.close(CloseReason::PeerClosed);
                                        shared.open_channels.fetch_sub(1, Ordering::Relaxed);
                                        closed_queue.push(cid);
                                    }
                                    break;
                                }
                            }
                        }
                        Ok(RecvBorrow::WouldBlock) => {
                            is_read = true;
                            break;
                        }
                        Ok(RecvBorrow::Closed) => {
                            peer_closed = true;
                            break;
                        }
                        Err(_) => {
                            if let Some(mut entry) = channels.remove(&cid) {
                                poller.remove(entry.socket.as_raw_fd());
                                entry.state.close(CloseReason::IoError);
                                shared.open_channels.fetch_sub(1, Ordering::Relaxed);
                                closed_queue.push(cid);
                            }
                            break;
                        }
                    }
                }
            }

            // 3. Only then close on EOF / HUP / RDHUP / ERR.
            let hung_up = (flags & (libc::EPOLLHUP | libc::EPOLLRDHUP | libc::EPOLLERR)) != 0;
            if (peer_closed || (is_read && hung_up))
                && let Some(mut entry) = channels.remove(&cid)
            {
                poller.remove(entry.socket.as_raw_fd());
                entry.state.close(CloseReason::PeerClosed);
                shared.open_channels.fetch_sub(1, Ordering::Relaxed);
                closed_queue.push(cid);
            }
        }

        // 4. Process local commands (replies, events, new channels, shutdown).
        if wake_triggered {
            poller.drain_wake();
            pending = shared.cmds.take();
            while let Some(cmd) = pending.pop_front() {
                match cmd {
                    ServiceCmd::AddChannel { id, socket, mode } => {
                        context!().register(id, socket, mode);
                    }
                    ServiceCmd::ReplyFinal {
                        channel,
                        call_id,
                        payload,
                        handles,
                    } => {
                        let mut ctx = context!();
                        let _ = ctx.reply_final(channel, call_id, &payload, handles);
                    }
                    ServiceCmd::ReplyError {
                        channel,
                        call_id,
                        error,
                    } => {
                        let mut ctx = context!();
                        let _ = ctx.reply_error(channel, call_id, error);
                    }
                    ServiceCmd::ReplyCancelled { channel, call_id } => {
                        let mut ctx = context!();
                        let _ = ctx.reply_cancelled(channel, call_id);
                    }
                    ServiceCmd::StreamItem {
                        channel,
                        call_id,
                        payload,
                        handles,
                    } => {
                        let mut ctx = context!();
                        let sent = ctx.send_stream_item(channel, call_id, &payload, handles);
                        if !matches!(sent, Ok(true)) {
                            handler.on_unsent(channel, payload, &mut ctx);
                        }
                    }
                    ServiceCmd::SendEvent {
                        channel,
                        event_id,
                        payload,
                        handles,
                        coalesce,
                    } => {
                        let mut ctx = context!();
                        let _ = ctx.send_event(channel, event_id, &payload, handles, coalesce);
                    }
                    ServiceCmd::RearmCoalesced { channel, event_id } => {
                        if let Some(entry) = channels.get_mut(&channel) {
                            entry.state.rearm_coalesced_event(event_id);
                        }
                    }
                    ServiceCmd::CloseChannel(channel) => {
                        let mut ctx = context!();
                        ctx.close_channel(channel);
                    }
                    ServiceCmd::Shutdown => {
                        running = false;
                        break;
                    }
                }
            }
        }

        // 5. Expire any overdue call deadlines.
        let now = Instant::now();
        closing.retain(|_, (entry, until)| {
            let waits = *until > now;
            if !waits {
                poller.remove(entry.socket.as_raw_fd());
            }
            waits
        });
        let expired_channels: Vec<(ChannelId, Vec<u32>)> = channels
            .iter_mut()
            .filter_map(|(&cid, entry)| {
                let ids = entry.state.expire_deadlines(now);
                (!ids.is_empty()).then_some((cid, ids))
            })
            .collect();
        for (cid, ids) in expired_channels {
            let mut ctx = context!();
            ctx.flush_or_mark_closed(cid);
            for call_id in ids {
                handler.on_timeout(cid, call_id, &mut ctx);
            }
        }

        // 6. Deliver close notifications to the handler so it frees per-channel state.
        while let Some(cid) = closed_queue.pop() {
            let mut ctx = context!();
            handler.on_closed(cid, &mut ctx);
        }
    }

    for cmd in pending.into_iter().chain(shared.cmds.end()) {
        shared.drop_unread(cmd);
    }
    // Shutdown: close every remaining channel cleanly and notify handler.
    let remaining: Vec<ChannelId> = channels.keys().copied().collect();
    for cid in remaining {
        if let Some(mut entry) = channels.remove(&cid) {
            let _ = entry.state.flush_to_socket(&entry.socket);
            poller.remove(entry.socket.as_raw_fd());
            entry.state.close(CloseReason::LocalClose);
            shared.open_channels.fetch_sub(1, Ordering::Relaxed);
            let mut ctx = context!();
            handler.on_closed(cid, &mut ctx);
        }
    }
}

// ---------------------------------------------------------------------------
// App event loop
// ---------------------------------------------------------------------------

struct Waiter<T> {
    state: Mutex<Option<T>>,
    cv: Condvar,
}

impl<T> Waiter<T> {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(None),
            cv: Condvar::new(),
        })
    }

    fn complete(&self, value: T) {
        let mut g = self.state.lock().unwrap();
        if g.is_none() {
            *g = Some(value);
            self.cv.notify_all();
        }
    }

    fn wait(&self) -> T {
        let mut g = self.state.lock().unwrap();
        loop {
            if let Some(v) = g.take() {
                return v;
            }
            g = self.cv.wait(g).unwrap();
        }
    }

    /// `None` if nothing comes in this time.
    fn wait_for(&self, time: Duration) -> Option<T> {
        let g = self.state.lock().unwrap();
        let (mut g, _) = (self.cv)
            .wait_timeout_while(g, time, |value| value.is_none())
            .unwrap();
        g.take()
    }
}

type UnaryResult = Result<(Vec<u8>, HandleSet), CallError>;

enum StreamMsg {
    Item(Vec<u8>, HandleSet),
    End,
    Error(CallError),
}

/// What another app has sent and nobody has read yet. A service is trusted and has no limit.
#[derive(Default)]
struct Unread {
    bytes: usize,
    handles: usize,
}

impl Unread {
    fn add(&mut self, payload: &[u8], handles: &HandleSet) {
        self.bytes += HEADER_LEN + payload.len();
        self.handles += handles.len();
    }

    fn remove(&mut self, payload: &[u8], handles: &HandleSet) {
        self.bytes -= HEADER_LEN + payload.len();
        self.handles -= handles.len();
    }

    fn is_too_much(&self) -> bool {
        self.bytes > MAX_OUTBOUND_BYTES || self.handles > MAX_OUTBOUND_HANDLES
    }
}

/// The credit limits the bytes of a stream, but not its handles.
struct StreamInbox {
    queue: Mutex<(VecDeque<StreamMsg>, Unread)>,
    cv: Condvar,
}

impl StreamInbox {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            queue: Mutex::default(),
            cv: Condvar::new(),
        })
    }

    /// Returns whether too many handles are unread.
    fn push(&self, msg: StreamMsg) -> bool {
        let mut q = self.queue.lock().unwrap();
        if let StreamMsg::Item(payload, handles) = &msg {
            q.1.add(payload, handles);
        }
        q.0.push_back(msg);
        self.cv.notify_all();
        q.1.handles > MAX_OUTBOUND_HANDLES
    }

    fn pop_blocking(&self) -> StreamMsg {
        let mut q = self.queue.lock().unwrap();
        loop {
            if let Some(msg) = q.0.pop_front() {
                if let StreamMsg::Item(payload, handles) = &msg {
                    q.1.remove(payload, handles);
                }
                return msg;
            }
            q = self.cv.wait(q).unwrap();
        }
    }
}

#[derive(Default)]
struct Events {
    queue: VecDeque<IncomingEvent>,
    unread: Unread,
    is_closed: bool,
}

impl Events {
    fn pop(&mut self) -> Option<IncomingEvent> {
        let event = self.queue.pop_front()?;
        self.unread.remove(&event.payload, &event.handles);
        Some(event)
    }
}

struct EventInbox {
    queue: Mutex<Events>,
    cv: Condvar,
}

impl EventInbox {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            queue: Mutex::default(),
            cv: Condvar::new(),
        })
    }

    /// Returns whether too much is unread.
    fn push(&self, ev: IncomingEvent) -> bool {
        let mut g = self.queue.lock().unwrap();
        g.unread.add(&ev.payload, &ev.handles);
        g.queue.push_back(ev);
        self.cv.notify_all();
        g.unread.is_too_much()
    }

    fn mark_closed(&self) {
        let mut g = self.queue.lock().unwrap();
        g.is_closed = true;
        self.cv.notify_all();
    }

    fn try_pop(&self) -> Option<IncomingEvent> {
        self.queue.lock().unwrap().pop()
    }

    fn pop_blocking(&self) -> Option<IncomingEvent> {
        let mut g = self.queue.lock().unwrap();
        loop {
            if let Some(ev) = g.pop() {
                return Some(ev);
            }
            if g.is_closed {
                return None;
            }
            g = self.cv.wait(g).unwrap();
        }
    }
}

enum PendingCallWaiter {
    Unary(Arc<Waiter<UnaryResult>>),
    Stream(Arc<StreamInbox>),
}

struct HandshakeSlot {
    state: Mutex<Option<Result<u16, Error>>>,
    cv: Condvar,
}

impl HandshakeSlot {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(None),
            cv: Condvar::new(),
        })
    }

    fn set(&self, res: Result<u16, Error>) {
        let mut g = self.state.lock().unwrap();
        if g.is_none() {
            *g = Some(res);
            self.cv.notify_all();
        }
    }

    fn wait(&self) -> Result<u16, Error> {
        let mut g = self.state.lock().unwrap();
        loop {
            if let Some(res) = *g {
                return res;
            }
            g = self.cv.wait(g).unwrap();
        }
    }
}

struct AppChannelEntry {
    socket: Option<Socket>,
    state: ChannelState,
    epoll_out_armed: bool,
    handshake: Arc<HandshakeSlot>,
    events: Arc<EventInbox>,
    waiters: HashMap<u32, PendingCallWaiter>,
}

impl AppChannelEntry {
    /// Whoever waits for something from this channel hears that it is closed.
    fn close(&mut self, reason: CloseReason) {
        self.socket = None;
        self.state.close(reason);
        self.handshake.set(Err(Error::Closed));
        self.events.mark_closed();
        for (_, waiter) in self.waiters.drain() {
            match waiter {
                PendingCallWaiter::Unary(w) => w.complete(Err(CallError::Service(Error::Closed))),
                PendingCallWaiter::Stream(inbox) => {
                    inbox.push(StreamMsg::Error(CallError::Service(Error::Closed)));
                }
            }
        }
    }
}

type SharedAppEntry = Arc<Mutex<AppChannelEntry>>;

enum AppCmd {
    AddChannel {
        id: ChannelId,
        entry: SharedAppEntry,
    },
    SyncChannel(ChannelId),
    CloseChannel(ChannelId),
    Shutdown,
}

struct AppShared {
    cmds: Commands<AppCmd>,
    next_id: AtomicU64,
}

impl AppShared {
    fn push(&self, cmd: AppCmd) {
        if let Err(cmd) = self.cmds.push(cmd) {
            Self::drop_unread(cmd);
        }
    }

    /// Nobody will carry this out. Whoever waits for a channel hears that it is closed.
    fn drop_unread(cmd: AppCmd) {
        if let AppCmd::AddChannel { entry, .. } = cmd {
            entry.lock().unwrap().close(CloseReason::LocalClose);
        }
    }
}

/// Owned single-thread app `epoll` driver (sandbox-safe: uses only allowed syscalls).
pub struct AppLoop {
    shared: Arc<AppShared>,
    thread: Option<JoinHandle<()>>,
}

impl AppLoop {
    /// Spawn the app channel thread. `on_wake` is invoked whenever an event arrives, and when the
    /// other side has closed a channel (e.g. to wake the UI thread).
    pub fn spawn(on_wake: impl Fn() + Send + 'static) -> io::Result<Self> {
        let poller = Poller::new()?;
        let shared = Arc::new(AppShared {
            cmds: Commands::new(&poller),
            next_id: AtomicU64::new(1),
        });
        let thread_shared = Arc::clone(&shared);
        let thread = thread::Builder::new()
            .name("frt-ipc-app".into())
            .spawn(move || run_app_loop(poller, thread_shared, Box::new(on_wake)))?;
        Ok(Self {
            shared,
            thread: Some(thread),
        })
    }

    /// Register an open channel socket and immediately initiate the `Hello` handshake.
    pub fn add_channel(&self, socket: Socket, local_version: u16, mode: ChannelMode) -> AppChannel {
        self.add_channel_with_limit(socket, local_version, mode, true)
    }

    /// Test helper: register a channel with optional local 32-call limit enforcement disabled.
    pub fn add_channel_with_limit(
        &self,
        socket: Socket,
        local_version: u16,
        mode: ChannelMode,
        enforce_local_limit: bool,
    ) -> AppChannel {
        let id = ChannelId(self.shared.next_id.fetch_add(1, Ordering::Relaxed));
        let handshake = HandshakeSlot::new();
        let events = EventInbox::new();
        let state =
            ChannelState::new(mode, local_version).with_local_call_limit(enforce_local_limit);
        let entry = Arc::new(Mutex::new(AppChannelEntry {
            socket: Some(socket),
            state,
            epoll_out_armed: false,
            handshake: Arc::clone(&handshake),
            events: Arc::clone(&events),
            waiters: HashMap::new(),
        }));
        self.shared.push(AppCmd::AddChannel {
            id,
            entry: Arc::clone(&entry),
        });
        AppChannel {
            id,
            shared: Arc::clone(&self.shared),
            entry,
            handshake,
            events,
        }
    }

    pub fn shutdown(mut self) {
        self.shutdown_inner();
    }

    fn shutdown_inner(&mut self) {
        if let Some(join) = self.thread.take() {
            self.shared.push(AppCmd::Shutdown);
            let _ = join.join();
        }
    }
}

impl Drop for AppLoop {
    fn drop(&mut self) {
        self.shutdown_inner();
    }
}

/// Client handle to one channel managed by an [`AppLoop`]. Implements [`ClientTransport`].
#[derive(Clone)]
pub struct AppChannel {
    id: ChannelId,
    shared: Arc<AppShared>,
    entry: SharedAppEntry,
    handshake: Arc<HandshakeSlot>,
    events: Arc<EventInbox>,
}

impl AppChannel {
    pub fn id(&self) -> ChannelId {
        self.id
    }

    /// Wait until the `Hello` handshake completes and return the negotiated interface version.
    pub fn wait_handshake(&self) -> Result<u16, Error> {
        self.handshake.wait()
    }

    /// Non-blocking pop of an incoming event.
    pub fn try_recv_event(&self) -> Option<IncomingEvent> {
        self.events.try_pop()
    }

    /// Blocking pop of the next incoming event, returning `None` when the channel closes.
    pub fn recv_event(&self) -> Option<IncomingEvent> {
        self.events.pop_blocking()
    }

    /// Close this channel explicitly.
    pub fn close(&self) {
        self.shared.push(AppCmd::CloseChannel(self.id));
    }

    /// Whether calls can no longer work. It does not wait for the handshake.
    pub fn is_closed(&self) -> bool {
        let g = self.entry.lock().unwrap();
        g.socket.is_none() || g.state.is_closed() || g.state.is_peer_gone()
    }

    /// Send a call and return at once. The caller asks for the reply when it suits, so that a user
    /// interface never waits longer than it wants to. Only the handshake must be over already.
    pub fn start_unary(
        &self,
        method: u16,
        payload: Vec<u8>,
        handles: HandleSet,
    ) -> Result<PendingCall, CallError> {
        if self.handshake.wait().is_err() {
            return Err(CallError::Service(Error::Closed));
        }
        let waiter = Waiter::new();
        let need_sync = {
            let mut g = self.entry.lock().unwrap();
            let AppChannelEntry {
                socket,
                state,
                waiters,
                ..
            } = &mut *g;
            let Some(sock) = socket.as_ref() else {
                return Err(CallError::Service(Error::Closed));
            };
            let res = if !state.mode().queues_new() {
                state.send_call_direct(sock, method, false, 0, &payload, handles)
            } else {
                state.start_call(method, false, 0, &payload, handles)
            };
            let call_id = match res {
                Ok(cid) => cid,
                Err(err) => {
                    let closed = err == Error::Closed || state.is_closed();
                    drop(g);
                    if closed {
                        self.shared.push(AppCmd::SyncChannel(self.id));
                    }
                    return Err(CallError::Service(err));
                }
            };
            waiters.insert(call_id, PendingCallWaiter::Unary(Arc::clone(&waiter)));
            if state.mode().queues_new()
                && (state.flush_to_socket(sock).is_err() || state.is_closed())
            {
                waiters.remove(&call_id);
                drop(g);
                self.shared.push(AppCmd::SyncChannel(self.id));
                return Err(CallError::Service(Error::Closed));
            }
            state.has_pending_outbound() || state.is_closed()
        };
        if need_sync {
            self.shared.push(AppCmd::SyncChannel(self.id));
        }
        Ok(PendingCall { waiter })
    }
}

/// A call from [`AppChannel::start_unary`] whose reply may not be there yet. Dropping it does not
/// cancel the call.
pub struct PendingCall {
    waiter: Arc<Waiter<UnaryResult>>,
}

impl PendingCall {
    pub fn wait(self) -> Result<(Vec<u8>, HandleSet), CallError> {
        self.waiter.wait()
    }

    /// The reply, if it comes in this time. It is returned only once.
    pub fn wait_for(&mut self, time: Duration) -> Option<Result<(Vec<u8>, HandleSet), CallError>> {
        self.waiter.wait_for(time)
    }
}

impl ClientTransport for AppChannel {
    type Stream = AppStream;

    fn negotiated_version(&self) -> u16 {
        self.handshake.wait().unwrap_or(0)
    }

    fn call_unary(
        &self,
        method: u16,
        payload: Vec<u8>,
        handles: HandleSet,
    ) -> Result<(Vec<u8>, HandleSet), CallError> {
        self.start_unary(method, payload, handles)?.wait()
    }

    fn call_stream(
        &self,
        method: u16,
        initial_credit: u32,
        payload: Vec<u8>,
        handles: HandleSet,
    ) -> Result<Self::Stream, CallError> {
        let negotiated = self
            .handshake
            .wait()
            .map_err(|_| CallError::Service(Error::Closed))?;
        let inbox = StreamInbox::new();
        let (call_id, need_sync) = {
            let mut g = self.entry.lock().unwrap();
            let AppChannelEntry {
                socket,
                state,
                waiters,
                ..
            } = &mut *g;
            let Some(sock) = socket.as_ref() else {
                return Err(CallError::Service(Error::Closed));
            };
            let res = if !state.mode().queues_new() {
                state.send_call_direct(sock, method, true, initial_credit, &payload, handles)
            } else {
                state.start_call(method, true, initial_credit, &payload, handles)
            };
            let call_id = match res {
                Ok(cid) => cid,
                Err(err) => {
                    let closed = err == Error::Closed || state.is_closed();
                    drop(g);
                    if closed {
                        self.shared.push(AppCmd::SyncChannel(self.id));
                    }
                    return Err(CallError::Service(err));
                }
            };
            waiters.insert(call_id, PendingCallWaiter::Stream(Arc::clone(&inbox)));
            if state.mode().queues_new()
                && (state.flush_to_socket(sock).is_err() || state.is_closed())
            {
                waiters.remove(&call_id);
                drop(g);
                self.shared.push(AppCmd::SyncChannel(self.id));
                return Err(CallError::Service(Error::Closed));
            }
            (call_id, state.has_pending_outbound() || state.is_closed())
        };
        if need_sync {
            self.shared.push(AppCmd::SyncChannel(self.id));
        }
        Ok(AppStream {
            channel: self.id,
            call_id,
            negotiated,
            shared: Arc::clone(&self.shared),
            entry: Arc::clone(&self.entry),
            inbox,
            finished: false,
        })
    }
}

/// Active client-side stream returned by [`AppChannel::call_stream`].
pub struct AppStream {
    channel: ChannelId,
    call_id: u32,
    negotiated: u16,
    shared: Arc<AppShared>,
    entry: SharedAppEntry,
    inbox: Arc<StreamInbox>,
    finished: bool,
}

impl ClientStream for AppStream {
    fn negotiated_version(&self) -> u16 {
        self.negotiated
    }

    fn next_raw(&mut self) -> Result<Option<(Vec<u8>, HandleSet)>, CallError> {
        if self.finished {
            return Ok(None);
        }
        match self.inbox.pop_blocking() {
            StreamMsg::Item(payload, handles) => Ok(Some((payload, handles))),
            StreamMsg::End => {
                self.finished = true;
                Ok(None)
            }
            StreamMsg::Error(err) => {
                self.finished = true;
                Err(err)
            }
        }
    }

    fn grant_credit(&mut self, bytes: u32) -> Result<(), CallError> {
        if self.finished {
            return Ok(());
        }
        let (res, need_sync) = {
            let mut g = self.entry.lock().unwrap();
            let AppChannelEntry { socket, state, .. } = &mut *g;
            let Some(sock) = socket.as_ref() else {
                return Err(CallError::Service(Error::Closed));
            };
            let res = state
                .send_credit(self.call_id, bytes)
                .map(|_| ())
                .map_err(CallError::Service);
            if res.is_ok() && (state.flush_to_socket(sock).is_err() || state.is_closed()) {
                drop(g);
                self.shared.push(AppCmd::SyncChannel(self.channel));
                return Err(CallError::Service(Error::Closed));
            }
            (res, state.has_pending_outbound() || state.is_closed())
        };
        if need_sync {
            self.shared.push(AppCmd::SyncChannel(self.channel));
        }
        res
    }

    fn cancel(&mut self) -> Result<(), CallError> {
        if self.finished {
            return Ok(());
        }
        let (res, need_sync) = {
            let mut g = self.entry.lock().unwrap();
            let AppChannelEntry { socket, state, .. } = &mut *g;
            let Some(sock) = socket.as_ref() else {
                return Err(CallError::Service(Error::Closed));
            };
            let res = state
                .send_cancel(self.call_id)
                .map(|_| ())
                .map_err(CallError::Service);
            if res.is_ok() && (state.flush_to_socket(sock).is_err() || state.is_closed()) {
                drop(g);
                self.shared.push(AppCmd::SyncChannel(self.channel));
                return Err(CallError::Service(Error::Closed));
            }
            (res, state.has_pending_outbound() || state.is_closed())
        };
        if need_sync {
            self.shared.push(AppCmd::SyncChannel(self.channel));
        }
        res
    }
}

fn close_app_channel(
    poller: &Poller,
    channels: &mut HashMap<ChannelId, SharedAppEntry>,
    cid: ChannelId,
    reason: CloseReason,
) {
    if let Some(arc) = channels.remove(&cid) {
        let mut entry = arc.lock().unwrap();
        if let Some(sock) = &entry.socket {
            poller.remove(sock.as_raw_fd());
        }
        entry.close(reason);
    }
}

/// Returns whether this has closed the channel, because the other side is gone.
fn flush_app_channel(
    poller: &Poller,
    channels: &mut HashMap<ChannelId, SharedAppEntry>,
    cid: ChannelId,
) -> bool {
    let closed = if let Some(arc) = channels.get(&cid) {
        let mut g = arc.lock().unwrap();
        let AppChannelEntry {
            socket,
            state,
            epoll_out_armed,
            ..
        } = &mut *g;
        let Some(sock) = socket.as_ref() else {
            return false;
        };
        if state.is_closed() || state.flush_to_socket(sock).is_err() || state.is_closed() {
            true
        } else {
            let want_out = state.has_pending_outbound();
            if want_out != *epoll_out_armed {
                let _ = poller.modify(sock.as_raw_fd(), cid.0, want_out);
                *epoll_out_armed = want_out;
            }
            false
        }
    } else {
        false
    };
    if closed {
        close_app_channel(poller, channels, cid, CloseReason::PeerClosed);
    }
    closed
}

fn run_app_loop(poller: Poller, shared: Arc<AppShared>, on_wake: Box<dyn Fn() + Send>) {
    let mut channels: HashMap<ChannelId, SharedAppEntry> = HashMap::new();
    let mut events = [libc::epoll_event { events: 0, u64: 0 }; 64];
    let mut recv_buf = vec![0u8; MAX_MESSAGE_BYTES];
    let recv_array: &mut [u8; MAX_MESSAGE_BYTES] = recv_buf.as_mut_slice().try_into().unwrap();
    let mut running = true;
    let mut pending = VecDeque::new();

    while running {
        // App thread has no periodic timers: blocks indefinitely (-1) when idle -> 0 wakeups.
        let Ok(n) = poller.wait(&mut events, -1) else {
            break;
        };
        let now = Instant::now();
        let mut wake_triggered = false;

        for ev in &events[..n] {
            if ev.u64 == WAKE_TOKEN {
                wake_triggered = true;
                continue;
            }
            let cid = ChannelId(ev.u64);
            let flags = ev.events as i32;

            if (flags & libc::EPOLLOUT) != 0 && flush_app_channel(&poller, &mut channels, cid) {
                on_wake();
            }

            // Read what has arrived, but not forever. A hangup waits until all of it is read.
            let mut peer_closed = false;
            let mut is_read = false;
            let mut close_reason = None;
            let mut wake_ui_count = 0usize;
            if (flags & (libc::EPOLLIN | libc::EPOLLHUP | libc::EPOLLRDHUP | libc::EPOLLERR)) != 0
                && let Some(arc) = channels.get(&cid).cloned()
            {
                let mut g = arc.lock().unwrap();
                for _ in 0..MAX_FRAMES_PER_ROUND {
                    let AppChannelEntry {
                        socket,
                        state,
                        handshake,
                        events: ev_inbox,
                        waiters,
                        ..
                    } = &mut *g;
                    let Some(sock) = socket.as_ref() else {
                        break;
                    };
                    match sock.recv_into(recv_array) {
                        Ok(RecvBorrow::Frame {
                            header,
                            payload,
                            handles,
                        }) => {
                            let payload_owned = payload.to_vec();
                            match state.on_frame(header, payload_owned, handles, now) {
                                Ok(ProtocolEvent::HandshakeComplete { negotiated_version }) => {
                                    handshake.set(Ok(negotiated_version));
                                }
                                Ok(ProtocolEvent::ReplyFinal {
                                    call_id,
                                    payload,
                                    handles,
                                }) => {
                                    if let Some(waiter) = waiters.remove(&call_id) {
                                        match waiter {
                                            PendingCallWaiter::Unary(w) => {
                                                w.complete(Ok((payload, handles)))
                                            }
                                            PendingCallWaiter::Stream(inbox) => {
                                                inbox.push(StreamMsg::End);
                                            }
                                        }
                                    }
                                }
                                Ok(ProtocolEvent::ReplyItem {
                                    call_id,
                                    payload,
                                    handles,
                                }) => {
                                    if let Some(PendingCallWaiter::Stream(inbox)) =
                                        waiters.get(&call_id)
                                        && inbox.push(StreamMsg::Item(payload, handles))
                                        && !state.mode().queues_new()
                                    {
                                        close_reason = Some(CloseReason::InboxFull);
                                        break;
                                    }
                                }
                                Ok(ProtocolEvent::ReplyError { call_id, error }) => {
                                    if let Some(waiter) = waiters.remove(&call_id) {
                                        match waiter {
                                            PendingCallWaiter::Unary(w) => {
                                                w.complete(Err(CallError::Service(error)))
                                            }
                                            PendingCallWaiter::Stream(inbox) => {
                                                inbox.push(StreamMsg::Error(CallError::Service(
                                                    error,
                                                )));
                                            }
                                        }
                                    }
                                }
                                Ok(ProtocolEvent::ReplyCancelled { call_id }) => {
                                    if let Some(waiter) = waiters.remove(&call_id) {
                                        match waiter {
                                            PendingCallWaiter::Unary(w) => {
                                                w.complete(Err(CallError::Cancelled))
                                            }
                                            PendingCallWaiter::Stream(inbox) => {
                                                inbox.push(StreamMsg::Error(CallError::Cancelled));
                                            }
                                        }
                                    }
                                }
                                Ok(ProtocolEvent::Event {
                                    event_id,
                                    payload,
                                    handles,
                                }) => {
                                    let is_full = ev_inbox.push(IncomingEvent {
                                        event_id,
                                        payload,
                                        handles,
                                    });
                                    wake_ui_count += 1;
                                    if is_full && !state.mode().queues_new() {
                                        close_reason = Some(CloseReason::InboxFull);
                                        break;
                                    }
                                }
                                // Nobody answers calls here, and each refusal would need room.
                                Ok(ProtocolEvent::IncomingCall { .. }) => {
                                    let kind = FrameKind::Call as u8;
                                    close_reason = Some(CloseReason::Protocol(
                                        Malformed::UnknownFrameKind(kind),
                                    ));
                                    break;
                                }
                                Ok(_) => {}
                                Err(reason) => {
                                    close_reason = Some(reason);
                                    break;
                                }
                            }
                        }
                        Ok(RecvBorrow::WouldBlock) => {
                            is_read = true;
                            break;
                        }
                        Ok(RecvBorrow::Closed) => {
                            peer_closed = true;
                            break;
                        }
                        Err(_) => {
                            close_reason = Some(CloseReason::IoError);
                            break;
                        }
                    }
                }
            }

            for _ in 0..wake_ui_count {
                on_wake();
            }

            if let Some(reason) = close_reason {
                close_app_channel(&poller, &mut channels, cid, reason);
                on_wake();
            } else if peer_closed
                || (is_read && (flags & (libc::EPOLLHUP | libc::EPOLLRDHUP | libc::EPOLLERR)) != 0)
            {
                close_app_channel(&poller, &mut channels, cid, CloseReason::PeerClosed);
                on_wake();
            }
        }

        if wake_triggered {
            poller.drain_wake();
            pending = shared.cmds.take();
            while let Some(cmd) = pending.pop_front() {
                match cmd {
                    AppCmd::AddChannel { id, entry } => {
                        let ok = {
                            let mut g = entry.lock().unwrap();
                            let AppChannelEntry {
                                socket,
                                state,
                                epoll_out_armed,
                                handshake,
                                events: ev_inbox,
                                ..
                            } = &mut *g;
                            if let Some(sock) = socket.as_ref() {
                                let flush_ok =
                                    state.flush_to_socket(sock).is_ok() && !state.is_closed();
                                if !flush_ok {
                                    handshake.set(Err(Error::Closed));
                                    ev_inbox.mark_closed();
                                    false
                                } else {
                                    let want_out = state.has_pending_outbound();
                                    if poller.add(sock.as_raw_fd(), id.0, want_out).is_err() {
                                        handshake.set(Err(Error::Closed));
                                        ev_inbox.mark_closed();
                                        false
                                    } else {
                                        *epoll_out_armed = want_out;
                                        true
                                    }
                                }
                            } else {
                                false
                            }
                        };
                        if ok {
                            channels.insert(id, entry);
                        }
                    }
                    AppCmd::SyncChannel(cid) => {
                        if flush_app_channel(&poller, &mut channels, cid) {
                            on_wake();
                        }
                    }
                    AppCmd::CloseChannel(cid) => {
                        flush_app_channel(&poller, &mut channels, cid);
                        close_app_channel(&poller, &mut channels, cid, CloseReason::LocalClose);
                    }
                    AppCmd::Shutdown => {
                        running = false;
                        break;
                    }
                }
            }
        }
    }

    for cmd in pending.into_iter().chain(shared.cmds.end()) {
        AppShared::drop_unread(cmd);
    }
    let remaining: Vec<ChannelId> = channels.keys().copied().collect();
    for cid in remaining {
        close_app_channel(&poller, &mut channels, cid, CloseReason::LocalClose);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame::{FLAG_END, FrameHeader, Hello, MAX_PAYLOAD_BYTES};
    use crate::socket::ChannelPair;

    struct EchoAndStreamService {
        stream_remaining: HashMap<(ChannelId, u32), usize>,
        closed_count: Arc<AtomicUsize>,
    }

    impl ServiceHandler for EchoAndStreamService {
        fn on_call(
            &mut self,
            channel: ChannelId,
            call: IncomingCall,
            ctx: &mut ServiceContext<'_>,
        ) {
            match call.method {
                // Method 0: immediate echo
                0 => {
                    let _ = ctx.reply_final(channel, call.call_id, &call.payload, HandleSet::new());
                }
                // Method 1: never replies (holds call open for Busy / Cancel / Timeout tests)
                1 => {}
                // Method 2: stream N chunks of 200 bytes gated by credit
                2 => {
                    let count = u32::from_le_bytes(call.payload[..4].try_into().unwrap()) as usize;
                    self.stream_remaining.insert((channel, call.call_id), count);
                    self.pump_stream(channel, call.call_id, ctx);
                }
                // Method 3: reply immediately AND close channel right away (tests EPOLLIN drain before HUP)
                3 => {
                    let _ = ctx.reply_final(channel, call.call_id, b"last-words", HandleSet::new());
                    ctx.close_channel(channel);
                }
                // Method 4: fire coalesced event 7 three times; method 5 re-arms event 7
                4 => {
                    let _ = ctx.send_event(channel, 7, b"changed", HandleSet::new(), true);
                    let _ = ctx.send_event(channel, 7, b"changed", HandleSet::new(), true);
                    let _ = ctx.send_event(channel, 7, b"changed", HandleSet::new(), true);
                    let _ = ctx.reply_final(channel, call.call_id, b"ok", HandleSet::new());
                }
                5 => {
                    ctx.rearm_coalesced_event(channel, 7);
                    let _ = ctx.reply_final(channel, call.call_id, b"rearmed", HandleSet::new());
                }
                _ => {
                    let _ = ctx.reply_error(channel, call.call_id, Error::NotFound);
                }
            }
        }

        fn on_credit(
            &mut self,
            channel: ChannelId,
            call_id: u32,
            _delta: u32,
            _total_credit: i64,
            ctx: &mut ServiceContext<'_>,
        ) {
            self.pump_stream(channel, call_id, ctx);
        }

        fn on_cancel(&mut self, channel: ChannelId, call_id: u32, ctx: &mut ServiceContext<'_>) {
            self.stream_remaining.remove(&(channel, call_id));
            let _ = ctx.reply_cancelled(channel, call_id);
        }

        fn on_closed(&mut self, channel: ChannelId, _ctx: &mut ServiceContext<'_>) {
            self.stream_remaining.retain(|&(ch, _), _| ch != channel);
            self.closed_count.fetch_add(1, Ordering::Relaxed);
        }
    }

    impl EchoAndStreamService {
        fn pump_stream(&mut self, channel: ChannelId, call_id: u32, ctx: &mut ServiceContext<'_>) {
            let chunk = [0xab; 200];
            while let Some(rem) = self.stream_remaining.get_mut(&(channel, call_id)) {
                if *rem == 0 {
                    self.stream_remaining.remove(&(channel, call_id));
                    let _ = ctx.reply_final(channel, call_id, &[], HandleSet::new());
                    return;
                }
                match ctx.send_stream_item(channel, call_id, &chunk, HandleSet::new()) {
                    Ok(true) => *rem -= 1,
                    Ok(false) => return, // paused on credit <= 0
                    Err(_) => {
                        self.stream_remaining.remove(&(channel, call_id));
                        return;
                    }
                }
            }
        }
    }

    #[test]
    fn epoll_echo_stream_credit_cancel_timeout_coalesce_and_final_message_before_close() {
        let closed = Arc::new(AtomicUsize::new(0));
        let service = ServiceLoop::spawn(
            ServiceConfig {
                interface_version: 2,
                call_timeout: Duration::from_millis(120),
            },
            EchoAndStreamService {
                stream_remaining: HashMap::new(),
                closed_count: Arc::clone(&closed),
            },
        )
        .unwrap();

        let (wake, woke) = std::sync::mpsc::channel();
        let app = AppLoop::spawn(move || {
            wake.send(()).unwrap();
        })
        .unwrap();

        let (srv_sock, app_sock) = ChannelPair::service_to_app().unwrap();
        service.add_channel(srv_sock, ChannelMode::ServiceToApp);
        let ch = app.add_channel(app_sock, 3, ChannelMode::AppToService);
        assert_eq!(ch.wait_handshake(), Ok(2));

        // 1. Unary echo
        let (reply, _) = ch
            .call_unary(0, b"hello".to_vec(), HandleSet::new())
            .unwrap();
        assert_eq!(reply, b"hello");

        // 2. Credit-gated stream: 4 items of 200 bytes with 100 bytes initial credit
        let mut stream = ch
            .call_stream(2, 100, 4u32.to_le_bytes().to_vec(), HandleSet::new())
            .unwrap();
        // Item 1 overshoots 100 -> credit = -116, pauses.
        assert_eq!(stream.next_raw().unwrap().unwrap().0.len(), 200);
        // Grant 500 bytes -> enough for 2 more items (216 + 216 = 432 -> credit = -48).
        stream.grant_credit(500).unwrap();
        assert_eq!(stream.next_raw().unwrap().unwrap().0.len(), 200);
        assert_eq!(stream.next_raw().unwrap().unwrap().0.len(), 200);
        // Grant 500 more -> final item + END.
        stream.grant_credit(500).unwrap();
        assert_eq!(stream.next_raw().unwrap().unwrap().0.len(), 200);
        assert!(stream.next_raw().unwrap().is_none());

        // 3. Cancel active stream mid-flight
        let mut stream2 = ch
            .call_stream(2, 100, 10u32.to_le_bytes().to_vec(), HandleSet::new())
            .unwrap();
        assert_eq!(stream2.next_raw().unwrap().unwrap().0.len(), 200);
        stream2.cancel().unwrap();
        assert_eq!(stream2.next_raw().unwrap_err(), CallError::Cancelled);

        // 4. Expired deadline returns Timeout
        assert_eq!(
            ch.call_unary(1, vec![], HandleSet::new()).unwrap_err(),
            CallError::Service(Error::Timeout)
        );

        // The caller can also look for the reply whenever it wants, and gets it once.
        let mut slow = ch.start_unary(1, vec![], HandleSet::new()).unwrap();
        assert!(slow.wait_for(Duration::ZERO).is_none());
        assert!(slow.wait_for(Duration::from_millis(1)).is_none());
        let ended = slow.wait_for(Duration::from_secs(10)).unwrap();
        assert_eq!(ended.unwrap_err(), CallError::Service(Error::Timeout));
        assert!(slow.wait_for(Duration::ZERO).is_none());
        let fast = ch.start_unary(0, b"later".to_vec(), HandleSet::new());
        assert_eq!(fast.unwrap().wait().unwrap().0, b"later");

        // 5. Coalesced event wakes app and sends only once until re-armed
        ch.call_unary(4, vec![], HandleSet::new()).unwrap();
        let ev = ch.recv_event().expect("coalesced event");
        assert_eq!(ev.event_id, 7);
        // The loop queues the event before it calls on_wake.
        woke.recv_timeout(Duration::from_secs(2)).unwrap();
        // Second call without re-arming produces no extra event.
        ch.call_unary(4, vec![], HandleSet::new()).unwrap();
        assert!(ch.try_recv_event().is_none());
        // Re-arm and fire again -> delivered once more.
        ch.call_unary(5, vec![], HandleSet::new()).unwrap();
        ch.call_unary(4, vec![], HandleSet::new()).unwrap();
        assert_eq!(ch.recv_event().unwrap().event_id, 7);

        assert!(!ch.is_closed());
        while woke.try_recv().is_ok() {}

        // 6. Final message sent immediately before close() MUST still be delivered!
        let (last, _) = ch.call_unary(3, vec![], HandleSet::new()).unwrap();
        assert_eq!(last, b"last-words");
        // Subsequent call sees Closed.
        assert_eq!(
            ch.call_unary(0, vec![], HandleSet::new()).unwrap_err(),
            CallError::Service(Error::Closed)
        );
        // No event came, so only the end can have woken the app.
        woke.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(ch.is_closed());
        assert!(ch.start_unary(0, vec![], HandleSet::new()).is_err());

        app.shutdown();
        service.shutdown();
        assert_eq!(closed.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn handler_can_add_and_close_a_socket_before_returning() {
        struct Attach(Option<Socket>);
        impl ServiceHandler for Attach {
            fn on_call(
                &mut self,
                channel: ChannelId,
                call: IncomingCall,
                ctx: &mut ServiceContext<'_>,
            ) {
                let added = ctx.add_channel(self.0.take().unwrap(), ChannelMode::ServiceToApp);
                assert_ne!(added, channel);
                assert!(ctx.channels.contains_key(&added));
                ctx.close_channel(added);
                ctx.reply_final(channel, call.call_id, &[], HandleSet::new())
                    .unwrap();
            }
        }
        let (socket, peer) = ChannelPair::service_to_app().unwrap();
        let service = ServiceLoop::spawn(ServiceConfig::new(1), Attach(Some(socket))).unwrap();
        let (host, client) = ChannelPair::service_to_service().unwrap();
        service.add_channel(host, ChannelMode::ServiceToService);
        let app = AppLoop::spawn(|| {}).unwrap();
        let ctrl = app.add_channel(client, 1, ChannelMode::ServiceToService);
        ctrl.call_unary(0, vec![], HandleSet::new()).unwrap();
        assert_eq!(service.handle().open_channel_count(), 1);
        assert!(matches!(
            peer.recv_frame().unwrap(),
            crate::RecvOutcome::Frame(_)
        ));
        // A concurrent fork can hold a duplicate until exec. Wait for EOF, while
        // still requiring the handler to have removed the channel before replying.
        let mut fd = libc::pollfd {
            fd: peer.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        assert_eq!(unsafe { libc::poll(&mut fd, 1, 2000) }, 1);
        assert!(matches!(
            peer.recv_frame().unwrap(),
            crate::RecvOutcome::Closed
        ));
    }

    #[test]
    fn service_never_blocks_on_frozen_app_and_closes_over_1_mib() {
        let closed = Arc::new(AtomicUsize::new(0));
        struct BigReplyService(Arc<AtomicUsize>);
        impl ServiceHandler for BigReplyService {
            fn on_call(
                &mut self,
                channel: ChannelId,
                call: IncomingCall,
                ctx: &mut ServiceContext<'_>,
            ) {
                let big = vec![0x77; 64 * 1024 - 16];
                let _ = ctx.reply_final(channel, call.call_id, &big, HandleSet::new());
            }

            fn on_closed(&mut self, _channel: ChannelId, _ctx: &mut ServiceContext<'_>) {
                self.0.fetch_add(1, Ordering::Relaxed);
            }
        }

        let service =
            ServiceLoop::spawn(ServiceConfig::new(1), BigReplyService(Arc::clone(&closed)))
                .unwrap();

        // Frozen peer: sends Hello + 30 calls via raw Socket and NEVER reads replies!
        let (srv_sock, frozen_sock) = ChannelPair::service_to_app().unwrap();
        service.add_channel(srv_sock, ChannelMode::ServiceToApp);

        let hello = Hello {
            interface_version: 1,
        }
        .encode()
        .unwrap();
        frozen_sock
            .send_frame(FrameHeader::hello(), &hello, &[])
            .unwrap();
        for cid in 1..=30u32 {
            let _ = frozen_sock.send_frame(FrameHeader::call(0, cid, 0, 0), &[], &[]);
        }

        // Wait up to 2 s for the service to close the frozen channel on > 1 MiB overflow.
        let deadline = Instant::now() + Duration::from_secs(2);
        while closed.load(Ordering::Relaxed) == 0 {
            assert!(
                Instant::now() < deadline,
                "service did not close slow app exceeding 1 MiB"
            );
            thread::sleep(Duration::from_millis(5));
        }

        // Meanwhile an honest channel on the same service still works promptly!
        let app = AppLoop::spawn(|| {}).unwrap();
        let (srv2, app2) = ChannelPair::service_to_app().unwrap();
        service.add_channel(srv2, ChannelMode::ServiceToApp);
        let ch = app.add_channel(app2, 1, ChannelMode::AppToService);
        let (reply, _) = ch.call_unary(0, vec![], HandleSet::new()).unwrap();
        assert_eq!(reply.len(), MAX_PAYLOAD_BYTES);

        drop(frozen_sock);
        app.shutdown();
        service.shutdown();
    }

    #[test]
    fn app_to_app_256_kib_saturation_returns_busy() {
        let (left, right) = ChannelPair::app_to_app().unwrap();
        // Complete Hello handshake on right side manually so right never reads subsequent calls.
        let hello = Hello {
            interface_version: 1,
        }
        .encode()
        .unwrap();
        right.send_frame(FrameHeader::hello(), &hello, &[]).unwrap();

        let app = AppLoop::spawn(|| {}).unwrap();
        let ch = app.add_channel(left, 1, ChannelMode::AppToApp);
        assert_eq!(ch.wait_handshake(), Ok(1));

        // Drain client's Hello from right so only our big calls fill the 256 KiB kernel buffer.
        loop {
            match right.recv_frame().unwrap() {
                crate::RecvOutcome::Frame(f) => {
                    assert_eq!(f.header.kind, crate::FrameKind::Hello);
                    break;
                }
                crate::RecvOutcome::WouldBlock => thread::yield_now(),
                crate::RecvOutcome::Closed => panic!("closed"),
            }
        }

        // Spawn threads sending 64 KiB calls while `right` never reads -> once 256 KiB fills,
        // the next call returns Busy directly without closing the channel!
        let mut handles = Vec::new();
        let mut saw_busy = false;
        for _ in 0..8 {
            let c = ch.clone();
            handles.push(thread::spawn(move || {
                c.call_unary(0, vec![0xaa; MAX_PAYLOAD_BYTES], HandleSet::new())
            }));
            // Give the epoll thread a moment to push each frame into the kernel buffer.
            thread::sleep(Duration::from_millis(5));
        }
        // Check if at least one call got Busy right away while `right` is still blocked!
        let deadline = Instant::now() + Duration::from_secs(1);
        while Instant::now() < deadline {
            if handles.iter().any(|h| h.is_finished()) {
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }
        // Now drain `right` and reply to all calls that did fit so the other threads finish cleanly.
        let mut received = 0usize;
        while let Ok(crate::RecvOutcome::Frame(f)) = right.recv_frame() {
            received += 1;
            right
                .send_frame(
                    FrameHeader::reply(f.header.method, f.header.call, 0, FLAG_END),
                    b"ok",
                    &[],
                )
                .unwrap();
        }
        for h in handles {
            match h.join().unwrap() {
                Ok(_) => {}
                Err(CallError::Service(Error::Busy)) => saw_busy = true,
                Err(other) => panic!("unexpected app-to-app error: {other}"),
            }
        }
        assert!((3..=5).contains(&received), "received={received}");
        assert!(saw_busy, "expected Busy on 256 KiB app-to-app saturation");
        app.shutdown();
    }

    #[test]
    fn handles_that_outlive_their_loop_reach_nobody() {
        let service = ServiceLoop::spawn(
            ServiceConfig::new(1),
            EchoAndStreamService {
                stream_remaining: HashMap::new(),
                closed_count: Arc::default(),
            },
        )
        .unwrap();
        let app = AppLoop::spawn(|| {}).unwrap();
        let (srv, client) = ChannelPair::service_to_app().unwrap();
        let id = service.add_channel(srv, ChannelMode::ServiceToApp);
        let channel = app.add_channel(client, 1, ChannelMode::AppToService);
        channel.wait_handshake().unwrap();
        let handle = service.handle();
        let (service_wake, app_wake) = (
            Arc::downgrade(&handle.shared.cmds.wakefd),
            Arc::downgrade(&channel.shared.cmds.wakefd),
        );
        service.shutdown();
        app.shutdown();

        // So their numbers cannot belong to another file.
        assert!(service_wake.upgrade().is_some() && app_wake.upgrade().is_some());
        handle.reply_final(id, 1, b"late".to_vec(), HandleSet::new());
        handle.wake();
        channel.close();
        assert!(handle.shared.cmds.end().is_empty() && channel.shared.cmds.end().is_empty());

        // A channel that comes too late is closed, and not forgotten.
        let (srv, late) = ChannelPair::service_to_app().unwrap();
        handle.add_channel(srv, ChannelMode::ServiceToApp);
        assert_eq!(handle.open_channel_count(), 0);
        assert!(matches!(
            late.recv_frame().unwrap(),
            crate::RecvOutcome::Closed
        ));
        drop((handle, channel));
        assert!(service_wake.upgrade().is_none() && app_wake.upgrade().is_none());
    }

    /// Sends late `Cancel` frames from some threads without a pause, until it is dropped.
    struct Flood(Arc<std::sync::atomic::AtomicBool>, Vec<JoinHandle<u64>>);

    impl Flood {
        /// The socket must have sent its `Hello` and finished call 1.
        fn start(socket: Socket) -> Self {
            let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let socket = Arc::new(socket);
            let threads = (0..2)
                .map(|_| {
                    let (stop, socket) = (Arc::clone(&stop), Arc::clone(&socket));
                    thread::spawn(move || {
                        let mut sent = 0;
                        while !stop.load(Ordering::Relaxed) {
                            sent += u64::from(
                                socket.send_frame(FrameHeader::cancel(1), &[], &[]).is_ok(),
                            );
                        }
                        sent
                    })
                })
                .collect();
            Self(stop, threads)
        }

        fn end(self) -> u64 {
            self.0.store(true, Ordering::Relaxed);
            self.1.into_iter().map(|it| it.join().unwrap()).sum()
        }
    }

    fn say_hello(socket: &Socket) {
        let hello = Hello {
            interface_version: 1,
        };
        socket
            .send_frame(FrameHeader::hello(), &hello.encode().unwrap(), &[])
            .unwrap();
    }

    #[test]
    fn a_flooding_channel_does_not_keep_the_thread_for_itself() {
        let service = ServiceLoop::spawn(
            ServiceConfig {
                interface_version: 1,
                call_timeout: Duration::from_millis(100),
            },
            EchoAndStreamService {
                stream_remaining: HashMap::new(),
                closed_count: Arc::default(),
            },
        )
        .unwrap();
        let (srv, hostile) = ChannelPair::service_to_app().unwrap();
        service.add_channel(srv, ChannelMode::ServiceToApp);
        say_hello(&hostile);
        hostile
            .send_frame(FrameHeader::call(0, 1, 0, 0), &[], &[])
            .unwrap();
        let flood = Flood::start(hostile);

        // Everybody else is still served, calls still run out of time, and the service still ends.
        let (done, is_done) = std::sync::mpsc::channel();
        thread::spawn(move || {
            let app = AppLoop::spawn(|| {}).unwrap();
            let (srv, client) = ChannelPair::service_to_app().unwrap();
            service.add_channel(srv, ChannelMode::ServiceToApp);
            let channel = app.add_channel(client, 1, ChannelMode::AppToService);
            for _ in 0..200 {
                let reply = channel.call_unary(0, b"hello".to_vec(), HandleSet::new());
                assert_eq!(reply.unwrap().0, b"hello");
            }
            let late = channel.call_unary(1, vec![], HandleSet::new());
            assert_eq!(late.unwrap_err(), CallError::Service(Error::Timeout));
            service.shutdown();
            done.send(()).unwrap();
        });
        let in_time = is_done.recv_timeout(Duration::from_secs(20));
        let sent = flood.end();
        in_time.expect("the flood has kept the thread");
        assert!(sent > 1_000, "only {sent} frames were sent");
    }

    /// Counts calls and replies to them.
    struct Count(Arc<AtomicUsize>);

    impl ServiceHandler for Count {
        fn on_call(
            &mut self,
            channel: ChannelId,
            call: IncomingCall,
            ctx: &mut ServiceContext<'_>,
        ) {
            self.0.fetch_add(1, Ordering::Relaxed);
            let _ = ctx.reply_final(channel, call.call_id, &call.payload, HandleSet::new());
        }
    }

    #[test]
    fn calls_right_before_the_peer_closes_are_still_heard() {
        // The handle is added before or after the end, and the peer leaves something unread or not.
        // With `is_slow`, the service has replies for it that the socket cannot take.
        for case in 0..8 {
            let (is_late, reads, is_slow) = (case & 1 != 0, case & 2 != 0, case & 4 != 0);
            let count = Arc::new(AtomicUsize::new(0));
            let service =
                ServiceLoop::spawn(ServiceConfig::new(1), Count(Arc::clone(&count))).unwrap();
            let (srv, peer) = ChannelPair::service_to_app().unwrap();
            let mut srv = Some(srv);
            if !is_late {
                service.add_channel(srv.take().unwrap(), ChannelMode::ServiceToApp);
            }
            say_hello(&peer);
            let size = if is_slow && !is_late { 60_000 } else { 10 };
            for call in 1..=3 {
                let header = FrameHeader::call(0, call, 0, 0);
                while peer.send_frame(header, &vec![7; size], &[]).is_err() {
                    thread::yield_now();
                }
            }
            if reads {
                while !is_late && count.load(Ordering::Relaxed) < 3 {
                    thread::yield_now();
                }
                while let Ok(crate::RecvOutcome::Frame(_)) = peer.recv_frame() {}
            }
            drop(peer);
            if let Some(srv) = srv {
                service.add_channel(srv, ChannelMode::ServiceToApp);
            }
            let until = Instant::now() + Duration::from_secs(10);
            while service.open_channel_count() > 0 {
                assert!(
                    Instant::now() < until,
                    "case {case}: the channel stays open"
                );
                thread::sleep(Duration::from_millis(1));
            }
            assert_eq!(count.load(Ordering::Relaxed), 3, "case {case}");
        }
    }

    #[test]
    fn an_app_gets_the_last_reply_while_it_has_something_to_send() {
        let (client, peer) = ChannelPair::service_to_app().unwrap();
        let app = AppLoop::spawn(|| {}).unwrap();
        let channel = app.add_channel(client, 1, ChannelMode::AppToService);
        say_hello(&peer);
        channel.wait_handshake().unwrap();
        // The peer reads nothing, so most of the calls wait on this side.
        let first = channel.start_unary(0, vec![], HandleSet::new()).unwrap();
        for _ in 0..12 {
            (channel.start_unary(0, vec![1; 60_000], HandleSet::new())).unwrap();
        }
        let last = FrameHeader::reply(0, 1, 0, FLAG_END);
        peer.send_frame(last, b"last", &[]).unwrap();
        drop(peer);
        assert_eq!(first.wait().unwrap().0, b"last");
    }

    #[test]
    fn replies_right_before_a_close_reach_a_slow_app() {
        struct ReplyAndClose {
            cut: bool,
        }
        impl ServiceHandler for ReplyAndClose {
            fn on_call(
                &mut self,
                channel: ChannelId,
                call: IncomingCall,
                ctx: &mut ServiceContext<'_>,
            ) {
                // Much more than the socket takes.
                let payload = vec![call.call_id as u8; 60_000];
                let sent = ctx.reply_final(channel, call.call_id, &payload, HandleSet::new());
                assert_eq!(sent, Ok(true));
                match self.cut {
                    _ if call.call_id != 12 => {}
                    true => ctx.cut_channel(channel),
                    false => ctx.close_channel(channel),
                }
            }
        }
        let spawn = |cut| ServiceLoop::spawn(ServiceConfig::new(1), ReplyAndClose { cut }).unwrap();
        let open = |service: &ServiceLoop, calls: u32| {
            let (srv, peer) = ChannelPair::service_to_app().unwrap();
            service.add_channel(srv, ChannelMode::ServiceToApp);
            say_hello(&peer);
            for call in 1..=calls {
                peer.send_frame(FrameHeader::call(0, call, 0, 0), &[], &[])
                    .unwrap();
            }
            let until = Instant::now() + Duration::from_secs(10);
            while service.open_channel_count() > 0 {
                assert!(Instant::now() < until, "the channel stays open");
                thread::sleep(Duration::from_millis(1));
            }
            peer
        };
        let read = |peer: &Socket| {
            let until = Instant::now() + Duration::from_secs(10);
            let mut replies = 0;
            loop {
                match peer.recv_frame().unwrap() {
                    crate::RecvOutcome::Frame(it) => replies += usize::from(it.header.call > 0),
                    crate::RecvOutcome::WouldBlock => thread::yield_now(),
                    crate::RecvOutcome::Closed => return replies,
                }
                assert!(Instant::now() < until, "the socket stays open");
            }
        };
        let service = spawn(false);
        assert_eq!(read(&open(&service, 12)), 12);
        // Who takes nothing does not hold the channel for long.
        let frozen = open(&service, 12);
        thread::sleep(MAX_TIME_AFTER_CLOSE + Duration::from_millis(200));
        assert!(read(&frozen) < 12);
        // Who has lost their rights only gets what the socket has already taken.
        assert!(read(&open(&spawn(true), 12)) < 12);
    }

    #[test]
    fn a_full_socket_between_two_apps_does_not_end_open_calls() {
        let (left, right) = ChannelPair::app_to_app().unwrap();
        say_hello(&right);
        let app = AppLoop::spawn(|| {}).unwrap();
        let channel = app.add_channel(left, 1, ChannelMode::AppToApp);
        channel.wait_handshake().unwrap();
        let call = |payload| channel.call_stream(0, 100, payload, HandleSet::new());
        let mut first = call(vec![]).unwrap();
        let mut second = call(vec![]).unwrap();
        // Nobody reads, so at some point a new call does not fit.
        let mut more = Vec::new();
        let refused = loop {
            match channel.start_unary(1, vec![1; MAX_PAYLOAD_BYTES], HandleSet::new()) {
                Ok(call) => more.push(call),
                Err(error) => break error,
            }
        };
        assert_eq!(refused, CallError::Service(Error::Busy));
        while channel.start_unary(1, vec![], HandleSet::new()).is_ok() {}
        // What belongs to an open call waits, and a new call does not overtake it.
        first.cancel().unwrap();
        second.grant_credit(1).unwrap();
        let busy = channel.start_unary(1, vec![], HandleSet::new()).err();
        assert_eq!(busy, Some(CallError::Service(Error::Busy)));
        assert!(!channel.is_closed());

        // Once the other app reads, everything arrives and is answered.
        let (mut open, mut credit) = (more.len(), 0);
        let until = Instant::now() + Duration::from_secs(10);
        let mut is_cancelled = false;
        while open > 0 || credit == 0 || !is_cancelled {
            assert!(Instant::now() < until);
            let crate::RecvOutcome::Frame(it) = right.recv_frame().unwrap() else {
                thread::yield_now();
                continue;
            };
            let (method, call) = (it.header.method, it.header.call);
            match it.header.kind {
                FrameKind::Call if method == 1 && !it.payload.is_empty() => {
                    let end = FrameHeader::reply(1, call, 0, FLAG_END);
                    right.send_frame(end, b"ok", &[]).unwrap();
                    open -= 1;
                }
                FrameKind::Cancel => {
                    let end = FrameHeader::reply_cancelled(0, call);
                    right.send_frame(end, &[], &[]).unwrap();
                    is_cancelled = true;
                }
                FrameKind::Credit => credit += it.header.credit,
                _ => {}
            }
        }
        for call in more {
            assert_eq!(call.wait().unwrap().0, b"ok");
        }
        assert_eq!(first.next_raw().unwrap_err(), CallError::Cancelled);
    }

    #[test]
    fn another_app_cannot_fill_the_memory() {
        let event = FrameHeader::event(1, 0);
        let call = FrameHeader::call(0, 1, 0, 0);
        let item = FrameHeader::reply(2, 1, 0, 0);
        // What the buffer of the socket takes counts as sent too.
        for (mode, header, size, most) in [
            (ChannelMode::AppToApp, event, 60_000, 40),
            (
                ChannelMode::AppToApp,
                event,
                0,
                MAX_OUTBOUND_BYTES / HEADER_LEN + 20_000,
            ),
            (ChannelMode::AppToApp, call, 0, 2_000),
            (ChannelMode::AppToApp, item, 60_000, 20),
            (ChannelMode::AppToService, item, 60_000, 20),
        ] {
            let (left, right) = ChannelPair::app_to_app().unwrap();
            say_hello(&right);
            let app = AppLoop::spawn(|| {}).unwrap();
            let channel = app.add_channel(left, 1, mode);
            channel.wait_handshake().unwrap();
            // It allows 100,000 bytes, and nobody reads them.
            let _stream = channel.call_stream(2, 100_000, vec![], HandleSet::new());
            let payload = vec![0; size];
            let until = Instant::now() + Duration::from_secs(20);
            let mut sent = 0;
            loop {
                match right.send_frame(header, &payload, &[]) {
                    Ok(()) => sent += 1,
                    Err(crate::socket::SendError::WouldBlock) => thread::yield_now(),
                    Err(_) => break,
                }
                assert!(Instant::now() < until, "{header:?} x {sent} is accepted");
            }
            assert!(sent <= most, "{header:?} x {sent} was accepted");
            assert!(channel.start_unary(1, vec![], HandleSet::new()).is_err());
        }
    }
}
