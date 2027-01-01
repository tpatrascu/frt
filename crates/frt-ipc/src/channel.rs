//! Pure per-channel protocol state machine (independent of `epoll`).
//!
//! Enforces every flow-control, ordering, handshake, deadline, cancel, stream-credit,
//! coalesced-event, and outbound-queue rule from section 5 of `specs/frt_ipc.md` and section 7
//! of `plans/ipc_plan.md`.

use std::collections::{BTreeMap, HashSet, VecDeque};
use std::time::{Duration, Instant};

use crate::frame::{
    Error, FLAG_END, FrameHeader, FrameKind, HEADER_LEN, Hello, MAX_MESSAGE_BYTES,
    MAX_PAYLOAD_BYTES, decode_error_payload, encode_error_payload,
};
use crate::handle::HandleSet;
use crate::socket::{SendError, Socket};
use crate::wire::Malformed;

/// Maximum simultaneously open calls per channel in either direction.
pub const MAX_OPEN_CALLS: usize = 32;
/// Maximum unread outbound bytes buffered in user space for a slow peer (1 MiB).
pub const MAX_OUTBOUND_BYTES: usize = 1024 * 1024;
/// Maximum unread outbound handles buffered in user space for a slow peer.
pub const MAX_OUTBOUND_HANDLES: usize = 64;
/// Default server-side deadline for an incoming call.
pub const DEFAULT_CALL_TIMEOUT: Duration = Duration::from_secs(30);

/// Operating mode of a channel endpoint.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChannelMode {
    /// Service endpoint talking to an untrusted app (bounded 1 MiB / 64 FD outbound queue).
    ServiceToApp,
    /// App endpoint talking to a service (bounded outbound queue, never sends handles).
    AppToService,
    /// Peer-to-peer app endpoint. New calls and events return `Error::Busy` if the socket is full, and
    /// do not wait here. Only what belongs to an open call goes through the outbound queue.
    AppToApp,
    /// Service-to-service endpoint (bounded outbound queue, both sides may send handles).
    ServiceToService,
}

impl ChannelMode {
    /// Whether new calls and events wait here if the socket is full.
    pub fn queues_new(self) -> bool {
        !matches!(self, Self::AppToApp)
    }
}

/// Reason a channel transitioned to the closed state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloseReason {
    /// Peer closed the socket cleanly.
    PeerClosed,
    /// Closed locally by the owner.
    LocalClose,
    /// Peer violated wire framing or protocol rules.
    Protocol(Malformed),
    /// Outbound queue exceeded 1 MiB or 64 queued handles.
    OutboundOverflow,
    /// Another app has sent more than is read here.
    InboxFull,
    /// Underlying socket I/O error.
    IoError,
}

/// Pre-encoded packet waiting in the user-space outbound queue.
#[derive(Debug)]
pub struct OutboundFrame {
    pub packet: Vec<u8>,
    pub handles: HandleSet,
}

/// Active server-side call tracked in [`ChannelState`].
#[derive(Debug)]
pub struct ActiveInboundCall {
    pub call_id: u32,
    pub method: u16,
    pub credit: i64,
    pub cancelled: bool,
    pub deadline: Instant,
}

/// Active client-side call tracked in [`ChannelState`].
#[derive(Debug)]
pub struct ActiveOutboundCall {
    pub call_id: u32,
    pub method: u16,
    pub is_stream: bool,
    /// What the other side may still send, counted as it does.
    pub credit: i64,
}

/// High-level event produced by feeding a decoded frame into [`ChannelState::on_frame`].
#[derive(Debug)]
pub enum ProtocolEvent {
    HandshakeComplete {
        negotiated_version: u16,
    },
    IncomingCall {
        call_id: u32,
        method: u16,
        initial_credit: u32,
        payload: Vec<u8>,
        handles: HandleSet,
    },
    /// The 33rd concurrent incoming call was rejected immediately with `Error::Busy`.
    CallRejectedBusy {
        call_id: u32,
        method: u16,
    },
    CallCancelled {
        call_id: u32,
    },
    StreamCredit {
        call_id: u32,
        delta: u32,
        total_credit: i64,
        resumed: bool,
    },
    /// Late `Cancel` or `Credit` for an already-completed call (ignored per D3).
    IgnoredLateControl {
        call_id: u32,
    },
    ReplyItem {
        call_id: u32,
        payload: Vec<u8>,
        handles: HandleSet,
    },
    ReplyFinal {
        call_id: u32,
        payload: Vec<u8>,
        handles: HandleSet,
    },
    ReplyError {
        call_id: u32,
        error: Error,
    },
    ReplyCancelled {
        call_id: u32,
    },
    Event {
        event_id: u16,
        payload: Vec<u8>,
        handles: HandleSet,
    },
}

/// Per-channel protocol state machine.
#[derive(Debug)]
pub struct ChannelState {
    mode: ChannelMode,
    local_version: u16,
    peer_version: Option<u16>,
    closed: Option<CloseReason>,
    /// The other side takes nothing anymore. What it has sent before can still be read.
    is_peer_gone: bool,
    call_timeout: Duration,
    enforce_local_call_limit: bool,

    // Inbound (server/callee) state
    highest_seen_call: u32,
    active_inbound: BTreeMap<u32, ActiveInboundCall>,

    // Outbound (client/caller) state
    next_call_id: u32,
    active_outbound: BTreeMap<u32, ActiveOutboundCall>,

    // Coalesced event latches: contains event IDs already sent and waiting to be re-armed.
    coalesced_sent: HashSet<u16>,

    // Bounded outbound queue (for EAGAIN backpressure)
    outbound: VecDeque<OutboundFrame>,
    outbound_bytes: usize,
    outbound_handles: usize,
    max_outbound_bytes: usize,
    max_outbound_handles: usize,
}

impl ChannelState {
    /// Create a new channel state and immediately stage the initial `Hello` frame.
    pub fn new(mode: ChannelMode, local_version: u16) -> Self {
        assert!(local_version >= 1, "interface version must be >= 1");
        let mut state = Self {
            mode,
            local_version,
            peer_version: None,
            closed: None,
            is_peer_gone: false,
            call_timeout: DEFAULT_CALL_TIMEOUT,
            enforce_local_call_limit: true,
            highest_seen_call: 0,
            active_inbound: BTreeMap::new(),
            next_call_id: 1,
            active_outbound: BTreeMap::new(),
            coalesced_sent: HashSet::new(),
            outbound: VecDeque::new(),
            outbound_bytes: 0,
            outbound_handles: 0,
            max_outbound_bytes: MAX_OUTBOUND_BYTES,
            max_outbound_handles: MAX_OUTBOUND_HANDLES,
        };
        let hello_payload = Hello {
            interface_version: local_version,
        }
        .encode()
        .expect("local_version >= 1");
        let pkt = encode_packet(FrameHeader::hello(), &hello_payload).expect("valid hello");
        state.outbound_bytes = pkt.len();
        state.outbound.push_back(OutboundFrame {
            packet: pkt,
            handles: HandleSet::new(),
        });
        state
    }

    pub fn with_call_timeout(mut self, timeout: Duration) -> Self {
        self.call_timeout = timeout;
        self
    }

    /// Test knob: allow sending >32 concurrent calls to exercise the peer's `Busy` guard.
    pub fn with_local_call_limit(mut self, enforce: bool) -> Self {
        self.enforce_local_call_limit = enforce;
        self
    }

    pub fn mode(&self) -> ChannelMode {
        self.mode
    }

    pub fn local_version(&self) -> u16 {
        self.local_version
    }

    pub fn negotiated_version(&self) -> Option<u16> {
        self.peer_version.map(|p| self.local_version.min(p))
    }

    pub fn is_closed(&self) -> bool {
        self.closed.is_some()
    }

    /// Nothing that is sent arrives anymore, although the channel is open until all is read.
    pub fn is_peer_gone(&self) -> bool {
        self.is_peer_gone
    }

    /// Forget what waits to be sent, and go on reading.
    fn peer_is_gone(&mut self) {
        self.is_peer_gone = true;
        self.outbound.clear();
        self.outbound_bytes = 0;
        self.outbound_handles = 0;
    }

    pub fn close_reason(&self) -> Option<CloseReason> {
        self.closed
    }

    pub fn active_inbound_count(&self) -> usize {
        self.active_inbound.len()
    }

    pub fn active_outbound_count(&self) -> usize {
        self.active_outbound.len()
    }

    pub fn active_inbound_ids(&self) -> Vec<u32> {
        self.active_inbound.keys().copied().collect()
    }

    pub fn active_outbound_ids(&self) -> Vec<u32> {
        self.active_outbound.keys().copied().collect()
    }

    pub fn inbound_call(&self, call_id: u32) -> Option<&ActiveInboundCall> {
        self.active_inbound.get(&call_id)
    }

    pub fn has_pending_outbound(&self) -> bool {
        !self.outbound.is_empty()
    }

    pub fn outbound_bytes(&self) -> usize {
        self.outbound_bytes
    }

    pub fn outbound_handles(&self) -> usize {
        self.outbound_handles
    }

    /// Nearest active inbound call deadline, or `None` when idle (so `epoll_wait` sleeps with `-1`).
    pub fn next_deadline(&self) -> Option<Instant> {
        self.active_inbound.values().map(|c| c.deadline).min()
    }

    /// Override the deadline of a specific active inbound call.
    pub fn set_call_deadline(&mut self, call_id: u32, deadline: Instant) -> bool {
        if let Some(call) = self.active_inbound.get_mut(&call_id) {
            call.deadline = deadline;
            true
        } else {
            false
        }
    }

    /// Transition the channel to closed, dropping all queued outbound frames and handles.
    pub fn close(&mut self, reason: CloseReason) -> (Vec<u32>, Vec<u32>) {
        if self.closed.is_none() {
            self.closed = Some(reason);
        }
        self.outbound.clear();
        self.outbound_bytes = 0;
        self.outbound_handles = 0;
        let inbound: Vec<u32> = std::mem::take(&mut self.active_inbound)
            .into_keys()
            .collect();
        let outbound: Vec<u32> = std::mem::take(&mut self.active_outbound)
            .into_keys()
            .collect();
        (inbound, outbound)
    }

    /// Process one validated frame received from the peer.
    pub fn on_frame(
        &mut self,
        header: FrameHeader,
        payload: Vec<u8>,
        handles: HandleSet,
        now: Instant,
    ) -> Result<ProtocolEvent, CloseReason> {
        if let Some(reason) = self.closed {
            return Err(reason);
        }

        // Handshake must be the very first frame and may never repeat.
        if self.peer_version.is_none() {
            if header.kind != FrameKind::Hello {
                let reason = CloseReason::Protocol(Malformed::UnknownFrameKind(header.kind as u8));
                self.close(reason);
                return Err(reason);
            }
            let hello = match Hello::decode(&payload) {
                Ok(h) => h,
                Err(m) => {
                    let reason = CloseReason::Protocol(m);
                    self.close(reason);
                    return Err(reason);
                }
            };
            self.peer_version = Some(hello.interface_version);
            return Ok(ProtocolEvent::HandshakeComplete {
                negotiated_version: self.local_version.min(hello.interface_version),
            });
        }

        match header.kind {
            FrameKind::Hello => {
                // Second Hello is a protocol violation.
                let reason = CloseReason::Protocol(Malformed::UnknownFrameKind(0));
                self.close(reason);
                Err(reason)
            }
            FrameKind::Call => {
                if header.call <= self.highest_seen_call {
                    let reason = CloseReason::Protocol(Malformed::InvalidCallId(header.call));
                    self.close(reason);
                    return Err(reason);
                }
                self.highest_seen_call = header.call;
                if self.active_inbound.len() >= MAX_OPEN_CALLS {
                    // Drop any handles attached to the rejected call and reply Busy immediately.
                    drop(handles);
                    let err_payload = encode_error_payload(Error::Busy);
                    self.queue_frame(
                        FrameHeader::reply_error(header.method, header.call),
                        &err_payload,
                        HandleSet::new(),
                    )
                    .map_err(|_| self.closed.unwrap_or(CloseReason::OutboundOverflow))?;
                    return Ok(ProtocolEvent::CallRejectedBusy {
                        call_id: header.call,
                        method: header.method,
                    });
                }
                self.active_inbound.insert(
                    header.call,
                    ActiveInboundCall {
                        call_id: header.call,
                        method: header.method,
                        credit: i64::from(header.credit),
                        cancelled: false,
                        deadline: now + self.call_timeout,
                    },
                );
                Ok(ProtocolEvent::IncomingCall {
                    call_id: header.call,
                    method: header.method,
                    initial_credit: header.credit,
                    payload,
                    handles,
                })
            }
            FrameKind::Cancel => {
                if !payload.is_empty() {
                    let reason = CloseReason::Protocol(Malformed::BytesLeftOver);
                    self.close(reason);
                    return Err(reason);
                }
                if header.call == 0 || header.call > self.highest_seen_call {
                    let reason = CloseReason::Protocol(Malformed::InvalidCallId(header.call));
                    self.close(reason);
                    return Err(reason);
                }
                if let Some(call) = self.active_inbound.get_mut(&header.call) {
                    call.cancelled = true;
                    Ok(ProtocolEvent::CallCancelled {
                        call_id: header.call,
                    })
                } else {
                    Ok(ProtocolEvent::IgnoredLateControl {
                        call_id: header.call,
                    })
                }
            }
            FrameKind::Credit => {
                if !payload.is_empty() {
                    let reason = CloseReason::Protocol(Malformed::BytesLeftOver);
                    self.close(reason);
                    return Err(reason);
                }
                if header.call == 0 || header.call > self.highest_seen_call {
                    let reason = CloseReason::Protocol(Malformed::InvalidCallId(header.call));
                    self.close(reason);
                    return Err(reason);
                }
                if let Some(call) = self.active_inbound.get_mut(&header.call) {
                    let was_paused = call.credit <= 0;
                    call.credit = call.credit.saturating_add(i64::from(header.credit));
                    let total_credit = call.credit;
                    Ok(ProtocolEvent::StreamCredit {
                        call_id: header.call,
                        delta: header.credit,
                        total_credit,
                        resumed: was_paused && total_credit > 0,
                    })
                } else {
                    Ok(ProtocolEvent::IgnoredLateControl {
                        call_id: header.call,
                    })
                }
            }
            FrameKind::Reply => {
                let Some(call) = self.active_outbound.get_mut(&header.call) else {
                    let reason = CloseReason::Protocol(Malformed::InvalidCallId(header.call));
                    self.close(reason);
                    return Err(reason);
                };
                if call.method != header.method {
                    let reason = CloseReason::Protocol(Malformed::InvalidMethodId(header.method));
                    self.close(reason);
                    return Err(reason);
                }
                let is_stream = call.is_stream;
                if header.is_error() {
                    let err = match decode_error_payload(&payload) {
                        Ok(e) => e,
                        Err(m) => {
                            let reason = CloseReason::Protocol(m);
                            self.close(reason);
                            return Err(reason);
                        }
                    };
                    self.active_outbound.remove(&header.call);
                    Ok(ProtocolEvent::ReplyError {
                        call_id: header.call,
                        error: err,
                    })
                } else if header.is_cancelled() {
                    if !payload.is_empty() {
                        let reason = CloseReason::Protocol(Malformed::BytesLeftOver);
                        self.close(reason);
                        return Err(reason);
                    }
                    self.active_outbound.remove(&header.call);
                    Ok(ProtocolEvent::ReplyCancelled {
                        call_id: header.call,
                    })
                } else if header.is_end() {
                    self.active_outbound.remove(&header.call);
                    Ok(ProtocolEvent::ReplyFinal {
                        call_id: header.call,
                        payload,
                        handles,
                    })
                } else {
                    if !is_stream {
                        let reason = CloseReason::Protocol(Malformed::InvalidFlags(header.flags));
                        self.close(reason);
                        return Err(reason);
                    }
                    if call.credit <= 0 {
                        let reason = CloseReason::Protocol(Malformed::NoCredit(header.call));
                        self.close(reason);
                        return Err(reason);
                    }
                    call.credit -= (HEADER_LEN + payload.len()) as i64;
                    Ok(ProtocolEvent::ReplyItem {
                        call_id: header.call,
                        payload,
                        handles,
                    })
                }
            }
            FrameKind::Event => Ok(ProtocolEvent::Event {
                event_id: header.method,
                payload,
                handles,
            }),
        }
    }

    /// Expire any active inbound calls whose deadline has passed, enqueueing `Timeout` replies.
    pub fn expire_deadlines(&mut self, now: Instant) -> Vec<u32> {
        if self.is_closed() {
            return Vec::new();
        }
        let expired: Vec<(u32, u16)> = self
            .active_inbound
            .values()
            .filter(|c| c.deadline <= now)
            .map(|c| (c.call_id, c.method))
            .collect();
        let mut out = Vec::with_capacity(expired.len());
        let err_payload = encode_error_payload(Error::Timeout);
        for (call_id, method) in expired {
            self.active_inbound.remove(&call_id);
            let _ = self.queue_frame(
                FrameHeader::reply_error(method, call_id),
                &err_payload,
                HandleSet::new(),
            );
            out.push(call_id);
        }
        out
    }

    /// Begin an outgoing client call (unary or stream).
    pub fn start_call(
        &mut self,
        method: u16,
        is_stream: bool,
        initial_credit: u32,
        payload: &[u8],
        handles: HandleSet,
    ) -> Result<u32, Error> {
        if self.is_closed() || self.is_peer_gone {
            return Err(Error::Closed);
        }
        if self.enforce_local_call_limit && self.active_outbound.len() >= MAX_OPEN_CALLS {
            return Err(Error::Busy);
        }
        if self.next_call_id == 0 {
            self.close(CloseReason::LocalClose);
            return Err(Error::Closed);
        }
        let call_id = self.next_call_id;
        let header = FrameHeader::call(
            method,
            call_id,
            handles.len() as u8,
            if is_stream { initial_credit } else { 0 },
        );
        self.queue_frame(header, payload, handles)?;
        self.next_call_id = call_id.wrapping_add(1);
        self.active_outbound.insert(
            call_id,
            ActiveOutboundCall {
                call_id,
                method,
                is_stream,
                credit: i64::from(initial_credit),
            },
        );
        Ok(call_id)
    }

    /// Direct non-blocking send of an outgoing call for [`ChannelMode::AppToApp`]. It does not wait here.
    pub fn send_call_direct(
        &mut self,
        socket: &Socket,
        method: u16,
        is_stream: bool,
        initial_credit: u32,
        payload: &[u8],
        handles: HandleSet,
    ) -> Result<u32, Error> {
        if self.is_closed() {
            return Err(Error::Closed);
        }
        // Flush Hello first if still queued.
        self.flush_to_socket(socket)?;
        if self.is_peer_gone {
            return Err(Error::Closed);
        }
        if !self.outbound.is_empty() {
            return Err(Error::Busy);
        }
        if self.enforce_local_call_limit && self.active_outbound.len() >= MAX_OPEN_CALLS {
            return Err(Error::Busy);
        }
        if self.next_call_id == 0 {
            self.close(CloseReason::LocalClose);
            return Err(Error::Closed);
        }
        let call_id = self.next_call_id;
        let header = FrameHeader::call(
            method,
            call_id,
            handles.len() as u8,
            if is_stream { initial_credit } else { 0 },
        );
        let pkt = encode_packet(header, payload).map_err(|_| Error::TooLarge)?;
        let (raw, count) = handles.as_raw_fds();
        match socket.send_raw(&pkt, &raw[..count]) {
            Ok(()) => {
                self.next_call_id = call_id.wrapping_add(1);
                self.active_outbound.insert(
                    call_id,
                    ActiveOutboundCall {
                        call_id,
                        method,
                        is_stream,
                        credit: i64::from(initial_credit),
                    },
                );
                Ok(call_id)
            }
            Err(SendError::WouldBlock) => Err(Error::Busy),
            Err(SendError::Closed) => {
                self.peer_is_gone();
                Err(Error::Closed)
            }
            Err(_) => {
                self.close(CloseReason::IoError);
                Err(Error::Closed)
            }
        }
    }

    /// Send a `Cancel` frame for an active outgoing call.
    pub fn send_cancel(&mut self, call_id: u32) -> Result<bool, Error> {
        if self.is_closed() {
            return Err(Error::Closed);
        }
        if !self.active_outbound.contains_key(&call_id) {
            return Ok(false);
        }
        self.queue_frame(FrameHeader::cancel(call_id), &[], HandleSet::new())?;
        Ok(true)
    }

    /// Send a `Credit` frame for an active outgoing stream.
    pub fn send_credit(&mut self, call_id: u32, delta: u32) -> Result<bool, Error> {
        if self.is_closed() {
            return Err(Error::Closed);
        }
        if delta == 0 {
            return Err(Error::Invalid);
        }
        let Some(call) = self.active_outbound.get(&call_id) else {
            return Ok(false);
        };
        if !call.is_stream {
            return Err(Error::Invalid);
        }
        self.queue_frame(FrameHeader::credit(call_id, delta), &[], HandleSet::new())?;
        if let Some(call) = self.active_outbound.get_mut(&call_id) {
            call.credit = call.credit.saturating_add(i64::from(delta));
        }
        Ok(true)
    }

    /// Send the final reply of an active inbound call (unary result or stream completion).
    pub fn send_reply_final(
        &mut self,
        call_id: u32,
        payload: &[u8],
        handles: HandleSet,
    ) -> Result<bool, Error> {
        if self.is_closed() {
            return Err(Error::Closed);
        }
        let Some(call) = self.active_inbound.remove(&call_id) else {
            return Ok(false);
        };
        let header = FrameHeader::reply(call.method, call_id, handles.len() as u8, FLAG_END);
        self.queue_frame(header, payload, handles)?;
        Ok(true)
    }

    /// Send a terminal error reply for an active inbound call.
    pub fn send_reply_error(&mut self, call_id: u32, error: Error) -> Result<bool, Error> {
        if self.is_closed() {
            return Err(Error::Closed);
        }
        let Some(call) = self.active_inbound.remove(&call_id) else {
            return Ok(false);
        };
        let payload = encode_error_payload(error);
        self.queue_frame(
            FrameHeader::reply_error(call.method, call_id),
            &payload,
            HandleSet::new(),
        )?;
        Ok(true)
    }

    /// Send a terminal `CANCELLED` reply for an active inbound call (`D3`).
    pub fn send_reply_cancelled(&mut self, call_id: u32) -> Result<bool, Error> {
        if self.is_closed() {
            return Err(Error::Closed);
        }
        let Some(call) = self.active_inbound.remove(&call_id) else {
            return Ok(false);
        };
        self.queue_frame(
            FrameHeader::reply_cancelled(call.method, call_id),
            &[],
            HandleSet::new(),
        )?;
        Ok(true)
    }

    /// Send one streaming reply item if the stream currently has positive credit.
    ///
    /// Returns `Ok(true)` if sent, or `Ok(false)` if paused (`credit <= 0`). A single item may
    /// overshoot remaining positive credit; the deficit is deducted from subsequent `Credit` frames.
    pub fn send_stream_item(
        &mut self,
        call_id: u32,
        payload: &[u8],
        handles: HandleSet,
    ) -> Result<bool, Error> {
        if self.is_closed() {
            return Err(Error::Closed);
        }
        let Some(call) = self.active_inbound.get_mut(&call_id) else {
            return Err(Error::Closed);
        };
        if call.cancelled {
            return Err(Error::Closed);
        }
        if call.credit <= 0 {
            return Ok(false);
        }
        let method = call.method;
        let frame_bytes = (HEADER_LEN + payload.len()) as i64;
        call.credit -= frame_bytes;
        let header = FrameHeader::reply(method, call_id, handles.len() as u8, 0);
        self.queue_frame(header, payload, handles)?;
        Ok(true)
    }

    /// Send a server-to-client event.
    ///
    /// When `coalesce` is `true`, the event is sent at most once until
    /// [`ChannelState::rearm_coalesced_event`] is called, preventing unbounded event queuing.
    ///
    /// Between two apps, it returns `Busy` if something before it is still waiting.
    pub fn send_event(
        &mut self,
        event_id: u16,
        payload: &[u8],
        handles: HandleSet,
        coalesce: bool,
    ) -> Result<bool, Error> {
        if self.is_closed() {
            return Err(Error::Closed);
        }
        if !self.mode.queues_new() && self.has_pending_outbound() {
            return Err(Error::Busy);
        }
        if coalesce {
            if self.coalesced_sent.contains(&event_id) {
                return Ok(false);
            }
            self.coalesced_sent.insert(event_id);
        }
        let header = FrameHeader::event(event_id, handles.len() as u8);
        self.queue_frame(header, payload, handles)?;
        Ok(true)
    }

    /// Re-arm a coalesced event latch so the next occurrence will be sent.
    pub fn rearm_coalesced_event(&mut self, event_id: u16) {
        self.coalesced_sent.remove(&event_id);
    }

    /// Pop the next queued outbound frame (for deterministic protocol testing without sockets).
    pub fn pop_outbound(&mut self) -> Option<OutboundFrame> {
        let frame = self.outbound.pop_front()?;
        self.outbound_bytes -= frame.packet.len();
        self.outbound_handles -= frame.handles.len();
        Some(frame)
    }

    /// Queue a frame subject to the 1 MiB / 64 FD outbound limit.
    ///
    /// If the limit is exceeded, closes the channel immediately and drops all queued FDs.
    pub fn queue_frame(
        &mut self,
        header: FrameHeader,
        payload: &[u8],
        handles: HandleSet,
    ) -> Result<(), Error> {
        if self.is_closed() {
            return Err(Error::Closed);
        }
        let packet = encode_packet(header, payload).map_err(|_| Error::TooLarge)?;
        if self.is_peer_gone {
            return Ok(());
        }
        let new_bytes = self.outbound_bytes + packet.len();
        let new_handles = self.outbound_handles + handles.len();
        if new_bytes > self.max_outbound_bytes || new_handles > self.max_outbound_handles {
            self.close(CloseReason::OutboundOverflow);
            return Err(Error::Closed);
        }
        self.outbound_bytes += packet.len();
        self.outbound_handles += handles.len();
        self.outbound.push_back(OutboundFrame { packet, handles });
        Ok(())
    }

    /// Non-blockingly flush as many queued outbound frames as the kernel socket buffer accepts.
    ///
    /// If the other side is gone, this is no error. It can have sent something before, which still
    /// has to be read, and then the socket reports the end.
    pub fn flush_to_socket(&mut self, socket: &Socket) -> Result<(), Error> {
        while let Some(front) = self.outbound.front() {
            let (raw, count) = front.handles.as_raw_fds();
            match socket.send_raw(&front.packet, &raw[..count]) {
                Ok(()) => {
                    let sent = self.outbound.pop_front().unwrap();
                    self.outbound_bytes -= sent.packet.len();
                    self.outbound_handles -= sent.handles.len();
                }
                Err(SendError::WouldBlock) => return Ok(()),
                Err(SendError::Closed) => {
                    self.peer_is_gone();
                    return Ok(());
                }
                Err(_) => {
                    self.close(CloseReason::IoError);
                    return Err(Error::Closed);
                }
            }
        }
        Ok(())
    }
}

fn encode_packet(header: FrameHeader, payload: &[u8]) -> Result<Vec<u8>, Malformed> {
    if payload.len() > MAX_PAYLOAD_BYTES {
        return Err(Malformed::TooLarge);
    }
    let hdr = header.encode()?;
    let mut pkt = Vec::with_capacity(HEADER_LEN + payload.len());
    pkt.extend_from_slice(&hdr);
    pkt.extend_from_slice(payload);
    debug_assert!(pkt.len() <= MAX_MESSAGE_BYTES);
    Ok(pkt)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn handshake_pair() -> (ChannelState, ChannelState) {
        let mut srv = ChannelState::new(ChannelMode::ServiceToApp, 2);
        let mut app = ChannelState::new(ChannelMode::AppToService, 1);
        let now = Instant::now();

        let srv_hello = srv.pop_outbound().unwrap();
        let app_hello = app.pop_outbound().unwrap();

        let sh = FrameHeader::decode(srv_hello.packet[..HEADER_LEN].try_into().unwrap()).unwrap();
        let ah = FrameHeader::decode(app_hello.packet[..HEADER_LEN].try_into().unwrap()).unwrap();

        let ev_app = app
            .on_frame(
                sh,
                srv_hello.packet[HEADER_LEN..].to_vec(),
                srv_hello.handles,
                now,
            )
            .unwrap();
        let ev_srv = srv
            .on_frame(
                ah,
                app_hello.packet[HEADER_LEN..].to_vec(),
                app_hello.handles,
                now,
            )
            .unwrap();
        assert!(matches!(
            ev_app,
            ProtocolEvent::HandshakeComplete {
                negotiated_version: 1
            }
        ));
        assert!(matches!(
            ev_srv,
            ProtocolEvent::HandshakeComplete {
                negotiated_version: 1
            }
        ));
        (srv, app)
    }

    fn deliver_one(src: &mut ChannelState, dst: &mut ChannelState, now: Instant) -> ProtocolEvent {
        let frame = src.pop_outbound().expect("outbound frame");
        let hdr = FrameHeader::decode(frame.packet[..HEADER_LEN].try_into().unwrap()).unwrap();
        dst.on_frame(hdr, frame.packet[HEADER_LEN..].to_vec(), frame.handles, now)
            .unwrap()
    }

    #[test]
    fn handshake_rejects_pre_hello_and_second_hello() {
        let mut srv = ChannelState::new(ChannelMode::ServiceToApp, 1);
        let now = Instant::now();
        // Call before Hello -> closed
        let err = srv
            .on_frame(FrameHeader::call(0, 1, 0, 0), vec![], HandleSet::new(), now)
            .unwrap_err();
        assert!(matches!(err, CloseReason::Protocol(_)));
        assert!(srv.is_closed());

        // Second Hello -> closed
        let (mut srv, _) = handshake_pair();
        let hello = Hello {
            interface_version: 1,
        }
        .encode()
        .unwrap();
        let err = srv
            .on_frame(FrameHeader::hello(), hello.to_vec(), HandleSet::new(), now)
            .unwrap_err();
        assert!(matches!(err, CloseReason::Protocol(_)));
        assert!(srv.is_closed());
    }

    #[test]
    fn thirty_third_call_returns_busy_and_keeps_channel_open() {
        let (mut srv, mut app) = handshake_pair();
        app = app.with_local_call_limit(false);
        let now = Instant::now();

        for i in 1..=32u32 {
            let cid = app.start_call(0, false, 0, &[], HandleSet::new()).unwrap();
            assert_eq!(cid, i);
            let ev = deliver_one(&mut app, &mut srv, now);
            assert!(matches!(ev, ProtocolEvent::IncomingCall { call_id, .. } if call_id == i));
        }
        assert_eq!(srv.active_inbound_count(), 32);

        // 33rd call gets immediate Busy without closing the channel or entering active_inbound.
        let cid33 = app.start_call(0, false, 0, &[], HandleSet::new()).unwrap();
        assert_eq!(cid33, 33);
        let ev = deliver_one(&mut app, &mut srv, now);
        assert!(matches!(
            ev,
            ProtocolEvent::CallRejectedBusy { call_id: 33, .. }
        ));
        assert_eq!(srv.active_inbound_count(), 32);
        assert!(!srv.is_closed());

        let reply_ev = deliver_one(&mut srv, &mut app, now);
        assert!(matches!(
            reply_ev,
            ProtocolEvent::ReplyError {
                call_id: 33,
                error: Error::Busy
            }
        ));
    }

    #[test]
    fn outbound_queue_over_1_mib_closes_channel_immediately() {
        let (mut srv, mut app) = handshake_pair();
        let now = Instant::now();
        // Open 20 calls and reply with 60 KiB each (20 * 60 KiB > 1 MiB) without draining.
        let big = vec![0x42; 60 * 1024];
        for i in 1..=20u32 {
            app.start_call(0, false, 0, &[], HandleSet::new()).unwrap();
            deliver_one(&mut app, &mut srv, now);
            if srv.send_reply_final(i, &big, HandleSet::new()).is_err() {
                assert_eq!(srv.close_reason(), Some(CloseReason::OutboundOverflow));
                assert_eq!(srv.outbound_bytes(), 0);
                assert_eq!(srv.active_inbound_count(), 0);
                return;
            }
        }
        panic!("expected outbound queue > 1 MiB to close channel");
    }

    #[test]
    fn stream_pauses_at_zero_credit_and_resumes_after_overshoot() {
        let (mut srv, mut app) = handshake_pair();
        let now = Instant::now();

        // Open stream with 100 bytes initial credit.
        let cid = app.start_call(1, true, 100, &[], HandleSet::new()).unwrap();
        deliver_one(&mut app, &mut srv, now);

        // First item is 16 + 200 = 216 bytes -> allowed (overshoots to credit = -116).
        assert_eq!(
            srv.send_stream_item(cid, &[1u8; 200], HandleSet::new()),
            Ok(true)
        );
        assert_eq!(srv.inbound_call(cid).unwrap().credit, -116);
        let ev = deliver_one(&mut srv, &mut app, now);
        assert!(matches!(ev, ProtocolEvent::ReplyItem { call_id, .. } if call_id == cid));

        // Second item is paused while credit <= 0.
        assert_eq!(
            srv.send_stream_item(cid, b"paused", HandleSet::new()),
            Ok(false)
        );

        // Grant 100 bytes -> still -16 <= 0, still paused!
        app.send_credit(cid, 100).unwrap();
        let ev = deliver_one(&mut app, &mut srv, now);
        assert!(matches!(
            ev,
            ProtocolEvent::StreamCredit {
                total_credit: -16,
                resumed: false,
                ..
            }
        ));
        assert_eq!(
            srv.send_stream_item(cid, b"still", HandleSet::new()),
            Ok(false)
        );

        // Grant 50 bytes -> +34 > 0, resumed!
        app.send_credit(cid, 50).unwrap();
        let ev = deliver_one(&mut app, &mut srv, now);
        assert!(matches!(
            ev,
            ProtocolEvent::StreamCredit {
                total_credit: 34,
                resumed: true,
                ..
            }
        ));
        assert_eq!(srv.send_stream_item(cid, b"go", HandleSet::new()), Ok(true));
        deliver_one(&mut srv, &mut app, now);

        // End stream.
        assert_eq!(srv.send_reply_final(cid, &[], HandleSet::new()), Ok(true));
        let ev = deliver_one(&mut srv, &mut app, now);
        assert!(matches!(ev, ProtocolEvent::ReplyFinal { call_id, .. } if call_id == cid));
        assert_eq!(srv.active_inbound_count(), 0);
        assert_eq!(app.active_outbound_count(), 0);
    }

    #[test]
    fn cancel_racing_with_completion_leaves_zero_open_calls() {
        let (mut srv, mut app) = handshake_pair();
        let now = Instant::now();

        // Case 1: Cancel arrives while call is active -> service replies CANCELLED.
        let c1 = app.start_call(0, false, 0, &[], HandleSet::new()).unwrap();
        deliver_one(&mut app, &mut srv, now);
        app.send_cancel(c1).unwrap();
        let ev = deliver_one(&mut app, &mut srv, now);
        assert!(matches!(ev, ProtocolEvent::CallCancelled { call_id } if call_id == c1));
        assert_eq!(srv.send_reply_cancelled(c1), Ok(true));
        let ev = deliver_one(&mut srv, &mut app, now);
        assert!(matches!(ev, ProtocolEvent::ReplyCancelled { call_id } if call_id == c1));
        assert_eq!(srv.active_inbound_count(), 0);
        assert_eq!(app.active_outbound_count(), 0);

        // Case 2: Service sends normal reply before Cancel arrives -> late Cancel ignored cleanly.
        let c2 = app.start_call(0, false, 0, &[], HandleSet::new()).unwrap();
        deliver_one(&mut app, &mut srv, now);
        app.send_cancel(c2).unwrap(); // queued in flight
        assert_eq!(
            srv.send_reply_final(c2, b"done", HandleSet::new()),
            Ok(true)
        );
        let late = deliver_one(&mut app, &mut srv, now);
        assert!(matches!(late, ProtocolEvent::IgnoredLateControl { call_id } if call_id == c2));
        assert!(!srv.is_closed());
        let reply = deliver_one(&mut srv, &mut app, now);
        assert!(matches!(reply, ProtocolEvent::ReplyFinal { call_id, .. } if call_id == c2));
        assert_eq!(srv.active_inbound_count(), 0);
        assert_eq!(app.active_outbound_count(), 0);

        // Case 3: Forged Cancel for future call ID closes the channel.
        let err = srv
            .on_frame(FrameHeader::cancel(999), vec![], HandleSet::new(), now)
            .unwrap_err();
        assert!(matches!(
            err,
            CloseReason::Protocol(Malformed::InvalidCallId(999))
        ));
    }

    #[test]
    fn expired_deadline_replies_timeout_and_coalesced_event_sends_once_until_rearmed() {
        let (mut srv, mut app) = handshake_pair();
        srv = srv.with_call_timeout(Duration::from_millis(50));
        let t0 = Instant::now();

        let c1 = app.start_call(0, false, 0, &[], HandleSet::new()).unwrap();
        deliver_one(&mut app, &mut srv, t0);
        assert!(srv.next_deadline().is_some());
        assert!(
            srv.expire_deadlines(t0 + Duration::from_millis(10))
                .is_empty()
        );

        let expired = srv.expire_deadlines(t0 + Duration::from_millis(60));
        assert_eq!(expired, vec![c1]);
        assert!(srv.next_deadline().is_none());
        let ev = deliver_one(&mut srv, &mut app, t0 + Duration::from_millis(60));
        assert!(matches!(
            ev,
            ProtocolEvent::ReplyError {
                call_id,
                error: Error::Timeout
            } if call_id == c1
        ));

        // Coalesced event sends once, suppresses repeats, then sends once more after re-arm.
        assert_eq!(srv.send_event(7, &[], HandleSet::new(), true), Ok(true));
        assert_eq!(srv.send_event(7, &[], HandleSet::new(), true), Ok(false));
        assert_eq!(srv.send_event(7, &[], HandleSet::new(), true), Ok(false));
        let ev = deliver_one(&mut srv, &mut app, t0);
        assert!(matches!(ev, ProtocolEvent::Event { event_id: 7, .. }));
        assert!(!srv.has_pending_outbound());

        srv.rearm_coalesced_event(7);
        assert_eq!(srv.send_event(7, &[], HandleSet::new(), true), Ok(true));
        let ev = deliver_one(&mut srv, &mut app, t0);
        assert!(matches!(ev, ProtocolEvent::Event { event_id: 7, .. }));
    }

    #[test]
    fn a_stream_cannot_send_more_than_it_was_allowed() {
        let (_, mut app) = handshake_pair();
        let now = Instant::now();
        let id = app.start_call(2, true, 100, &[], HandleSet::new()).unwrap();
        let item = |app: &mut ChannelState| {
            let header = FrameHeader::reply(2, id, 0, 0);
            app.on_frame(header, vec![0; 200], HandleSet::new(), now)
        };
        // One item can be larger than the rest of the credit. The next credit pays for it.
        assert!(matches!(
            item(&mut app),
            Ok(ProtocolEvent::ReplyItem { .. })
        ));
        app.send_credit(id, 117).unwrap();
        assert!(matches!(
            item(&mut app),
            Ok(ProtocolEvent::ReplyItem { .. })
        ));
        app.send_credit(id, 100).unwrap();
        let too_much = CloseReason::Protocol(Malformed::NoCredit(id));
        assert_eq!(item(&mut app).unwrap_err(), too_much);
        assert!(app.is_closed());
    }
}
