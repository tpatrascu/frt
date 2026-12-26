//! Cross-process IPC performance and isolation measurements (`plans/ipc_plan.md` Phase G).
//!
//! Run on an idle machine:
//!   cargo run --locked --release -p frt-sim --example ipc_times
//!
//! Measures across real OS processes (never in-process shortcuts):
//! 1. Control round trip (256 B): back-to-back, after 2 ms idle, after 16 ms idle (median & p99).
//! 2. Region write + zero-copy Arrow read (`BatchDesc` with `Utf8View`, numbers, bools, weights):
//!    64 KiB and 1 MiB, new vs reused region, with vs without `MAP_POPULATE`.
//! 3. Sealed buffer round trip: 64 KiB, 1 MiB, 4 MiB (allocate, fill, unmap, seal, read in place).
//! 4. 20 concurrent apps on one service `epoll` thread: 19 honest apps while 1 hostile app floods
//!    calls, stalls reading, and holds regions (median, p99, longest latency of honest apps).
//! 5. Idle wakeups: 60 s with 20 open idle channels (CPU time and voluntary context switches).

use std::collections::{BTreeMap, HashMap};
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use arrow_array::builder::StringViewBuilder;
use arrow_array::{Array, BooleanArray, Float64Array, Int64Array, RecordBatch, StringViewArray};
use arrow_schema::{DataType, Field, Schema, SchemaRef};
use frt_ipc::handle::{Handle, HandleSet};
use frt_ipc::{
    AppLoop, BatchDesc, BatchId, BufferFd, BufferId, BufferPool, ChannelId, ChannelMode,
    ChannelPair, ClientTransport, Encoder, Error, FrameHeader, IncomingCall, RecvOutcome,
    RegionError, RegionFd, RegionId, RegionMap, RegionPool, ServiceConfig, ServiceContext,
    ServiceHandler, ServiceLoop, Socket, WritableBuffer, decode, pack_record_batch,
    unpack_record_batch,
};

const ENV_FD: &str = "FRT_IPC_BENCH_FD";
const ENV_ARG: &str = "FRT_IPC_BENCH_ARG";

// Method IDs shared between parent service and child benchmark processes
const M_ECHO: u16 = 0;
const M_BIG_REPLY: u16 = 1;
const M_ALLOC_REGION_HOLD: u16 = 2;
const M_NEW_BUFFER: u16 = 3;
const M_USE_BUFFER: u16 = 4;
const M_ARROW_FETCH: u16 = 5;
const M_ARROW_RESET_POOL: u16 = 6;

fn percentile(sorted: &[Duration], p: f64) -> Duration {
    assert!(!sorted.is_empty());
    let idx = (((sorted.len() - 1) as f64) * p).round() as usize;
    sorted[idx.min(sorted.len() - 1)]
}

fn fmt_us(d: Duration) -> String {
    let us = d.as_secs_f64() * 1e6;
    if us >= 1000.0 {
        format!("{:.3} ms", us / 1000.0)
    } else {
        format!("{us:.1} µs")
    }
}

fn spawn_child(mode: &str, arg: &str, sock: &Socket, capture_stdout: bool) -> Child {
    let fd = sock.as_raw_fd();
    let exe = std::env::current_exe().unwrap();
    let mut cmd = Command::new(exe);
    cmd.args(["--child", mode])
        .env(ENV_FD, fd.to_string())
        .env(ENV_ARG, arg);
    if capture_stdout {
        cmd.stdout(Stdio::piped());
    }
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

fn inherited_socket() -> Socket {
    let raw: i32 = std::env::var(ENV_FD).unwrap().parse().unwrap();
    let fd = unsafe { OwnedFd::from_raw_fd(raw) };
    Socket::from_owned_fd(fd, false).unwrap()
}

fn build_arrow_batch(target_bytes: usize) -> (SchemaRef, RecordBatch, Vec<i64>) {
    // Each row has: i64 (8 B) + f64 (8 B) + bool (1 bit) + Utf8View (16 B view + ~44 B string) +
    // weight (8 B) ≈ 85 B packed. Target slightly below `target_bytes` so a 1 MiB batch fits in
    // the 4 MiB reusable standard region (DEDICATED_THRESHOLD_BYTES = 1 MiB).
    let rows = ((target_bytes * 92 / 100) / 86).max(64);
    let schema = Arc::new(Schema::new(vec![
        Field::new("id", DataType::Int64, false),
        Field::new("score", DataType::Float64, false),
        Field::new("flag", DataType::Boolean, true),
        Field::new("text", DataType::Utf8View, true),
    ]));
    let ids = Arc::new(Int64Array::from_iter_values(0..rows as i64));
    let scores = Arc::new(Float64Array::from_iter_values(
        (0..rows).map(|i| (i as f64) * 0.25),
    ));
    let flags = Arc::new(BooleanArray::from_iter(
        (0..rows).map(|i| if i % 11 == 0 { None } else { Some(i % 2 == 0) }),
    ));
    let mut sv = StringViewBuilder::new();
    for i in 0..rows {
        if i % 17 == 0 {
            sv.append_null();
        } else {
            sv.append_value(format!("row-{i:06}-shared-memory-arrow-view-payload-ok"));
        }
    }
    let texts = Arc::new(sv.finish());
    let batch = RecordBatch::try_new(Arc::clone(&schema), vec![ids, scores, flags, texts]).unwrap();
    let weights = vec![1i64; rows];
    (schema, batch, weights)
}

fn touch_unpacked_batch(batch: &RecordBatch, weights: &[i64]) -> u64 {
    let mut acc = 0u64;
    let ids = batch
        .column(0)
        .as_any()
        .downcast_ref::<Int64Array>()
        .unwrap();
    for &v in ids.values() {
        acc = acc.wrapping_add(v as u64);
    }
    let scores = batch
        .column(1)
        .as_any()
        .downcast_ref::<Float64Array>()
        .unwrap();
    for &v in scores.values() {
        acc = acc.wrapping_add(v.to_bits());
    }
    let flags = batch
        .column(2)
        .as_any()
        .downcast_ref::<BooleanArray>()
        .unwrap();
    acc = acc.wrapping_add(flags.true_count() as u64);
    let texts = batch
        .column(3)
        .as_any()
        .downcast_ref::<StringViewArray>()
        .unwrap();
    for i in 0..texts.len() {
        if !texts.is_null(i) {
            let s = texts.value(i).as_bytes();
            acc = acc.wrapping_add(s.len() as u64);
            if let Some(&b) = s.first() {
                acc = acc.wrapping_add(u64::from(b));
            }
            if let Some(&b) = s.last() {
                acc = acc.wrapping_add(u64::from(b));
            }
        }
    }
    for &w in weights {
        acc = acc.wrapping_add(w as u64);
    }
    acc
}

struct BenchChannelState {
    regions: RegionPool,
    buffers: BufferPool,
}

impl BenchChannelState {
    fn new() -> Self {
        Self {
            regions: RegionPool::new(),
            buffers: BufferPool::new(),
        }
    }
}

struct BenchService {
    per_ch: HashMap<ChannelId, BenchChannelState>,
    batch_64k: (RecordBatch, Vec<i64>),
    batch_1m: (RecordBatch, Vec<i64>),
}

impl BenchService {
    fn new() -> Self {
        let (_, b64, w64) = build_arrow_batch(64 * 1024);
        let (_, b1m, w1m) = build_arrow_batch(1024 * 1024);
        Self {
            per_ch: HashMap::new(),
            batch_64k: (b64, w64),
            batch_1m: (b1m, w1m),
        }
    }
}

impl ServiceHandler for BenchService {
    fn on_connected(
        &mut self,
        channel: ChannelId,
        _negotiated_version: u16,
        _ctx: &mut ServiceContext<'_>,
    ) {
        self.per_ch.insert(channel, BenchChannelState::new());
    }

    fn on_call(&mut self, channel: ChannelId, call: IncomingCall, ctx: &mut ServiceContext<'_>) {
        match call.method {
            M_ECHO => {
                let _ = ctx.reply_final(channel, call.call_id, &call.payload, HandleSet::new());
            }
            M_BIG_REPLY => {
                let blob = vec![0xCC; 32 * 1024];
                let _ = ctx.reply_final(channel, call.call_id, &blob, HandleSet::new());
            }
            M_ALLOC_REGION_HOLD => {
                let st = self
                    .per_ch
                    .entry(channel)
                    .or_insert_with(BenchChannelState::new);
                match st.regions.begin_batch(2 * 1024 * 1024) {
                    Ok(mut w) => {
                        let _ = w.write_aligned(&vec![0x55; 64 * 1024]);
                        match w.finish() {
                            Ok((bid, ann)) => {
                                let mut hs = HandleSet::new();
                                if let Some(ann) = ann {
                                    let _ = hs.push(ann.fd.into_owned_fd());
                                }
                                let _ = ctx.reply_final(
                                    channel,
                                    call.call_id,
                                    &bid.0.to_le_bytes(),
                                    hs,
                                );
                            }
                            Err(_) => {
                                let _ = ctx.reply_error(channel, call.call_id, Error::Internal);
                            }
                        }
                    }
                    Err(RegionError::RegionFull) => {
                        let _ = ctx.reply_error(channel, call.call_id, Error::TooLarge);
                    }
                    Err(_) => {
                        let _ = ctx.reply_error(channel, call.call_id, Error::Invalid);
                    }
                }
            }
            M_NEW_BUFFER => {
                let size = u64::from_le_bytes(call.payload[..8].try_into().unwrap());
                let st = self
                    .per_ch
                    .entry(channel)
                    .or_insert_with(BenchChannelState::new);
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
                let bid = BufferId(u64::from_le_bytes(call.payload[..8].try_into().unwrap()));
                let st = self
                    .per_ch
                    .entry(channel)
                    .or_insert_with(BenchChannelState::new);
                match st.buffers.seal_for_service(bid) {
                    Ok(sealed) => {
                        // Touch every 64th byte in place zero-copy to ensure pages are read.
                        let mut sum = 0u64;
                        let bytes = sealed.as_slice();
                        let mut i = 0;
                        while i < bytes.len() {
                            sum = sum.wrapping_add(u64::from(bytes[i]));
                            i += 64;
                        }
                        let _ = ctx.reply_final(
                            channel,
                            call.call_id,
                            &sum.to_le_bytes(),
                            HandleSet::new(),
                        );
                    }
                    Err(e) => {
                        let _ = ctx.reply_error(channel, call.call_id, e);
                    }
                }
            }
            M_ARROW_RESET_POOL => {
                let st = self
                    .per_ch
                    .entry(channel)
                    .or_insert_with(BenchChannelState::new);
                st.regions = RegionPool::new();
                let _ = ctx.reply_final(channel, call.call_id, b"ok", HandleSet::new());
            }
            M_ARROW_FETCH => {
                // Payload: [size_kind: u8 (0=64K, 1=1M), fresh_region: u8 (0=reuse, 1=new), release_batch: u64]
                let size_kind = call.payload[0];
                let fresh_region = call.payload[1] != 0;
                let release_bid = u64::from_le_bytes(call.payload[2..10].try_into().unwrap());
                let st = self
                    .per_ch
                    .entry(channel)
                    .or_insert_with(BenchChannelState::new);
                if release_bid != 0 {
                    st.regions.release(&[BatchId(release_bid)]);
                }
                if fresh_region {
                    // Force a brand-new memfd region for every "new region" sample.
                    st.regions = RegionPool::new();
                }
                let (batch, weights) = if size_kind == 0 {
                    (&self.batch_64k.0, &self.batch_64k.1)
                } else {
                    (&self.batch_1m.0, &self.batch_1m.1)
                };
                let t_pack = Instant::now();
                let packed = pack_record_batch(&mut st.regions, 1, batch, Some(weights)).unwrap();
                let pack_ns = t_pack.elapsed().as_nanos() as u64;
                let mut enc = Encoder::new();
                enc.write_u64(packed.batch_id.0).unwrap();
                enc.write_u64(pack_ns).unwrap();
                packed.desc.encode(&mut enc).unwrap();
                let mut hs = HandleSet::new();
                if let Some(ann) = packed.new_region {
                    enc.write_bool(true).unwrap();
                    enc.write_u32(ann.id.0).unwrap();
                    enc.write_u64(ann.size).unwrap();
                    hs.push(ann.fd.into_owned_fd()).unwrap();
                } else {
                    enc.write_bool(false).unwrap();
                }
                let _ = ctx.reply_final(channel, call.call_id, enc.bytes(), hs);
            }
            _ => ctx.close_channel(channel),
        }
    }

    fn on_closed(&mut self, channel: ChannelId, _ctx: &mut ServiceContext<'_>) {
        self.per_ch.remove(&channel);
    }
}

// ---------------------------------------------------------------------------
// Child entrypoints
// ---------------------------------------------------------------------------

fn child_control() {
    let sock = inherited_socket();
    let app = AppLoop::spawn(|| {}).unwrap();
    let ch = app.add_channel(sock, 1, ChannelMode::AppToService);
    assert_eq!(ch.wait_handshake(), Ok(1));

    let payload = vec![0x41u8; 256];
    // Warmup
    for _ in 0..1000 {
        let (r, _) = ch
            .call_unary(M_ECHO, payload.clone(), HandleSet::new())
            .unwrap();
        assert_eq!(r.len(), 256);
    }

    let cases: [(&str, usize, Duration); 3] = [
        ("back-to-back", 10_000, Duration::ZERO),
        ("after 2 ms idle", 500, Duration::from_millis(2)),
        ("after 16 ms idle", 200, Duration::from_millis(16)),
    ];
    for (name, count, pause) in cases {
        let mut samples = Vec::with_capacity(count);
        for _ in 0..count {
            if !pause.is_zero() {
                std::thread::sleep(pause);
            }
            let t0 = Instant::now();
            let (r, _) = ch
                .call_unary(M_ECHO, payload.clone(), HandleSet::new())
                .unwrap();
            let dt = t0.elapsed();
            assert_eq!(r.len(), 256);
            samples.push(dt);
        }
        samples.sort_unstable();
        println!(
            "CONTROL|{name}|{}|{}|{}",
            percentile(&samples, 0.50).as_nanos(),
            percentile(&samples, 0.99).as_nanos(),
            samples.last().unwrap().as_nanos(),
        );
    }
    ch.close();
    app.shutdown();
}

fn child_arrow() {
    let sock = inherited_socket();
    let app = AppLoop::spawn(|| {}).unwrap();
    let ch = app.add_channel(sock, 1, ChannelMode::AppToService);
    assert_eq!(ch.wait_handshake(), Ok(1));

    let (schema_64k, _, _) = build_arrow_batch(64 * 1024);
    let (schema_1m, _, _) = build_arrow_batch(1024 * 1024);

    let configs: [(&str, u8, bool, bool, usize); 8] = [
        ("64 KiB, new region, MAP_POPULATE", 0, true, true, 60),
        ("64 KiB, new region, no MAP_POPULATE", 0, true, false, 60),
        ("64 KiB, reused region, MAP_POPULATE", 0, false, true, 120),
        (
            "64 KiB, reused region, no MAP_POPULATE",
            0,
            false,
            false,
            120,
        ),
        ("1 MiB, new region, MAP_POPULATE", 1, true, true, 40),
        ("1 MiB, new region, no MAP_POPULATE", 1, true, false, 40),
        ("1 MiB, reused region, MAP_POPULATE", 1, false, true, 80),
        ("1 MiB, reused region, no MAP_POPULATE", 1, false, false, 80),
    ];

    let mut black_box = 0u64;
    for (label, size_kind, fresh, populate, runs) in configs {
        let schema = if size_kind == 0 {
            Arc::clone(&schema_64k)
        } else {
            Arc::clone(&schema_1m)
        };
        let _ = ch
            .call_unary(M_ARROW_RESET_POOL, Vec::new(), HandleSet::new())
            .unwrap();
        let mut rmap = RegionMap::new();
        let mut last_bid = 0u64;

        // Prime one iteration before timing reused region so the region is already allocated & mapped.
        let warmup = if fresh { 5 } else { 8 };
        let mut packed_bytes = 0usize;
        for _ in 0..warmup {
            let mut req = [0u8; 10];
            req[0] = size_kind;
            req[1] = u8::from(fresh);
            req[2..10].copy_from_slice(&last_bid.to_le_bytes());
            let (resp, mut hs) = ch
                .call_unary(M_ARROW_FETCH, req.to_vec(), HandleSet::new())
                .unwrap();
            let (bid, _pack_ns, desc, has_new, rid, rsize) = decode(&resp, |d| {
                let bid = d.read_u64()?;
                let pns = d.read_u64()?;
                let desc = BatchDesc::decode(d)?;
                let has_new = d.read_bool()?;
                let (id, sz) = if has_new {
                    (d.read_u32()?, d.read_u64()?)
                } else {
                    (0, 0)
                };
                d.end()?;
                Ok((bid, pns, desc, has_new, id, sz))
            })
            .unwrap();
            packed_bytes = desc
                .columns
                .iter()
                .flat_map(|c| c.buffers.iter())
                .map(|b| b.length as usize)
                .sum::<usize>()
                + desc.weights.map_or(0, |w| w.length as usize);
            if has_new {
                if fresh {
                    rmap = RegionMap::new();
                }
                let rfd = RegionFd::from_received(hs.take(0).unwrap()).unwrap();
                rmap.insert_with_populate(RegionId(rid), rfd, rsize, populate)
                    .unwrap();
            }
            let unpacked = unpack_record_batch(&rmap, Arc::clone(&schema), &desc).unwrap();
            black_box ^=
                touch_unpacked_batch(&unpacked.batch, unpacked.weights.as_deref().unwrap());
            last_bid = bid;
        }

        let mut samples = Vec::with_capacity(runs);
        let mut pack_samples = Vec::with_capacity(runs);
        let mut unpack_samples = Vec::with_capacity(runs);
        let mut touch_samples = Vec::with_capacity(runs);
        for _ in 0..runs {
            let mut req = [0u8; 10];
            req[0] = size_kind;
            req[1] = u8::from(fresh);
            req[2..10].copy_from_slice(&last_bid.to_le_bytes());
            let t0 = Instant::now();
            let (resp, mut hs) = ch
                .call_unary(M_ARROW_FETCH, req.to_vec(), HandleSet::new())
                .unwrap();
            let (bid, pack_ns, desc, has_new, rid, rsize) = decode(&resp, |d| {
                let bid = d.read_u64()?;
                let pns = d.read_u64()?;
                let desc = BatchDesc::decode(d)?;
                let has_new = d.read_bool()?;
                let (id, sz) = if has_new {
                    (d.read_u32()?, d.read_u64()?)
                } else {
                    (0, 0)
                };
                d.end()?;
                Ok((bid, pns, desc, has_new, id, sz))
            })
            .unwrap();
            if has_new {
                if fresh {
                    rmap = RegionMap::new();
                }
                let rfd = RegionFd::from_received(hs.take(0).unwrap()).unwrap();
                rmap.insert_with_populate(RegionId(rid), rfd, rsize, populate)
                    .unwrap();
            }
            let t_unp = Instant::now();
            let unpacked = unpack_record_batch(&rmap, Arc::clone(&schema), &desc).unwrap();
            let unp_dt = t_unp.elapsed();
            let t_touch = Instant::now();
            black_box ^=
                touch_unpacked_batch(&unpacked.batch, unpacked.weights.as_deref().unwrap());
            let touch_dt = t_touch.elapsed();
            let dt = t0.elapsed();
            if !fresh {
                assert!(
                    !has_new,
                    "reused region unexpectedly allocated a new region!"
                );
            }
            last_bid = bid;
            samples.push(dt);
            pack_samples.push(Duration::from_nanos(pack_ns));
            unpack_samples.push(unp_dt);
            touch_samples.push(touch_dt);
        }
        samples.sort_unstable();
        pack_samples.sort_unstable();
        unpack_samples.sort_unstable();
        touch_samples.sort_unstable();
        println!(
            "ARROW|{label} ({} KiB) [pack={} unp={} touch={}]|{}|{}|{}",
            packed_bytes / 1024,
            fmt_us(percentile(&pack_samples, 0.50)),
            fmt_us(percentile(&unpack_samples, 0.50)),
            fmt_us(percentile(&touch_samples, 0.50)),
            percentile(&samples, 0.50).as_nanos(),
            percentile(&samples, 0.99).as_nanos(),
            samples.last().unwrap().as_nanos(),
        );
    }
    assert_ne!(black_box, u64::MAX);
    ch.close();
    app.shutdown();
}

fn child_buffer() {
    let sock = inherited_socket();
    let app = AppLoop::spawn(|| {}).unwrap();
    let ch = app.add_channel(sock, 1, ChannelMode::AppToService);
    assert_eq!(ch.wait_handshake(), Ok(1));

    let sizes: [(&str, u64, usize); 3] = [
        ("64 KiB", 64 * 1024, 80),
        ("1 MiB", 1024 * 1024, 50),
        ("4 MiB", 4 * 1024 * 1024, 30),
    ];
    for (label, size, runs) in sizes {
        let mut samples = Vec::with_capacity(runs);
        for iter in 0..(runs + 5) {
            let t0 = Instant::now();
            let (resp, mut hs) = ch
                .call_unary(M_NEW_BUFFER, size.to_le_bytes().to_vec(), HandleSet::new())
                .unwrap();
            let bid = u64::from_le_bytes(resp[..8].try_into().unwrap());
            let bfd = BufferFd::from_received(hs.take(0).unwrap()).unwrap();
            let mut wb = WritableBuffer::from_fd(bfd, size).unwrap();
            wb.fill((iter as u8).wrapping_add(1));
            wb.finish();
            let (ack, _) = ch
                .call_unary(M_USE_BUFFER, bid.to_le_bytes().to_vec(), HandleSet::new())
                .unwrap();
            let dt = t0.elapsed();
            let sum = u64::from_le_bytes(ack[..8].try_into().unwrap());
            assert_eq!(sum, (size / 64) * u64::from((iter as u8).wrapping_add(1)));
            if iter >= 5 {
                samples.push(dt);
            }
        }
        samples.sort_unstable();
        println!(
            "BUFFER|{label}|{}|{}|{}",
            percentile(&samples, 0.50).as_nanos(),
            percentile(&samples, 0.99).as_nanos(),
            samples.last().unwrap().as_nanos(),
        );
    }
    ch.close();
    app.shutdown();
}

fn child_honest_load() {
    let duration_ms: u64 = std::env::var(ENV_ARG).unwrap().parse().unwrap();
    let sock = inherited_socket();
    let app = AppLoop::spawn(|| {}).unwrap();
    let ch = app.add_channel(sock, 1, ChannelMode::AppToService);
    assert_eq!(ch.wait_handshake(), Ok(1));

    let payload = vec![0x7Au8; 256];
    let deadline = Instant::now() + Duration::from_millis(duration_ms);
    let mut nanos = Vec::with_capacity(2048);
    while Instant::now() < deadline {
        let t0 = Instant::now();
        let (r, _) = ch
            .call_unary(M_ECHO, payload.clone(), HandleSet::new())
            .expect("honest app got error under hostile sibling load");
        let dt = t0.elapsed();
        assert_eq!(r.len(), 256);
        nanos.push(dt.as_nanos() as u64);
        std::thread::sleep(Duration::from_millis(2));
    }
    for ns in nanos {
        println!("{ns}");
    }
    ch.close();
    app.shutdown();
}

fn child_hostile_load() {
    let mode = std::env::var(ENV_ARG).unwrap();
    let sock = inherited_socket();
    // Raw handshake
    let hello = frt_ipc::Hello {
        interface_version: 1,
    }
    .encode()
    .unwrap();
    sock.send_frame(FrameHeader::hello(), &hello, &[]).unwrap();
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        if matches!(sock.recv_frame(), Ok(RecvOutcome::Frame(_))) {
            break;
        }
        std::thread::sleep(Duration::from_micros(100));
    }

    match mode.as_str() {
        "flood_stall" => {
            // Flood 120 big-reply calls without reading -> hits 33rd-call Busy & >1 MiB overflow!
            for cid in 1..=120u32 {
                if sock
                    .send_frame(FrameHeader::call(M_BIG_REPLY, cid, 0, 0), &[], &[])
                    .is_err()
                {
                    break;
                }
                std::thread::sleep(Duration::from_micros(200));
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        "region_and_busy" => {
            // Hold regions past 64 MiB AND keep blasting calls!
            let mut held_fds = Vec::new();
            for cid in 1..=60u32 {
                let _ =
                    sock.send_frame(FrameHeader::call(M_ALLOC_REGION_HOLD, cid, 0, 0), &[], &[]);
                let dl = Instant::now() + Duration::from_millis(200);
                while Instant::now() < dl {
                    match sock.recv_frame() {
                        Ok(RecvOutcome::Frame(f)) => {
                            held_fds.push(f.handles);
                            break;
                        }
                        Ok(RecvOutcome::WouldBlock) => {
                            std::thread::sleep(Duration::from_micros(50))
                        }
                        _ => return,
                    }
                }
            }
            // Hold the 64 MiB of regions for 2.5s while blasting 40-call bursts without reading!
            for burst in 0..5u32 {
                for j in 1..=40u32 {
                    let cid = 100 + burst * 40 + j;
                    if sock
                        .send_frame(FrameHeader::call(M_ECHO, cid, 0, 0), b"flood", &[])
                        .is_err()
                    {
                        return;
                    }
                }
                std::thread::sleep(Duration::from_millis(400));
            }
        }
        _ => {}
    }
}

fn thread_usage_for_pid(pid: u32, skip_main: bool) -> BTreeMap<u32, (String, Duration, u64)> {
    let mut out = BTreeMap::new();
    let me = std::fs::read_link("/proc/thread-self")
        .unwrap()
        .file_name()
        .unwrap()
        .to_string_lossy()
        .parse::<u32>()
        .unwrap();
    for entry in std::fs::read_dir(format!("/proc/{pid}/task")).unwrap() {
        let path = entry.unwrap().path();
        let tid: u32 = path.file_name().unwrap().to_string_lossy().parse().unwrap();
        if tid == me || (skip_main && tid == pid) {
            continue;
        }
        let comm = std::fs::read_to_string(path.join("comm"))
            .unwrap()
            .trim()
            .to_owned();
        if comm != "frt-ipc-service" && comm != "frt-ipc-app" {
            continue;
        }
        let sched = std::fs::read_to_string(path.join("schedstat")).unwrap();
        let cpu = Duration::from_nanos(sched.split(' ').next().unwrap().parse::<u64>().unwrap());
        let status = std::fs::read_to_string(path.join("status")).unwrap();
        let sleeps = status
            .lines()
            .find(|l| l.starts_with("voluntary_ctxt"))
            .unwrap()
            .split_whitespace()
            .last()
            .unwrap()
            .parse::<u64>()
            .unwrap();
        out.insert(tid, (comm, cpu, sleeps));
    }
    out
}

fn run_idle_benchmark(secs: u64) {
    let service = ServiceLoop::spawn(ServiceConfig::new(1), BenchService::new()).unwrap();
    let app = AppLoop::spawn(|| {}).unwrap();
    let mut channels = Vec::new();
    for i in 0..20u32 {
        let (s, a) = ChannelPair::service_to_app().unwrap();
        service.add_channel(s, ChannelMode::ServiceToApp);
        let ch = app.add_channel(a, 1, ChannelMode::AppToService);
        assert_eq!(ch.wait_handshake(), Ok(1));
        let (r, _) = ch
            .call_unary(M_ECHO, i.to_le_bytes().to_vec(), HandleSet::new())
            .unwrap();
        assert_eq!(r, i.to_le_bytes());
        channels.push(ch);
    }
    std::thread::sleep(Duration::from_millis(100));
    let pid = std::process::id();
    let before = thread_usage_for_pid(pid, true);
    assert_eq!(before.len(), 2, "expected service + app epoll threads");
    std::thread::sleep(Duration::from_secs(secs));
    let after = thread_usage_for_pid(pid, true);
    println!("\n## 5. Idle wakeups ({secs} s, 20 open channels)");
    for (tid, (comm, cpu_b, wakes_b)) in &before {
        let (_, cpu_a, wakes_a) = &after[tid];
        let dcpu = cpu_a.saturating_sub(*cpu_b);
        let dwakes = wakes_a - wakes_b;
        println!(
            "  {comm:<16} cpu_delta={} ns, voluntary_ctxt_switches_delta={dwakes}",
            dcpu.as_nanos()
        );
        assert_eq!(dcpu, Duration::ZERO, "{comm} used CPU while idle!");
        assert_eq!(dwakes, 0, "{comm} woke up while idle!");
    }
    drop(channels);
    app.shutdown();
    service.shutdown();
}

fn parse_pipe_lines(stdout: &str, prefix: &str) -> Vec<(String, Duration, Duration, Duration)> {
    let mut out = Vec::new();
    for line in stdout.lines() {
        let parts: Vec<&str> = line.split('|').collect();
        if parts.len() == 5 && parts[0] == prefix {
            out.push((
                parts[1].to_owned(),
                Duration::from_nanos(parts[2].parse().unwrap()),
                Duration::from_nanos(parts[3].parse().unwrap()),
                Duration::from_nanos(parts[4].parse().unwrap()),
            ));
        }
    }
    out
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() >= 3 && args[1] == "--child" {
        match args[2].as_str() {
            "control" => child_control(),
            "arrow" => child_arrow(),
            "buffer" => child_buffer(),
            "honest_load" => child_honest_load(),
            "hostile_load" => child_hostile_load(),
            other => panic!("unknown child mode {other}"),
        }
        return;
    }
    let quick = args.iter().any(|a| a == "--quick");

    println!("# frt-ipc cross-process benchmarks (ipc_times)");

    // 1. Control round trip
    {
        let service = ServiceLoop::spawn(ServiceConfig::new(1), BenchService::new()).unwrap();
        let (s, a) = ChannelPair::service_to_app().unwrap();
        service.add_channel(s, ChannelMode::ServiceToApp);
        let child = spawn_child("control", "", &a, true);
        drop(a);
        let out = child.wait_with_output().unwrap();
        assert!(
            out.status.success(),
            "control child failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        println!("\n## 1. Control round trip (256 B message, cross-process)");
        for (name, med, p99, max) in
            parse_pipe_lines(&String::from_utf8_lossy(&out.stdout), "CONTROL")
        {
            println!(
                "  {name:<20} median={:>10}  p99={:>10}  max={:>10}",
                fmt_us(med),
                fmt_us(p99),
                fmt_us(max)
            );
        }
        service.shutdown();
    }

    // 2. Region write + zero-copy Arrow read
    {
        let service = ServiceLoop::spawn(ServiceConfig::new(1), BenchService::new()).unwrap();
        let (s, a) = ChannelPair::service_to_app().unwrap();
        service.add_channel(s, ChannelMode::ServiceToApp);
        let child = spawn_child("arrow", "", &a, true);
        drop(a);
        let out = child.wait_with_output().unwrap();
        assert!(
            out.status.success(),
            "arrow child failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        println!(
            "\n## 2. Region write + zero-copy Arrow read (Utf8View + numbers + bools + weights)"
        );
        for (name, med, p99, max) in
            parse_pipe_lines(&String::from_utf8_lossy(&out.stdout), "ARROW")
        {
            println!(
                "  {name:<42} median={:>10}  p99={:>10}  max={:>10}",
                fmt_us(med),
                fmt_us(p99),
                fmt_us(max)
            );
        }
        service.shutdown();
    }

    // 3. Sealed buffer round trip
    {
        let service = ServiceLoop::spawn(ServiceConfig::new(1), BenchService::new()).unwrap();
        let (s, a) = ChannelPair::service_to_app().unwrap();
        service.add_channel(s, ChannelMode::ServiceToApp);
        let child = spawn_child("buffer", "", &a, true);
        drop(a);
        let out = child.wait_with_output().unwrap();
        assert!(
            out.status.success(),
            "buffer child failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        println!(
            "\n## 3. Sealed buffer round trip (allocate + fill + unmap + seal + read in place)"
        );
        for (name, med, p99, max) in
            parse_pipe_lines(&String::from_utf8_lossy(&out.stdout), "BUFFER")
        {
            println!(
                "  {name:<12} median={:>10}  p99={:>10}  max={:>10}",
                fmt_us(med),
                fmt_us(p99),
                fmt_us(max)
            );
        }
        service.shutdown();
    }

    // 4. 20 concurrent apps on one service epoll thread (19 honest + 1 hostile)
    {
        let service = ServiceLoop::spawn(ServiceConfig::new(1), BenchService::new()).unwrap();
        let run_ms = if quick { 1000 } else { 3000 };

        let mut honest_children = Vec::with_capacity(19);
        for _ in 0..19 {
            let (s, a) = ChannelPair::service_to_app().unwrap();
            service.add_channel(s, ChannelMode::ServiceToApp);
            honest_children.push(spawn_child("honest_load", &run_ms.to_string(), &a, true));
            drop(a);
        }

        // Hostile app #20: holds 64 MiB regions + floods 40-call bursts + repeatedly reconnects to
        // flood >1 MiB unread replies forcing overflow closes on the SAME service epoll thread!
        let (s_hog, a_hog) = ChannelPair::service_to_app().unwrap();
        service.add_channel(s_hog, ChannelMode::ServiceToApp);
        let mut hog_child = spawn_child("hostile_load", "region_and_busy", &a_hog, false);
        drop(a_hog);

        let stop_waves = Arc::new(AtomicBool::new(false));
        let stop_w = Arc::clone(&stop_waves);
        let srv_handle = service.handle();
        let wave_thread = std::thread::spawn(move || {
            while !stop_w.load(Ordering::Relaxed) {
                let (s, a) = ChannelPair::service_to_app().unwrap();
                srv_handle.add_channel(s, ChannelMode::ServiceToApp);
                let mut c = spawn_child("hostile_load", "flood_stall", &a, false);
                drop(a);
                let _ = c.wait();
                std::thread::sleep(Duration::from_millis(150));
            }
        });

        let mut all_samples = Vec::new();
        for child in honest_children {
            let out = child.wait_with_output().unwrap();
            assert!(
                out.status.success(),
                "honest load child failed: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            for line in String::from_utf8_lossy(&out.stdout).lines() {
                if let Ok(ns) = line.trim().parse::<u64>() {
                    all_samples.push(Duration::from_nanos(ns));
                }
            }
        }
        stop_waves.store(true, Ordering::Relaxed);
        let _ = hog_child.wait();
        wave_thread.join().unwrap();
        all_samples.sort_unstable();
        println!(
            "\n## 4. 20 concurrent apps on one service epoll thread (19 honest + 1 hostile, {} honest samples)",
            all_samples.len()
        );
        println!(
            "  19 honest apps       median={:>10}  p99={:>10}  longest={:>10}",
            fmt_us(percentile(&all_samples, 0.50)),
            fmt_us(percentile(&all_samples, 0.99)),
            fmt_us(*all_samples.last().unwrap()),
        );
        service.shutdown();
    }

    // 5. Idle wakeups (60 s default, 3 s under --quick)
    run_idle_benchmark(if quick { 3 } else { 60 });
}
