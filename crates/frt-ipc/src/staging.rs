//! Writable staging areas with race-free atomic snapshot copying (`specs/frt_ipc.md` section 7).
//!
//! A staging area remains mapped writable in the app across edits (`F_SEAL_SHRINK | F_SEAL_GROW`
//! only). Because a hostile app can mutate its bytes concurrently while the service commits,
//! creating a Rust `&[u8]` over the mapping would be undefined behaviour. [`StagingPool`] never
//! exposes `&[u8]`; [`StagingPool::snapshot_copy`] always copies the requested slice into a fresh,
//! immutable `Vec<u8>` via relaxed atomic loads (`AtomicU64` + leading/trailing `AtomicU8`).

use std::collections::HashMap;
use std::ops::{Deref, DerefMut};
use std::os::fd::{AsFd, AsRawFd, OwnedFd};
use std::ptr::{self, NonNull};
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};

use crate::frame::Error;
use crate::handle::{
    Handle, MAX_STAGING_BYTES, STAGING_REQUIRED_SEALS, StagingFd, add_seals, create_memfd,
    get_seals,
};

/// Default maximum number of active staging areas per app channel.
pub const DEFAULT_MAX_STAGING_AREAS: usize = 16;
/// Default maximum total bytes across staging areas per app channel (64 MiB).
pub const DEFAULT_MAX_STAGING_POOL_BYTES: u64 = 64 * 1024 * 1024;

/// Identifier of one writable staging area.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct StagingId(pub u64);

/// Copy `len` bytes starting at `src` into an owned `Vec<u8>` using word-wise relaxed atomic loads
/// (`AtomicU64` for 8-byte-aligned words, `AtomicU8` for leading/trailing unaligned bytes).
///
/// Never constructs a `&[u8]` slice over memory that another process can mutate concurrently.
///
/// # Safety
/// `src` must point to at least `len` readable bytes of mapped memory valid for the duration of
/// this call.
pub unsafe fn atomic_copy_to_vec(src: *const u8, len: usize) -> Vec<u8> {
    let mut out = vec![0u8; len];
    if len == 0 {
        return out;
    }

    let mut i = 0usize;
    let align_offset = src.align_offset(std::mem::align_of::<AtomicU64>());
    let head = align_offset.min(len);

    // 1. Leading unaligned bytes via `AtomicU8`.
    while i < head {
        let atom = unsafe { &*src.add(i).cast::<AtomicU8>() };
        out[i] = atom.load(Ordering::Relaxed);
        i += 1;
    }

    // 2. 8-byte-aligned words via `AtomicU64`.
    while i + 8 <= len {
        let atom = unsafe { &*src.add(i).cast::<AtomicU64>() };
        let word = atom.load(Ordering::Relaxed);
        out[i..i + 8].copy_from_slice(&word.to_ne_bytes());
        i += 8;
    }

    // 3. Trailing bytes via `AtomicU8`.
    while i < len {
        let atom = unsafe { &*src.add(i).cast::<AtomicU8>() };
        out[i] = atom.load(Ordering::Relaxed);
        i += 1;
    }

    out
}

/// Immutable owned snapshot copied atomically out of a writable staging area.
///
/// Always owns its own heap copy so concurrent app writes to the staging `memfd` can never mutate
/// bytes after [`StagingPool::snapshot_copy`] returns.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StagingSnapshot {
    bytes: Vec<u8>,
}

impl StagingSnapshot {
    pub fn as_slice(&self) -> &[u8] {
        &self.bytes
    }

    pub fn into_vec(self) -> Vec<u8> {
        self.bytes
    }
}

impl Deref for StagingSnapshot {
    type Target = [u8];

    fn deref(&self) -> &Self::Target {
        self.as_slice()
    }
}

impl AsRef<[u8]> for StagingSnapshot {
    fn as_ref(&self) -> &[u8] {
        self.as_slice()
    }
}

impl PartialEq<[u8]> for StagingSnapshot {
    fn eq(&self, other: &[u8]) -> bool {
        self.as_slice() == other
    }
}

impl PartialEq<&[u8]> for StagingSnapshot {
    fn eq(&self, other: &&[u8]) -> bool {
        self.as_slice() == *other
    }
}

impl<const N: usize> PartialEq<&[u8; N]> for StagingSnapshot {
    fn eq(&self, other: &&[u8; N]) -> bool {
        self.as_slice() == other.as_slice()
    }
}

impl PartialEq<Vec<u8>> for StagingSnapshot {
    fn eq(&self, other: &Vec<u8>) -> bool {
        self.as_slice() == other.as_slice()
    }
}

struct ServiceStaging {
    _fd: OwnedFd,
    ptr: NonNull<u8>,
    len: usize,
}

// SAFETY: `ServiceStaging` owns its read-only `mmap` and only ever reads it via relaxed atomics.
unsafe impl Send for ServiceStaging {}
unsafe impl Sync for ServiceStaging {}

impl Drop for ServiceStaging {
    fn drop(&mut self) {
        unsafe {
            libc::munmap(self.ptr.as_ptr().cast(), self.len);
        }
    }
}

/// Service-side pool of writable app staging areas.
pub struct StagingPool {
    next_id: u64,
    areas: HashMap<StagingId, ServiceStaging>,
    total_bytes: u64,
    max_count: usize,
    max_bytes: u64,
}

impl Default for StagingPool {
    fn default() -> Self {
        Self::new()
    }
}

impl StagingPool {
    pub fn new() -> Self {
        Self::with_limits(DEFAULT_MAX_STAGING_AREAS, DEFAULT_MAX_STAGING_POOL_BYTES)
    }

    pub fn with_limits(max_count: usize, max_bytes: u64) -> Self {
        Self {
            next_id: 1,
            areas: HashMap::new(),
            total_bytes: 0,
            max_count,
            max_bytes,
        }
    }

    pub fn count(&self) -> usize {
        self.areas.len()
    }

    pub fn total_bytes(&self) -> u64 {
        self.total_bytes
    }

    /// Create a staging area sealed against resizing (`F_SEAL_SHRINK | F_SEAL_GROW`) and hand the
    /// writable [`StagingFd`] to the app.
    pub fn allocate(&mut self, size: u64) -> Result<(StagingId, StagingFd), Error> {
        if size == 0 {
            return Err(Error::Invalid);
        }
        if size > MAX_STAGING_BYTES || self.areas.len() >= self.max_count {
            return Err(Error::TooLarge);
        }
        let new_total = self.total_bytes.checked_add(size).ok_or(Error::TooLarge)?;
        if new_total > self.max_bytes {
            return Err(Error::TooLarge);
        }

        let fd = create_memfd(c"frt-staging", size).map_err(|_| Error::Internal)?;
        add_seals(fd.as_fd(), STAGING_REQUIRED_SEALS).map_err(|_| Error::Internal)?;
        let len = usize::try_from(size).map_err(|_| Error::TooLarge)?;

        let raw = unsafe {
            libc::mmap(
                ptr::null_mut(),
                len,
                libc::PROT_READ,
                libc::MAP_SHARED,
                fd.as_raw_fd(),
                0,
            )
        };
        if raw == libc::MAP_FAILED {
            return Err(Error::Internal);
        }
        let ptr = NonNull::new(raw.cast::<u8>()).expect("mmap returned non-null");

        let dup = match fd.try_clone() {
            Ok(d) => d,
            Err(_) => {
                unsafe { libc::munmap(ptr.as_ptr().cast(), len) };
                return Err(Error::Internal);
            }
        };
        let app_fd = match StagingFd::from_received(dup) {
            Ok(s) => s,
            Err(_) => {
                unsafe { libc::munmap(ptr.as_ptr().cast(), len) };
                return Err(Error::Internal);
            }
        };

        let id = StagingId(self.next_id);
        self.next_id = self.next_id.checked_add(1).ok_or(Error::Internal)?;
        self.areas.insert(id, ServiceStaging { _fd: fd, ptr, len });
        self.total_bytes = new_total;
        Ok((id, app_fd))
    }

    /// Atomically copy `[offset..offset + len)` out of the staging area into a fresh owned
    /// [`StagingSnapshot`], safe even while a hostile app mutates the staging area concurrently.
    pub fn snapshot_copy(
        &self,
        id: StagingId,
        offset: usize,
        len: usize,
    ) -> Result<StagingSnapshot, Error> {
        let area = self.areas.get(&id).ok_or(Error::NotFound)?;
        let end = offset.checked_add(len).ok_or(Error::Invalid)?;
        if end > area.len {
            return Err(Error::Invalid);
        }
        // SAFETY: `offset + len <= area.len`, and `area.ptr` is mapped for `area.len` bytes with
        // `F_SEAL_SHRINK | F_SEAL_GROW`.
        let bytes = unsafe { atomic_copy_to_vec(area.ptr.as_ptr().add(offset), len) };
        Ok(StagingSnapshot { bytes })
    }

    /// Remove and unmap a staging area, reclaiming its quota.
    pub fn remove(&mut self, id: StagingId) -> bool {
        if let Some(area) = self.areas.remove(&id) {
            self.total_bytes -= area.len as u64;
            true
        } else {
            false
        }
    }
}

/// App-side persistent writable mapping of a staging area.
pub struct WritableStaging {
    ptr: NonNull<u8>,
    len: usize,
}

unsafe impl Send for WritableStaging {}
// SAFETY: with `&self`, it can only be read.
unsafe impl Sync for WritableStaging {}

impl WritableStaging {
    /// Validate size and resize seals, then map `PROT_READ | PROT_WRITE, MAP_SHARED`.
    ///
    /// Uses only `fcntl(F_GET_SEALS)` and `mmap`, both inside the 54-call app sandbox allowlist.
    pub fn from_fd(fd: StagingFd, expected_size: u64) -> Result<Self, Error> {
        if expected_size == 0 || expected_size > MAX_STAGING_BYTES || fd.size() != expected_size {
            return Err(Error::Invalid);
        }
        let seals = get_seals(fd.as_fd()).map_err(|_| Error::Invalid)?;
        if (seals & STAGING_REQUIRED_SEALS) != STAGING_REQUIRED_SEALS {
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
        let ptr = NonNull::new(raw.cast::<u8>()).expect("mmap returned non-null");
        Ok(Self { ptr, len })
    }

    pub fn as_slice(&self) -> &[u8] {
        unsafe { std::slice::from_raw_parts(self.ptr.as_ptr(), self.len) }
    }

    pub fn as_mut_slice(&mut self) -> &mut [u8] {
        unsafe { std::slice::from_raw_parts_mut(self.ptr.as_ptr(), self.len) }
    }
}

impl Deref for WritableStaging {
    type Target = [u8];

    fn deref(&self) -> &Self::Target {
        self.as_slice()
    }
}

impl DerefMut for WritableStaging {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.as_mut_slice()
    }
}

impl Drop for WritableStaging {
    fn drop(&mut self) {
        unsafe {
            libc::munmap(self.ptr.as_ptr().cast(), self.len);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;
    use std::thread;

    #[test]
    fn atomic_copy_handles_all_alignments_and_lengths() {
        let mut backing = vec![0u8; 256];
        for (i, b) in backing.iter_mut().enumerate() {
            *b = (i as u8).wrapping_mul(37).wrapping_add(11);
        }
        for offset in 0..16 {
            for len in [0, 1, 2, 7, 8, 9, 15, 16, 17, 63, 64, 65, 100] {
                let copy = unsafe { atomic_copy_to_vec(backing.as_ptr().add(offset), len) };
                assert_eq!(copy, &backing[offset..offset + len]);
            }
        }
    }

    #[test]
    fn staging_snapshot_copy_stays_immutable_under_concurrent_hostile_writes() {
        let mut pool = StagingPool::new();
        let size = 64 * 1024u64;
        let (id, fd) = pool.allocate(size).unwrap();
        let mut app_view = WritableStaging::from_fd(fd, size).unwrap();

        // Repeatedly edit & commit across distinct payloads.
        app_view[..5].copy_from_slice(b"draft");
        assert_eq!(pool.snapshot_copy(id, 0, 5).unwrap(), b"draft");
        app_view[..6].copy_from_slice(b"commit");
        assert_eq!(pool.snapshot_copy(id, 0, 6).unwrap(), b"commit");

        // Now hammer the staging area concurrently from a hostile thread while the service takes
        // snapshots, verifying every returned Vec<u8> is completely immutable after returning!
        let stop = Arc::new(AtomicBool::new(false));
        let stop_w = Arc::clone(&stop);
        let writer = thread::spawn(move || {
            let mut step = 0u64;
            while !stop_w.load(Ordering::Relaxed) {
                let byte = (step & 0xff) as u8;
                // Write atomically via AtomicU64 so even in-process race detectors see atomic ops.
                let word = u64::from_ne_bytes([byte; 8]);
                let ptr = app_view.as_mut_slice().as_mut_ptr();
                for off in (0..size as usize).step_by(8) {
                    let atom = unsafe { &*ptr.add(off).cast::<AtomicU64>() };
                    atom.store(word, Ordering::Relaxed);
                }
                step = step.wrapping_add(1);
            }
        });

        for iter in 0..100 {
            let off = iter % 13;
            let len = 4096 + (iter % 17);
            let snap = pool.snapshot_copy(id, off, len).unwrap();
            // Compare two reads of `&snap[..]` separated by concurrent writes: an uncopied live
            // slice would mutate mid-check!
            let first_pass = snap.as_slice().to_vec();
            thread::sleep(std::time::Duration::from_micros(200));
            assert_eq!(
                snap.as_slice(),
                first_pass.as_slice(),
                "staging snapshot mutated mid-check!"
            );
        }

        stop.store(true, Ordering::Relaxed);
        writer.join().unwrap();

        // Out-of-bounds snapshot fails with Invalid.
        assert_eq!(
            pool.snapshot_copy(id, size as usize, 1).unwrap_err(),
            Error::Invalid
        );
        assert!(pool.remove(id));
        assert_eq!(pool.total_bytes(), 0);
    }
}
