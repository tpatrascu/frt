//! Sealed app-to-service and broker-forwarded app-to-app buffers (`specs/frt_ipc.md` section 7).
//!
//! Lifecycle:
//! 1. Service/broker calls [`BufferPool::allocate`] -> creates a `memfd` sealed with
//!    `F_SEAL_SHRINK | F_SEAL_GROW` only, **without mapping it**, and hands `(BufferId, BufferFd)`
//!    to the app.
//! 2. App wraps it in [`WritableBuffer`], fills it, and unmaps it (`finish()` / `Drop`) before
//!    sending `Use(BufferId)`.
//! 3. Service calls [`BufferPool::seal_for_service`] (or broker calls
//!    [`BufferPool::seal_for_forward`]) -> applies `F_SEAL_WRITE | F_SEAL_SEAL`. If any process
//!    still holds a `MAP_SHARED` mapping (even `PROT_READ`), Linux returns `EBUSY` and sealing
//!    fails with [`Error::Invalid`].
//! 4. Once sealed, the kernel guarantees immutability so the service or receiving app maps
//!    `PROT_READ` zero-copy in place via [`SealedBuffer`].

use std::collections::HashMap;
use std::ops::{Deref, DerefMut};
use std::os::fd::{AsFd, AsRawFd, OwnedFd};
use std::panic::RefUnwindSafe;
use std::ptr::{self, NonNull};

use crate::frame::Error;
use crate::handle::{
    BUFFER_SEALED_SEALS, BUFFER_WRITABLE_SEALS, BufferFd, Handle, MAX_BUFFER_BYTES, add_seals,
    create_memfd, get_seals,
};

/// Default maximum number of pending unsealed buffers per app channel.
pub const DEFAULT_MAX_BUFFERS: usize = 32;
/// Default maximum total bytes of pending buffers per app channel (64 MiB).
pub const DEFAULT_MAX_BUFFER_POOL_BYTES: u64 = 64 * 1024 * 1024;

/// Identifier of one allocated app-to-service / app-to-app buffer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct BufferId(pub u64);

struct PendingBuffer {
    fd: OwnedFd,
    size: u64,
}

/// Service- or broker-side pool managing app-writable buffers until they are sealed or discarded.
///
/// Dropping a `BufferPool` closes all pending buffers and reclaims their descriptors immediately.
pub struct BufferPool {
    next_id: u64,
    pending: HashMap<BufferId, PendingBuffer>,
    total_bytes: u64,
    max_count: usize,
    max_bytes: u64,
}

impl Default for BufferPool {
    fn default() -> Self {
        Self::new()
    }
}

impl BufferPool {
    pub fn new() -> Self {
        Self::with_limits(DEFAULT_MAX_BUFFERS, DEFAULT_MAX_BUFFER_POOL_BYTES)
    }

    pub fn with_limits(max_count: usize, max_bytes: u64) -> Self {
        Self {
            next_id: 1,
            pending: HashMap::new(),
            total_bytes: 0,
            max_count,
            max_bytes,
        }
    }

    pub fn pending_count(&self) -> usize {
        self.pending.len()
    }

    pub fn pending_bytes(&self) -> u64 {
        self.total_bytes
    }

    /// Allocate a new app-writable buffer of `size` bytes sealed against resizing only.
    ///
    /// Intentionally does **not** map the `memfd` in the service before sealing, because any
    /// `MAP_SHARED` mapping (even `PROT_READ`) would cause `F_SEAL_WRITE` to fail with `EBUSY`.
    pub fn allocate(&mut self, size: u64) -> Result<(BufferId, BufferFd), Error> {
        if size == 0 {
            return Err(Error::Invalid);
        }
        if size > MAX_BUFFER_BYTES || self.pending.len() >= self.max_count {
            return Err(Error::TooLarge);
        }
        let new_total = self.total_bytes.checked_add(size).ok_or(Error::TooLarge)?;
        if new_total > self.max_bytes {
            return Err(Error::TooLarge);
        }

        let fd = create_memfd(c"frt-buffer", size).map_err(|_| Error::Internal)?;
        add_seals(fd.as_fd(), BUFFER_WRITABLE_SEALS).map_err(|_| Error::Internal)?;
        let dup = fd.try_clone().map_err(|_| Error::Internal)?;
        let app_fd = BufferFd::from_received(dup).map_err(|_| Error::Internal)?;

        let id = BufferId(self.next_id);
        self.next_id = self.next_id.checked_add(1).ok_or(Error::Internal)?;
        self.pending.insert(id, PendingBuffer { fd, size });
        self.total_bytes = new_total;
        Ok((id, app_fd))
    }

    /// Permanently seal `id` against all writes (`F_SEAL_WRITE | F_SEAL_SEAL`) and return a
    /// zero-copy read-only [`SealedBuffer`] for the service to inspect in place.
    ///
    /// Returns [`Error::Invalid`] if the app still holds any `MAP_SHARED` mapping (`EBUSY`).
    pub fn seal_for_service(&mut self, id: BufferId) -> Result<SealedBuffer, Error> {
        let (buf_fd, size) = self.seal_for_forward(id)?;
        SealedBuffer::from_received(buf_fd, size)
    }

    /// Permanently seal `id` against all writes and return the sealed [`BufferFd`] for the broker
    /// to forward to another app.
    pub fn seal_for_forward(&mut self, id: BufferId) -> Result<(BufferFd, u64), Error> {
        let pending = self.pending.remove(&id).ok_or(Error::NotFound)?;
        self.total_bytes -= pending.size;

        match add_seals(pending.fd.as_fd(), libc::F_SEAL_WRITE | libc::F_SEAL_SEAL) {
            Ok(()) => {}
            Err(err) if err.raw_os_error() == Some(libc::EBUSY) => {
                // App kept a MAP_SHARED mapping (PROT_WRITE or PROT_READ); refuse to read it.
                return Err(Error::Invalid);
            }
            Err(_) => return Err(Error::Internal),
        }

        let mut buf_fd = BufferFd::from_received(pending.fd).map_err(|_| Error::Internal)?;
        buf_fd.verify_sealed().map_err(|_| Error::Internal)?;
        Ok((buf_fd, pending.size))
    }

    /// Discard a pending unsealed buffer and reclaim its quota.
    pub fn discard(&mut self, id: BufferId) -> bool {
        if let Some(pending) = self.pending.remove(&id) {
            self.total_bytes -= pending.size;
            true
        } else {
            false
        }
    }
}

/// Zero-copy read-only mapping of a permanently write-sealed `memfd` buffer.
pub struct SealedBuffer {
    ptr: NonNull<u8>,
    len: usize,
}

// SAFETY: `F_SEAL_WRITE | F_SEAL_SHRINK | F_SEAL_GROW | F_SEAL_SEAL` is verified before mapping,
// so the kernel guarantees no process can ever mutate or resize these bytes.
unsafe impl Send for SealedBuffer {}
unsafe impl Sync for SealedBuffer {}
impl RefUnwindSafe for SealedBuffer {}

impl SealedBuffer {
    /// Validate all four read-only seals (`F_SEAL_WRITE | SHRINK | GROW | SEAL`) and exact size,
    /// then map `PROT_READ, MAP_SHARED` zero-copy.
    ///
    /// Uses only `fcntl(F_GET_SEALS)` and `mmap`, both inside the 54-call app sandbox allowlist.
    pub fn from_received(fd: BufferFd, expected_size: u64) -> Result<Self, Error> {
        if expected_size == 0 || expected_size > MAX_BUFFER_BYTES || fd.size() != expected_size {
            return Err(Error::Invalid);
        }
        let seals = get_seals(fd.as_fd()).map_err(|_| Error::Invalid)?;
        if (seals & BUFFER_SEALED_SEALS) != BUFFER_SEALED_SEALS {
            return Err(Error::Invalid);
        }
        let len = usize::try_from(expected_size).map_err(|_| Error::TooLarge)?;
        let raw = unsafe {
            libc::mmap(
                ptr::null_mut(),
                len,
                libc::PROT_READ,
                libc::MAP_SHARED,
                fd.as_fd().as_raw_fd(),
                0,
            )
        };
        if raw == libc::MAP_FAILED {
            return Err(Error::Internal);
        }
        // Prevent accidental VMA inheritance if the process ever forks (madvise is sandbox-allowed).
        unsafe {
            let _ = libc::madvise(raw, len, libc::MADV_DONTFORK);
        }
        let ptr = NonNull::new(raw.cast::<u8>()).expect("mmap returned non-null");
        // Drop `fd` now; kernel VMA keeps the read-only mapping alive until `munmap`.
        Ok(Self { ptr, len })
    }

    pub fn as_slice(&self) -> &[u8] {
        unsafe { std::slice::from_raw_parts(self.ptr.as_ptr(), self.len) }
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }
}

impl Deref for SealedBuffer {
    type Target = [u8];

    fn deref(&self) -> &Self::Target {
        self.as_slice()
    }
}

impl AsRef<[u8]> for SealedBuffer {
    fn as_ref(&self) -> &[u8] {
        self.as_slice()
    }
}

impl Drop for SealedBuffer {
    fn drop(&mut self) {
        unsafe {
            libc::munmap(self.ptr.as_ptr().cast(), self.len);
        }
    }
}

/// App-side writable mapping of an unsealed buffer received from a service or broker.
///
/// Call [`WritableBuffer::finish`] (or drop it) to unmap before calling `Use(BufferId)`.
pub struct WritableBuffer {
    ptr: NonNull<u8>,
    len: usize,
}

unsafe impl Send for WritableBuffer {}

impl WritableBuffer {
    /// Validate resize seals and expected size, then map `PROT_READ | PROT_WRITE, MAP_SHARED`.
    ///
    /// Uses only `fcntl(F_GET_SEALS)` and `mmap`, both inside the 54-call app sandbox allowlist.
    pub fn from_fd(fd: BufferFd, expected_size: u64) -> Result<Self, Error> {
        if expected_size == 0 || expected_size > MAX_BUFFER_BYTES || fd.size() != expected_size {
            return Err(Error::Invalid);
        }
        let seals = get_seals(fd.as_fd()).map_err(|_| Error::Invalid)?;
        if (seals & BUFFER_WRITABLE_SEALS) != BUFFER_WRITABLE_SEALS {
            return Err(Error::Invalid);
        }
        if (seals & libc::F_SEAL_WRITE) != 0 {
            return Err(Error::Invalid);
        }
        let len = usize::try_from(expected_size).map_err(|_| Error::TooLarge)?;
        let raw = unsafe {
            libc::mmap(
                ptr::null_mut(),
                len,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED,
                fd.as_fd().as_raw_fd(),
                0,
            )
        };
        if raw == libc::MAP_FAILED {
            return Err(Error::Internal);
        }
        // Prevent accidental VMA inheritance if the process ever forks (madvise is sandbox-allowed).
        unsafe {
            let _ = libc::madvise(raw, len, libc::MADV_DONTFORK);
        }
        let ptr = NonNull::new(raw.cast::<u8>()).expect("mmap returned non-null");
        // Drop `fd` now or let caller keep a clone; our MAP_SHARED is unmapped in `finish()`/`Drop`.
        Ok(Self { ptr, len })
    }

    pub fn as_slice(&self) -> &[u8] {
        unsafe { std::slice::from_raw_parts(self.ptr.as_ptr(), self.len) }
    }

    pub fn as_mut_slice(&mut self) -> &mut [u8] {
        unsafe { std::slice::from_raw_parts_mut(self.ptr.as_ptr(), self.len) }
    }

    /// Unmap the buffer explicitly so the service can seal it with `F_SEAL_WRITE`.
    pub fn finish(self) {
        drop(self);
    }
}

impl Deref for WritableBuffer {
    type Target = [u8];

    fn deref(&self) -> &Self::Target {
        self.as_slice()
    }
}

impl DerefMut for WritableBuffer {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.as_mut_slice()
    }
}

impl Drop for WritableBuffer {
    fn drop(&mut self) {
        unsafe {
            libc::munmap(self.ptr.as_ptr().cast(), self.len);
        }
    }
}

/// Map a `BufferFd` read-only with `MAP_PRIVATE` (helper used by tests verifying that keeping
/// `MAP_PRIVATE` does not block `F_SEAL_WRITE`, while `MAP_SHARED` does).
#[cfg(test)]
fn map_private_ro(fd: &BufferFd) -> std::io::Result<(*mut libc::c_void, usize)> {
    let len = fd.size() as usize;
    let ptr = unsafe {
        libc::mmap(
            ptr::null_mut(),
            len,
            libc::PROT_READ,
            libc::MAP_PRIVATE,
            fd.as_fd().as_raw_fd(),
            0,
        )
    };
    if ptr == libc::MAP_FAILED {
        Err(std::io::Error::last_os_error())
    } else {
        Ok((ptr, len))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame::FrameHeader;
    use crate::socket::{ChannelPair, RecvOutcome, Socket};
    use std::io;
    use std::os::fd::FromRawFd;
    use std::os::unix::process::CommandExt;
    use std::process::Command;

    fn spawn_child(test_name: &str, sock: &Socket) -> std::process::Child {
        let fd = sock.as_raw_fd();
        let exe = std::env::current_exe().unwrap();
        let mut cmd = Command::new(exe);
        cmd.args(["--exact", test_name, "--ignored"])
            .env("FRT_IPC_CHILD_FD", fd.to_string());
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
        let _fork_guard = crate::TEST_FORK_LOCK.write().unwrap();
        cmd.spawn().unwrap()
    }

    fn inherited_child_socket() -> Option<Socket> {
        let raw: i32 = std::env::var("FRT_IPC_CHILD_FD").ok()?.parse().ok()?;
        let fd = unsafe { OwnedFd::from_raw_fd(raw) };
        Some(Socket::from_owned_fd(fd, false).unwrap())
    }

    #[test]
    fn normal_fill_unmap_seal_succeeds_even_with_open_fd_and_map_private() {
        let _fork_guard = crate::TEST_FORK_LOCK.read().unwrap();
        let mut pool = BufferPool::new();
        let size = 16 * 1024;
        let (id, app_fd) = pool.allocate(size).unwrap();

        // App keeps an open clone of the FD AND a MAP_PRIVATE mapping while filling and unmapping!
        let kept_fd = app_fd.try_clone().unwrap();
        let (priv_ptr, priv_len) = map_private_ro(&kept_fd).unwrap();

        let mut wb = WritableBuffer::from_fd(app_fd, size).unwrap();
        for (i, b) in wb.iter_mut().enumerate() {
            *b = (i % 251) as u8;
        }
        wb.finish(); // unmaps the MAP_SHARED mapping!

        // Service seals and reads zero-copy in place.
        let sealed = pool.seal_for_service(id).unwrap();
        assert_eq!(sealed.len(), size as usize);
        assert!(
            sealed
                .iter()
                .enumerate()
                .all(|(i, &b)| b == (i % 251) as u8)
        );
        assert_eq!(pool.pending_count(), 0);
        assert_eq!(pool.pending_bytes(), 0);

        // Even with `kept_fd` open, pwrite, fallocate(PUNCH_HOLE), and mmap(PROT_WRITE) all fail!
        let raw_fd = kept_fd.as_fd().as_raw_fd();
        let rc = unsafe { libc::pwrite(raw_fd, b"hack".as_ptr().cast(), 4, 0) };
        assert_eq!(rc, -1);
        assert_eq!(io::Error::last_os_error().raw_os_error(), Some(libc::EPERM));

        let rc = unsafe {
            libc::fallocate(
                raw_fd,
                libc::FALLOC_FL_PUNCH_HOLE | libc::FALLOC_FL_KEEP_SIZE,
                0,
                4096,
            )
        };
        assert_eq!(rc, -1);
        assert_eq!(io::Error::last_os_error().raw_os_error(), Some(libc::EPERM));

        let mp = unsafe {
            libc::mmap(
                ptr::null_mut(),
                size as usize,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED,
                raw_fd,
                0,
            )
        };
        assert_eq!(mp, libc::MAP_FAILED);

        // Service bytes remain completely unchanged!
        assert!(
            sealed
                .iter()
                .enumerate()
                .all(|(i, &b)| b == (i % 251) as u8)
        );

        unsafe {
            libc::munmap(priv_ptr, priv_len);
        }
    }

    #[test]
    fn keeping_map_shared_rw_or_ro_causes_seal_to_fail_with_invalid() {
        let mut pool = BufferPool::new();
        let size = 4096;

        // 1. App keeps PROT_WRITE MAP_SHARED mapping -> seal fails with Invalid.
        let (id1, fd1) = pool.allocate(size).unwrap();
        let mut wb1 = WritableBuffer::from_fd(fd1, size).unwrap();
        wb1[0] = 99;
        assert_eq!(pool.seal_for_service(id1).err(), Some(Error::Invalid));
        drop(wb1);

        // 2. App keeps PROT_READ MAP_SHARED mapping on O_RDWR memfd -> kernel sets VM_MAYWRITE,
        //    so F_SEAL_WRITE fails with EBUSY -> Error::Invalid!
        let (id2, fd2) = pool.allocate(size).unwrap();
        let ro_ptr = unsafe {
            libc::mmap(
                ptr::null_mut(),
                size as usize,
                libc::PROT_READ,
                libc::MAP_SHARED,
                fd2.as_fd().as_raw_fd(),
                0,
            )
        };
        assert_ne!(ro_ptr, libc::MAP_FAILED);
        assert_eq!(pool.seal_for_service(id2).err(), Some(Error::Invalid));
        unsafe {
            libc::munmap(ro_ptr, size as usize);
        }
    }

    #[test]
    #[ignore = "helper subprocess invoked by broker_forwards_sealed_buffer_to_third_process"]
    fn child_buffer_sender() {
        let Some(sender_sock) = inherited_child_socket() else {
            return;
        };
        let size = 8192u64;
        let frame = loop {
            match sender_sock.recv_frame().unwrap() {
                RecvOutcome::Frame(f) => break f,
                RecvOutcome::WouldBlock => std::thread::yield_now(),
                RecvOutcome::Closed => panic!("closed"),
            }
        };
        let mut hs = frame.handles;
        let fd = BufferFd::from_received(hs.take(0).unwrap()).unwrap();
        let kept = fd.try_clone().unwrap();
        let mut wb = WritableBuffer::from_fd(fd, size).unwrap();
        wb.fill(0x5a);
        wb.finish();

        sender_sock
            .send_frame(FrameHeader::call(0, 1, 0, 0), b"USE", &[])
            .unwrap();

        let ack = loop {
            match sender_sock.recv_frame().unwrap() {
                RecvOutcome::Frame(f) => break f,
                RecvOutcome::WouldBlock => std::thread::yield_now(),
                RecvOutcome::Closed => panic!("closed"),
            }
        };
        assert_eq!(ack.payload, b"SEALED");
        let rc = unsafe { libc::pwrite(kept.as_fd().as_raw_fd(), b"EVIL".as_ptr().cast(), 4, 0) };
        assert_eq!(rc, -1);
        let mp = unsafe {
            libc::mmap(
                ptr::null_mut(),
                size as usize,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED,
                kept.as_fd().as_raw_fd(),
                0,
            )
        };
        assert_eq!(mp, libc::MAP_FAILED);
        sender_sock
            .send_frame(FrameHeader::call(1, 2, 0, 0), b"DONE", &[])
            .unwrap();
    }

    #[test]
    #[ignore = "helper subprocess invoked by broker_forwards_sealed_buffer_to_third_process"]
    fn child_buffer_receiver() {
        let Some(recv_sock) = inherited_child_socket() else {
            return;
        };
        let size = 8192u64;
        let frame = loop {
            match recv_sock.recv_frame().unwrap() {
                RecvOutcome::Frame(f) => break f,
                RecvOutcome::WouldBlock => std::thread::yield_now(),
                RecvOutcome::Closed => panic!("closed"),
            }
        };
        let mut hs = frame.handles;
        let fd = BufferFd::from_received(hs.take(0).unwrap()).unwrap();
        assert!(fd.is_sealed());
        let sealed = SealedBuffer::from_received(fd, size).unwrap();
        assert!(sealed.iter().all(|&b| b == 0x5a));
        recv_sock
            .send_frame(FrameHeader::call(0, 1, 0, 0), b"VERIFIED", &[])
            .unwrap();
    }

    #[test]
    fn broker_forwards_sealed_buffer_to_third_process_and_hostile_sender_cannot_mutate() {
        let (broker_to_sender, sender_sock) = ChannelPair::service_to_app().unwrap();
        let (broker_to_recv, recv_sock) = ChannelPair::service_to_app().unwrap();
        let size = 8192u64;

        let mut sender_child = spawn_child("buffer::tests::child_buffer_sender", &sender_sock);
        let mut recv_child = spawn_child("buffer::tests::child_buffer_receiver", &recv_sock);
        drop(sender_sock);
        drop(recv_sock);

        let mut pool = BufferPool::new();
        let (id, app_fd) = pool.allocate(size).unwrap();
        broker_to_sender
            .send_frame(FrameHeader::event(0, 1), &[], &[app_fd.as_fd().as_raw_fd()])
            .unwrap();
        drop(app_fd);

        let use_msg = loop {
            match broker_to_sender.recv_frame().unwrap() {
                RecvOutcome::Frame(f) => break f,
                RecvOutcome::WouldBlock => std::thread::yield_now(),
                RecvOutcome::Closed => panic!("sender closed"),
            }
        };
        assert_eq!(use_msg.payload, b"USE");

        let (sealed_fd, sealed_size) = pool.seal_for_forward(id).unwrap();
        assert_eq!(sealed_size, size);
        broker_to_sender
            .send_frame(FrameHeader::event(1, 0), b"SEALED", &[])
            .unwrap();
        broker_to_recv
            .send_frame(
                FrameHeader::event(0, 1),
                &[],
                &[sealed_fd.as_fd().as_raw_fd()],
            )
            .unwrap();
        drop(sealed_fd);

        let done_sender = loop {
            match broker_to_sender.recv_frame().unwrap() {
                RecvOutcome::Frame(f) => break f,
                RecvOutcome::WouldBlock => std::thread::yield_now(),
                RecvOutcome::Closed => panic!("sender closed"),
            }
        };
        assert_eq!(done_sender.payload, b"DONE");

        let done_recv = loop {
            match broker_to_recv.recv_frame().unwrap() {
                RecvOutcome::Frame(f) => break f,
                RecvOutcome::WouldBlock => std::thread::yield_now(),
                RecvOutcome::Closed => panic!("recv closed"),
            }
        };
        assert_eq!(done_recv.payload, b"VERIFIED");

        assert!(sender_child.wait().unwrap().success());
        assert!(recv_child.wait().unwrap().success());
    }

    #[test]
    fn buffer_pool_enforces_count_and_byte_quotas() {
        let mut pool = BufferPool::with_limits(2, 8192);
        let (b1, _) = pool.allocate(4096).unwrap();
        let (b2, _) = pool.allocate(4096).unwrap();
        // Count limit reached -> TooLarge
        assert_eq!(pool.allocate(64).unwrap_err(), Error::TooLarge);
        assert!(pool.discard(b1));
        // Byte limit would be exceeded (4096 + 4097 > 8192) -> TooLarge
        assert_eq!(pool.allocate(4097).unwrap_err(), Error::TooLarge);
        // Exact remaining fits
        let (_b3, _) = pool.allocate(4096).unwrap();
        assert!(pool.discard(b2));
    }
}
