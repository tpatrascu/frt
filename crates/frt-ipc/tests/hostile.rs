//! Multi-process hostile peer tests against one running `ServiceLoop` (`plans/ipc_plan.md` F.3).
//!
//! Real child processes attack every wire, framing, handle, flow-control, shared-memory, sealed
//! buffer, staging-area, and `SIGKILL` surface simultaneously while an honest child process on the
//! same service continues getting timely, exact answers with zero errors.

use std::collections::HashMap;
use std::io;
use std::os::fd::{AsFd, AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::process::CommandExt;
use std::process::{Child, Command};
use std::ptr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use frt_ipc::handle::{Handle, HandleSet, create_memfd};
use frt_ipc::{
    AppLoop, BufferFd, BufferId, BufferPool, ChannelId, ChannelMode, ChannelPair, ClientStream,
    ClientTransport, Decoder, Encoder, Error, FrameHeader, HEADER_LEN, Hello, IncomingCall,
    MAX_MESSAGE_BYTES, RegionError, RegionFd, RegionId, RegionMap, RegionPool, ServiceConfig,
    ServiceContext, ServiceHandler, ServiceLoop, Socket, StagingFd, StagingId, StagingPool,
    WritableBuffer, WritableStaging, decode,
};

const ENV_FD: &str = "FRT_IPC_HOSTILE_FD";
const ENV_MODE: &str = "FRT_IPC_HOSTILE_MODE";

// Service method IDs
const M_ECHO_RECORD: u16 = 0; // canonical record { seq: u32, data: bytes } + @since 2 tag: u32
const M_DEPTH_NODE: u16 = 1; // recursive nested node (max depth 8)
const M_STREAM_1K: u16 = 2; // streams 1 KiB items obeying credit
const M_BIG_REPLY: u16 = 3; // replies with 32 KiB blob (100 unread -> >1 MiB overflow)
const M_ALLOC_REGION: u16 = 4; // allocates a 4 MiB dedicated batch & returns RegionFd + slice
const M_NEW_BUFFER: u16 = 5; // allocates 16 KiB BufferFd
const M_USE_BUFFER: u16 = 6; // seals BufferId and echoes (len, xor_sum)
const M_NEW_STAGING: u16 = 7; // allocates 16 KiB StagingFd
const M_COMMIT_STAGING: u16 = 8; // snapshot_copy + two-pass immutability check under concurrent writes

fn decode_nested_node(d: &mut Decoder<'_, '_>) -> Result<u32, frt_ipc::Malformed> {
    d.read_record(|sub| {
        let has_child = sub.read_bool()?;
        if has_child {
            Ok(decode_nested_node(sub)? + 1)
        } else {
            sub.read_u32()
        }
    })
}

fn encode_nested_node_raw(out: &mut Vec<u8>, depth: usize) {
    let mut body = Vec::new();
    if depth == 0 {
        body.push(0u8);
        body.extend_from_slice(&42u32.to_le_bytes());
    } else {
        body.push(1u8);
        encode_nested_node_raw(&mut body, depth - 1);
    }
    out.extend_from_slice(&(body.len() as u32).to_le_bytes());
    out.extend_from_slice(&body);
}

struct PerChannelState {
    regions: RegionPool,
    buffers: BufferPool,
    staging: StagingPool,
    streams: HashMap<u32, usize>, // call_id -> remaining items to produce
}

impl PerChannelState {
    fn new() -> Self {
        Self {
            regions: RegionPool::new(),
            buffers: BufferPool::new(),
            staging: StagingPool::new(),
            streams: HashMap::new(),
        }
    }
}

struct HostileTestService {
    per_ch: HashMap<ChannelId, PerChannelState>,
    staging_checks_passed: Arc<AtomicUsize>,
    staging_mutated_mid_check: Arc<AtomicBool>,
    region_full_hits: Arc<AtomicUsize>,
    buffer_invalid_hits: Arc<AtomicUsize>,
    final_msg_received: Arc<AtomicUsize>,
}

impl HostileTestService {
    fn push_stream(&mut self, channel: ChannelId, call_id: u32, ctx: &mut ServiceContext<'_>) {
        let chunk = vec![0x42u8; 1024];
        loop {
            let rem = self
                .per_ch
                .get(&channel)
                .and_then(|s| s.streams.get(&call_id).copied())
                .unwrap_or(0);
            if rem == 0 {
                if let Some(s) = self.per_ch.get_mut(&channel) {
                    s.streams.remove(&call_id);
                }
                let _ = ctx.reply_final(channel, call_id, b"done", HandleSet::new());
                break;
            }
            match ctx.send_stream_item(channel, call_id, &chunk, HandleSet::new()) {
                Ok(true) => {
                    if let Some(s) = self.per_ch.get_mut(&channel)
                        && let Some(r) = s.streams.get_mut(&call_id)
                    {
                        *r -= 1;
                    }
                }
                Ok(false) | Err(_) => break,
            }
        }
    }
}

impl ServiceHandler for HostileTestService {
    fn on_connected(
        &mut self,
        channel: ChannelId,
        _negotiated_version: u16,
        _ctx: &mut ServiceContext<'_>,
    ) {
        self.per_ch.insert(channel, PerChannelState::new());
    }

    fn on_call(&mut self, channel: ChannelId, call: IncomingCall, ctx: &mut ServiceContext<'_>) {
        let ver = ctx.negotiated_version(channel).unwrap_or(1);
        match call.method {
            M_ECHO_RECORD => {
                // Canonical record decoding: rejects trailing bytes and rejects @since 2 fields on v1!
                let parsed = decode(&call.payload, |d| {
                    d.read_record(|sub| {
                        let seq = sub.read_u32()?;
                        let data = sub.read_bytes()?;
                        let extra = if ver >= 2 { sub.read_u32()? } else { 0 };
                        Ok((seq, data, extra))
                    })
                });
                match parsed {
                    Ok((seq, data, _)) => {
                        if data == b"FINAL_BEFORE_CLOSE" {
                            self.final_msg_received.fetch_add(1, Ordering::Relaxed);
                        }
                        let mut enc = Encoder::new();
                        let _ = enc.write_record(|r| {
                            r.write_u32(seq)?;
                            r.write_bytes(&data)
                        });
                        let _ =
                            ctx.reply_final(channel, call.call_id, enc.bytes(), HandleSet::new());
                    }
                    Err(_) => {
                        ctx.close_channel(channel);
                    }
                }
            }
            M_DEPTH_NODE => match decode(&call.payload, decode_nested_node) {
                Ok(v) => {
                    let _ =
                        ctx.reply_final(channel, call.call_id, &v.to_le_bytes(), HandleSet::new());
                }
                Err(_) => {
                    ctx.close_channel(channel);
                }
            },
            M_STREAM_1K => {
                let count = if call.payload.len() == 4 {
                    u32::from_le_bytes(call.payload[..4].try_into().unwrap()) as usize
                } else {
                    16
                };
                let st = self
                    .per_ch
                    .entry(channel)
                    .or_insert_with(PerChannelState::new);
                st.streams.insert(call.call_id, count);
                self.push_stream(channel, call.call_id, ctx);
            }
            M_BIG_REPLY => {
                let blob = vec![0xEE; 32 * 1024];
                let _ = ctx.reply_final(channel, call.call_id, &blob, HandleSet::new());
            }
            M_ALLOC_REGION => {
                let req_bytes = if call.payload.len() == 4 {
                    u32::from_le_bytes(call.payload[..4].try_into().unwrap()) as usize
                } else {
                    2 * 1024 * 1024
                };
                let st = self
                    .per_ch
                    .entry(channel)
                    .or_insert_with(PerChannelState::new);
                let data = vec![0x5Au8; req_bytes];
                match st.regions.begin_batch(req_bytes) {
                    Ok(mut writer) => {
                        let slice = writer.write_aligned(&data);
                        match writer.finish() {
                            Ok((bid, ann)) => {
                                let mut enc = Encoder::new();
                                enc.write_u64(bid.0).unwrap();
                                enc.write_u32(slice.region.0).unwrap();
                                enc.write_u32(slice.offset).unwrap();
                                enc.write_u32(slice.length).unwrap();
                                let mut hs = HandleSet::new();
                                if let Some(ann) = ann {
                                    enc.write_bool(true).unwrap();
                                    enc.write_u64(ann.size).unwrap();
                                    let _ = hs.push(ann.fd.into_owned_fd());
                                } else {
                                    enc.write_bool(false).unwrap();
                                }
                                let _ = ctx.reply_final(channel, call.call_id, enc.bytes(), hs);
                            }
                            Err(_) => {
                                let _ = ctx.reply_error(channel, call.call_id, Error::Internal);
                            }
                        }
                    }
                    Err(RegionError::RegionFull) => {
                        self.region_full_hits.fetch_add(1, Ordering::Relaxed);
                        let _ = ctx.reply_error(channel, call.call_id, Error::TooLarge);
                    }
                    Err(_) => {
                        let _ = ctx.reply_error(channel, call.call_id, Error::Invalid);
                    }
                }
            }
            M_NEW_BUFFER => {
                let size = if call.payload.len() == 8 {
                    u64::from_le_bytes(call.payload[..8].try_into().unwrap())
                } else {
                    16 * 1024
                };
                let st = self
                    .per_ch
                    .entry(channel)
                    .or_insert_with(PerChannelState::new);
                match st.buffers.allocate(size) {
                    Ok((bid, bfd)) => {
                        let mut hs = HandleSet::new();
                        let _ = hs.push(bfd.into_owned_fd());
                        let _ = ctx.reply_final(channel, call.call_id, &bid.0.to_le_bytes(), hs);
                    }
                    Err(e) => {
                        let _ = ctx.reply_error(channel, call.call_id, e);
                    }
                }
            }
            M_USE_BUFFER => {
                if call.payload.len() != 8 {
                    ctx.close_channel(channel);
                    return;
                }
                let bid = BufferId(u64::from_le_bytes(call.payload[..8].try_into().unwrap()));
                let st = self
                    .per_ch
                    .entry(channel)
                    .or_insert_with(PerChannelState::new);
                match st.buffers.seal_for_service(bid) {
                    Ok(sealed) => {
                        let xor = sealed.iter().fold(0u8, |acc, &b| acc ^ b);
                        let mut resp = Vec::with_capacity(9);
                        resp.extend_from_slice(&(sealed.len() as u64).to_le_bytes());
                        resp.push(xor);
                        let _ = ctx.reply_final(channel, call.call_id, &resp, HandleSet::new());
                    }
                    Err(e) => {
                        if e == Error::Invalid {
                            self.buffer_invalid_hits.fetch_add(1, Ordering::Relaxed);
                        }
                        let _ = ctx.reply_error(channel, call.call_id, e);
                    }
                }
            }
            M_NEW_STAGING => {
                let size = 16 * 1024u64;
                let st = self
                    .per_ch
                    .entry(channel)
                    .or_insert_with(PerChannelState::new);
                match st.staging.allocate(size) {
                    Ok((sid, sfd)) => {
                        let mut hs = HandleSet::new();
                        let _ = hs.push(sfd.into_owned_fd());
                        let _ = ctx.reply_final(channel, call.call_id, &sid.0.to_le_bytes(), hs);
                    }
                    Err(e) => {
                        let _ = ctx.reply_error(channel, call.call_id, e);
                    }
                }
            }
            M_COMMIT_STAGING => {
                if call.payload.len() != 8 {
                    ctx.close_channel(channel);
                    return;
                }
                let sid = StagingId(u64::from_le_bytes(call.payload[..8].try_into().unwrap()));
                let st = self
                    .per_ch
                    .entry(channel)
                    .or_insert_with(PerChannelState::new);
                match st.staging.snapshot_copy(sid, 0, 8192) {
                    Ok(snap) => {
                        // Two-pass immutability verification while hostile child hammers memfd!
                        let pass1 = snap.as_slice().to_vec();
                        std::thread::sleep(Duration::from_millis(2));
                        if snap.as_slice() != pass1.as_slice() {
                            self.staging_mutated_mid_check
                                .store(true, Ordering::Relaxed);
                            let _ = ctx.reply_error(channel, call.call_id, Error::Internal);
                        } else {
                            self.staging_checks_passed.fetch_add(1, Ordering::Relaxed);
                            let _ = ctx.reply_final(channel, call.call_id, b"ok", HandleSet::new());
                        }
                    }
                    Err(e) => {
                        let _ = ctx.reply_error(channel, call.call_id, e);
                    }
                }
            }
            _ => {
                ctx.close_channel(channel);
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
        self.push_stream(channel, call_id, ctx);
    }

    fn on_cancel(&mut self, channel: ChannelId, call_id: u32, ctx: &mut ServiceContext<'_>) {
        if let Some(st) = self.per_ch.get_mut(&channel) {
            st.streams.remove(&call_id);
        }
        let _ = ctx.reply_cancelled(channel, call_id);
    }

    fn on_closed(&mut self, channel: ChannelId, _ctx: &mut ServiceContext<'_>) {
        self.per_ch.remove(&channel);
    }
}

fn spawn_child(mode: &str, sock: &Socket) -> Child {
    let fd = sock.as_raw_fd();
    let exe = std::env::current_exe().unwrap();
    let mut cmd = Command::new(exe);
    cmd.args([
        "--exact",
        "hostile_child_entrypoint",
        "--ignored",
        "--nocapture",
    ])
    .env(ENV_FD, fd.to_string())
    .env(ENV_MODE, mode);
    // SAFETY: `pre_exec` only calls async-signal-safe `fcntl` to clear `FD_CLOEXEC` on `fd`.
    unsafe {
        cmd.pre_exec(move || {
            let flags = libc::fcntl(fd, libc::F_GETFD);
            if flags < 0 {
                return Err(io::Error::last_os_error());
            }
            if libc::fcntl(fd, libc::F_SETFD, flags & !libc::FD_CLOEXEC) < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    cmd.spawn().unwrap()
}

fn inherited_socket() -> Option<(String, Socket)> {
    let mode = std::env::var(ENV_MODE).ok()?;
    let raw: i32 = std::env::var(ENV_FD).ok()?.parse().ok()?;
    let fd = unsafe { OwnedFd::from_raw_fd(raw) };
    Some((mode, Socket::from_owned_fd(fd, false).unwrap()))
}

fn encode_echo_v1(seq: u32, data: &[u8]) -> Vec<u8> {
    let mut enc = Encoder::new();
    enc.write_record(|r| {
        r.write_u32(seq)?;
        r.write_bytes(data)
    })
    .unwrap();
    enc.bytes().to_vec()
}

fn raw_handshake(sock: &Socket, version: u16) {
    let hello = Hello {
        interface_version: version,
    }
    .encode()
    .unwrap();
    sock.send_frame(FrameHeader::hello(), &hello, &[]).unwrap();
    // Wait for server Hello
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        match sock.recv_frame() {
            Ok(frt_ipc::RecvOutcome::Frame(_)) => return,
            Ok(frt_ipc::RecvOutcome::WouldBlock) => std::thread::sleep(Duration::from_micros(200)),
            _ => return,
        }
    }
}

fn wait_for_peer_close(sock: &Socket) -> bool {
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        match sock.recv_frame() {
            Ok(frt_ipc::RecvOutcome::Closed) => return true,
            Ok(frt_ipc::RecvOutcome::Frame(_)) => {}
            Ok(frt_ipc::RecvOutcome::WouldBlock) => std::thread::sleep(Duration::from_millis(1)),
            Err(_) => return true,
        }
    }
    false
}

#[test]
#[ignore = "subprocess helper invoked by hostile peer tests"]
fn hostile_child_entrypoint() {
    let Some((mode, sock)) = inherited_socket() else {
        return;
    };
    match mode.as_str() {
        "honest" => {
            let app = AppLoop::spawn(|| {}).unwrap();
            let ch = app.add_channel(sock, 1, ChannelMode::AppToService);
            assert_eq!(ch.wait_handshake(), Ok(1));

            let mut region_map = RegionMap::new();
            let mut max_rt = Duration::ZERO;

            for seq in 0..160u32 {
                let t0 = Instant::now();
                let payload = encode_echo_v1(seq, b"honest-ping");
                let (resp, _) = ch
                    .call_unary(M_ECHO_RECORD, payload, HandleSet::new())
                    .expect("honest unary call failed");
                let dt = t0.elapsed();
                if dt > max_rt {
                    max_rt = dt;
                }
                let (got_seq, got_data) = decode(&resp, |d| {
                    d.read_record(|sub| {
                        let s = sub.read_u32()?;
                        let b = sub.read_bytes()?;
                        Ok((s, b))
                    })
                })
                .unwrap();
                assert_eq!(got_seq, seq);
                assert_eq!(got_data, b"honest-ping");

                // Every 40 rounds, also run a stream, a region read, and a sealed buffer!
                if seq % 40 == 0 {
                    // Stream of 4 items with explicit credit grant
                    let mut st = ch
                        .call_stream(
                            M_STREAM_1K,
                            1200,
                            4u32.to_le_bytes().to_vec(),
                            HandleSet::new(),
                        )
                        .expect("honest stream failed");
                    let mut items = 0usize;
                    while let Some((chunk, _)) = st.next_raw().expect("stream item failed") {
                        assert_eq!(chunk.len(), 1024);
                        items += 1;
                        if items < 4 {
                            st.grant_credit(1200).expect("grant credit failed");
                        }
                    }
                    assert_eq!(items, 4);

                    // Region allocation + read-only verify
                    let (r_resp, mut r_hs) = ch
                        .call_unary(
                            M_ALLOC_REGION,
                            4096u32.to_le_bytes().to_vec(),
                            HandleSet::new(),
                        )
                        .expect("honest region failed");
                    let (_, rid, off, len, has_fd, rsize) = decode(&r_resp, |d| {
                        let bid = d.read_u64()?;
                        let rid = d.read_u32()?;
                        let off = d.read_u32()?;
                        let len = d.read_u32()?;
                        let has = d.read_bool()?;
                        let sz = if has { d.read_u64()? } else { 0 };
                        d.end()?;
                        Ok((bid, rid, off, len, has, sz))
                    })
                    .unwrap();
                    if has_fd {
                        let rfd = RegionFd::from_received(r_hs.take(0).unwrap()).unwrap();
                        region_map.insert(RegionId(rid), rfd, rsize).unwrap();
                    }
                    let slice = region_map.slice(RegionId(rid), off, len).unwrap();
                    assert!(slice.as_bytes().iter().all(|&b| b == 0x5A));

                    // Sealed buffer fill -> unmap -> Use
                    let buf_size = 8192u64;
                    let (b_resp, mut b_hs) = ch
                        .call_unary(
                            M_NEW_BUFFER,
                            buf_size.to_le_bytes().to_vec(),
                            HandleSet::new(),
                        )
                        .expect("honest new_buffer failed");
                    let bid = u64::from_le_bytes(b_resp[..8].try_into().unwrap());
                    let bfd = BufferFd::from_received(b_hs.take(0).unwrap()).unwrap();
                    let mut wb = WritableBuffer::from_fd(bfd, buf_size).unwrap();
                    wb.fill(0x33);
                    wb[0] = 0x77;
                    wb.finish();
                    let (u_resp, _) = ch
                        .call_unary(M_USE_BUFFER, bid.to_le_bytes().to_vec(), HandleSet::new())
                        .expect("honest use_buffer failed");
                    assert_eq!(
                        u64::from_le_bytes(u_resp[..8].try_into().unwrap()),
                        buf_size
                    );
                    // 8191 copies of 0x33 XOR 0x77 = 0x33 ^ 0x77 = 0x44
                    assert_eq!(u_resp[8], 0x33 ^ 0x77);
                }

                std::thread::sleep(Duration::from_millis(2));
            }
            assert!(
                max_rt < Duration::from_millis(250),
                "honest client latency spiked to {max_rt:?}"
            );
            ch.close();
            app.shutdown();
        }
        "bad_wire_version" => {
            let mut pkt = [0u8; HEADER_LEN + 2];
            pkt[0] = 99; // invalid wire version
            let _ = sock.send_raw(&pkt, &[]);
            assert!(wait_for_peer_close(&sock));
        }
        "bad_iface_version_zero" => {
            let hdr = FrameHeader::hello().encode().unwrap();
            let mut pkt = Vec::from(hdr);
            pkt.extend_from_slice(&0u16.to_le_bytes());
            let _ = sock.send_raw(&pkt, &[]);
            assert!(wait_for_peer_close(&sock));
        }
        "bad_reserved_bits" => {
            raw_handshake(&sock, 1);
            let mut pkt = Vec::from(FrameHeader::call(M_ECHO_RECORD, 1, 0, 0).encode().unwrap());
            pkt[10] = 0x01; // non-zero reserved
            pkt.extend_from_slice(&encode_echo_v1(1, b"x"));
            let _ = sock.send_raw(&pkt, &[]);
            assert!(wait_for_peer_close(&sock));
        }
        "bad_flags_bits" => {
            raw_handshake(&sock, 1);
            let mut pkt = Vec::from(FrameHeader::call(M_ECHO_RECORD, 1, 0, 0).encode().unwrap());
            pkt[9] = 0x80; // unknown flag bit
            pkt.extend_from_slice(&encode_echo_v1(1, b"x"));
            let _ = sock.send_raw(&pkt, &[]);
            assert!(wait_for_peer_close(&sock));
        }
        "zero_byte_frame" => {
            raw_handshake(&sock, 1);
            let _ = unsafe { libc::send(sock.as_raw_fd(), ptr::null(), 0, libc::MSG_NOSIGNAL) };
            assert!(wait_for_peer_close(&sock));
        }
        "oversized_frame" => {
            raw_handshake(&sock, 1);
            let mut huge = vec![0u8; MAX_MESSAGE_BYTES + 128];
            let hdr = FrameHeader::call(M_ECHO_RECORD, 1, 0, 0).encode().unwrap();
            huge[..HEADER_LEN].copy_from_slice(&hdr);
            let _ = unsafe {
                libc::send(
                    sock.as_raw_fd(),
                    huge.as_ptr().cast(),
                    huge.len(),
                    libc::MSG_NOSIGNAL,
                )
            };
            assert!(wait_for_peer_close(&sock));
        }
        "depth_9" => {
            raw_handshake(&sock, 1);
            let mut raw = Vec::new();
            encode_nested_node_raw(&mut raw, 9);
            let _ = sock.send_frame(FrameHeader::call(M_DEPTH_NODE, 1, 0, 0), &raw, &[]);
            assert!(wait_for_peer_close(&sock));
        }
        "trailing_bytes_and_since2_on_v1" => {
            raw_handshake(&sock, 1);
            // Send a v2 record (with extra u32 field) on a v1 channel!
            let mut enc = Encoder::new();
            enc.write_record(|r| {
                r.write_u32(1)?;
                r.write_bytes(b"hi")?;
                r.write_u32(999) // @since 2 field illegal on v1!
            })
            .unwrap();
            let _ = sock.send_frame(FrameHeader::call(M_ECHO_RECORD, 1, 0, 0), enc.bytes(), &[]);
            assert!(wait_for_peer_close(&sock));
        }
        "fd_flood" => {
            raw_handshake(&sock, 1);
            let mut memfds = Vec::new();
            for _ in 0..8 {
                memfds.push(create_memfd(c"flood", 4096).unwrap());
            }
            let raw_fds: Vec<i32> = memfds.iter().map(|f| f.as_raw_fd()).collect();
            let payload = encode_echo_v1(1, b"fd-flood");
            let hdr = FrameHeader::call(M_ECHO_RECORD, 1, 8, 0).encode().unwrap();
            let mut pkt = Vec::with_capacity(HEADER_LEN + payload.len());
            pkt.extend_from_slice(&hdr);
            pkt.extend_from_slice(&payload);
            // 1. Raw `sendmsg` with 8 SCM_RIGHTS FDs from app -> service MUST be rejected by
            //    kernel `SO_PASSRIGHTS = 0` (`EPERM` -> `SendError::HandlesNotAllowed`).
            let err = sock.send_raw(&pkt, &raw_fds).unwrap_err();
            assert!(
                matches!(err, frt_ipc::SendError::HandlesNotAllowed),
                "expected kernel SO_PASSRIGHTS=0 rejection, got {err:?}"
            );
            // 2. Sending a frame whose header claims 8 handles with 0 actual FDs MUST close the channel.
            sock.send_raw(&pkt, &[]).unwrap();
            assert!(wait_for_peer_close(&sock));
        }
        "flood_100_unread" => {
            raw_handshake(&sock, 1);
            // Send 100 big-reply calls without EVER reading replies -> triggers 33rd-call Busy AND
            // >1 MiB service outbound queue overflow!
            for cid in 1..=100u32 {
                let _ = sock.send_frame(FrameHeader::call(M_BIG_REPLY, cid, 0, 0), &[], &[]);
                std::thread::sleep(Duration::from_micros(200));
            }
            // Wait briefly for service to close us (don't read replies first).
            std::thread::sleep(Duration::from_millis(50));
            // Sending after overflow close should eventually observe EPIPE/ECONNRESET or EOF.
            let mut saw_closed = false;
            for cid in 101..=200u32 {
                if sock
                    .send_frame(FrameHeader::call(M_BIG_REPLY, cid, 0, 0), &[], &[])
                    .is_err()
                {
                    saw_closed = true;
                    break;
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            assert!(
                saw_closed,
                "service did not close channel on >1 MiB unread flood"
            );
        }
        "zero_credit_stream" => {
            let app = AppLoop::spawn(|| {}).unwrap();
            let ch = app.add_channel(sock, 1, ChannelMode::AppToService);
            assert_eq!(ch.wait_handshake(), Ok(1));
            let mut st = ch
                .call_stream(
                    M_STREAM_1K,
                    0,
                    100u32.to_le_bytes().to_vec(),
                    HandleSet::new(),
                )
                .unwrap();
            // Sleep 50ms without granting credit -> service stays paused, then cancel cleanly!
            std::thread::sleep(Duration::from_millis(50));
            st.cancel().unwrap();
            // Cancelling returns Cancelled error or None cleanly.
            let _ = st.next_raw();
            ch.close();
            app.shutdown();
        }
        "region_hog" => {
            let app = AppLoop::spawn(|| {}).unwrap();
            let ch = app.add_channel(sock, 1, ChannelMode::AppToService);
            assert_eq!(ch.wait_handshake(), Ok(1));
            let mut saw_full = false;
            let mut keep_fds = Vec::new();
            for _ in 0..40 {
                match ch.call_unary(
                    M_ALLOC_REGION,
                    (2 * 1024 * 1024u32).to_le_bytes().to_vec(),
                    HandleSet::new(),
                ) {
                    Ok((_, hs)) => keep_fds.push(hs),
                    Err(frt_ipc::CallError::Service(Error::TooLarge)) => {
                        saw_full = true;
                        break;
                    }
                    Err(e) => panic!("unexpected region_hog error: {e:?}"),
                }
            }
            assert!(saw_full, "region hog never hit 64 MiB RegionFull cap!");
            ch.close();
            app.shutdown();
        }
        "mapped_buffer_attack" => {
            let app = AppLoop::spawn(|| {}).unwrap();
            let ch = app.add_channel(sock, 1, ChannelMode::AppToService);
            assert_eq!(ch.wait_handshake(), Ok(1));
            let buf_size = 16 * 1024u64;

            // 1. Keep PROT_WRITE MAP_SHARED mapping during Use -> Error::Invalid
            let (resp1, mut hs1) = ch
                .call_unary(
                    M_NEW_BUFFER,
                    buf_size.to_le_bytes().to_vec(),
                    HandleSet::new(),
                )
                .unwrap();
            let bid1 = u64::from_le_bytes(resp1[..8].try_into().unwrap());
            let bfd1 = BufferFd::from_received(hs1.take(0).unwrap()).unwrap();
            let mut wb1 = WritableBuffer::from_fd(bfd1, buf_size).unwrap();
            wb1.fill(0xAA);
            let res1 = ch.call_unary(M_USE_BUFFER, bid1.to_le_bytes().to_vec(), HandleSet::new());
            assert_eq!(
                res1.unwrap_err(),
                frt_ipc::CallError::Service(Error::Invalid)
            );
            drop(wb1);

            // 2. Keep PROT_READ MAP_SHARED mapping during Use -> Error::Invalid
            let (resp2, mut hs2) = ch
                .call_unary(
                    M_NEW_BUFFER,
                    buf_size.to_le_bytes().to_vec(),
                    HandleSet::new(),
                )
                .unwrap();
            let bid2 = u64::from_le_bytes(resp2[..8].try_into().unwrap());
            let bfd2 = BufferFd::from_received(hs2.take(0).unwrap()).unwrap();
            let ro = unsafe {
                libc::mmap(
                    ptr::null_mut(),
                    buf_size as usize,
                    libc::PROT_READ,
                    libc::MAP_SHARED,
                    bfd2.as_fd().as_raw_fd(),
                    0,
                )
            };
            assert_ne!(ro, libc::MAP_FAILED);
            let res2 = ch.call_unary(M_USE_BUFFER, bid2.to_le_bytes().to_vec(), HandleSet::new());
            assert_eq!(
                res2.unwrap_err(),
                frt_ipc::CallError::Service(Error::Invalid)
            );
            unsafe {
                libc::munmap(ro, buf_size as usize);
            }

            ch.close();
            app.shutdown();
        }
        "staging_racer" => {
            let app = AppLoop::spawn(|| {}).unwrap();
            let ch = app.add_channel(sock, 1, ChannelMode::AppToService);
            assert_eq!(ch.wait_handshake(), Ok(1));

            let (resp, mut hs) = ch
                .call_unary(M_NEW_STAGING, Vec::new(), HandleSet::new())
                .unwrap();
            let sid = u64::from_le_bytes(resp[..8].try_into().unwrap());
            let sfd = StagingFd::from_received(hs.take(0).unwrap()).unwrap();
            let mut ws = WritableStaging::from_fd(sfd, 16 * 1024).unwrap();

            let stop = Arc::new(AtomicBool::new(false));
            let stop_w = Arc::clone(&stop);
            let writer = std::thread::spawn(move || {
                let mut tick = 0u64;
                while !stop_w.load(Ordering::Relaxed) {
                    let word = u64::from_ne_bytes([(tick & 0xff) as u8; 8]);
                    let p = ws.as_mut_slice().as_mut_ptr();
                    for off in (0..8192).step_by(8) {
                        let a = unsafe { &*p.add(off).cast::<AtomicU64>() };
                        a.store(word, Ordering::Relaxed);
                    }
                    tick = tick.wrapping_add(1);
                }
            });

            // Trigger 20 service-side snapshot_copy two-pass checks while hammering shared memory!
            for _ in 0..20 {
                let (ack, _) = ch
                    .call_unary(
                        M_COMMIT_STAGING,
                        sid.to_le_bytes().to_vec(),
                        HandleSet::new(),
                    )
                    .expect("staging commit failed");
                assert_eq!(ack, b"ok");
            }

            stop.store(true, Ordering::Relaxed);
            writer.join().unwrap();
            ch.close();
            app.shutdown();
        }
        "sigkill_victim" => {
            let app = AppLoop::spawn(|| {}).unwrap();
            let ch = app.add_channel(sock, 1, ChannelMode::AppToService);
            if ch.wait_handshake().is_ok() {
                let _ = ch.call_stream(
                    M_STREAM_1K,
                    1024,
                    1000u32.to_le_bytes().to_vec(),
                    HandleSet::new(),
                );
                loop {
                    let _ = ch.call_unary(
                        M_ECHO_RECORD,
                        encode_echo_v1(1, b"killme"),
                        HandleSet::new(),
                    );
                }
            }
        }
        "final_before_close" => {
            raw_handshake(&sock, 1);
            let payload = encode_echo_v1(777, b"FINAL_BEFORE_CLOSE");
            sock.send_frame(FrameHeader::call(M_ECHO_RECORD, 1, 0, 0), &payload, &[])
                .unwrap();
            // Close IMMEDIATELY without waiting for reply (kernel sends EPOLLIN + EPOLLHUP together!).
            drop(sock);
        }
        other => panic!("unknown hostile child mode: {other}"),
    }
}

#[test]
fn hostile_peers_never_disrupt_honest_client_process() {
    let staging_checks_passed = Arc::new(AtomicUsize::new(0));
    let staging_mutated_mid_check = Arc::new(AtomicBool::new(false));
    let region_full_hits = Arc::new(AtomicUsize::new(0));
    let buffer_invalid_hits = Arc::new(AtomicUsize::new(0));
    let final_msg_received = Arc::new(AtomicUsize::new(0));

    let service = ServiceLoop::spawn(
        ServiceConfig::new(1),
        HostileTestService {
            per_ch: HashMap::new(),
            staging_checks_passed: Arc::clone(&staging_checks_passed),
            staging_mutated_mid_check: Arc::clone(&staging_mutated_mid_check),
            region_full_hits: Arc::clone(&region_full_hits),
            buffer_invalid_hits: Arc::clone(&buffer_invalid_hits),
            final_msg_received: Arc::clone(&final_msg_received),
        },
    )
    .unwrap();

    // 1. Start the honest child process running continuously throughout every attack!
    let (h_srv, h_app) = ChannelPair::service_to_app().unwrap();
    service.add_channel(h_srv, ChannelMode::ServiceToApp);
    let mut honest_child = spawn_child("honest", &h_app);
    drop(h_app);

    // 2. Launch every hostile attack child process against the SAME ServiceLoop!
    let attacks = [
        "bad_wire_version",
        "bad_iface_version_zero",
        "bad_reserved_bits",
        "bad_flags_bits",
        "zero_byte_frame",
        "oversized_frame",
        "depth_9",
        "trailing_bytes_and_since2_on_v1",
        "fd_flood",
        "flood_100_unread",
        "zero_credit_stream",
        "region_hog",
        "mapped_buffer_attack",
        "staging_racer",
    ];
    let mut attack_children = Vec::new();
    for mode in attacks {
        let (s, a) = ChannelPair::service_to_app().unwrap();
        service.add_channel(s, ChannelMode::ServiceToApp);
        attack_children.push((mode, spawn_child(mode, &a)));
        drop(a);
    }

    // 3. Spawn 10 hostile children and SIGKILL them at varying moments mid-flight!
    for i in 0..10u64 {
        let (s, a) = ChannelPair::service_to_app().unwrap();
        service.add_channel(s, ChannelMode::ServiceToApp);
        let mut victim = spawn_child("sigkill_victim", &a);
        drop(a);
        std::thread::sleep(Duration::from_millis(5 + (i % 5) * 4));
        let _ = victim.kill();
        let _ = victim.wait();
    }

    // 4. Verify all hostile attack children completed their attack assertions cleanly.
    for (mode, mut child) in attack_children {
        let status = child.wait().unwrap();
        assert!(status.success(), "hostile child '{mode}' failed: {status}");
    }

    // 5. Verify honest child exited cleanly with zero errors and timely answers!
    let honest_status = honest_child.wait().unwrap();
    assert!(
        honest_status.success(),
        "honest client process failed during hostile attacks: {honest_status}"
    );

    // 6. Verify all hostile service-side invariants triggered as expected!
    assert!(!staging_mutated_mid_check.load(Ordering::Relaxed));
    assert_eq!(staging_checks_passed.load(Ordering::Relaxed), 20);
    assert!(region_full_hits.load(Ordering::Relaxed) >= 1);
    assert!(buffer_invalid_hits.load(Ordering::Relaxed) >= 2);

    // Wait briefly for epoll to reap the last closed sockets.
    let deadline = Instant::now() + Duration::from_secs(2);
    while service.open_channel_count() > 0 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(service.open_channel_count(), 0);
    service.shutdown();
}

#[test]
fn final_message_before_peer_close_is_delivered_across_processes() {
    let final_msg_received = Arc::new(AtomicUsize::new(0));
    let service = ServiceLoop::spawn(
        ServiceConfig::new(1),
        HostileTestService {
            per_ch: HashMap::new(),
            staging_checks_passed: Arc::new(AtomicUsize::new(0)),
            staging_mutated_mid_check: Arc::new(AtomicBool::new(false)),
            region_full_hits: Arc::new(AtomicUsize::new(0)),
            buffer_invalid_hits: Arc::new(AtomicUsize::new(0)),
            final_msg_received: Arc::clone(&final_msg_received),
        },
    )
    .unwrap();

    for _ in 0..20 {
        let (s, a) = ChannelPair::service_to_app().unwrap();
        service.add_channel(s, ChannelMode::ServiceToApp);
        let mut child = spawn_child("final_before_close", &a);
        drop(a);
        assert!(child.wait().unwrap().success());
    }

    let deadline = Instant::now() + Duration::from_secs(2);
    while final_msg_received.load(Ordering::Relaxed) < 20 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(
        final_msg_received.load(Ordering::Relaxed),
        20,
        "EPOLLHUP dropped peer's final message sent immediately before close!"
    );
    service.shutdown();
}
