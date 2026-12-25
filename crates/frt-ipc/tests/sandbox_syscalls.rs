//! App-side seccomp-BPF allowlist test (`plans/ipc_plan.md` F.4 / `specs/frt_sandbox.md#5`).
//!
//! Spawns a child app process, installs a strict Linux seccomp-BPF allowlist containing ONLY the
//! 54 system calls + `clone(CLONE_THREAD)` from `specs/frt_sandbox.md#5` (forbidding `sendmsg`,
//! `socket`, `socketpair`, `setsockopt`, `getsockopt`, `memfd_create`, `ioctl`, etc., and
//! returning `ENOSYS` for `clone3`), and exercises calls, streams, credits, cancels, shared-memory
//! region reads (including zero-copy Arrow when `feature = "arrow"` is enabled), sealed buffer
//! writes, forwarded sealed buffer reads, and staging area writes over its inherited channel.

#![cfg(all(target_os = "linux", target_arch = "x86_64"))]

use std::collections::HashMap;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::process::CommandExt;
use std::process::Command;
use std::ptr;
use std::time::Duration;

use frt_ipc::handle::{Handle, HandleSet};
use frt_ipc::{
    AppLoop, BufferFd, BufferId, BufferPool, ChannelId, ChannelMode, ChannelPair, ClientStream,
    ClientTransport, Encoder, Error, IncomingCall, RegionFd, RegionId, RegionMap, RegionPool,
    SealedBuffer, ServiceConfig, ServiceContext, ServiceHandler, ServiceLoop, Socket, StagingFd,
    StagingId, StagingPool, WritableBuffer, WritableStaging, decode,
};

#[cfg(feature = "arrow")]
use arrow_array::{Int64Array, RecordBatch, StringArray};
#[cfg(feature = "arrow")]
use arrow_schema::{DataType, Field, Schema};
#[cfg(feature = "arrow")]
use frt_ipc::{BatchDesc, pack_record_batch, unpack_record_batch};
#[cfg(feature = "arrow")]
use std::sync::Arc;

const ENV_SANDBOX_FD: &str = "FRT_IPC_SANDBOX_FD";

// Methods exercised inside the seccomp sandbox
const M_ECHO: u16 = 0;
const M_STREAM: u16 = 1;
const M_REGION_RAW: u16 = 2;
const M_NEW_BUFFER: u16 = 3;
const M_USE_BUFFER: u16 = 4;
const M_FORWARD_SEALED: u16 = 5;
const M_NEW_STAGING: u16 = 6;
const M_COMMIT_STAGING: u16 = 7;
#[cfg(feature = "arrow")]
const M_REGION_ARROW: u16 = 8;

// Linux BPF / seccomp constants (x86_64)
const BPF_LD_W_ABS: u16 = 0x20;
const BPF_JMP_JEQ_K: u16 = 0x15;
const BPF_JMP_JSET_K: u16 = 0x45;
const BPF_RET_K: u16 = 0x06;

const AUDIT_ARCH_X86_64: u32 = 0xc000_003e;
const SECCOMP_RET_KILL_PROCESS: u32 = 0x8000_0000;
const SECCOMP_RET_ERRNO: u32 = 0x0005_0000;
const SECCOMP_RET_ALLOW: u32 = 0x7fff_0000;

/// Exact 54 allowed system calls from `specs/frt_sandbox.md#5` (plus `clone` restricted to
/// `CLONE_THREAD` and `clone3` returning `ENOSYS`).
const ALLOWED_SYSCALLS: [i64; 54] = [
    // Reading and writing open handles (10)
    libc::SYS_read,
    libc::SYS_write,
    libc::SYS_readv,
    libc::SYS_writev,
    libc::SYS_pread64,
    libc::SYS_lseek,
    libc::SYS_close,
    libc::SYS_fcntl,
    libc::SYS_fstat,
    libc::SYS_newfstatat,
    // Files (limited by Landlock) (2)
    libc::SYS_openat,
    libc::SYS_access,
    // Channels (3) — notably NO sendmsg, NO socket, NO socketpair, NO setsockopt, NO getsockopt!
    libc::SYS_recvmsg,
    libc::SYS_recvfrom,
    libc::SYS_sendto,
    // Waiting (11)
    libc::SYS_poll,
    libc::SYS_ppoll,
    libc::SYS_epoll_create1,
    libc::SYS_epoll_ctl,
    libc::SYS_epoll_wait,
    libc::SYS_eventfd2,
    libc::SYS_timerfd_create,
    libc::SYS_timerfd_settime,
    libc::SYS_timerfd_gettime,
    libc::SYS_nanosleep,
    libc::SYS_clock_nanosleep,
    // Memory (7)
    libc::SYS_mmap,
    libc::SYS_munmap,
    libc::SYS_mremap,
    libc::SYS_mprotect,
    libc::SYS_madvise,
    libc::SYS_brk,
    libc::SYS_membarrier,
    // Threads (10 + conditional `clone` with CLONE_THREAD)
    libc::SYS_futex,
    libc::SYS_set_robust_list,
    libc::SYS_rseq,
    libc::SYS_sched_yield,
    libc::SYS_sched_getaffinity,
    libc::SYS_gettid,
    libc::SYS_getpid,
    libc::SYS_exit,
    libc::SYS_exit_group,
    libc::SYS_tgkill,
    // Signals (5)
    libc::SYS_rt_sigaction,
    libc::SYS_rt_sigprocmask,
    libc::SYS_rt_sigreturn,
    libc::SYS_sigaltstack,
    libc::SYS_restart_syscall,
    // Other (6)
    libc::SYS_clock_gettime,
    libc::SYS_getrandom,
    libc::SYS_prlimit64,
    libc::SYS_arch_prctl,
    libc::SYS_set_tid_address,
    libc::SYS_execve,
];

fn install_app_seccomp_filter() {
    let n = ALLOWED_SYSCALLS.len();
    // Layout:
    //  0: LD arch (offset 4)
    //  1: JEQ AUDIT_ARCH_X86_64 -> jt=1 (to 3), jf=0 (to 2)
    //  2: RET KILL_PROCESS
    //  3: LD nr (offset 0)
    //  4: JEQ SYS_clone3 -> jt=0 (to 5), jf=1 (to 6)
    //  5: RET ERRNO(ENOSYS)
    //  6: JEQ SYS_clone -> jt=0 (to 7), jf=3 (to 10)
    //  7: LD args[0] low32 (offset 16)
    //  8: JSET CLONE_THREAD -> jt=(allow_idx - 9), jf=0 (to 9)
    //  9: RET ERRNO(EPERM)
    // 10 .. 10+n-1: JEQ ALLOWED_SYSCALLS[i] -> jt=(allow_idx - (10+i+1)), jf=0
    // 10+n: RET ERRNO(EPERM)
    // 10+n+1: RET ALLOW
    let base = 10usize;
    let deny_idx = base + n;
    let allow_idx = deny_idx + 1;
    assert!(allow_idx < 250, "BPF jump offsets must fit in u8");

    let mut insns = Vec::with_capacity(allow_idx + 1);
    insns.push(libc::sock_filter {
        code: BPF_LD_W_ABS,
        jt: 0,
        jf: 0,
        k: 4, // offsetof(seccomp_data, arch)
    });
    insns.push(libc::sock_filter {
        code: BPF_JMP_JEQ_K,
        jt: 1,
        jf: 0,
        k: AUDIT_ARCH_X86_64,
    });
    insns.push(libc::sock_filter {
        code: BPF_RET_K,
        jt: 0,
        jf: 0,
        k: SECCOMP_RET_KILL_PROCESS,
    });
    insns.push(libc::sock_filter {
        code: BPF_LD_W_ABS,
        jt: 0,
        jf: 0,
        k: 0, // offsetof(seccomp_data, nr)
    });
    insns.push(libc::sock_filter {
        code: BPF_JMP_JEQ_K,
        jt: 0,
        jf: 1,
        k: libc::SYS_clone3 as u32,
    });
    insns.push(libc::sock_filter {
        code: BPF_RET_K,
        jt: 0,
        jf: 0,
        k: SECCOMP_RET_ERRNO | (libc::ENOSYS as u32),
    });
    insns.push(libc::sock_filter {
        code: BPF_JMP_JEQ_K,
        jt: 0,
        jf: 3,
        k: libc::SYS_clone as u32,
    });
    insns.push(libc::sock_filter {
        code: BPF_LD_W_ABS,
        jt: 0,
        jf: 0,
        k: 16, // offsetof(seccomp_data, args[0]) low 32 bits on little-endian x86_64
    });
    insns.push(libc::sock_filter {
        code: BPF_JMP_JSET_K,
        jt: (allow_idx - 9) as u8,
        jf: 0,
        k: libc::CLONE_THREAD as u32,
    });
    insns.push(libc::sock_filter {
        code: BPF_RET_K,
        jt: 0,
        jf: 0,
        k: SECCOMP_RET_ERRNO | (libc::EPERM as u32),
    });
    assert_eq!(insns.len(), base);

    for (i, &nr) in ALLOWED_SYSCALLS.iter().enumerate() {
        let cur = base + i;
        insns.push(libc::sock_filter {
            code: BPF_JMP_JEQ_K,
            jt: (allow_idx - (cur + 1)) as u8,
            jf: 0,
            k: nr as u32,
        });
    }
    assert_eq!(insns.len(), deny_idx);
    insns.push(libc::sock_filter {
        code: BPF_RET_K,
        jt: 0,
        jf: 0,
        k: SECCOMP_RET_ERRNO | (libc::EPERM as u32),
    });
    insns.push(libc::sock_filter {
        code: BPF_RET_K,
        jt: 0,
        jf: 0,
        k: SECCOMP_RET_ALLOW,
    });
    assert_eq!(insns.len(), allow_idx + 1);

    let rc = unsafe { libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) };
    assert_eq!(
        rc,
        0,
        "PR_SET_NO_NEW_PRIVS failed: {}",
        io::Error::last_os_error()
    );

    let prog = libc::sock_fprog {
        len: insns.len() as u16,
        filter: insns.as_mut_ptr(),
    };
    let rc = unsafe {
        libc::prctl(
            libc::PR_SET_SECCOMP,
            libc::SECCOMP_MODE_FILTER,
            &prog as *const libc::sock_fprog,
        )
    };
    assert_eq!(
        rc,
        0,
        "PR_SET_SECCOMP failed: {}",
        io::Error::last_os_error()
    );
}

fn assert_forbidden_syscalls_return_eperm(sock_fd: i32) {
    // 1. socket() -> EPERM
    let rc = unsafe { libc::socket(libc::AF_UNIX, libc::SOCK_SEQPACKET, 0) };
    assert_eq!(rc, -1);
    assert_eq!(io::Error::last_os_error().raw_os_error(), Some(libc::EPERM));

    // 2. socketpair() -> EPERM
    let mut sv = [-1; 2];
    let rc = unsafe { libc::socketpair(libc::AF_UNIX, libc::SOCK_SEQPACKET, 0, sv.as_mut_ptr()) };
    assert_eq!(rc, -1);
    assert_eq!(io::Error::last_os_error().raw_os_error(), Some(libc::EPERM));

    // 3. sendmsg() -> EPERM
    let mut byte = [0u8; 1];
    let mut iov = libc::iovec {
        iov_base: byte.as_mut_ptr().cast(),
        iov_len: 1,
    };
    let mut msg: libc::msghdr = unsafe { std::mem::zeroed() };
    msg.msg_iov = &mut iov;
    msg.msg_iovlen = 1;
    let rc = unsafe { libc::sendmsg(sock_fd, &msg, 0) };
    assert_eq!(rc, -1);
    assert_eq!(io::Error::last_os_error().raw_os_error(), Some(libc::EPERM));

    // 4. setsockopt() & getsockopt() -> EPERM
    let mut opt: libc::c_int = 0;
    let mut optlen: libc::socklen_t = std::mem::size_of::<libc::c_int>() as libc::socklen_t;
    let rc = unsafe {
        libc::setsockopt(
            sock_fd,
            libc::SOL_SOCKET,
            libc::SO_SNDBUF,
            (&opt as *const libc::c_int).cast(),
            optlen,
        )
    };
    assert_eq!(rc, -1);
    assert_eq!(io::Error::last_os_error().raw_os_error(), Some(libc::EPERM));

    let rc = unsafe {
        libc::getsockopt(
            sock_fd,
            libc::SOL_SOCKET,
            libc::SO_TYPE,
            (&mut opt as *mut libc::c_int).cast(),
            &mut optlen,
        )
    };
    assert_eq!(rc, -1);
    assert_eq!(io::Error::last_os_error().raw_os_error(), Some(libc::EPERM));

    // 5. memfd_create() -> EPERM
    let rc = unsafe { libc::memfd_create(c"nope".as_ptr(), libc::MFD_CLOEXEC) };
    assert_eq!(rc, -1);
    assert_eq!(io::Error::last_os_error().raw_os_error(), Some(libc::EPERM));

    // 6. ioctl() -> EPERM
    let rc = unsafe { libc::ioctl(sock_fd, libc::FIONREAD, &mut opt) };
    assert_eq!(rc, -1);
    assert_eq!(io::Error::last_os_error().raw_os_error(), Some(libc::EPERM));

    // 7. clone3() -> ENOSYS (so glibc falls back to clone(CLONE_THREAD))
    let rc = unsafe { libc::syscall(libc::SYS_clone3, ptr::null::<u8>(), 0usize) };
    assert_eq!(rc, -1);
    assert_eq!(
        io::Error::last_os_error().raw_os_error(),
        Some(libc::ENOSYS)
    );
}

#[cfg(feature = "arrow")]
fn sample_arrow_batch() -> (Arc<Schema>, RecordBatch, Vec<i64>) {
    let schema = Arc::new(Schema::new(vec![
        Field::new("id", DataType::Int64, false),
        Field::new("title", DataType::Utf8, true),
    ]));
    let batch = RecordBatch::try_new(
        Arc::clone(&schema),
        vec![
            Arc::new(Int64Array::from(vec![10, 20, 30])),
            Arc::new(StringArray::from(vec![Some("alpha"), None, Some("gamma")])),
        ],
    )
    .unwrap();
    (schema, batch, vec![1, -1, 2])
}

struct SandboxService {
    regions: HashMap<ChannelId, RegionPool>,
    buffers: HashMap<ChannelId, BufferPool>,
    staging: HashMap<ChannelId, StagingPool>,
    streams: HashMap<(ChannelId, u32), usize>,
}

impl SandboxService {
    fn new() -> Self {
        Self {
            regions: HashMap::new(),
            buffers: HashMap::new(),
            staging: HashMap::new(),
            streams: HashMap::new(),
        }
    }

    fn pump_stream(&mut self, channel: ChannelId, call_id: u32, ctx: &mut ServiceContext<'_>) {
        loop {
            let rem = self.streams.get(&(channel, call_id)).copied().unwrap_or(0);
            if rem == 0 {
                self.streams.remove(&(channel, call_id));
                let _ = ctx.reply_final(channel, call_id, b"end", HandleSet::new());
                break;
            }
            let item = format!("item-{rem}").into_bytes();
            match ctx.send_stream_item(channel, call_id, &item, HandleSet::new()) {
                Ok(true) => {
                    *self.streams.get_mut(&(channel, call_id)).unwrap() -= 1;
                }
                Ok(false) | Err(_) => break,
            }
        }
    }
}

impl ServiceHandler for SandboxService {
    fn on_call(&mut self, channel: ChannelId, call: IncomingCall, ctx: &mut ServiceContext<'_>) {
        match call.method {
            M_ECHO => {
                let _ = ctx.reply_final(channel, call.call_id, &call.payload, HandleSet::new());
            }
            M_STREAM => {
                let count = u32::from_le_bytes(call.payload[..4].try_into().unwrap()) as usize;
                self.streams.insert((channel, call.call_id), count);
                self.pump_stream(channel, call.call_id, ctx);
            }
            M_REGION_RAW => {
                let pool = self.regions.entry(channel).or_default();
                let mut w = pool.begin_batch(4096).unwrap();
                let slice = w.write_aligned(&[0xAB; 4096]);
                let (_bid, ann) = w.finish().unwrap();
                let ann = ann.expect("first region");
                let mut enc = Encoder::new();
                enc.write_u32(ann.id.0).unwrap();
                enc.write_u64(ann.size).unwrap();
                enc.write_u32(slice.offset).unwrap();
                enc.write_u32(slice.length).unwrap();
                let mut hs = HandleSet::new();
                hs.push(ann.fd.into_owned_fd()).unwrap();
                let _ = ctx.reply_final(channel, call.call_id, enc.bytes(), hs);
            }
            #[cfg(feature = "arrow")]
            M_REGION_ARROW => {
                let pool = self.regions.entry(channel).or_default();
                let (_schema, batch, weights) = sample_arrow_batch();
                let packed = pack_record_batch(pool, 7, &batch, Some(&weights)).unwrap();
                let mut enc = Encoder::new();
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
            M_NEW_BUFFER => {
                let size = u64::from_le_bytes(call.payload[..8].try_into().unwrap());
                let pool = self.buffers.entry(channel).or_default();
                let (bid, bfd) = pool.allocate(size).unwrap();
                let mut hs = HandleSet::new();
                hs.push(bfd.into_owned_fd()).unwrap();
                let _ = ctx.reply_final(channel, call.call_id, &bid.0.to_le_bytes(), hs);
            }
            M_USE_BUFFER => {
                let bid = BufferId(u64::from_le_bytes(call.payload[..8].try_into().unwrap()));
                let pool = self.buffers.entry(channel).or_default();
                match pool.seal_for_service(bid) {
                    Ok(sealed) => {
                        let sum: u32 = sealed.iter().map(|&b| u32::from(b)).sum();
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
            M_FORWARD_SEALED => {
                // Broker/service allocates, fills via temporary WritableBuffer, unmaps, seals, and
                // forwards the sealed BufferFd to the sandboxed app!
                let mut tmp = BufferPool::new();
                let size = 4096u64;
                let (bid, bfd) = tmp.allocate(size).unwrap();
                let mut wb = WritableBuffer::from_fd(bfd, size).unwrap();
                wb.fill(0x5E);
                wb.finish();
                let (sealed_fd, sealed_size) = tmp.seal_for_forward(bid).unwrap();
                let mut hs = HandleSet::new();
                hs.push(sealed_fd.into_owned_fd()).unwrap();
                let _ = ctx.reply_final(channel, call.call_id, &sealed_size.to_le_bytes(), hs);
            }
            M_NEW_STAGING => {
                let size = 4096u64;
                let pool = self.staging.entry(channel).or_default();
                let (sid, sfd) = pool.allocate(size).unwrap();
                let mut hs = HandleSet::new();
                hs.push(sfd.into_owned_fd()).unwrap();
                let _ = ctx.reply_final(channel, call.call_id, &sid.0.to_le_bytes(), hs);
            }
            M_COMMIT_STAGING => {
                let sid = StagingId(u64::from_le_bytes(call.payload[..8].try_into().unwrap()));
                let pool = self.staging.entry(channel).or_default();
                let snap = pool.snapshot_copy(sid, 0, 11).unwrap();
                let _ = ctx.reply_final(channel, call.call_id, snap.as_slice(), HandleSet::new());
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
        self.streams.remove(&(channel, call_id));
        let _ = ctx.reply_cancelled(channel, call_id);
    }

    fn on_closed(&mut self, channel: ChannelId, _ctx: &mut ServiceContext<'_>) {
        self.regions.remove(&channel);
        self.buffers.remove(&channel);
        self.staging.remove(&channel);
    }
}

#[test]
#[ignore = "sandboxed child entrypoint invoked by app_runs_inside_54_syscall_seccomp_allowlist"]
fn sandboxed_app_child() {
    let Ok(raw_str) = std::env::var(ENV_SANDBOX_FD) else {
        return;
    };
    let raw_fd: i32 = raw_str.parse().unwrap();

    // Lock down THIS process with the exact 54-call seccomp allowlist BEFORE running any IPC!
    install_app_seccomp_filter();
    assert_forbidden_syscalls_return_eperm(raw_fd);

    // Now exercise the ENTIRE app-side IPC runtime under the locked-down seccomp filter!
    let fd = unsafe { OwnedFd::from_raw_fd(raw_fd) };
    let sock = Socket::from_owned_fd(fd, false).unwrap();
    let app = AppLoop::spawn(|| {}).unwrap();
    let ch = app.add_channel(sock, 1, ChannelMode::AppToService);
    assert_eq!(ch.wait_handshake(), Ok(1));

    // 1. Unary calls
    for i in 0..8u32 {
        let msg = format!("sandbox-msg-{i}").into_bytes();
        let (reply, hs) = ch
            .call_unary(M_ECHO, msg.clone(), HandleSet::new())
            .unwrap();
        assert_eq!(reply, msg);
        assert!(hs.is_empty());
    }

    // 2. Streaming call with credit + pause/resume
    let mut stream = ch
        .call_stream(M_STREAM, 32, 4u32.to_le_bytes().to_vec(), HandleSet::new())
        .unwrap();
    let mut items = Vec::new();
    while let Some((item, _)) = stream.next_raw().unwrap() {
        items.push(item);
        if items.len() < 4 {
            stream.grant_credit(64).unwrap();
        }
    }
    assert_eq!(items.len(), 4);

    // 3. Stream cancel
    let mut cancelled_stream = ch
        .call_stream(M_STREAM, 0, 100u32.to_le_bytes().to_vec(), HandleSet::new())
        .unwrap();
    cancelled_stream.cancel().unwrap();
    assert_eq!(
        cancelled_stream.next_raw().unwrap_err(),
        frt_ipc::CallError::Cancelled
    );

    // 4. Receive RegionFd + map read-only with MAP_POPULATE + verify bytes zero-copy
    let (r_resp, mut r_hs) = ch
        .call_unary(M_REGION_RAW, Vec::new(), HandleSet::new())
        .unwrap();
    let (rid, rsize, off, len) = decode(&r_resp, |d| {
        let id = d.read_u32()?;
        let sz = d.read_u64()?;
        let o = d.read_u32()?;
        let l = d.read_u32()?;
        d.end()?;
        Ok((id, sz, o, l))
    })
    .unwrap();
    let rfd = RegionFd::from_received(r_hs.take(0).unwrap()).unwrap();
    let mut region_map = RegionMap::new();
    let mapped = region_map.insert(RegionId(rid), rfd, rsize).unwrap();
    let slice = region_map.slice(RegionId(rid), off, len).unwrap();
    assert!(slice.as_bytes().iter().all(|&b| b == 0xAB));
    assert!(mapped.contains_ptr(slice.as_bytes().as_ptr(), slice.as_bytes().len()));

    // 5. Arrow zero-copy unpack inside the seccomp sandbox (when `feature = "arrow"` is enabled)
    #[cfg(feature = "arrow")]
    {
        let (schema, expected_batch, expected_weights) = sample_arrow_batch();
        let (a_resp, mut a_hs) = ch
            .call_unary(M_REGION_ARROW, Vec::new(), HandleSet::new())
            .unwrap();
        let (desc, has_new, new_id, new_size) = decode(&a_resp, |d| {
            let desc = BatchDesc::decode(d)?;
            let has_new = d.read_bool()?;
            let (id, sz) = if has_new {
                (d.read_u32()?, d.read_u64()?)
            } else {
                (0, 0)
            };
            d.end()?;
            Ok((desc, has_new, id, sz))
        })
        .unwrap();
        if has_new {
            let fd = RegionFd::from_received(a_hs.take(0).unwrap()).unwrap();
            region_map.insert(RegionId(new_id), fd, new_size).unwrap();
        }
        let unpacked = unpack_record_batch(&region_map, schema, &desc).unwrap();
        assert_eq!(unpacked.batch, expected_batch);
        assert_eq!(
            unpacked.weights.as_deref(),
            Some(expected_weights.as_slice())
        );
    }

    // 6. Sealed buffer write (allocate -> WritableBuffer -> fill -> unmap -> Use)
    let buf_size = 8192u64;
    let (b_resp, mut b_hs) = ch
        .call_unary(
            M_NEW_BUFFER,
            buf_size.to_le_bytes().to_vec(),
            HandleSet::new(),
        )
        .unwrap();
    let bid = u64::from_le_bytes(b_resp[..8].try_into().unwrap());
    let bfd = BufferFd::from_received(b_hs.take(0).unwrap()).unwrap();
    let mut wb = WritableBuffer::from_fd(bfd, buf_size).unwrap();
    wb.fill(3);
    wb.finish();
    let (sum_resp, _) = ch
        .call_unary(M_USE_BUFFER, bid.to_le_bytes().to_vec(), HandleSet::new())
        .unwrap();
    assert_eq!(
        u32::from_le_bytes(sum_resp[..4].try_into().unwrap()),
        (buf_size as u32) * 3
    );

    // 7. Forwarded sealed buffer read
    let (f_resp, mut f_hs) = ch
        .call_unary(M_FORWARD_SEALED, Vec::new(), HandleSet::new())
        .unwrap();
    let f_size = u64::from_le_bytes(f_resp[..8].try_into().unwrap());
    let f_fd = BufferFd::from_received(f_hs.take(0).unwrap()).unwrap();
    let sealed = SealedBuffer::from_received(f_fd, f_size).unwrap();
    assert!(sealed.iter().all(|&b| b == 0x5E));

    // 8. Staging area write & service commit
    let (s_resp, mut s_hs) = ch
        .call_unary(M_NEW_STAGING, Vec::new(), HandleSet::new())
        .unwrap();
    let sid = u64::from_le_bytes(s_resp[..8].try_into().unwrap());
    let sfd = StagingFd::from_received(s_hs.take(0).unwrap()).unwrap();
    let mut ws = WritableStaging::from_fd(sfd, 4096).unwrap();
    ws[..11].copy_from_slice(b"hello-stage");
    let (c_resp, _) = ch
        .call_unary(
            M_COMMIT_STAGING,
            sid.to_le_bytes().to_vec(),
            HandleSet::new(),
        )
        .unwrap();
    assert_eq!(c_resp, b"hello-stage");

    ch.close();
    app.shutdown();
}

#[test]
fn app_runs_inside_54_syscall_seccomp_allowlist() {
    let service = ServiceLoop::spawn(ServiceConfig::new(1), SandboxService::new()).unwrap();
    let (srv_sock, app_sock) = ChannelPair::service_to_app().unwrap();
    service.add_channel(srv_sock, ChannelMode::ServiceToApp);

    let child_fd = app_sock.as_raw_fd();
    let exe = std::env::current_exe().unwrap();
    let mut cmd = Command::new(exe);
    cmd.args([
        "--exact",
        "sandboxed_app_child",
        "--ignored",
        "--test-threads=1",
        "--color=never",
    ])
    .env(ENV_SANDBOX_FD, child_fd.to_string());
    // SAFETY: `pre_exec` only calls async-signal-safe `fcntl` to clear `FD_CLOEXEC` on `child_fd`.
    unsafe {
        cmd.pre_exec(move || {
            let flags = libc::fcntl(child_fd, libc::F_GETFD);
            if flags < 0 {
                return Err(io::Error::last_os_error());
            }
            if libc::fcntl(child_fd, libc::F_SETFD, flags & !libc::FD_CLOEXEC) < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }

    let output = cmd.output().unwrap();
    drop(app_sock);
    assert!(
        output.status.success(),
        "sandboxed app child failed ({}):\nstdout:\n{}\nstderr:\n{}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );

    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    while service.open_channel_count() > 0 && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(service.open_channel_count(), 0);
    service.shutdown();
}
