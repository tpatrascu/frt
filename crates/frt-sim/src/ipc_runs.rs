//! Seeded random protocol runs (`--test ipc-runs`) comparing `frt-ipc` against a simple
//! independent reference model, with automatic failure shrinking via [`Seeded::play`].
//!
//! Exercises concurrent honest and misbehaving clients against one simulated service:
//! - Handshake & negotiated interface version (`SampleV1`/`V2`/`V3` wire evolution)
//! - Unary calls, 32-call limit & 33rd-call `Busy`, strictly monotonic call IDs
//! - Streams with random credit patterns, overshoot, pause & resume
//! - `Cancel` racing with normal completion and late cancels/credits
//! - Call deadlines & `Timeout`
//! - Coalesced event latches & re-arming
//! - Outbound >1 MiB overflow closing only the slow/hostile client
//! - Protocol violations closing only the misbehaving client (never honest clients)
//! - Shared-memory `RegionPool` / `RegionMap` allocation, reuse, dedicated >threshold regions,
//!   cap (`RegionFull`), and `retire_generation()`
//! - Sealed `BufferPool` / `WritableBuffer` (normal unmap+seal vs kept-mapping `Invalid`)
//! - Atomic `StagingPool` / `WritableStaging` snapshot immutability under post-snapshot mutation
//! - Sudden peer disconnects

use std::collections::{BTreeMap, HashSet, VecDeque};
use std::time::{Duration, Instant};

use frt_ipc::handle::HandleSet;
use frt_ipc::{
    BatchId, BufferPool, BufferSlice, ChannelMode, ChannelState, CloseReason, Encoder, Error,
    FrameHeader, HEADER_LEN, MAX_OPEN_CALLS, MAX_OUTBOUND_BYTES, ProtocolEvent, RegionError,
    RegionId, RegionMap, RegionPool, StagingId, StagingPool, WritableBuffer, WritableStaging,
    decode,
};

use crate::ipc_fixtures::{sample_v1, sample_v2, sample_v3};
use crate::rng::Rng;
use crate::shorten::Seeded;

const SIM_DEFAULT_REGION: usize = 64 * 1024;
const SIM_DEDICATED_THRESHOLD: usize = 32 * 1024;
const SIM_MAX_POOL_BYTES: usize = 256 * 1024;

#[derive(Debug, Default, Clone)]
pub struct RunCounts {
    pub steps: u64,
    pub calls_ok: u64,
    pub calls_busy: u64,
    pub stream_items: u64,
    pub cancels: u64,
    pub timeouts: u64,
    pub coalesced_events: u64,
    pub overflow_closes: u64,
    pub protocol_closes: u64,
    pub region_reuses: u64,
    pub region_full: u64,
    pub region_retires: u64,
    pub buffers_sealed: u64,
    pub buffers_rejected_mapped: u64,
    pub staging_snapshots: u64,
    pub sudden_closes: u64,
}

impl RunCounts {
    pub fn add(&mut self, other: &Self) {
        self.steps += other.steps;
        self.calls_ok += other.calls_ok;
        self.calls_busy += other.calls_busy;
        self.stream_items += other.stream_items;
        self.cancels += other.cancels;
        self.timeouts += other.timeouts;
        self.coalesced_events += other.coalesced_events;
        self.overflow_closes += other.overflow_closes;
        self.protocol_closes += other.protocol_closes;
        self.region_reuses += other.region_reuses;
        self.region_full += other.region_full;
        self.region_retires += other.region_retires;
        self.buffers_sealed += other.buffers_sealed;
        self.buffers_rejected_mapped += other.buffers_rejected_mapped;
        self.staging_snapshots += other.staging_snapshots;
        self.sudden_closes += other.sudden_closes;
    }

    pub fn all(&self) -> Vec<(&'static str, u64)> {
        vec![
            ("calls completed", self.calls_ok),
            ("33rd-call Busy", self.calls_busy),
            ("stream items", self.stream_items),
            ("cancels", self.cancels),
            ("timeouts", self.timeouts),
            ("coalesced events", self.coalesced_events),
            ("overflow closes", self.overflow_closes),
            ("protocol closes", self.protocol_closes),
            ("region reuses", self.region_reuses),
            ("region full", self.region_full),
            ("region retires", self.region_retires),
            ("buffers sealed", self.buffers_sealed),
            ("buffers rejected mapped", self.buffers_rejected_mapped),
            ("staging snapshots", self.staging_snapshots),
            ("sudden closes", self.sudden_closes),
        ]
    }

    pub fn too_rare(&self) -> Vec<&'static str> {
        self.all()
            .into_iter()
            .filter(|(_, count)| *count == 0)
            .map(|(name, _)| name)
            .collect()
    }
}

/// Simple reference model for one client <-> service channel pair.
struct RefChannel {
    honest: bool,
    client_ver: u16,
    service_ver: u16,
    client_closed: bool,
    service_closed: bool,
    client_handshake_done: bool,
    service_handshake_done: bool,
    next_call_id: u32,
    highest_seen_call: u32,
    client_open: BTreeMap<u32, (u16, bool)>,
    service_open: BTreeMap<u32, RefSrvCall>,
    coalesced_sent: bool,
    // Simple region reference tracking
    live_batches: BTreeMap<BatchId, (RegionId, BufferSlice, Vec<u8>)>,
    retired_regions: HashSet<RegionId>,
    seen_regions: HashSet<RegionId>,
    // Simple staging reference
    staging_id: Option<StagingId>,
}

struct RefSrvCall {
    method: u16,
    credit: i64,
    cancelled: bool,
    deadline: Instant,
}

struct SimClient {
    client: ChannelState,
    service: ChannelState,
    c2s_wire: VecDeque<(Vec<u8>, HandleSet)>,
    s2c_wire: VecDeque<(Vec<u8>, HandleSet)>,
    service_reading_stalled: bool,
    regions: RegionPool,
    region_map: RegionMap,
    buffers: BufferPool,
    staging: StagingPool,
    writable_staging: Option<WritableStaging>,
    ref_ch: RefChannel,
}

impl SimClient {
    fn new(honest: bool, client_ver: u16, service_ver: u16) -> Self {
        let client =
            ChannelState::new(ChannelMode::AppToService, client_ver).with_local_call_limit(honest);
        let service = ChannelState::new(ChannelMode::ServiceToApp, service_ver)
            .with_call_timeout(Duration::from_millis(100));
        Self {
            client,
            service,
            c2s_wire: VecDeque::new(),
            s2c_wire: VecDeque::new(),
            service_reading_stalled: false,
            regions: RegionPool::with_limits(
                SIM_DEFAULT_REGION,
                SIM_DEDICATED_THRESHOLD,
                SIM_MAX_POOL_BYTES,
            ),
            region_map: RegionMap::new(),
            buffers: BufferPool::new(),
            staging: StagingPool::new(),
            writable_staging: None,
            ref_ch: RefChannel {
                honest,
                client_ver,
                service_ver,
                client_closed: false,
                service_closed: false,
                client_handshake_done: false,
                service_handshake_done: false,
                next_call_id: 1,
                highest_seen_call: 0,
                client_open: BTreeMap::new(),
                service_open: BTreeMap::new(),
                coalesced_sent: false,
                live_batches: BTreeMap::new(),
                retired_regions: HashSet::new(),
                seen_regions: HashSet::new(),
                staging_id: None,
            },
        }
    }

    fn drain_outbound_to_wire(&mut self) {
        while let Some(frame) = self.client.pop_outbound() {
            self.c2s_wire.push_back((frame.packet, frame.handles));
        }
        if !self.service_reading_stalled {
            while let Some(frame) = self.service.pop_outbound() {
                self.s2c_wire.push_back((frame.packet, frame.handles));
            }
        }
    }

    /// Deliver one frame from `c2s_wire` to `self.service` and check against `self.ref_ch`.
    fn pump_c2s_one(&mut self, now: Instant, counts: &mut RunCounts) -> Result<bool, String> {
        self.drain_outbound_to_wire();
        let Some((pkt, handles)) = self.c2s_wire.pop_front() else {
            return Ok(false);
        };
        if self.service.is_closed() {
            return Ok(true);
        }
        let header = match <[u8; HEADER_LEN]>::try_from(pkt.get(..HEADER_LEN).unwrap_or(&[]))
            .ok()
            .and_then(|arr| FrameHeader::decode(arr).ok())
        {
            Some(h) if h.handles as usize == handles.len() => h,
            _ => {
                // Malformed header/count closes the service channel.
                self.service
                    .close(CloseReason::Protocol(frt_ipc::Malformed::Truncated));
                self.ref_ch.service_closed = true;
                self.ref_ch.service_open.clear();
                counts.protocol_closes += 1;
                return Ok(true);
            }
        };
        let payload = pkt[HEADER_LEN..].to_vec();
        let res = self.service.on_frame(header, payload, handles, now);

        match res {
            Ok(ProtocolEvent::HandshakeComplete { negotiated_version }) => {
                let expected = self.ref_ch.client_ver.min(self.ref_ch.service_ver);
                if negotiated_version != expected {
                    return Err(format!(
                        "service handshake negotiated {negotiated_version}, expected {expected}"
                    ));
                }
                if self.ref_ch.service_handshake_done {
                    return Err("duplicate service handshake accepted".into());
                }
                self.ref_ch.service_handshake_done = true;
            }
            Ok(ProtocolEvent::IncomingCall {
                call_id,
                method,
                initial_credit,
                payload,
                ..
            }) => {
                if call_id <= self.ref_ch.highest_seen_call {
                    return Err(format!(
                        "non-monotonic call_id {call_id} <= {}",
                        self.ref_ch.highest_seen_call
                    ));
                }
                if self.ref_ch.service_open.len() >= MAX_OPEN_CALLS {
                    return Err("accepted >32 active inbound calls".into());
                }
                // If method == 1 (SampleV1/V2/V3 versioned echo), validate payload strictly at negotiated version!
                if method == 1 {
                    let ver = self.ref_ch.client_ver.min(self.ref_ch.service_ver);
                    let decoded_ok = match ver {
                        1 => decode(&payload, |d| sample_v1::SampleItem::decode_for(1, d)).is_ok(),
                        2 => decode(&payload, |d| sample_v2::SampleItem::decode_for(2, d)).is_ok(),
                        _ => decode(&payload, |d| sample_v3::SampleItem::decode_for(3, d)).is_ok(),
                    };
                    if !decoded_ok {
                        self.service
                            .close(CloseReason::Protocol(frt_ipc::Malformed::BytesLeftOver));
                        self.ref_ch.service_closed = true;
                        self.ref_ch.service_open.clear();
                        counts.protocol_closes += 1;
                        return Ok(true);
                    }
                }
                self.ref_ch.highest_seen_call = call_id;
                self.ref_ch.service_open.insert(
                    call_id,
                    RefSrvCall {
                        method,
                        credit: i64::from(initial_credit),
                        cancelled: false,
                        deadline: now + Duration::from_millis(100),
                    },
                );
            }
            Ok(ProtocolEvent::CallRejectedBusy { call_id, .. }) => {
                if self.ref_ch.service_open.len() < MAX_OPEN_CALLS {
                    return Err(format!(
                        "CallRejectedBusy with only {} open calls",
                        self.ref_ch.service_open.len()
                    ));
                }
                self.ref_ch.highest_seen_call = call_id;
                counts.calls_busy += 1;
            }
            Ok(ProtocolEvent::CallCancelled { call_id }) => {
                let Some(entry) = self.ref_ch.service_open.get_mut(&call_id) else {
                    return Err(format!("CallCancelled for non-active call {call_id}"));
                };
                entry.cancelled = true;
                counts.cancels += 1;
            }
            Ok(ProtocolEvent::StreamCredit {
                call_id,
                delta,
                total_credit,
                resumed,
            }) => {
                let Some(entry) = self.ref_ch.service_open.get_mut(&call_id) else {
                    return Err(format!("StreamCredit for non-active call {call_id}"));
                };
                let was_paused = entry.credit <= 0;
                entry.credit = entry.credit.saturating_add(i64::from(delta));
                if total_credit != entry.credit {
                    return Err(format!(
                        "credit mismatch: got {total_credit}, expected {}",
                        entry.credit
                    ));
                }
                if resumed != (was_paused && entry.credit > 0) {
                    return Err("stream resumed flag mismatch".into());
                }
            }
            Ok(ProtocolEvent::IgnoredLateControl { call_id }) => {
                if call_id == 0 || call_id > self.ref_ch.highest_seen_call {
                    return Err(format!("ignored invalid control call_id {call_id}"));
                }
                if self.ref_ch.service_open.contains_key(&call_id) {
                    return Err(format!("ignored control for active call {call_id}"));
                }
            }
            Ok(other) => {
                return Err(format!("unexpected service event {other:?}"));
            }
            Err(reason) => {
                if self.ref_ch.honest {
                    return Err(format!("honest client caused service close: {reason:?}"));
                }
                self.ref_ch.service_closed = true;
                self.ref_ch.service_open.clear();
                match reason {
                    CloseReason::OutboundOverflow => counts.overflow_closes += 1,
                    _ => counts.protocol_closes += 1,
                }
            }
        }
        self.check_invariants()?;
        Ok(true)
    }

    /// Deliver one frame from `s2c_wire` to `self.client` and check against `self.ref_ch`.
    fn pump_s2c_one(&mut self, now: Instant, counts: &mut RunCounts) -> Result<bool, String> {
        self.drain_outbound_to_wire();
        let Some((pkt, handles)) = self.s2c_wire.pop_front() else {
            return Ok(false);
        };
        if self.client.is_closed() {
            return Ok(true);
        }
        let arr: [u8; HEADER_LEN] = pkt
            .get(..HEADER_LEN)
            .ok_or_else(|| "service emitted truncated packet".to_owned())?
            .try_into()
            .unwrap();
        let header = FrameHeader::decode(arr)
            .map_err(|e| format!("service emitted undecodable header: {e:?}"))?;
        let payload = pkt[HEADER_LEN..].to_vec();
        let res = self.client.on_frame(header, payload, handles, now);

        match res {
            Ok(ProtocolEvent::HandshakeComplete { negotiated_version }) => {
                let expected = self.ref_ch.client_ver.min(self.ref_ch.service_ver);
                if negotiated_version != expected {
                    return Err(format!(
                        "client handshake negotiated {negotiated_version}, expected {expected}"
                    ));
                }
                self.ref_ch.client_handshake_done = true;
            }
            Ok(ProtocolEvent::ReplyItem { call_id, .. }) => {
                let Some((_, is_stream)) = self.ref_ch.client_open.get(&call_id) else {
                    return Err(format!("client got ReplyItem for unknown call {call_id}"));
                };
                if !is_stream {
                    return Err("ReplyItem received for unary call".into());
                }
            }
            Ok(ProtocolEvent::ReplyFinal { call_id, .. }) => {
                if self.ref_ch.client_open.remove(&call_id).is_none() {
                    return Err(format!("client got ReplyFinal for unknown call {call_id}"));
                }
                counts.calls_ok += 1;
            }
            Ok(ProtocolEvent::ReplyError { call_id, error }) => {
                if self.ref_ch.client_open.remove(&call_id).is_none() {
                    return Err(format!("client got ReplyError for unknown call {call_id}"));
                }
                if error == Error::Timeout {
                    counts.timeouts += 1;
                }
            }
            Ok(ProtocolEvent::ReplyCancelled { call_id }) => {
                if self.ref_ch.client_open.remove(&call_id).is_none() {
                    return Err(format!(
                        "client got ReplyCancelled for unknown call {call_id}"
                    ));
                }
            }
            Ok(ProtocolEvent::Event { .. }) => {}
            Ok(other) => {
                return Err(format!("unexpected client event {other:?}"));
            }
            Err(reason) => {
                if self.ref_ch.honest {
                    return Err(format!(
                        "honest client failed decoding service reply: {reason:?}"
                    ));
                }
                self.ref_ch.client_closed = true;
                self.ref_ch.client_open.clear();
            }
        }
        self.check_invariants()?;
        Ok(true)
    }

    fn check_invariants(&self) -> Result<(), String> {
        if !self.service.is_closed() {
            if self.service.active_inbound_count() != self.ref_ch.service_open.len() {
                return Err(format!(
                    "service active_inbound {} != ref {}",
                    self.service.active_inbound_count(),
                    self.ref_ch.service_open.len()
                ));
            }
            if self.service.active_inbound_count() > MAX_OPEN_CALLS {
                return Err("service exceeded MAX_OPEN_CALLS".into());
            }
            if self.service.outbound_bytes() > MAX_OUTBOUND_BYTES {
                return Err(format!(
                    "service outbound queue exceeded 1 MiB without closing: {}",
                    self.service.outbound_bytes()
                ));
            }
        }
        if !self.client.is_closed()
            && self.client.active_outbound_count() != self.ref_ch.client_open.len()
        {
            return Err(format!(
                "client active_outbound {} != ref {}",
                self.client.active_outbound_count(),
                self.ref_ch.client_open.len()
            ));
        }
        // Verify every live shared-memory batch still has its exact written bytes untouched!
        for (&bid, &(_, slice, ref expected)) in &self.ref_ch.live_batches {
            let mapped = self
                .region_map
                .slice(slice.region, slice.offset, slice.length)
                .map_err(|e| format!("live batch {bid:?} slice failed: {e}"))?;
            if mapped.as_bytes() != expected.as_slice() {
                return Err(format!(
                    "live batch {bid:?} in region {:?} was corrupted/overwritten while still unreleased!",
                    slice.region
                ));
            }
        }
        Ok(())
    }
}

fn encode_sample_item(ver: u16, seed: u64) -> Vec<u8> {
    let mut enc = Encoder::new();
    match ver {
        1 => {
            let item = sample_v1::SampleItem {
                id: seed,
                name: format!("n{}", seed & 0xff),
            };
            item.encode_for(1, &mut enc).unwrap();
        }
        2 => {
            let item = sample_v2::SampleItem {
                id: seed,
                name: format!("n{}", seed & 0xff),
                priority: (seed % 7) as u32,
                note: if seed & 1 == 0 {
                    Some(format!("t{}", seed & 0xf))
                } else {
                    None
                },
            };
            item.encode_for(2, &mut enc).unwrap();
        }
        _ => {
            let item = sample_v3::SampleItem {
                id: seed,
                name: format!("n{}", seed & 0xff),
                priority: (seed % 7) as u32,
                note: if seed & 1 == 0 {
                    Some(format!("t{}", seed & 0xf))
                } else {
                    None
                },
                active: (seed & 2) != 0,
            };
            item.encode_for(3, &mut enc).unwrap();
        }
    }
    enc.bytes().to_vec()
}

fn play_run(run_seed: u64, steps: &[Seeded]) -> Result<RunCounts, String> {
    let mut init_rng = Rng::new(run_seed ^ 0x51a7_9e37_79b9_7f4a);
    let service_ver = (init_rng.below(3) + 1) as u16;
    let c0_ver = (init_rng.below(3) + 1) as u16;
    let c1_ver = (init_rng.below(3) + 1) as u16;
    let c2_ver = (init_rng.below(3) + 1) as u16;

    let mut clients = [
        SimClient::new(true, c0_ver, service_ver),
        SimClient::new(true, c1_ver, service_ver),
        SimClient::new(false, c2_ver, service_ver),
    ];

    let mut sim_now = Instant::now();
    let mut counts = RunCounts::default();

    // Complete initial handshakes on honest clients 0 and 1, and optionally on client 2.
    for c in &mut clients[..2] {
        while c.pump_c2s_one(sim_now, &mut counts)? {}
        while c.pump_s2c_one(sim_now, &mut counts)? {}
    }
    if init_rng.percent(85) {
        while clients[2].pump_c2s_one(sim_now, &mut counts)? {}
        while clients[2].pump_s2c_one(sim_now, &mut counts)? {}
    }

    for &step in steps {
        counts.steps += 1;
        let mut rng = Rng::new(step.seed);

        // If client 2 was closed in an earlier step, occasionally reopen a fresh hostile client
        // so one run can test several misbehaviours without halting.
        if clients[2].service.is_closed() && rng.percent(35) {
            let new_ver = (rng.below(3) + 1) as u16;
            clients[2] = SimClient::new(false, new_ver, service_ver);
            if rng.percent(85) {
                while clients[2].pump_c2s_one(sim_now, &mut counts)? {}
                while clients[2].pump_s2c_one(sim_now, &mut counts)? {}
            }
        }

        let idx = rng.below(3);
        let action = rng.below(14);
        let c = &mut clients[idx];

        // If client is closed, only allow pumping remaining wire.
        if c.client.is_closed() || c.service.is_closed() {
            let _ = c.pump_c2s_one(sim_now, &mut counts)?;
            let _ = c.pump_s2c_one(sim_now, &mut counts)?;
            continue;
        }

        match action {
            // 0: Pump wire in both directions
            0 => {
                for _ in 0..3 {
                    let _ = c.pump_c2s_one(sim_now, &mut counts)?;
                    let _ = c.pump_s2c_one(sim_now, &mut counts)?;
                }
            }
            // 1: Start a unary call (including versioned SampleV1/V2/V3 payload)
            1 => {
                if c.ref_ch.client_handshake_done {
                    let ver = c.ref_ch.client_ver.min(c.ref_ch.service_ver);
                    let method = if rng.percent(50) { 1 } else { 0 };
                    let payload = if method == 1 {
                        encode_sample_item(ver, rng.next())
                    } else {
                        vec![(rng.next() & 0xff) as u8; rng.below(64)]
                    };
                    match c
                        .client
                        .start_call(method, false, 0, &payload, HandleSet::new())
                    {
                        Ok(cid) => {
                            if cid != c.ref_ch.next_call_id {
                                return Err(format!(
                                    "call_id {cid} != expected {}",
                                    c.ref_ch.next_call_id
                                ));
                            }
                            c.ref_ch.next_call_id += 1;
                            c.ref_ch.client_open.insert(cid, (method, false));
                        }
                        Err(Error::Busy) => {
                            if !c.ref_ch.honest || c.ref_ch.client_open.len() < MAX_OPEN_CALLS {
                                return Err("unexpected local Busy on start_call".into());
                            }
                        }
                        Err(e) => return Err(format!("unexpected start_call error: {e:?}")),
                    }
                    let _ = c.pump_c2s_one(sim_now, &mut counts)?;
                }
            }
            // 2: Start a stream call with random initial credit
            2 => {
                if c.ref_ch.client_handshake_done {
                    let credits = [0u32, 1, 16, 48, 256, 1024];
                    let init_credit = credits[rng.below(credits.len())];
                    if let Ok(cid) =
                        c.client
                            .start_call(2, true, init_credit, b"stream", HandleSet::new())
                    {
                        c.ref_ch.next_call_id += 1;
                        c.ref_ch.client_open.insert(cid, (2, true));
                    }
                    let _ = c.pump_c2s_one(sim_now, &mut counts)?;
                }
            }
            // 3: Service completes an active inbound call (normal or error or cancelled)
            3 => {
                let ids: Vec<u32> = c.ref_ch.service_open.keys().copied().collect();
                if !ids.is_empty() {
                    let cid = ids[rng.below(ids.len())];
                    let was_cancelled = c.ref_ch.service_open[&cid].cancelled;
                    let res = if was_cancelled && rng.percent(70) {
                        c.service.send_reply_cancelled(cid)
                    } else if rng.percent(15) {
                        c.service.send_reply_error(cid, Error::NotFound)
                    } else {
                        c.service.send_reply_final(cid, b"ok", HandleSet::new())
                    };
                    if res.is_ok() {
                        c.ref_ch.service_open.remove(&cid);
                    } else if c.service.is_closed() {
                        c.ref_ch.service_closed = true;
                        c.ref_ch.service_open.clear();
                        counts.overflow_closes += 1;
                    }
                    let _ = c.pump_s2c_one(sim_now, &mut counts)?;
                }
            }
            // 4: Service sends a stream item (testing credit pause & overshoot)
            4 => {
                let stream_ids: Vec<u32> = c
                    .ref_ch
                    .service_open
                    .iter()
                    .filter(|(_, call)| call.method == 2 && !call.cancelled)
                    .map(|(&id, _)| id)
                    .collect();
                if !stream_ids.is_empty() {
                    let cid = stream_ids[rng.below(stream_ids.len())];
                    let payload = vec![0x5a; 8 + rng.below(128)];
                    let expected_send = c.ref_ch.service_open[&cid].credit > 0;
                    match c.service.send_stream_item(cid, &payload, HandleSet::new()) {
                        Ok(sent) => {
                            if sent != expected_send {
                                return Err(format!(
                                    "send_stream_item returned {sent}, expected {expected_send} (credit={})",
                                    c.ref_ch.service_open[&cid].credit
                                ));
                            }
                            if sent {
                                c.ref_ch.service_open.get_mut(&cid).unwrap().credit -=
                                    (HEADER_LEN + payload.len()) as i64;
                                counts.stream_items += 1;
                            }
                        }
                        Err(e) => {
                            if c.service.is_closed() {
                                c.ref_ch.service_closed = true;
                                c.ref_ch.service_open.clear();
                                counts.overflow_closes += 1;
                            } else {
                                return Err(format!("unexpected stream item error: {e:?}"));
                            }
                        }
                    }
                    let _ = c.pump_s2c_one(sim_now, &mut counts)?;
                }
            }
            // 5: Client grants stream credit
            5 => {
                let stream_ids: Vec<u32> = c
                    .ref_ch
                    .client_open
                    .iter()
                    .filter(|&(_, &(_, is_s))| is_s)
                    .map(|(&id, _)| id)
                    .collect();
                if !stream_ids.is_empty() {
                    let cid = stream_ids[rng.below(stream_ids.len())];
                    let delta = 16 + rng.below(512) as u32;
                    let _ = c.client.send_credit(cid, delta);
                    let _ = c.pump_c2s_one(sim_now, &mut counts)?;
                }
            }
            // 6: Client cancels an active call (possibly racing with service completion!)
            6 => {
                let open_ids: Vec<u32> = c.ref_ch.client_open.keys().copied().collect();
                if !open_ids.is_empty() {
                    let cid = open_ids[rng.below(open_ids.len())];
                    let _ = c.client.send_cancel(cid);
                    // 50% of the time, let service finish BEFORE cancel arrives (race!)
                    if rng.percent(50) && c.ref_ch.service_open.contains_key(&cid) {
                        if c.service
                            .send_reply_final(cid, b"won-race", HandleSet::new())
                            .is_ok()
                        {
                            c.ref_ch.service_open.remove(&cid);
                        } else if c.service.is_closed() {
                            c.ref_ch.service_closed = true;
                            c.ref_ch.service_open.clear();
                            counts.overflow_closes += 1;
                        }
                    }
                    let _ = c.pump_c2s_one(sim_now, &mut counts)?;
                    let _ = c.pump_s2c_one(sim_now, &mut counts)?;
                }
            }
            // 7: Advance clock and expire deadlines -> Timeout
            7 => {
                sim_now += Duration::from_millis(25 + rng.below(110) as u64);
                let expected: Vec<u32> = c
                    .ref_ch
                    .service_open
                    .iter()
                    .filter(|(_, call)| call.deadline <= sim_now)
                    .map(|(&id, _)| id)
                    .collect();
                let expired = c.service.expire_deadlines(sim_now);
                if expired != expected {
                    return Err(format!(
                        "expired deadlines {expired:?} != expected {expected:?}"
                    ));
                }
                for id in expired {
                    c.ref_ch.service_open.remove(&id);
                }
                if c.service.is_closed() {
                    c.ref_ch.service_closed = true;
                    c.ref_ch.service_open.clear();
                    counts.overflow_closes += 1;
                }
                let _ = c.pump_s2c_one(sim_now, &mut counts)?;
            }
            // 8: Coalesced event latch + re-arming
            8 => {
                let first = c.service.send_event(0, b"chg", HandleSet::new(), true);
                if let Ok(sent) = first {
                    let expected = !c.ref_ch.coalesced_sent;
                    if sent != expected {
                        return Err(format!("coalesced event send={sent}, expected={expected}"));
                    }
                    c.ref_ch.coalesced_sent = true;
                    if sent {
                        counts.coalesced_events += 1;
                    }
                    // Immediate second send BEFORE re-arm MUST return Ok(false)!
                    let second = c.service.send_event(0, b"chg2", HandleSet::new(), true);
                    if matches!(second, Ok(true)) {
                        return Err("second coalesced event sent before re-arm!".into());
                    }
                    if rng.percent(60) {
                        c.service.rearm_coalesced_event(0);
                        c.ref_ch.coalesced_sent = false;
                    }
                } else if c.service.is_closed() {
                    c.ref_ch.service_closed = true;
                    c.ref_ch.service_open.clear();
                    counts.overflow_closes += 1;
                }
                let _ = c.pump_s2c_one(sim_now, &mut counts)?;
            }
            // 9: Region allocation, release, reuse, RegionFull, and retire_generation
            9 => {
                let sub = rng.below(4);
                match sub {
                    0 | 1 => {
                        // Allocate small or dedicated batch
                        let len = if rng.percent(20) {
                            SIM_DEDICATED_THRESHOLD + 4096
                        } else {
                            128 + rng.below(8192)
                        };
                        let data: Vec<u8> = (0..len)
                            .map(|i| ((step.seed as usize).wrapping_add(i) & 0xff) as u8)
                            .collect();
                        match c.regions.begin_batch(len) {
                            Ok(mut writer) => {
                                let slice = writer.write_aligned(&data);
                                let (bid, ann) = writer
                                    .finish()
                                    .map_err(|e| format!("region finish failed: {e}"))?;
                                if c.ref_ch.retired_regions.contains(&slice.region) {
                                    return Err(format!(
                                        "reused retired region {:?} after retire_generation!",
                                        slice.region
                                    ));
                                }
                                if let Some(ann) = ann {
                                    c.region_map
                                        .insert_with_populate(ann.id, ann.fd, ann.size, false)
                                        .map_err(|e| format!("RegionMap::insert failed: {e}"))?;
                                    c.ref_ch.seen_regions.insert(ann.id);
                                } else if slice.offset == 0
                                    && c.ref_ch.seen_regions.contains(&slice.region)
                                {
                                    counts.region_reuses += 1;
                                }
                                // Verify no overlap with any live batch in the same region!
                                let new_start = slice.offset as usize;
                                let new_end = new_start + slice.length as usize;
                                for (&other_bid, &(other_rid, other_slice, _)) in
                                    &c.ref_ch.live_batches
                                {
                                    if other_rid == slice.region {
                                        let o_start = other_slice.offset as usize;
                                        let o_end = o_start + other_slice.length as usize;
                                        if new_start < o_end && o_start < new_end {
                                            return Err(format!(
                                                "batch {bid:?} [{new_start}..{new_end}) overlapped live batch {other_bid:?} [{o_start}..{o_end}) in region {:?}",
                                                slice.region
                                            ));
                                        }
                                    }
                                }
                                c.ref_ch
                                    .live_batches
                                    .insert(bid, (slice.region, slice, data));
                            }
                            Err(RegionError::RegionFull) => {
                                counts.region_full += 1;
                            }
                            Err(e) => return Err(format!("unexpected region error: {e}")),
                        }
                    }
                    2 => {
                        // Release one or all live batches
                        let bids: Vec<BatchId> = c.ref_ch.live_batches.keys().copied().collect();
                        if !bids.is_empty() {
                            if rng.percent(50) {
                                c.regions.release(&bids);
                                for bid in bids {
                                    c.ref_ch.live_batches.remove(&bid);
                                }
                            } else {
                                let bid = bids[rng.below(bids.len())];
                                c.regions.release(&[bid]);
                                c.ref_ch.live_batches.remove(&bid);
                            }
                        }
                    }
                    _ => {
                        // Retire generation: mark every currently seen region as non-reusable!
                        c.regions.retire_generation();
                        for &rid in &c.ref_ch.seen_regions {
                            c.ref_ch.retired_regions.insert(rid);
                        }
                        counts.region_retires += 1;
                    }
                }
            }
            // 10: Sealed buffer round trip (normal unmap+seal OR kept-mapping Invalid)
            10 => {
                let size = 4096u64;
                if let Ok((bid, bfd)) = c.buffers.allocate(size) {
                    let mut wb = WritableBuffer::from_fd(bfd, size)
                        .map_err(|e| format!("WritableBuffer::from_fd failed: {e:?}"))?;
                    let pattern = (rng.next() & 0xff) as u8;
                    wb.fill(pattern);
                    if !c.ref_ch.honest && !step.calm && rng.percent(50) {
                        // Keep MAP_SHARED mapping alive -> seal MUST fail with Error::Invalid!
                        match c.buffers.seal_for_service(bid) {
                            Err(Error::Invalid) => counts.buffers_rejected_mapped += 1,
                            Err(other) => {
                                return Err(format!(
                                    "seal returned wrong error while mapped: {other:?}"
                                ));
                            }
                            Ok(_) => {
                                return Err("seal unexpectedly succeeded while mapped!".into());
                            }
                        }
                        drop(wb);
                    } else {
                        wb.finish();
                        let sealed = c
                            .buffers
                            .seal_for_service(bid)
                            .map_err(|e| format!("seal_for_service failed: {e:?}"))?;
                        if !sealed.iter().all(|&b| b == pattern) {
                            return Err(
                                "sealed buffer contents did not match written pattern".into()
                            );
                        }
                        counts.buffers_sealed += 1;
                    }
                }
            }
            // 11: Staging snapshot immutability check
            11 => {
                if c.ref_ch.staging_id.is_none() {
                    let (sid, sfd) = c
                        .staging
                        .allocate(4096)
                        .map_err(|e| format!("staging allocate failed: {e:?}"))?;
                    let ws = WritableStaging::from_fd(sfd, 4096)
                        .map_err(|e| format!("WritableStaging::from_fd failed: {e:?}"))?;
                    c.ref_ch.staging_id = Some(sid);
                    c.writable_staging = Some(ws);
                }
                if let (Some(sid), Some(ws)) = (c.ref_ch.staging_id, c.writable_staging.as_mut()) {
                    let off = rng.below(32);
                    let len = 64 + rng.below(256);
                    let pre = (rng.next() & 0xff) as u8;
                    let post = pre.wrapping_add(1);
                    ws[off..off + len].fill(pre);
                    let snap = c
                        .staging
                        .snapshot_copy(sid, off, len)
                        .map_err(|e| format!("staging snapshot_copy failed: {e:?}"))?;
                    // Immediately mutate the live staging mapping AFTER snapshot_copy returns!
                    ws[off..off + len].fill(post);
                    if !snap.iter().all(|&b| b == pre) {
                        return Err(
                            "staging snapshot mutated after app overwrote staging area!".into()
                        );
                    }
                    counts.staging_snapshots += 1;
                }
            }
            // 12 & 13: Hostile / stress actions (only on client 2 when !step.calm)
            _ => {
                if !c.ref_ch.honest && !step.calm {
                    match rng.below(5) {
                        // A: Flood 33+ concurrent calls -> 33rd MUST get Busy!
                        0 => {
                            if c.ref_ch.client_handshake_done {
                                let need =
                                    (MAX_OPEN_CALLS + 2).saturating_sub(c.ref_ch.client_open.len());
                                for _ in 0..need {
                                    if let Ok(cid) =
                                        c.client.start_call(0, false, 0, b"flood", HandleSet::new())
                                    {
                                        c.ref_ch.next_call_id += 1;
                                        c.ref_ch.client_open.insert(cid, (0, false));
                                    }
                                }
                                while c.pump_c2s_one(sim_now, &mut counts)? {}
                                while c.pump_s2c_one(sim_now, &mut counts)? {}
                            }
                        }
                        // B: Stall reading & force >1 MiB service outbound queue overflow
                        1 => {
                            if c.ref_ch.client_handshake_done {
                                c.service_reading_stalled = true;
                                let big = vec![0xab; 60 * 1024];
                                for _ in 0..20 {
                                    if c.service.is_closed() {
                                        break;
                                    }
                                    if c.service
                                        .send_event(5, &big, HandleSet::new(), false)
                                        .is_err()
                                    {
                                        break;
                                    }
                                }
                                if !c.service.is_closed() {
                                    return Err(
                                        "service failed to close channel after >1 MiB unread queue"
                                            .into(),
                                    );
                                }
                                c.ref_ch.service_closed = true;
                                c.ref_ch.service_open.clear();
                                counts.overflow_closes += 1;
                            }
                        }
                        // C: Inject malformed frame (bad header, non-zero reserved/flags, trailing bytes, @since 2 on v1)
                        2 => {
                            // Drain any earlier queued frames first so `highest_seen_call` is current
                            // and the malformed packet is guaranteed to be delivered right now.
                            while c.pump_c2s_one(sim_now, &mut counts)? {}
                            if !c.service.is_closed() {
                                let mut bad_pkt = vec![0u8; HEADER_LEN + 8];
                                let kind = rng.below(4);
                                let kind =
                                    if kind == 3 && c.ref_ch.service_open.len() >= MAX_OPEN_CALLS {
                                        0
                                    } else {
                                        kind
                                    };
                                match kind {
                                    0 => {
                                        // Non-zero reserved bits
                                        let hdr = FrameHeader::call(0, 1, 0, 0).encode().unwrap();
                                        bad_pkt[..HEADER_LEN].copy_from_slice(&hdr);
                                        bad_pkt[10] = 0x01;
                                    }
                                    1 => {
                                        // Unknown flags bit
                                        let hdr = FrameHeader::call(0, 1, 0, 0).encode().unwrap();
                                        bad_pkt[..HEADER_LEN].copy_from_slice(&hdr);
                                        bad_pkt[9] = 0x80;
                                    }
                                    2 => {
                                        // Future call_id in Cancel
                                        let hdr =
                                            FrameHeader::cancel(c.ref_ch.highest_seen_call + 99)
                                                .encode()
                                                .unwrap();
                                        bad_pkt.truncate(HEADER_LEN);
                                        bad_pkt.copy_from_slice(&hdr);
                                    }
                                    _ => {
                                        // @since 2 SampleV2 item on a v1 channel, or trailing bytes!
                                        let cid = c.ref_ch.highest_seen_call + 1;
                                        let hdr = FrameHeader::call(1, cid, 0, 0).encode().unwrap();
                                        let mut payload = encode_sample_item(2, rng.next());
                                        payload.push(0xFF); // guaranteed trailing byte regardless of version
                                        bad_pkt.clear();
                                        bad_pkt.extend_from_slice(&hdr);
                                        bad_pkt.extend_from_slice(&payload);
                                    }
                                }
                                c.c2s_wire.push_back((bad_pkt, HandleSet::new()));
                                while c.pump_c2s_one(sim_now, &mut counts)? {}
                                if !c.service.is_closed() {
                                    return Err(
                                        "service accepted malformed hostile frame without closing!"
                                            .into(),
                                    );
                                }
                            }
                        }
                        // D: Sudden peer disconnect
                        3 => {
                            c.client.close(CloseReason::LocalClose);
                            c.service.close(CloseReason::PeerClosed);
                            c.ref_ch.client_closed = true;
                            c.ref_ch.service_closed = true;
                            c.ref_ch.client_open.clear();
                            c.ref_ch.service_open.clear();
                            counts.sudden_closes += 1;
                        }
                        // E: Fill regions past cap -> RegionFull
                        _ => {
                            let mut saw_full = false;
                            for _ in 0..8 {
                                match c.regions.begin_batch(SIM_DEDICATED_THRESHOLD + 4096) {
                                    Ok(mut w) => {
                                        let slice = w.write_aligned(&[7u8; 64]);
                                        let (bid, ann) = w.finish().unwrap();
                                        if let Some(ann) = ann {
                                            c.region_map
                                                .insert_with_populate(
                                                    ann.id, ann.fd, ann.size, false,
                                                )
                                                .unwrap();
                                            c.ref_ch.seen_regions.insert(ann.id);
                                        }
                                        c.ref_ch
                                            .live_batches
                                            .insert(bid, (slice.region, slice, vec![7u8; 64]));
                                    }
                                    Err(RegionError::RegionFull) => {
                                        saw_full = true;
                                        counts.region_full += 1;
                                        break;
                                    }
                                    Err(e) => return Err(format!("unexpected region err: {e}")),
                                }
                            }
                            if !saw_full {
                                return Err(
                                    "region pool exceeded cap without returning RegionFull".into(),
                                );
                            }
                        }
                    }
                }
            }
        }

        // Invariant: honest clients 0 and 1 must NEVER have been closed or disrupted!
        for honest in &clients[..2] {
            if honest.client.is_closed() || honest.service.is_closed() {
                return Err("honest client was disrupted by sibling traffic!".into());
            }
            honest.check_invariants()?;
        }
    }

    // Final drain on honest clients: complete all remaining calls and verify 0 open calls on both ends!
    for honest in &mut clients[..2] {
        while honest.pump_c2s_one(sim_now, &mut counts)? {}
        let remaining: Vec<u32> = honest.ref_ch.service_open.keys().copied().collect();
        for cid in remaining {
            let _ = honest
                .service
                .send_reply_final(cid, b"end", HandleSet::new());
            honest.ref_ch.service_open.remove(&cid);
        }
        while honest.pump_s2c_one(sim_now, &mut counts)? {}
        if honest.client.active_outbound_count() != 0 || honest.service.active_inbound_count() != 0
        {
            return Err(format!(
                "honest client ended with leaked calls: client={}, service={}",
                honest.client.active_outbound_count(),
                honest.service.active_inbound_count()
            ));
        }
        // Verify region FD seals are intact by inspecting one live batch if any exist.
        if let Some((&_, &(_, slice, ref expected))) = honest.ref_ch.live_batches.iter().next() {
            let view = honest
                .region_map
                .slice(slice.region, slice.offset, slice.length)
                .map_err(|e| format!("final region check failed: {e}"))?;
            if view.as_bytes() != expected.as_slice() {
                return Err("final region bytes corrupted".into());
            }
        }
    }

    Ok(counts)
}

pub fn run_protocol(seed: u64, counts: &mut RunCounts) -> Result<(), String> {
    let mut rng = Rng::new(seed);
    let step_count = 35 + rng.below(45);
    let steps = Seeded::some(&mut rng, step_count);
    let mut final_counts = None;
    Seeded::play(steps, |slice| {
        let c = play_run(seed, slice)?;
        if final_counts.is_none() {
            final_counts = Some(c);
        }
        Ok(())
    })?;
    if let Some(c) = final_counts {
        counts.add(&c);
    }
    Ok(())
}
