//! 100,000-connection FD-leak and resident-memory stability test (`plans/ipc_plan.md` F.5).
//!
//! Opens, exercises (handshakes, unary calls, regions, sealed buffers, malformed frames, and
//! `MSG_CTRUNC`), and closes 100,000 channels against one running `ServiceLoop`. Verifies:
//! 1. `/proc/self/fd` open handle count is IDENTICAL before and after (0 leaked handles).
//! 2. Resident memory (`VmRSS` in `/proc/self/status`) does not grow across the second half
//!    (50,000 -> 100,000 connections).

use std::collections::HashMap;
use std::os::fd::AsRawFd;
use std::ptr;
use std::time::{Duration, Instant};

use frt_ipc::handle::{Handle, HandleSet, create_memfd};
use frt_ipc::{
    BufferFd, BufferId, BufferPool, ChannelId, ChannelMode, ChannelPair, FrameHeader, HEADER_LEN,
    Hello, IncomingCall, MAX_HANDLES_PER_MESSAGE, RecvOutcome, RegionFd, RegionId, RegionMap,
    RegionPool, ServiceConfig, ServiceContext, ServiceHandler, ServiceLoop, Socket, WritableBuffer,
};

const M_ECHO: u16 = 0;
const M_REGION: u16 = 1;
const M_NEW_BUFFER: u16 = 2;
const M_USE_BUFFER: u16 = 3;

struct LeakTestService {
    regions: HashMap<ChannelId, RegionPool>,
    buffers: HashMap<ChannelId, BufferPool>,
}

impl LeakTestService {
    fn new() -> Self {
        Self {
            regions: HashMap::new(),
            buffers: HashMap::new(),
        }
    }
}

impl ServiceHandler for LeakTestService {
    fn on_call(&mut self, channel: ChannelId, call: IncomingCall, ctx: &mut ServiceContext<'_>) {
        match call.method {
            M_ECHO => {
                let _ = ctx.reply_final(channel, call.call_id, &call.payload, HandleSet::new());
            }
            M_REGION => {
                let pool = self
                    .regions
                    .entry(channel)
                    .or_insert_with(|| RegionPool::with_limits(4096, 4096, 16 * 1024));
                let mut w = pool.begin_batch(256).unwrap();
                let _ = w.write_aligned(&[0x77; 256]);
                let (_bid, ann) = w.finish().unwrap();
                let mut hs = HandleSet::new();
                if let Some(ann) = ann {
                    let _ = hs.push(ann.fd.into_owned_fd());
                    let _ = ctx.reply_final(channel, call.call_id, &ann.size.to_le_bytes(), hs);
                } else {
                    let _ = ctx.reply_final(channel, call.call_id, &0u64.to_le_bytes(), hs);
                }
            }
            M_NEW_BUFFER => {
                let pool = self.buffers.entry(channel).or_default();
                let (bid, bfd) = pool.allocate(4096).unwrap();
                let mut hs = HandleSet::new();
                let _ = hs.push(bfd.into_owned_fd());
                let _ = ctx.reply_final(channel, call.call_id, &bid.0.to_le_bytes(), hs);
            }
            M_USE_BUFFER => {
                let bid = BufferId(u64::from_le_bytes(call.payload[..8].try_into().unwrap()));
                let pool = self.buffers.entry(channel).or_default();
                let sealed = pool.seal_for_service(bid).unwrap();
                let _ = ctx.reply_final(
                    channel,
                    call.call_id,
                    &(sealed.len() as u64).to_le_bytes(),
                    HandleSet::new(),
                );
            }
            _ => ctx.close_channel(channel),
        }
    }

    fn on_closed(&mut self, channel: ChannelId, _ctx: &mut ServiceContext<'_>) {
        self.regions.remove(&channel);
        self.buffers.remove(&channel);
    }
}

fn open_fd_count() -> usize {
    std::fs::read_dir("/proc/self/fd").unwrap().count()
}

fn current_rss_kib() -> u64 {
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    for line in status.lines() {
        if let Some(rest) = line.strip_prefix("VmRSS:") {
            return rest
                .split_whitespace()
                .next()
                .unwrap()
                .parse::<u64>()
                .unwrap();
        }
    }
    panic!("VmRSS not found in /proc/self/status");
}

fn recv_blocking(sock: &Socket) -> Option<frt_ipc::ReceivedFrame> {
    let mut pfd = libc::pollfd {
        fd: sock.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    loop {
        match sock.recv_frame() {
            Ok(RecvOutcome::Frame(f)) => return Some(f),
            Ok(RecvOutcome::Closed) => return None,
            Ok(RecvOutcome::WouldBlock) => {
                let rc = unsafe { libc::poll(&mut pfd, 1, 5_000) };
                assert!(rc > 0, "poll timed out waiting for service reply");
            }
            Err(_) => return None,
        }
    }
}

fn wait_service_drained(service: &ServiceLoop) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while service.open_channel_count() > 0 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(
        service.open_channel_count(),
        0,
        "service still has open channels"
    );
}

fn send_raw_fds_unchecked(sock_fd: i32, packet: &[u8], fds: &[i32]) {
    let mut iov = libc::iovec {
        iov_base: packet.as_ptr().cast_mut().cast(),
        iov_len: packet.len(),
    };
    let data_len = std::mem::size_of_val(fds);
    let space = unsafe { libc::CMSG_SPACE(data_len as u32) as usize };
    let mut cbuf = vec![0u8; space];
    let mut msg: libc::msghdr = unsafe { std::mem::zeroed() };
    msg.msg_iov = &mut iov;
    msg.msg_iovlen = 1;
    msg.msg_control = cbuf.as_mut_ptr().cast();
    msg.msg_controllen = space;
    unsafe {
        let cmsg = libc::CMSG_FIRSTHDR(&msg);
        (*cmsg).cmsg_level = libc::SOL_SOCKET;
        (*cmsg).cmsg_type = libc::SCM_RIGHTS;
        (*cmsg).cmsg_len = libc::CMSG_LEN(data_len as u32) as usize;
        let dst = libc::CMSG_DATA(cmsg).cast::<libc::c_int>();
        ptr::copy_nonoverlapping(fds.as_ptr(), dst, fds.len());
        let rc = libc::sendmsg(sock_fd, &msg, libc::MSG_NOSIGNAL);
        assert_eq!(rc as usize, packet.len(), "raw sendmsg failed");
    }
}

fn exercise_one_connection(service: &ServiceLoop, i: u32, ctrunc_memfd: &std::os::fd::OwnedFd) {
    let (srv, app) = ChannelPair::service_to_app().unwrap();
    service.add_channel(srv, ChannelMode::ServiceToApp);

    // 1. Handshake
    let hello = Hello {
        interface_version: 1,
    }
    .encode()
    .unwrap();
    app.send_frame(FrameHeader::hello(), &hello, &[]).unwrap();
    let srv_hello = recv_blocking(&app).expect("missing service hello");
    assert_eq!(srv_hello.header.kind, frt_ipc::FrameKind::Hello);

    match i % 50 {
        // Every 50th connection: malformed frame -> service closes channel!
        49 => {
            let mut bad = FrameHeader::call(M_ECHO, 1, 0, 0).encode().unwrap();
            bad[10] = 0x55; // non-zero reserved bits
            let _ = app.send_raw(&bad, &[]);
            assert!(recv_blocking(&app).is_none());
        }
        // Every 50th connection: MSG_CTRUNC over a service-to-service socket pair (17 FDs > 16 cap)
        48 => {
            let (s1, s2) = ChannelPair::service_to_service().unwrap();
            let raw = ctrunc_memfd.as_raw_fd();
            let seventeen = [raw; MAX_HANDLES_PER_MESSAGE + 1];
            let mut pkt = [0u8; HEADER_LEN];
            pkt.copy_from_slice(&FrameHeader::event(0, 16).encode().unwrap());
            send_raw_fds_unchecked(s1.as_raw_fd(), &pkt, &seventeen);
            // Receiver MUST reject with HandlesTruncated (MSG_CTRUNC) AND close all received FDs!
            let res = s2.recv_frame();
            assert!(res.is_err(), "expected MSG_CTRUNC error on 17 FDs");
            drop(s1);
            drop(s2);
            // Also finish a normal echo on the service channel before closing.
            app.send_frame(FrameHeader::call(M_ECHO, 1, 0, 0), b"ok", &[])
                .unwrap();
            let r = recv_blocking(&app).expect("echo reply");
            assert_eq!(r.payload, b"ok");
        }
        // Every 50th connection: region memfd receive + map + unmap
        47 => {
            app.send_frame(FrameHeader::call(M_REGION, 1, 0, 0), &[], &[])
                .unwrap();
            let mut r = recv_blocking(&app).expect("region reply");
            let sz = u64::from_le_bytes(r.payload[..8].try_into().unwrap());
            let rfd = RegionFd::from_received(r.handles.take(0).unwrap()).unwrap();
            let mut rmap = RegionMap::new();
            rmap.insert_with_populate(RegionId(1), rfd, sz, false)
                .unwrap();
        }
        // Every 50th connection: sealed buffer allocate -> fill -> unmap -> seal
        46 => {
            app.send_frame(FrameHeader::call(M_NEW_BUFFER, 1, 0, 0), &[], &[])
                .unwrap();
            let mut r1 = recv_blocking(&app).expect("buffer reply");
            let bid = u64::from_le_bytes(r1.payload[..8].try_into().unwrap());
            let bfd = BufferFd::from_received(r1.handles.take(0).unwrap()).unwrap();
            let mut wb = WritableBuffer::from_fd(bfd, 4096).unwrap();
            wb[0] = 9;
            wb.finish();
            app.send_frame(
                FrameHeader::call(M_USE_BUFFER, 2, 0, 0),
                &bid.to_le_bytes(),
                &[],
            )
            .unwrap();
            let r2 = recv_blocking(&app).expect("use buffer reply");
            assert_eq!(
                u64::from_le_bytes(r2.payload[..8].try_into().unwrap()),
                4096
            );
        }
        // Ordinary connection: unary echo
        _ => {
            app.send_frame(FrameHeader::call(M_ECHO, 1, 0, 0), b"ping", &[])
                .unwrap();
            let r = recv_blocking(&app).expect("echo reply");
            assert_eq!(r.payload, b"ping");
        }
    }
    drop(app);
}

#[test]
fn hundred_thousand_connections_leak_zero_fds_and_stable_rss() {
    let service = ServiceLoop::spawn(ServiceConfig::new(1), LeakTestService::new()).unwrap();
    let ctrunc_memfd = create_memfd(c"leak-ctrunc", 4096).unwrap();

    // Warm up allocator arenas and service HashMap buckets before taking baseline.
    for i in 0..200u32 {
        exercise_one_connection(&service, i, &ctrunc_memfd);
    }
    wait_service_drained(&service);

    let fds_before = open_fd_count();
    let total = 100_000u32;
    let half = total / 2;

    for i in 0..half {
        exercise_one_connection(&service, i, &ctrunc_memfd);
    }
    wait_service_drained(&service);
    let fds_mid = open_fd_count();
    let rss_mid = current_rss_kib();
    assert_eq!(
        fds_mid, fds_before,
        "FD leak detected after {half} connections: before={fds_before}, mid={fds_mid}"
    );

    for i in half..total {
        exercise_one_connection(&service, i, &ctrunc_memfd);
    }
    wait_service_drained(&service);
    let fds_after = open_fd_count();
    let rss_after = current_rss_kib();

    println!(
        "100,000 connections: fds before={fds_before} mid={fds_mid} after={fds_after}; rss mid={rss_mid} KiB after={rss_after} KiB"
    );

    assert_eq!(
        fds_after, fds_before,
        "FD leak detected after {total} connections: before={fds_before}, after={fds_after}"
    );
    // Allow tiny OS/allocator page-rounding noise (<= 2 MiB), no sustained growth over 50k connections.
    assert!(
        rss_after <= rss_mid + 2048,
        "RSS grew across second half of 100,000 connections: mid={rss_mid} KiB, after={rss_after} KiB"
    );

    drop(ctrunc_memfd);
    service.shutdown();
}
