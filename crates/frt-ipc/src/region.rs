//! Read-only shared-memory regions from a service/store to an app (`specs/frt_ipc.md` section 6).
//!
//! - Sender (`RegionPool`) creates `memfd` regions (`MFD_CLOEXEC | MFD_ALLOW_SEALING | MFD_NOEXEC_SEAL`),
//!   maps them writable, and seals `F_SEAL_SHRINK | F_SEAL_GROW | F_SEAL_FUTURE_WRITE | F_SEAL_SEAL`
//!   before sending any descriptor to the app.
//! - Regions are 4 MiB by default (with one prepared reserve region kept ready), bump-allocated on
//!   64-byte boundaries with zeroed padding, and reused from offset 0 once every `BatchId` in a
//!   region has been released.
//! - Batches larger than 1 MiB receive a dedicated page-rounded region returned immediately on
//!   release.
//! - The batches of one large snapshot go into a [`Lane`] of regions that hold nothing else, so
//!   releasing the snapshot returns all of its memory.
//! - Per-app memory is capped at 64 MiB (`RegionError::RegionFull`), so the store never waits on
//!   an app. `retire_generation()` marks all existing regions non-reusable after rights changes.
//! - Nobody can check whether an app has really let go of a region, so [`GivenUp`] counts those that
//!   were given up for one run of the app. Above [`MAX_GIVEN_UP_BYTES`], the pool keeps the regions
//!   that the app knows, and writes into them again.
//! - Receiver (`RegionMap`) verifies `fstat` size and all four seals (`D4`) before mapping
//!   `PROT_READ, MAP_SHARED | MAP_POPULATE` into `Arc<MappedRegion>`.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::io;
use std::ops::Deref;
use std::os::fd::{AsFd, AsRawFd, OwnedFd};
use std::panic::RefUnwindSafe;
use std::ptr::{self, NonNull};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use crate::handle::{
    Handle, HandleError, MAX_REGION_BYTES, REGION_REQUIRED_SEALS, RegionFd, add_seals,
    create_memfd, get_seals,
};

/// Default size of a shared-memory region (4 MiB).
pub const DEFAULT_REGION_BYTES: usize = 4 * 1024 * 1024;
/// Batches larger than 1 MiB get their own dedicated region so releasing frees all pages at once.
pub const DEDICATED_THRESHOLD_BYTES: usize = 1024 * 1024;
/// Maximum total region memory per app per database (64 MiB).
pub const MAX_POOL_BYTES: usize = 64 * 1024 * 1024;
/// What one run of an app can have been given, and has reported as released, before the store only
/// reuses what the app already knows.
pub const MAX_GIVEN_UP_BYTES: usize = 128 * 1024 * 1024;
/// Alignment of every buffer inside a region (64 bytes, per Arrow recommendation).
pub const REGION_ALIGN: usize = 64;

/// Identifier of one shared-memory region within a channel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct RegionId(pub u32);

/// Monotonic identifier of one published batch within a [`RegionPool`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct BatchId(pub u64);

/// Byte range inside a region.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct BufferSlice {
    pub region: RegionId,
    pub offset: u32,
    pub length: u32,
}

/// Announcement produced the first time a newly allocated region is handed to an app.
#[derive(Debug)]
pub struct NewRegion {
    pub id: RegionId,
    pub fd: RegionFd,
    pub size: u64,
}

/// Error from allocating, mapping, or slicing a shared-memory region.
#[derive(Debug)]
pub enum RegionError {
    /// Adding this batch would exceed the per-app 64 MiB pool limit (store should emit `Reset`).
    RegionFull,
    /// Single batch exceeds the maximum pool/region size.
    TooLarge,
    /// Received `RegionFd` failed seal or size validation.
    InvalidHandle(HandleError),
    /// Declared size did not match `fstat` size.
    SizeMismatch { expected: u64, actual: u64 },
    /// Referenced region ID has not been announced/mapped.
    UnknownRegion(RegionId),
    /// Buffer offset is not a multiple of [`REGION_ALIGN`] (64 bytes).
    UnalignedOffset(u32),
    /// Buffer range overflows or exceeds the mapped region length.
    OutOfBounds {
        offset: u32,
        length: u32,
        region_len: usize,
    },
    /// Underlying OS error (`memfd_create`, `ftruncate`, `mmap`, `fcntl`).
    Io(io::Error),
}

impl fmt::Display for RegionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::RegionFull => write!(f, "shared-memory region pool full (64 MiB limit reached)"),
            Self::TooLarge => write!(f, "batch exceeds maximum region size"),
            Self::InvalidHandle(e) => write!(f, "invalid region handle: {e}"),
            Self::SizeMismatch { expected, actual } => {
                write!(
                    f,
                    "region size mismatch: expected {expected}, actual {actual}"
                )
            }
            Self::UnknownRegion(id) => write!(f, "unknown region {}", id.0),
            Self::UnalignedOffset(off) => write!(f, "unaligned region offset {off}"),
            Self::OutOfBounds {
                offset,
                length,
                region_len,
            } => write!(
                f,
                "region slice [{offset}..+{length}] out of bounds for len {region_len}"
            ),
            Self::Io(e) => write!(f, "region I/O error: {e}"),
        }
    }
}

impl std::error::Error for RegionError {}

impl From<io::Error> for RegionError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

impl From<HandleError> for RegionError {
    fn from(e: HandleError) -> Self {
        Self::InvalidHandle(e)
    }
}

/// Round `n` up to a multiple of `align` (which must be a non-zero power of two).
pub const fn align_up(n: usize, align: usize) -> usize {
    let mask = align - 1;
    (n + mask) & !mask
}

fn page_size() -> usize {
    let sz = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
    if sz > 0 { sz as usize } else { 4096 }
}

// ---------------------------------------------------------------------------
// Sender / store side: RegionPool
// ---------------------------------------------------------------------------

struct PoolRegion {
    id: RegionId,
    fd: OwnedFd,
    ptr: NonNull<u8>,
    size: usize,
    /// What counts for the limit of the pool. Less than `size` once a [`Lane`] has ended, because
    /// the kernel only provides pages that somebody has written.
    counted: usize,
    cursor: usize,
    /// Everything before this was written at some time.
    written: usize,
    live_batches: HashSet<BatchId>,
    dedicated: bool,
    /// It would have been dropped, but the app may still have it.
    kept: bool,
    retired: bool,
    announced: bool,
}

// SAFETY: `PoolRegion` owns its unique `mmap` mapping and `OwnedFd`; only `&mut RegionPool`
// mutates unwritten regions behind `cursor`.
unsafe impl Send for PoolRegion {}

impl PoolRegion {
    fn create(
        id: RegionId,
        size: usize,
        dedicated: bool,
        prefault: bool,
    ) -> Result<Self, RegionError> {
        if size == 0 || (size as u64) > MAX_REGION_BYTES {
            return Err(RegionError::TooLarge);
        }
        let fd = create_memfd(c"frt-region", size as u64)?;
        let raw_ptr = unsafe {
            libc::mmap(
                ptr::null_mut(),
                size,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED,
                fd.as_raw_fd(),
                0,
            )
        };
        if raw_ptr == libc::MAP_FAILED {
            return Err(RegionError::Io(io::Error::last_os_error()));
        }
        let ptr = NonNull::new(raw_ptr.cast::<u8>()).expect("mmap returned non-null");

        // Seal BEFORE handing out any FD: size is fixed and no future writable mapping or
        // write(2)/pwrite(2)/fallocate(2) can succeed, while our existing mapping stays writable.
        if let Err(err) = add_seals(fd.as_fd(), REGION_REQUIRED_SEALS) {
            unsafe {
                libc::munmap(ptr.as_ptr().cast(), size);
            }
            return Err(RegionError::Io(err));
        }

        if prefault {
            let page = page_size();
            let mut off = 0;
            while off < size {
                unsafe {
                    ptr::write_volatile(ptr.as_ptr().add(off), 0);
                }
                off += page;
            }
        }

        Ok(Self {
            id,
            fd,
            ptr,
            size,
            counted: size,
            cursor: 0,
            written: 0,
            live_batches: HashSet::new(),
            dedicated,
            kept: false,
            retired: false,
            announced: false,
        })
    }

    fn is_reusable(&self) -> bool {
        !self.dedicated && !self.retired && self.live_batches.is_empty()
    }

    fn available_from_cursor(&self) -> usize {
        self.size
            .saturating_sub(align_up(self.cursor, REGION_ALIGN))
    }

    /// Pages that count as soon as so many bytes are written behind `from`, because nobody has written
    /// them yet.
    fn uncounted(&self, from: usize, needed: usize) -> usize {
        let end = align_up(from, REGION_ALIGN) + needed;
        let end = align_up(end, page_size()).min(self.size);
        end.saturating_sub(self.counted)
    }

    fn clone_region_fd(&self) -> Result<RegionFd, RegionError> {
        let dup = self.fd.try_clone()?;
        Ok(RegionFd::from_received(dup)?)
    }

    /// Expose raw mapped bytes (primarily for verification tests scanning for leaked bytes).
    fn raw_bytes(&self) -> &[u8] {
        unsafe { std::slice::from_raw_parts(self.ptr.as_ptr(), self.size) }
    }
}

impl Drop for PoolRegion {
    fn drop(&mut self) {
        unsafe {
            libc::munmap(self.ptr.as_ptr().cast(), self.size);
        }
    }
}

/// The regions of several batches that are released together, such as those of a snapshot. Nothing
/// else is written into them. End it with [`RegionPool::close_lane`].
#[derive(Debug, Default)]
pub struct Lane {
    region: Option<RegionId>,
}

/// The bytes of all regions that were given up although one run of an app may still have them. The
/// kernel keeps their memory as long as the app has a handle or a mapping, and the store cannot see
/// that. All pools for this run share it.
#[derive(Debug)]
pub struct GivenUp {
    bytes: AtomicUsize,
    most: usize,
}

impl Default for GivenUp {
    fn default() -> Self {
        Self::with_limit(MAX_GIVEN_UP_BYTES)
    }
}

impl GivenUp {
    pub fn with_limit(most: usize) -> Self {
        Self {
            bytes: AtomicUsize::new(0),
            most,
        }
    }

    pub fn bytes(&self) -> usize {
        self.bytes.load(Ordering::Relaxed)
    }

    /// Returns whether there is still room for it.
    fn add(&self, bytes: usize) -> bool {
        let add = |old: usize| old.checked_add(bytes).filter(|&new| new <= self.most);
        (self.bytes)
            .try_update(Ordering::Relaxed, Ordering::Relaxed, add)
            .is_ok()
    }

    /// So much that the app gets no more new regions. Closed channels can go beyond the limit.
    fn is_over(&self) -> bool {
        self.bytes() > self.most
    }
}

/// Per-app shared-memory region pool owned by a store or service.
pub struct RegionPool {
    given_up: Arc<GivenUp>,
    next_region_id: u32,
    next_batch_id: u64,
    default_region_bytes: usize,
    dedicated_threshold_bytes: usize,
    max_total_bytes: usize,
    total_bytes: usize,
    active_region: Option<RegionId>,
    regions: HashMap<RegionId, PoolRegion>,
    batch_to_region: HashMap<BatchId, RegionId>,
    /// Announced regions that made room for others.
    gone: Vec<RegionId>,
}

impl Default for RegionPool {
    fn default() -> Self {
        Self::new()
    }
}

impl RegionPool {
    pub fn new() -> Self {
        Self::with_limits(
            DEFAULT_REGION_BYTES,
            DEDICATED_THRESHOLD_BYTES,
            MAX_POOL_BYTES,
        )
    }

    pub fn with_limits(
        default_region_bytes: usize,
        dedicated_threshold_bytes: usize,
        max_total_bytes: usize,
    ) -> Self {
        let page = page_size();
        let default_region_bytes = align_up(default_region_bytes.max(page), page);
        Self {
            given_up: Arc::default(),
            next_region_id: 1,
            next_batch_id: 1,
            default_region_bytes,
            dedicated_threshold_bytes,
            max_total_bytes,
            total_bytes: 0,
            active_region: None,
            regions: HashMap::new(),
            batch_to_region: HashMap::new(),
            gone: Vec::new(),
        }
    }

    /// Count what is given up together with the other pools of the same app.
    pub fn sharing(mut self, given_up: Arc<GivenUp>) -> Self {
        self.given_up = given_up;
        self
    }

    pub fn total_bytes(&self) -> usize {
        self.total_bytes
    }

    pub fn max_total_bytes(&self) -> usize {
        self.max_total_bytes
    }

    /// Change the limit. Regions that exceed a lower one stay until they are released.
    pub fn set_max_total_bytes(&mut self, bytes: usize) {
        self.max_total_bytes = bytes;
    }

    /// Announced regions that were dropped to make room since the last call. Those that
    /// [`Self::release`] and [`Self::retire_generation`] return are not among them.
    pub fn take_gone(&mut self) -> Vec<RegionId> {
        std::mem::take(&mut self.gone)
    }

    /// Another number for a batch, for somebody else who releases it on their own. Its region is
    /// only reused after both.
    pub fn share(&mut self, batch: BatchId) -> Option<BatchId> {
        let region = *self.batch_to_region.get(&batch)?;
        let id = self.alloc_batch_id();
        (self.regions.get_mut(&region)?.live_batches).insert(id);
        self.batch_to_region.insert(id, region);
        Some(id)
    }

    pub fn region_count(&self) -> usize {
        self.regions.len()
    }

    pub fn live_batch_count(&self) -> usize {
        self.batch_to_region.len()
    }

    /// Inspect raw bytes of an active region (useful in tests scanning for leaked hidden data).
    pub fn region_raw_bytes(&self, id: RegionId) -> Option<&[u8]> {
        self.regions.get(&id).map(PoolRegion::raw_bytes)
    }

    /// Prepare one reserve region in advance if capacity permits and no idle region is already ready.
    pub fn ensure_reserve(&mut self) -> Result<(), RegionError> {
        let has_idle = self
            .regions
            .values()
            .any(|r| r.is_reusable() && Some(r.id) != self.active_region);
        if has_idle {
            return Ok(());
        }
        if self.total_bytes + self.default_region_bytes > self.max_total_bytes
            || self.given_up.is_over()
        {
            return Ok(());
        }
        let id = self.alloc_region_id();
        let region = PoolRegion::create(id, self.default_region_bytes, false, true)?;
        self.total_bytes += region.counted;
        self.regions.insert(id, region);
        Ok(())
    }

    /// Begin writing a batch requiring up to `total_aligned_bytes` of 64-byte-aligned space.
    ///
    /// Dropping the returned [`BatchWriter`] without calling [`BatchWriter::finish`] cleanly
    /// leaves the region untouched.
    pub fn begin_batch(
        &mut self,
        total_aligned_bytes: usize,
    ) -> Result<BatchWriter<'_>, RegionError> {
        let needed = align_up(total_aligned_bytes, REGION_ALIGN);
        if needed > self.max_total_bytes || (needed as u64) > MAX_REGION_BYTES {
            return Err(RegionError::TooLarge);
        }

        let region_id =
            if needed > self.dedicated_threshold_bytes || needed > self.default_region_bytes {
                let page = page_size();
                let size = align_up(needed.max(page), page);
                match self.take_kept(needed) {
                    Some(id) => id,
                    None => {
                        self.reclaim_idle_to_fit(size);
                        self.create(size, true)?
                    }
                }
            } else {
                self.pick_or_create_standard_region(needed)?
            };
        Ok(self.writer(region_id, needed))
    }

    /// Whether so many bytes can be written behind `from` without exceeding the limit. A region that
    /// had to be kept counts only what was ever written there, and grows when it is used again.
    fn can_grow(&self, region: &PoolRegion, from: usize, needed: usize) -> bool {
        let more = region.uncounted(from, needed);
        more == 0 || self.total_bytes + more <= self.max_total_bytes
    }

    /// Whoever calls this has asked [`Self::can_grow`], or the region is new and counts completely.
    fn writer(&mut self, region_id: RegionId, needed: usize) -> BatchWriter<'_> {
        let region = self.regions.get_mut(&region_id).unwrap();
        let start = align_up(region.cursor, REGION_ALIGN);
        let limit = start + needed;
        let more = region.uncounted(start, needed);
        region.counted += more;
        self.total_bytes += more;
        BatchWriter {
            pool: self,
            region_id,
            start,
            pos: start,
            limit,
            committed: false,
        }
    }

    /// A new region, if this does not exceed the limit.
    fn create(&mut self, size: usize, dedicated: bool) -> Result<RegionId, RegionError> {
        if self.total_bytes + size > self.max_total_bytes || self.given_up.is_over() {
            return Err(RegionError::RegionFull);
        }
        let id = self.alloc_region_id();
        let region = PoolRegion::create(id, size, dedicated, false)?;
        self.total_bytes += region.counted;
        self.regions.insert(id, region);
        Ok(id)
    }

    /// The smallest empty region with enough room that had to be kept. It is used for nothing else
    /// until it is released.
    fn take_kept(&mut self, needed: usize) -> Option<RegionId> {
        let kept = (self.regions.values()).filter(|r| r.kept && r.is_reusable());
        let id = kept
            .filter(|r| r.size >= needed && self.can_grow(r, 0, needed))
            .min_by_key(|r| (r.size, r.id))?
            .id;
        let region = self.regions.get_mut(&id)?;
        region.cursor = 0;
        region.dedicated = true;
        if self.active_region == Some(id) {
            self.active_region = None;
        }
        Some(id)
    }

    /// Drop an empty region, or keep it for other batches if the app knows it and has been given too
    /// much already. Returns whether it is gone.
    ///
    /// A kept region can later hold rows that were read with other rights. Only this app knows it,
    /// and it was allowed to see everything that was ever in it.
    fn give_up(&mut self, id: RegionId) -> bool {
        let Some(region) = self.regions.get_mut(&id) else {
            return false;
        };
        if region.announced && !self.given_up.add(region.counted) {
            region.kept = true;
            region.dedicated = false;
            region.retired = false;
            region.cursor = 0;
            return false;
        }
        self.total_bytes -= region.counted;
        self.regions.remove(&id);
        if self.active_region == Some(id) {
            self.active_region = None;
        }
        true
    }

    /// The same for the next batch of a [`Lane`].
    pub fn begin_batch_in(
        &mut self,
        lane: &mut Lane,
        total_aligned_bytes: usize,
    ) -> Result<BatchWriter<'_>, RegionError> {
        let needed = align_up(total_aligned_bytes, REGION_ALIGN);
        if needed > self.max_total_bytes || (needed as u64) > MAX_REGION_BYTES {
            return Err(RegionError::TooLarge);
        }
        let fits = |r: &&PoolRegion| {
            !r.retired && r.available_from_cursor() >= needed && self.can_grow(r, r.cursor, needed)
        };
        let current = lane.region.and_then(|id| self.regions.get(&id));
        if let Some(region) = current.filter(fits) {
            let id = region.id;
            return Ok(self.writer(id, needed));
        }
        self.close_lane(lane);
        let region_id = match self.take_kept(needed) {
            Some(id) => id,
            None => {
                let page = page_size();
                let smallest = align_up(needed.max(page), page);
                let usual = self.default_region_bytes.max(smallest);
                self.reclaim_idle_to_fit(usual);
                // Rather a smaller region than none.
                let room = self.max_total_bytes.saturating_sub(self.total_bytes);
                let size = usual.min(room / page * page);
                if size < smallest {
                    return Err(RegionError::RegionFull);
                }
                self.create(size, true)?
            }
        };
        lane.region = Some(region_id);
        Ok(self.writer(region_id, needed))
    }

    /// Nothing more comes. The rest of its last region was never written, so it does not count.
    pub fn close_lane(&mut self, lane: &mut Lane) {
        let region = lane.region.take().and_then(|id| self.regions.get_mut(&id));
        if let Some(region) = region {
            let used = align_up(region.written, page_size()).min(region.counted);
            self.total_bytes -= region.counted - used;
            region.counted = used;
        }
    }

    /// Release completed batches reported by the app.
    ///
    /// Returns the IDs of any dedicated or retired regions that became empty and were unmapped.
    /// Standard non-retired regions become immediately reusable from offset 0 with zero new FDs.
    pub fn release(&mut self, released: &[BatchId]) -> Vec<RegionId> {
        let mut dropped = Vec::new();
        for &batch_id in released {
            let Some(region_id) = self.batch_to_region.remove(&batch_id) else {
                continue;
            };
            let should_drop = if let Some(region) = self.regions.get_mut(&region_id) {
                region.live_batches.remove(&batch_id);
                if region.live_batches.is_empty() {
                    if region.dedicated || region.retired {
                        true
                    } else {
                        // All batches in this standard region are gone -> reset for reuse!
                        region.cursor = 0;
                        false
                    }
                } else {
                    false
                }
            } else {
                false
            };
            if should_drop && self.give_up(region_id) {
                dropped.push(region_id);
            }
        }
        dropped
    }

    /// Mark all existing regions non-reusable (e.g. after a change of app rights).
    ///
    /// Empty regions are unmapped immediately; regions still holding live batches are unmapped as
    /// soon as their batches are released and are never written to again.
    pub fn retire_generation(&mut self) -> Vec<RegionId> {
        self.active_region = None;
        let mut dropped = Vec::new();
        let ids: Vec<RegionId> = self.regions.keys().copied().collect();
        for id in ids {
            let drop_now = if let Some(r) = self.regions.get_mut(&id) {
                r.retired = true;
                r.live_batches.is_empty()
            } else {
                false
            };
            if drop_now && self.give_up(id) {
                dropped.push(id);
            }
        }
        dropped
    }

    fn alloc_region_id(&mut self) -> RegionId {
        let id = RegionId(self.next_region_id);
        self.next_region_id = self.next_region_id.checked_add(1).expect("region ID wrap");
        id
    }

    fn alloc_batch_id(&mut self) -> BatchId {
        let id = BatchId(self.next_batch_id);
        self.next_batch_id = self.next_batch_id.checked_add(1).expect("batch ID wrap");
        id
    }

    fn reclaim_idle_to_fit(&mut self, needed_bytes: usize) {
        if self.total_bytes + needed_bytes <= self.max_total_bytes {
            return;
        }
        // Drop unannounced reserve regions first, then idle reusable regions.
        let mut candidates: Vec<(bool, RegionId)> = self
            .regions
            .values()
            .filter(|r| r.live_batches.is_empty())
            .map(|r| (r.announced, r.id))
            .collect();
        candidates.sort_by_key(|&(announced, id)| (announced, id));
        for (_, id) in candidates {
            if self.total_bytes + needed_bytes <= self.max_total_bytes {
                break;
            }
            let announced = self.regions.get(&id).is_some_and(|r| r.announced);
            if self.give_up(id) && announced {
                self.gone.push(id);
            }
        }
    }

    fn pick_or_create_standard_region(&mut self, needed: usize) -> Result<RegionId, RegionError> {
        // 1. Continue bump-allocating in the current active region if it fits.
        if let Some(active_id) = self.active_region
            && let Some(r) = self.regions.get(&active_id)
            && !r.retired
            && !r.dedicated
            && r.available_from_cursor() >= needed
            && self.can_grow(r, r.cursor, needed)
        {
            return Ok(active_id);
        }

        // 2. Reuse an already-announced empty region first (zero new FDs!).
        if let Some(reused_id) = self
            .regions
            .values()
            .filter(|r| r.is_reusable() && r.announced && r.size >= needed)
            .filter(|r| self.can_grow(r, 0, needed))
            .map(|r| r.id)
            .min()
        {
            self.regions.get_mut(&reused_id).unwrap().cursor = 0;
            self.active_region = Some(reused_id);
            return Ok(reused_id);
        }

        // 3. Promote a prepared unannounced reserve region if one exists.
        if let Some(reserve_id) = self
            .regions
            .values()
            .filter(|r| r.is_reusable() && !r.announced && r.size >= needed)
            .map(|r| r.id)
            .min()
        {
            self.regions.get_mut(&reserve_id).unwrap().cursor = 0;
            self.active_region = Some(reserve_id);
            return Ok(reserve_id);
        }

        // 4. Allocate a fresh 4 MiB region if within the 64 MiB cap.
        let id = self.create(self.default_region_bytes, false)?;
        self.active_region = Some(id);
        Ok(id)
    }
}

/// The app may still have all regions that it knows.
impl Drop for RegionPool {
    fn drop(&mut self) {
        let known = self.regions.values().filter(|r| r.announced);
        let bytes = known.map(|r| r.counted).sum();
        self.given_up.bytes.fetch_add(bytes, Ordering::Relaxed);
    }
}

/// Scoped writer for placing one or more 64-byte-aligned buffers of a single batch into a region.
pub struct BatchWriter<'a> {
    pool: &'a mut RegionPool,
    region_id: RegionId,
    start: usize,
    pos: usize,
    limit: usize,
    committed: bool,
}

impl<'a> BatchWriter<'a> {
    pub fn region_id(&self) -> RegionId {
        self.region_id
    }

    /// Reserve a 64-byte-aligned slice of `len` bytes inside the batch, zeroing any alignment
    /// padding, and return its descriptor plus writable slice.
    pub fn alloc_aligned(&mut self, len: usize) -> (BufferSlice, &mut [u8]) {
        let aligned = align_up(self.pos, REGION_ALIGN);
        let end = aligned
            .checked_add(len)
            .expect("batch writer offset overflow");
        assert!(
            end <= self.limit,
            "BatchWriter capacity exceeded: need {end}, limit {}",
            self.limit
        );
        let region = self.pool.regions.get_mut(&self.region_id).unwrap();
        // Zero any inter-buffer padding between `self.pos` and `aligned`.
        if aligned > self.pos {
            unsafe {
                ptr::write_bytes(region.ptr.as_ptr().add(self.pos), 0, aligned - self.pos);
            }
        }
        self.pos = end;
        let slice = BufferSlice {
            region: self.region_id,
            offset: aligned as u32,
            length: len as u32,
        };
        let buf = unsafe { std::slice::from_raw_parts_mut(region.ptr.as_ptr().add(aligned), len) };
        (slice, buf)
    }

    /// Reserve two consecutive 64-byte-aligned slices inside the batch (zeroing inter-buffer
    /// padding), allowing a single-pass writer to fill both simultaneously (e.g. `Utf8View` views
    /// + variadic bytes).
    pub fn alloc_pair_aligned(
        &mut self,
        len1: usize,
        len2: usize,
    ) -> (BufferSlice, &mut [u8], BufferSlice, &mut [u8]) {
        let aligned1 = align_up(self.pos, REGION_ALIGN);
        let end1 = aligned1
            .checked_add(len1)
            .expect("batch writer offset overflow");
        let aligned2 = align_up(end1, REGION_ALIGN);
        let end2 = aligned2
            .checked_add(len2)
            .expect("batch writer offset overflow");
        assert!(
            end2 <= self.limit,
            "BatchWriter capacity exceeded: need {end2}, limit {}",
            self.limit
        );
        let region = self.pool.regions.get_mut(&self.region_id).unwrap();
        let base = region.ptr.as_ptr();
        if aligned1 > self.pos {
            unsafe {
                ptr::write_bytes(base.add(self.pos), 0, aligned1 - self.pos);
            }
        }
        if aligned2 > end1 {
            unsafe {
                ptr::write_bytes(base.add(end1), 0, aligned2 - end1);
            }
        }
        self.pos = end2;
        let s1 = BufferSlice {
            region: self.region_id,
            offset: aligned1 as u32,
            length: len1 as u32,
        };
        let s2 = BufferSlice {
            region: self.region_id,
            offset: aligned2 as u32,
            length: len2 as u32,
        };
        // SAFETY: `[aligned1..end1)` and `[aligned2..end2)` are disjoint because `aligned2 >= end1`,
        // and both lie within `self.limit <= region.size`.
        let b1 = unsafe { std::slice::from_raw_parts_mut(base.add(aligned1), len1) };
        let b2 = unsafe { std::slice::from_raw_parts_mut(base.add(aligned2), len2) };
        (s1, b1, s2, b2)
    }

    /// Copy `data` into a 64-byte-aligned slot, zeroing any inter-buffer padding.
    pub fn write_aligned(&mut self, data: &[u8]) -> BufferSlice {
        let (slice, dst) = self.alloc_aligned(data.len());
        dst.copy_from_slice(data);
        slice
    }

    /// Commit the batch, advancing the region cursor and returning its `BatchId` plus an optional
    /// [`NewRegion`] announcement if the app has not yet received this region's descriptor.
    pub fn finish(mut self) -> Result<(BatchId, Option<NewRegion>), RegionError> {
        let batch_id = self.pool.alloc_batch_id();
        let region = self.pool.regions.get_mut(&self.region_id).unwrap();

        // Zero trailing padding up to the next 64-byte boundary.
        let end_aligned = align_up(self.pos, REGION_ALIGN).min(region.size);
        if end_aligned > self.pos {
            unsafe {
                ptr::write_bytes(region.ptr.as_ptr().add(self.pos), 0, end_aligned - self.pos);
            }
        }
        // Also zero any unused gap between previous cursor and `self.start`.
        if self.start > region.cursor {
            unsafe {
                ptr::write_bytes(
                    region.ptr.as_ptr().add(region.cursor),
                    0,
                    self.start - region.cursor,
                );
            }
        }

        let announcement = if !region.announced {
            let fd = region.clone_region_fd()?;
            let size = region.size as u64;
            region.announced = true;
            Some(NewRegion {
                id: self.region_id,
                fd,
                size,
            })
        } else {
            None
        };

        region.cursor = end_aligned;
        region.written = region.written.max(end_aligned);
        region.live_batches.insert(batch_id);
        self.pool.batch_to_region.insert(batch_id, self.region_id);
        self.committed = true;
        Ok((batch_id, announcement))
    }
}

impl Drop for BatchWriter<'_> {
    fn drop(&mut self) {
        if !self.committed {
            // What was written before the error stays counted.
            if let Some(region) = self.pool.regions.get_mut(&self.region_id) {
                region.written = region.written.max(self.pos);
                let announced = region.announced;
                if region.dedicated
                    && region.live_batches.is_empty()
                    && self.pool.give_up(self.region_id)
                    && announced
                {
                    self.pool.gone.push(self.region_id);
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Receiver / app side: MappedRegion & RegionMap
// ---------------------------------------------------------------------------

/// Read-only `mmap` of a sealed shared-memory region held via `Arc<MappedRegion>`.
pub struct MappedRegion {
    id: RegionId,
    ptr: NonNull<u8>,
    len: usize,
}

// SAFETY: The kernel enforces read-only immutability for the app via `F_SEAL_FUTURE_WRITE`, and
// published batches are never modified by the store while live.
unsafe impl Send for MappedRegion {}
unsafe impl Sync for MappedRegion {}
impl RefUnwindSafe for MappedRegion {}

impl fmt::Debug for MappedRegion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MappedRegion")
            .field("id", &self.id)
            .field("ptr", &self.ptr)
            .field("len", &self.len)
            .finish()
    }
}

impl MappedRegion {
    /// Validate seals and size, then map `PROT_READ` into this process.
    ///
    /// Uses only `fcntl(F_GET_SEALS)` and `mmap`, both inside the 54-call app sandbox allowlist.
    pub fn map(
        id: RegionId,
        fd: RegionFd,
        expected_size: u64,
        populate: bool,
    ) -> Result<Self, RegionError> {
        if fd.size() != expected_size {
            return Err(RegionError::SizeMismatch {
                expected: expected_size,
                actual: fd.size(),
            });
        }
        // Re-verify all four seals defensively (D4).
        let seals = get_seals(fd.as_fd())?;
        if (seals & REGION_REQUIRED_SEALS) != REGION_REQUIRED_SEALS {
            return Err(RegionError::InvalidHandle(HandleError::MissingSeals {
                required: REGION_REQUIRED_SEALS,
                actual: seals,
            }));
        }
        let len = usize::try_from(expected_size).map_err(|_| RegionError::TooLarge)?;
        let flags = if populate {
            libc::MAP_SHARED | libc::MAP_POPULATE
        } else {
            libc::MAP_SHARED
        };
        let raw_ptr = unsafe {
            libc::mmap(
                ptr::null_mut(),
                len,
                libc::PROT_READ,
                flags,
                fd.as_fd().as_raw_fd(),
                0,
            )
        };
        if raw_ptr == libc::MAP_FAILED {
            return Err(RegionError::Io(io::Error::last_os_error()));
        }
        let ptr = NonNull::new(raw_ptr.cast::<u8>()).expect("mmap returned non-null");
        // `fd` drops here and closes; the kernel VMA keeps the mapping alive until `munmap`.
        Ok(Self { id, ptr, len })
    }

    pub fn id(&self) -> RegionId {
        self.id
    }

    pub fn base_ptr(&self) -> NonNull<u8> {
        self.ptr
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn as_slice(&self) -> &[u8] {
        unsafe { std::slice::from_raw_parts(self.ptr.as_ptr(), self.len) }
    }

    /// Check whether a raw byte slice `[ptr..ptr+len)` resides directly inside this mapping.
    pub fn contains_ptr(&self, ptr: *const u8, len: usize) -> bool {
        let base = self.ptr.as_ptr() as usize;
        let end = base + self.len;
        let p = ptr as usize;
        match p.checked_add(len) {
            Some(p_end) => p >= base && p_end <= end,
            None => false,
        }
    }
}

impl Drop for MappedRegion {
    fn drop(&mut self) {
        unsafe {
            libc::munmap(self.ptr.as_ptr().cast(), self.len);
        }
    }
}

/// Borrowed slice backed by an `Arc<MappedRegion>` so the mapping stays alive until dropped.
#[derive(Clone, Debug)]
pub struct RegionSlice {
    region: Arc<MappedRegion>,
    offset: usize,
    length: usize,
}

impl RegionSlice {
    pub fn region(&self) -> &Arc<MappedRegion> {
        &self.region
    }

    pub fn offset(&self) -> usize {
        self.offset
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.region.as_slice()[self.offset..self.offset + self.length]
    }
}

impl Deref for RegionSlice {
    type Target = [u8];

    fn deref(&self) -> &Self::Target {
        self.as_bytes()
    }
}

/// App-side registry of mapped read-only regions and released `BatchId`s waiting to be reported.
#[derive(Default)]
pub struct RegionMap {
    regions: HashMap<RegionId, Arc<MappedRegion>>,
    released: Vec<BatchId>,
}

impl RegionMap {
    pub fn new() -> Self {
        Self::default()
    }

    /// Validate and map a newly announced region using `MAP_POPULATE`.
    pub fn insert(
        &mut self,
        id: RegionId,
        fd: RegionFd,
        expected_size: u64,
    ) -> Result<Arc<MappedRegion>, RegionError> {
        self.insert_with_populate(id, fd, expected_size, true)
    }

    /// Validate and map a region with explicit control over `MAP_POPULATE`.
    pub fn insert_with_populate(
        &mut self,
        id: RegionId,
        fd: RegionFd,
        expected_size: u64,
        populate: bool,
    ) -> Result<Arc<MappedRegion>, RegionError> {
        let mapped = Arc::new(MappedRegion::map(id, fd, expected_size, populate)?);
        self.regions.insert(id, Arc::clone(&mapped));
        Ok(mapped)
    }

    pub fn get(&self, id: RegionId) -> Option<&Arc<MappedRegion>> {
        self.regions.get(&id)
    }

    pub fn remove(&mut self, id: RegionId) -> Option<Arc<MappedRegion>> {
        self.regions.remove(&id)
    }

    pub fn len(&self) -> usize {
        self.regions.len()
    }

    pub fn is_empty(&self) -> bool {
        self.regions.is_empty()
    }

    /// Validate alignment and bounds, returning a zero-copy [`RegionSlice`].
    pub fn slice(
        &self,
        region: RegionId,
        offset: u32,
        length: u32,
    ) -> Result<RegionSlice, RegionError> {
        let mapped = self
            .regions
            .get(&region)
            .ok_or(RegionError::UnknownRegion(region))?;
        if !(offset as usize).is_multiple_of(REGION_ALIGN) {
            return Err(RegionError::UnalignedOffset(offset));
        }
        let off = offset as usize;
        let len = length as usize;
        let end = off.checked_add(len).ok_or(RegionError::OutOfBounds {
            offset,
            length,
            region_len: mapped.len(),
        })?;
        if end > mapped.len() {
            return Err(RegionError::OutOfBounds {
                offset,
                length,
                region_len: mapped.len(),
            });
        }
        Ok(RegionSlice {
            region: Arc::clone(mapped),
            offset: off,
            length: len,
        })
    }

    /// Record a `BatchId` as no longer needed so it can be sent back on the next `Take`.
    pub fn record_release(&mut self, batch: BatchId) {
        self.released.push(batch);
    }

    /// Drain all recorded released `BatchId`s.
    pub fn take_released(&mut self) -> Vec<BatchId> {
        std::mem::take(&mut self.released)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame::FrameHeader;
    use crate::socket::{ChannelPair, RecvOutcome};

    #[test]
    fn a_lane_has_regions_of_its_own_and_counts_only_what_it_uses() {
        const KIB: usize = 1024;
        let mut pool = RegionPool::with_limits(64 * KIB, 32 * KIB, 256 * KIB);
        let write = |pool: &mut RegionPool, lane: Option<&mut Lane>, bytes: usize| {
            let mut writer = match lane {
                Some(lane) => pool.begin_batch_in(lane, bytes)?,
                None => pool.begin_batch(bytes)?,
            };
            let slice = writer.write_aligned(&vec![1; bytes]);
            writer.finish().map(|(batch, _)| (batch, slice.region))
        };
        let (_, shared) = write(&mut pool, None, KIB).unwrap();
        let mut lane = Lane::default();
        let (one, first) = write(&mut pool, Some(&mut lane), 40 * KIB).unwrap();
        let (two, same) = write(&mut pool, Some(&mut lane), 20 * KIB).unwrap();
        let (three, second) = write(&mut pool, Some(&mut lane), 10 * KIB).unwrap();
        assert!(first == same && first != second && first != shared && second != shared);
        // The first one ended at 60 KiB, and the second one is still open.
        assert_eq!(pool.total_bytes(), (64 + 60 + 64) * KIB);
        pool.close_lane(&mut lane);
        assert_eq!(pool.total_bytes(), (64 + 60 + 12) * KIB);
        // Nobody else writes into them.
        assert_eq!(write(&mut pool, None, KIB).unwrap().1, shared);

        // Whoever shares a batch releases it too.
        let again = pool.share(two).unwrap();
        assert!(pool.release(&[one, two, two]).is_empty());
        assert_eq!(pool.release(&[again]), [first]);
        assert_eq!(pool.share(two), None);
        assert_eq!(pool.release(&[three]), [second]);
        assert_eq!(pool.total_bytes(), 64 * KIB);

        // If there is little room, a region is smaller.
        pool.set_max_total_bytes(100 * KIB);
        let (_, small) = write(&mut pool, Some(&mut lane), 30 * KIB).unwrap();
        assert_eq!(pool.total_bytes(), 100 * KIB);
        let full = write(&mut pool, Some(&mut lane), 30 * KIB);
        assert!(matches!(full, Err(RegionError::RegionFull)));
        assert_eq!(pool.region_raw_bytes(small).unwrap().len(), 36 * KIB);
        assert_eq!(pool.total_bytes(), 96 * KIB);
    }

    #[test]
    fn region_reuses_without_new_fds_and_never_reuses_while_batch_live() {
        // Use 64 KiB regions with 128 KiB cap for fast deterministic testing.
        let mut pool = RegionPool::with_limits(64 * 1024, 32 * 1024, 128 * 1024);
        let mut map = RegionMap::new();

        // Write batch 1 (24 KiB) -> creates & announces region 1.
        let (b1, ann1, s1) = {
            let mut w = pool.begin_batch(24 * 1024).unwrap();
            let s = w.write_aligned(&vec![0x11; 24 * 1024]);
            let (b, ann) = w.finish().unwrap();
            (b, ann, s)
        };
        let ann1 = ann1.expect("first batch announces region");
        let reg1 = ann1.id;
        map.insert(ann1.id, ann1.fd, ann1.size).unwrap();
        assert_eq!(s1.offset, 0);

        // Write batch 2 (24 KiB) -> fits in same region 1, zero new FDs!
        let (b2, ann2, s2) = {
            let mut w = pool.begin_batch(24 * 1024).unwrap();
            let s = w.write_aligned(&vec![0x22; 24 * 1024]);
            let (b, ann) = w.finish().unwrap();
            (b, ann, s)
        };
        assert!(ann2.is_none());
        assert_eq!(s2.region, reg1);
        assert_eq!(s2.offset, 24 * 1024);

        // Release b1 ONLY; b2 is STILL live so region 1 MUST NOT be reused from offset 0!
        assert!(pool.release(&[b1]).is_empty());
        let (b3, ann3, _s3) = {
            let mut w = pool.begin_batch(24 * 1024).unwrap();
            let s = w.write_aligned(&vec![0x33; 24 * 1024]);
            let (b, ann) = w.finish().unwrap();
            (b, ann, s)
        };
        // Doesn't fit after 48 KiB in 64 KiB region 1, so moves to reserve region 2!
        let ann3 = ann3.expect("second region announced");
        assert_ne!(ann3.id, reg1);
        map.insert(ann3.id, ann3.fd, ann3.size).unwrap();
        // Verify b2's bytes in region 1 are STILL intact!
        assert!(
            map.slice(s2.region, s2.offset, s2.length)
                .unwrap()
                .iter()
                .all(|&b| b == 0x22)
        );

        // Now release b2 -> region 1 is completely empty and becomes reusable!
        assert!(pool.release(&[b2]).is_empty());
        // Write batch 4 (30 KiB): doesn't fit in region 2? 24 + 30 = 54 <= 64 -> fits in region 2.
        // Release b3 as well, then allocate 40 KiB -> reuses an already-announced region with NO new FD!
        let (b4, ann4, _) = {
            let mut w = pool.begin_batch(30 * 1024).unwrap();
            let s = w.write_aligned(&vec![0x44; 30 * 1024]);
            let (b, ann) = w.finish().unwrap();
            (b, ann, s)
        };
        assert!(ann4.is_none());

        // Now region 2 has 54 KiB used; next 24 KiB MUST reuse region 1 from offset 0 with NO new FD!
        let (b5, ann5, s5) = {
            let mut w = pool.begin_batch(24 * 1024).unwrap();
            let s = w.write_aligned(&vec![0x55; 24 * 1024]);
            let (b, ann) = w.finish().unwrap();
            (b, ann, s)
        };
        assert!(ann5.is_none(), "reusing region 1 must not create a new FD");
        assert_eq!(s5.region, reg1);
        assert_eq!(s5.offset, 0);
        assert!(
            map.slice(s5.region, s5.offset, s5.length)
                .unwrap()
                .iter()
                .all(|&b| b == 0x55)
        );
        let _ = (b3, b4, b5);
    }

    #[test]
    fn pool_cap_returns_region_full_and_retire_never_reuses_old_regions() {
        // 64 MiB cap with 4 MiB default regions.
        let mut pool = RegionPool::new();
        let mut regions_seen = HashSet::new();
        let mut batches = Vec::new();

        // Fill up to 64 MiB by writing 2 MiB dedicated batches (32 * 2 MiB = 64 MiB).
        for _ in 0..32 {
            let mut w = pool.begin_batch(2 * 1024 * 1024).unwrap();
            let s = w.write_aligned(&[0xaa; 128]);
            let (b, ann) = w.finish().unwrap();
            assert!(ann.is_some());
            regions_seen.insert(s.region);
            batches.push(b);
        }
        assert_eq!(pool.total_bytes(), 64 * 1024 * 1024);

        // Next batch MUST fail with RegionFull instead of blocking or growing past 64 MiB.
        assert!(matches!(
            pool.begin_batch(64 * 1024),
            Err(RegionError::RegionFull)
        ));

        // Releasing all dedicated regions frees all 64 MiB immediately.
        let dropped = pool.release(&batches);
        assert_eq!(dropped.len(), 32);
        assert_eq!(pool.total_bytes(), 0);

        // Standard region allocation, then retire_generation() must NEVER reuse old regions.
        let mut w = pool.begin_batch(4096).unwrap();
        let s_old = w.write_aligned(&[1u8; 64]);
        let (b_old, _) = w.finish().unwrap();
        pool.release(&[b_old]);
        let dropped_retired = pool.retire_generation();
        assert!(dropped_retired.contains(&s_old.region));

        let mut w2 = pool.begin_batch(4096).unwrap();
        let s_new = w2.write_aligned(&[2u8; 64]);
        let (_, ann_new) = w2.finish().unwrap();
        assert_ne!(s_new.region, s_old.region);
        assert!(ann_new.is_some());
    }

    #[test]
    fn hostile_app_cannot_write_resize_punch_or_mprotect_received_region() {
        let mut pool = RegionPool::with_limits(64 * 1024, 32 * 1024, 256 * 1024);
        let mut w = pool.begin_batch(1024).unwrap();
        let s = w.write_aligned(b"trusted store bytes");
        let (_bid, ann) = w.finish().unwrap();
        let ann = ann.unwrap();

        // Send the region FD over a real service-to-app SOCK_SEQPACKET socket.
        let (srv, app) = ChannelPair::service_to_app().unwrap();
        srv.send_frame(
            FrameHeader::event(0, 1),
            &[0],
            &[ann.fd.as_fd().as_raw_fd()],
        )
        .unwrap();
        drop(ann.fd);

        let RecvOutcome::Frame(frame) = app.recv_frame().unwrap() else {
            panic!("expected frame");
        };
        let mut hs = frame.handles;
        let received = RegionFd::from_received(hs.take(0).unwrap()).unwrap();
        let fd = received.as_fd().as_raw_fd();

        // 1. pwrite must fail with EPERM.
        let rc = unsafe { libc::pwrite(fd, b"evil".as_ptr().cast(), 4, 0) };
        assert_eq!(rc, -1);
        assert_eq!(io::Error::last_os_error().raw_os_error(), Some(libc::EPERM));

        // 2. ftruncate must fail with EPERM.
        let rc = unsafe { libc::ftruncate(fd, 4096) };
        assert_eq!(rc, -1);
        assert_eq!(io::Error::last_os_error().raw_os_error(), Some(libc::EPERM));

        // 3. fallocate(PUNCH_HOLE) must fail with EPERM.
        let rc = unsafe {
            libc::fallocate(
                fd,
                libc::FALLOC_FL_PUNCH_HOLE | libc::FALLOC_FL_KEEP_SIZE,
                0,
                4096,
            )
        };
        assert_eq!(rc, -1);
        assert_eq!(io::Error::last_os_error().raw_os_error(), Some(libc::EPERM));

        // 4. mmap(PROT_WRITE, MAP_SHARED) must fail with EPERM / EACCES.
        let ptr = unsafe {
            libc::mmap(
                ptr::null_mut(),
                ann.size as usize,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED,
                fd,
                0,
            )
        };
        assert_eq!(ptr, libc::MAP_FAILED);

        // 5. Map PROT_READ succeeds, then mprotect(PROT_WRITE) must fail.
        let mapped = MappedRegion::map(ann.id, received, ann.size, true).unwrap();
        let rc = unsafe {
            libc::mprotect(
                mapped.base_ptr().as_ptr().cast(),
                mapped.len(),
                libc::PROT_READ | libc::PROT_WRITE,
            )
        };
        assert_eq!(rc, -1);

        // 6. Store's prior writable mapping STILL works and app sees new batches!
        let mut w2 = pool.begin_batch(1024).unwrap();
        let s2 = w2.write_aligned(b"second store batch");
        let (_b2, ann2) = w2.finish().unwrap();
        assert!(ann2.is_none());
        assert_eq!(
            &mapped.as_slice()[s.offset as usize..s.offset as usize + s.length as usize],
            b"trusted store bytes"
        );
        assert_eq!(
            &mapped.as_slice()[s2.offset as usize..s2.offset as usize + s2.length as usize],
            b"second store batch"
        );
    }

    /// Writes a batch, and returns its number and the region if it is new.
    fn put(
        pool: &mut RegionPool,
        lane: Option<&mut Lane>,
        bytes: usize,
    ) -> Result<(BatchId, Option<NewRegion>), RegionError> {
        let mut writer = match lane {
            Some(lane) => pool.begin_batch_in(lane, bytes)?,
            None => pool.begin_batch(bytes)?,
        };
        writer.write_aligned(&vec![7; bytes]);
        writer.finish()
    }

    #[test]
    fn reporting_everything_as_released_does_not_get_more_memory() {
        const MIB: usize = 1 << 20;
        let given_up = Arc::new(GivenUp::with_limit(32 * MIB));
        let mut all = 0;
        let mut gone = 0;
        for channel in 0..4 {
            let mut pool = RegionPool::new().sharing(Arc::clone(&given_up));
            for round in 0..100 {
                let mut lane = Lane::default();
                let mut batches = Vec::new();
                // Small batches, large ones, and those of a snapshot.
                for (is_in_lane, bytes) in
                    [(false, 1000), (false, 2 * MIB), (true, MIB), (true, MIB)]
                {
                    let lane = is_in_lane.then_some(&mut lane);
                    match put(&mut pool, lane, bytes) {
                        Ok((batch, new)) => {
                            all += new.map_or(0, |region| region.size as usize);
                            batches.push(batch);
                        }
                        // Only after the app has closed channels with too much.
                        Err(RegionError::RegionFull) => assert!(channel > 0),
                        Err(error) => panic!("{error}"),
                    }
                }
                pool.close_lane(&mut lane);
                assert!(channel > 0 || batches.len() == 4, "round {round}");
                if round % 7 == 0 {
                    gone += pool.retire_generation().len();
                }
                gone += pool.release(&batches).len();
                assert!(pool.total_bytes() <= MAX_POOL_BYTES);
                let counted = pool.regions.values().map(|r| r.counted).sum::<usize>();
                assert_eq!(pool.total_bytes(), counted);
            }
        }
        // The hostile app still has all of them. Empty pages of a region count here as well.
        assert!(
            all <= 2 * 32 * MIB + MAX_POOL_BYTES,
            "{all} bytes in regions"
        );
        assert!(gone > 0);
    }

    /// A kept region counts only what was written there, and its rest must not go around the limit.
    #[test]
    fn kept_regions_cannot_grow_beyond_the_limit() {
        const MIB: usize = 1 << 20;
        for in_lanes in [true, false] {
            let mut pool = RegionPool::new().sharing(Arc::new(GivenUp::with_limit(0)));
            let mut small = Vec::new();
            for _ in 0..40 {
                let mut lane = Lane::default();
                small.push(put(&mut pool, Some(&mut lane), 1000).unwrap().0);
                pool.close_lane(&mut lane);
            }
            assert!(pool.release(&small).is_empty());
            assert_eq!(pool.total_bytes(), 40 * page_size());

            // Nothing of it is released.
            let (mut lanes, mut large) = (Vec::new(), Vec::new());
            let full = loop {
                assert!(large.len() < 1000, "{} bytes", pool.total_bytes());
                let mut lane = Lane::default();
                // The second one goes into the same region.
                for _ in 0..2 {
                    match put(&mut pool, in_lanes.then_some(&mut lane), MIB) {
                        Ok((batch, _)) => large.push(batch),
                        Err(error) => lanes.push(Err(error)),
                    }
                    assert!(pool.total_bytes() <= MAX_POOL_BYTES);
                }
                if let Some(Err(error)) = lanes.pop() {
                    break error;
                }
                lanes.push(Ok(lane));
            };
            assert!(matches!(full, RegionError::RegionFull), "{full}");
            // All that the limit allows was there.
            assert!(large.len() >= 50, "{} batches", large.len());
            let counted = pool.regions.values().map(|r| r.counted).sum::<usize>();
            assert_eq!(pool.total_bytes(), counted);

            for lane in lanes.iter_mut().flatten() {
                pool.close_lane(lane);
            }
            pool.release(&large);
            assert!(put(&mut pool, None, MIB).is_ok());
        }
    }

    #[test]
    fn a_kept_region_serves_all_kinds_of_batches() {
        const MIB: usize = 1 << 20;
        // Everything must be kept.
        let given_up = Arc::new(GivenUp::with_limit(0));
        let mut pool = RegionPool::new().sharing(given_up);
        let mut lane = Lane::default();
        let (first, new) = put(&mut pool, Some(&mut lane), MIB + 5).unwrap();
        let region = new.unwrap().id;
        pool.close_lane(&mut lane);
        // The rest of it is not counted until somebody writes there.
        assert!(pool.total_bytes() < MIB + 10_000);
        assert!(pool.release(&[first]).is_empty());

        let (large, new) = put(&mut pool, None, 3 * MIB).unwrap();
        assert!(new.is_none());
        assert_eq!(pool.total_bytes(), 3 * MIB);
        // While it is in use, nothing else gets into it.
        let (small, new) = put(&mut pool, None, 100).unwrap();
        assert_ne!(new.unwrap().id, region);
        assert!(pool.release(&[large, small]).is_empty());

        // An error in the middle of a batch leaves it usable.
        drop(pool.begin_batch(2 * MIB).unwrap());
        let (again, new) = put(&mut pool, Some(&mut lane), 2 * MIB).unwrap();
        assert!(new.is_none());
        pool.close_lane(&mut lane);
        // Its pages stay, also if less of it is used now.
        assert_eq!(pool.total_bytes(), 3 * MIB + DEFAULT_REGION_BYTES);
        assert!(pool.retire_generation().is_empty());
        assert!(pool.release(&[again]).is_empty());
        assert_eq!((pool.region_count(), pool.live_batch_count()), (2, 0));
    }
}
