//! Safe one-pass package unpacking into read-only `apps/<hash>/` directories.
//!
//! Unpacking follows Phase C of the broker B2 plan:
//! 1. Create `apps/.staging-<random>` (`0700`) on the same filesystem as `apps/` (`0700`).
//! 2. Walk every directory component one-by-one with `mkdirat` +
//!    `openat(..., O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC)` and create leaf files with
//!    `openat(..., O_CREAT | O_EXCL | O_NOFOLLOW | O_WRONLY | O_CLOEXEC)` relative to the
//!    immediate parent directory FD.
//! 3. Stream verified entry bytes directly from [`PackageReader::stream_entries`]. Any error
//!    removes the entire staging tree (even after partial `fchmod`).
//! 4. Set deterministic modes via `fchmod` (`0555` for `bin/app`, `0444` for all other files,
//!    `0555` for directories bottom-up with the staging root last) and batch-sync files
//!    (`fdatasync`) and directories (`fsync`).
//! 5. On commit, rename the staging directory to `apps/<hash>` (deleting staging if `EEXIST` or
//!    `ENOTEMPTY`, since `apps/<hash>` already has identical contents by construction) and `fsync`
//!    `apps/`.
//! 6. Provide [`remove_readonly_tree`] and [`cleanup_apps_dir`] to delete read-only `0555`/`0444`
//!    directory trees without ever following symlinks.

use std::cmp::Reverse;
use std::collections::{BTreeSet, HashSet};
use std::ffi::{CStr, CString};
use std::fs::File;
use std::io::{self, Read};
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::index::{Entry, PackageLimits};
use crate::path::{BIN_APP_PATH, MANIFEST_PATH, PathError, validate_path};
use crate::verify::{EntrySink, PackageReader, VerifiedHeader};
use crate::{PackageError, format_hex_32};

/// Directory permissions for `apps/` and active `.staging-*` directories during unpacking.
pub const WRITABLE_DIR_MODE: u32 = 0o700;

/// Final read-only permissions for unpacked directories and `bin/app`.
pub const READONLY_EXEC_MODE: u32 = 0o555;

/// Final read-only permissions for all non-executable unpacked files.
pub const READONLY_FILE_MODE: u32 = 0o444;

/// Initial creation permissions for files while streaming into staging (before final `fchmod`).
const STAGING_FILE_CREATE_MODE: u32 = 0o600;

/// Filename prefix for temporary staging directories inside `apps/`.
pub const STAGING_PREFIX: &str = ".staging-";

/// Maximum number of open file descriptors retained for direct `fdatasync` before closing
/// overflow descriptors (after `fchmod` + async writeback hint) and re-opening them by verified
/// `(dev, ino)` at finalize time.
///
/// Keeps descriptor usage safely below `RLIMIT_NOFILE = 1024` even for 20,000-entry packages while
/// still deferring all `fdatasync` barriers until every file has been written.
pub const DEFAULT_MAX_OPEN_SYNC_FDS: usize = 256;

/// Random byte length for `.staging-<hex>` directory names (128 bits = 32 hex chars).
const STAGING_RANDOM_BYTES: usize = 16;

/// Number of `EEXIST` retries when generating a random staging directory name.
const STAGING_CREATE_RETRIES: usize = 8;

/// Final POSIX mode assigned to a regular file inside an unpacked package.
#[must_use]
pub fn entry_mode(rel_path: &str) -> u32 {
    if rel_path == BIN_APP_PATH {
        READONLY_EXEC_MODE
    } else {
        READONLY_FILE_MODE
    }
}

/// Wall-clock timings captured while unpacking a package into staging.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct UnpackTimings {
    /// Time spent verifying hashes and streaming entry bytes into staging files.
    pub verify_and_write: Duration,
    /// Time spent setting final read-only modes via `fchmod` on files.
    pub chmod_files: Duration,
    /// Time spent batch-syncing files (`fdatasync`) and finalizing/syncing directories (`fchmod` + `fsync`).
    pub sync: Duration,
}

/// Summary returned by [`cleanup_apps_dir`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CleanupReport {
    /// Number of leftover `.staging-*` entries removed.
    pub removed_staging: usize,
    /// Number of unreferenced package directories (or stray entries) removed.
    pub removed_packages: usize,
}

/// A verified, read-only package unpacked into `apps/.staging-<random>/` awaiting commit or decline.
///
/// Dropping a [`StagedPackage`] without calling [`commit`](Self::commit) automatically deletes the
/// staging directory via [`remove_readonly_tree`].
#[derive(Debug)]
pub struct StagedPackage {
    apps_dir: PathBuf,
    staging_name: String,
    staging_path: PathBuf,
    header: VerifiedHeader,
    timings: UnpackTimings,
    active: bool,
}

impl StagedPackage {
    /// Verified package index, hash, and `manifest.toml` bytes.
    pub fn header(&self) -> &VerifiedHeader {
        &self.header
    }

    /// Parent `apps/` directory on the same filesystem as the staging directory.
    pub fn apps_dir(&self) -> &Path {
        &self.apps_dir
    }

    /// Name of the staging folder inside `apps/` (e.g. `.staging-<hex>`).
    pub fn staging_name(&self) -> &str {
        &self.staging_name
    }

    /// Full path to the read-only staging folder (`apps/.staging-<random>`).
    pub fn staging_dir(&self) -> &Path {
        &self.staging_path
    }

    /// Lowercase hex `BLAKE3(index_bytes)`, used as the final `apps/<hash>` folder name.
    pub fn index_hash_hex(&self) -> String {
        self.header.index_hash_hex()
    }

    /// Destination path `apps/<hash>` where [`commit`](Self::commit) will install this package.
    pub fn target_dir(&self) -> PathBuf {
        self.apps_dir.join(self.index_hash_hex())
    }

    /// Timings recorded while verifying, unpacking, setting modes, and syncing this package.
    pub fn timings(&self) -> UnpackTimings {
        self.timings
    }

    /// Open a regular file inside the staging folder component-wise with `O_RDONLY | O_NOFOLLOW | O_CLOEXEC`.
    pub fn open_file(&self, rel_path: &str) -> Result<File, PackageError> {
        open_package_file_nofollow(&self.staging_path, rel_path)
    }

    /// Atomically move `apps/.staging-<random>` to `apps/<hash>` and `fsync` `apps/`.
    ///
    /// If `renameat` fails with `EEXIST` or `ENOTEMPTY`, `apps/<hash>` already exists with
    /// identical contents by construction (`BLAKE3(index_bytes)`), so the staging folder is removed
    /// and `apps/` is `fsync`ed. On any other failure, the staging folder is cleaned up before
    /// returning the error.
    pub fn commit(mut self) -> Result<InstalledPackage, PackageError> {
        let apps_fd = open_dir_nofollow(&self.apps_dir)?;
        let c_staging = CString::new(self.staging_name.as_str()).map_err(|_| {
            PackageError::Io(io::Error::new(
                io::ErrorKind::InvalidInput,
                "staging directory name contains NUL",
            ))
        })?;
        let target_name = self.header.index_hash_hex();
        let c_target = CString::new(target_name.as_str()).map_err(|_| {
            PackageError::Io(io::Error::new(
                io::ErrorKind::InvalidInput,
                "target hash name contains NUL",
            ))
        })?;

        // SAFETY: `apps_fd` is a valid directory FD and both names are valid C strings.
        let rc = unsafe {
            libc::renameat(
                apps_fd.as_raw_fd(),
                c_staging.as_ptr(),
                apps_fd.as_raw_fd(),
                c_target.as_ptr(),
            )
        };

        if rc == 0 {
            self.active = false;
            fsync_retry(apps_fd.as_fd())?;
            return Ok(InstalledPackage {
                path: self.apps_dir.join(target_name),
                header: self.header.clone(),
                timings: self.timings,
                already_existed: false,
            });
        }

        let err = io::Error::last_os_error();
        if matches!(
            err.raw_os_error(),
            Some(libc::EEXIST) | Some(libc::ENOTEMPTY)
        ) {
            let st = fstatat_nofollow(apps_fd.as_fd(), &c_target)?;
            if (st.st_mode & libc::S_IFMT) != libc::S_IFDIR {
                let _ = remove_readonly_tree_at(apps_fd.as_fd(), &c_staging);
                self.active = false;
                return Err(PackageError::Io(err));
            }
            remove_readonly_tree_at(apps_fd.as_fd(), &c_staging)?;
            self.active = false;
            fsync_retry(apps_fd.as_fd())?;
            return Ok(InstalledPackage {
                path: self.apps_dir.join(target_name),
                header: self.header.clone(),
                timings: self.timings,
                already_existed: true,
            });
        }

        let _ = remove_readonly_tree_at(apps_fd.as_fd(), &c_staging);
        self.active = false;
        Err(PackageError::Io(err))
    }

    /// Decline the staged package and delete its staging directory cleanly.
    pub fn decline(mut self) -> Result<(), PackageError> {
        self.active = false;
        remove_readonly_tree(&self.staging_path).map_err(PackageError::Io)
    }
}

impl Drop for StagedPackage {
    fn drop(&mut self) {
        if self.active {
            self.active = false;
            let _ = remove_readonly_tree(&self.staging_path);
        }
    }
}

/// Package installed at its final read-only `apps/<hash>/` location.
#[derive(Debug, Clone)]
pub struct InstalledPackage {
    pub path: PathBuf,
    pub header: VerifiedHeader,
    pub timings: UnpackTimings,
    /// `true` if `apps/<hash>/` was already present and the duplicate staging folder was removed.
    pub already_existed: bool,
}

impl InstalledPackage {
    /// Open a regular file inside `apps/<hash>/` component-wise with `O_RDONLY | O_NOFOLLOW | O_CLOEXEC`.
    pub fn open_file(&self, rel_path: &str) -> Result<File, PackageError> {
        open_package_file_nofollow(&self.path, rel_path)
    }
}

struct ActiveFile {
    path: String,
    fd: OwnedFd,
    dev: libc::dev_t,
    ino: libc::ino_t,
    mode: u32,
    expected_size: u64,
    written: u64,
}

struct PendingFile {
    fd: OwnedFd,
    mode: u32,
}

struct OverflowFile {
    path: String,
    dev: libc::dev_t,
    ino: libc::ino_t,
}

/// Low-level [`EntrySink`] that unpacks package entries into a staging directory FD using
/// component-wise `mkdirat` + `openat(..., O_NOFOLLOW)` and `O_CREAT | O_EXCL | O_NOFOLLOW`.
///
/// Most callers should use [`unpack_reader`] or [`unpack_file`], which manage staging directory
/// creation and automatic cleanup on error. `UnpackSink` is exposed directly so tests and custom
/// pipelines can drive the exact production unpacker on a staging directory FD.
pub struct UnpackSink {
    staging_fd: OwnedFd,
    max_open_sync_fds: usize,
    active: Option<ActiveFile>,
    pending_files: Vec<PendingFile>,
    overflow_files: Vec<OverflowFile>,
    dirs: BTreeSet<String>,
    symlink_hit: Option<String>,
    #[cfg(test)]
    fail_after_dir_chmods: Option<usize>,
}

impl UnpackSink {
    /// Create a new unpack sink targeting `staging_fd` with [`DEFAULT_MAX_OPEN_SYNC_FDS`].
    pub fn new(staging_fd: OwnedFd) -> Self {
        Self::with_max_open_sync_fds(staging_fd, DEFAULT_MAX_OPEN_SYNC_FDS)
    }

    /// Create a new unpack sink with an explicit cap on retained open file descriptors.
    pub fn with_max_open_sync_fds(staging_fd: OwnedFd, max_open_sync_fds: usize) -> Self {
        Self {
            staging_fd,
            max_open_sync_fds,
            active: None,
            pending_files: Vec::new(),
            overflow_files: Vec::new(),
            dirs: BTreeSet::new(),
            symlink_hit: None,
            #[cfg(test)]
            fail_after_dir_chmods: None,
        }
    }

    /// If an `openat(..., O_NOFOLLOW)` call refused a symbolic link, returns that relative path.
    pub fn symlink_hit(&self) -> Option<&str> {
        self.symlink_hit.as_deref()
    }

    /// Write entry 0 (`manifest.toml`) into the staging directory using the exact same
    /// `O_CREAT | O_EXCL | O_NOFOLLOW` creation path as every other entry.
    pub fn write_manifest(&mut self, manifest_bytes: &[u8]) -> io::Result<()> {
        let entry = Entry {
            path: MANIFEST_PATH.to_owned(),
            size: manifest_bytes.len() as u64,
            hash: [0u8; 32],
        };
        self.start_entry(&entry)?;
        if !manifest_bytes.is_empty() {
            self.write_chunk(manifest_bytes)?;
        }
        self.finish_entry(&entry)
    }

    /// Apply final read-only modes via `fchmod` (files first, then directories bottom-up with the
    /// staging root last) and batch-sync files (`fdatasync`) and directories (`fsync`).
    pub fn finalize(mut self) -> io::Result<UnpackTimings> {
        self.finalize_inner()
    }

    fn finalize_inner(&mut self) -> io::Result<UnpackTimings> {
        if self.active.is_some() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "cannot finalize unpack sink while an entry is still open",
            ));
        }

        let t_chmod = Instant::now();
        for pending in &self.pending_files {
            fchmod_retry(pending.fd.as_fd(), pending.mode)?;
        }
        let chmod_files = t_chmod.elapsed();

        let t_sync = Instant::now();

        // Hint async writeback for every buffered file before issuing `fdatasync` barriers so the
        // kernel/journal can coalesce writes across files.
        for pending in &self.pending_files {
            hint_async_writeback(pending.fd.as_fd());
        }
        for pending in self.pending_files.drain(..) {
            fdatasync_retry(pending.fd.as_fd())?;
        }

        // Sync overflow files (already `fchmod`'d and writeback-hinted when closed) by re-opening
        // component-wise with `O_NOFOLLOW` and verifying `(st_dev, st_ino)` matches creation.
        let overflow_files = std::mem::take(&mut self.overflow_files);
        for overflow in overflow_files {
            let fd = self.open_existing_file_nofollow(&overflow.path)?;
            let st = fstat_fd(fd.as_fd())?;
            if (st.st_mode & libc::S_IFMT) != libc::S_IFREG
                || st.st_dev != overflow.dev
                || st.st_ino != overflow.ino
            {
                return Err(io::Error::other(format!(
                    "staging file {:?} changed before fdatasync",
                    overflow.path
                )));
            }
            fdatasync_retry(fd.as_fd())?;
        }

        // Lock and sync subdirectories strictly bottom-up (deepest first), then staging root last.
        let mut subdirs: Vec<String> = self.dirs.iter().cloned().collect();
        subdirs.sort_by(|a, b| {
            let depth_a = a.bytes().filter(|&x| x == b'/').count();
            let depth_b = b.bytes().filter(|&x| x == b'/').count();
            Reverse(depth_a)
                .cmp(&Reverse(depth_b))
                .then_with(|| a.cmp(b))
        });

        #[cfg(test)]
        let mut chmodded_dirs = 0usize;

        for dir_rel in &subdirs {
            let dir_fd = self.open_existing_dir_nofollow(dir_rel)?;
            fchmod_retry(dir_fd.as_fd(), READONLY_EXEC_MODE)?;
            fsync_retry(dir_fd.as_fd())?;

            #[cfg(test)]
            {
                chmodded_dirs += 1;
                if self.fail_after_dir_chmods == Some(chmodded_dirs) {
                    return Err(io::Error::other(
                        "injected failure after partial dir fchmod",
                    ));
                }
            }
        }

        fchmod_retry(self.staging_fd.as_fd(), READONLY_EXEC_MODE)?;
        fsync_retry(self.staging_fd.as_fd())?;

        let sync = t_sync.elapsed();
        Ok(UnpackTimings {
            verify_and_write: Duration::ZERO,
            chmod_files,
            sync,
        })
    }

    fn ensure_parent_dir(&mut self, parents: &[&str]) -> io::Result<Option<OwnedFd>> {
        let mut cur: Option<OwnedFd> = None;
        let mut built = String::new();

        for &comp in parents {
            if !built.is_empty() {
                built.push('/');
            }
            built.push_str(comp);
            let c_comp = component_cstr(comp)?;
            let parent_fd = cur.as_ref().map_or(self.staging_fd.as_fd(), |f| f.as_fd());

            // SAFETY: `parent_fd` is a valid open directory FD and `c_comp` is NUL-terminated.
            let mk_rc = unsafe {
                libc::mkdirat(
                    parent_fd.as_raw_fd(),
                    c_comp.as_ptr(),
                    WRITABLE_DIR_MODE as libc::mode_t,
                )
            };
            let created = if mk_rc == 0 {
                true
            } else {
                let err = io::Error::last_os_error();
                if err.raw_os_error() == Some(libc::EEXIST) {
                    false
                } else {
                    return Err(err);
                }
            };

            let child_fd = match openat_dir_nofollow_io(parent_fd, &c_comp) {
                Ok(fd) => fd,
                Err(e) => {
                    if e.raw_os_error() == Some(libc::ELOOP) {
                        self.symlink_hit = Some(built);
                    }
                    return Err(e);
                }
            };
            if created {
                fchmod_retry(child_fd.as_fd(), WRITABLE_DIR_MODE)?;
            }
            self.dirs.insert(built.clone());
            cur = Some(child_fd);
        }

        Ok(cur)
    }

    fn open_existing_dir_nofollow(&mut self, rel_dir: &str) -> io::Result<OwnedFd> {
        let mut cur: Option<OwnedFd> = None;
        let mut built = String::new();
        for comp in rel_dir.split('/') {
            if !built.is_empty() {
                built.push('/');
            }
            built.push_str(comp);
            let c_comp = component_cstr(comp)?;
            let parent_fd = cur.as_ref().map_or(self.staging_fd.as_fd(), |f| f.as_fd());
            let child_fd = match openat_dir_nofollow_io(parent_fd, &c_comp) {
                Ok(fd) => fd,
                Err(e) => {
                    if e.raw_os_error() == Some(libc::ELOOP) {
                        self.symlink_hit = Some(built);
                    }
                    return Err(e);
                }
            };
            cur = Some(child_fd);
        }
        cur.ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "empty directory path"))
    }

    fn open_existing_file_nofollow(&mut self, rel_path: &str) -> io::Result<OwnedFd> {
        let components: Vec<&str> = rel_path.split('/').collect();
        let (leaf, parents) = components
            .split_last()
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "empty file path"))?;

        let parent_owned = if parents.is_empty() {
            None
        } else {
            Some(self.open_existing_dir_nofollow(&parents.join("/"))?)
        };
        let parent_fd = parent_owned
            .as_ref()
            .map_or(self.staging_fd.as_fd(), |f| f.as_fd());
        let c_leaf = component_cstr(leaf)?;
        let flags = libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK;
        let fd = openat_retry(parent_fd, &c_leaf, flags, 0).map_err(|err| {
            if is_symlink_open_error(parent_fd, &c_leaf, &err) {
                self.symlink_hit = Some(rel_path.to_owned());
                io::Error::from_raw_os_error(libc::ELOOP)
            } else {
                err
            }
        })?;
        Ok(fd)
    }
}

impl EntrySink for UnpackSink {
    fn start_entry(&mut self, entry: &Entry) -> io::Result<()> {
        if self.active.is_some() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "previous entry was not finished",
            ));
        }
        validate_path(&entry.path).map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;

        let components: Vec<&str> = entry.path.split('/').collect();
        let (leaf, parents) = components
            .split_last()
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, PathError::Empty))?;

        let parent_owned = self.ensure_parent_dir(parents)?;
        let parent_fd = parent_owned
            .as_ref()
            .map_or(self.staging_fd.as_fd(), |f| f.as_fd());

        let c_leaf = component_cstr(leaf)?;
        let flags =
            libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW | libc::O_WRONLY | libc::O_CLOEXEC;
        let fd = match openat_retry(parent_fd, &c_leaf, flags, STAGING_FILE_CREATE_MODE) {
            Ok(fd) => fd,
            Err(err) => {
                if is_symlink_open_error(parent_fd, &c_leaf, &err) {
                    self.symlink_hit = Some(entry.path.clone());
                    return Err(io::Error::from_raw_os_error(libc::ELOOP));
                }
                return Err(err);
            }
        };

        let st = fstat_fd(fd.as_fd())?;
        if (st.st_mode & libc::S_IFMT) != libc::S_IFREG {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("created entry {:?} is not a regular file", entry.path),
            ));
        }

        self.active = Some(ActiveFile {
            path: entry.path.clone(),
            fd,
            dev: st.st_dev,
            ino: st.st_ino,
            mode: entry_mode(&entry.path),
            expected_size: entry.size,
            written: 0,
        });
        Ok(())
    }

    fn write_chunk(&mut self, chunk: &[u8]) -> io::Result<()> {
        let active = self.active.as_mut().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "write_chunk called without an active entry",
            )
        })?;
        write_all_fd(active.fd.as_fd(), chunk)?;
        active.written = active
            .written
            .checked_add(chunk.len() as u64)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "entry size overflow"))?;
        Ok(())
    }

    fn finish_entry(&mut self, entry: &Entry) -> io::Result<()> {
        let active = self.active.take().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "finish_entry called without an active entry",
            )
        })?;
        if active.path != entry.path || active.written != active.expected_size {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "entry {:?} size mismatch: wrote {}, expected {}",
                    active.path, active.written, active.expected_size
                ),
            ));
        }

        if self.pending_files.len() < self.max_open_sync_fds {
            self.pending_files.push(PendingFile {
                fd: active.fd,
                mode: active.mode,
            });
        } else {
            fchmod_retry(active.fd.as_fd(), active.mode)?;
            hint_async_writeback(active.fd.as_fd());
            drop(active.fd);
            self.overflow_files.push(OverflowFile {
                path: active.path,
                dev: active.dev,
                ino: active.ino,
            });
        }
        Ok(())
    }
}

/// Guard that removes `apps/<staging_name>` via [`remove_readonly_tree_at`] unless disarmed.
struct StagingCleanupGuard<'a> {
    apps_fd: BorrowedFd<'a>,
    staging_name: CString,
    armed: bool,
}

impl<'a> StagingCleanupGuard<'a> {
    fn new(apps_fd: BorrowedFd<'a>, staging_name: CString) -> Self {
        Self {
            apps_fd,
            staging_name,
            armed: true,
        }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for StagingCleanupGuard<'_> {
    fn drop(&mut self) {
        if self.armed {
            let _ = remove_readonly_tree_at(self.apps_fd, &self.staging_name);
        }
    }
}

/// Stream-unpack a verified [`PackageReader`] into a fresh `apps/.staging-<random>/` directory,
/// enforce read-only permissions via `fchmod`, and batch-sync files and directories.
///
/// Any error removes the entire staging directory cleanly before returning.
pub fn unpack_reader<R: Read>(
    reader: PackageReader<R>,
    apps_dir: &Path,
) -> Result<StagedPackage, PackageError> {
    unpack_reader_inner(reader, apps_dir, DEFAULT_MAX_OPEN_SYNC_FDS, None)
}

fn unpack_reader_inner<R: Read>(
    reader: PackageReader<R>,
    apps_dir: &Path,
    max_open_sync_fds: usize,
    #[cfg(test)] fail_after_dir_chmods: Option<usize>,
    #[cfg(not(test))] _fail_after_dir_chmods: Option<usize>,
) -> Result<StagedPackage, PackageError> {
    let apps_fd = ensure_apps_dir(apps_dir)?;
    let (staging_name, c_staging_name, staging_fd) = create_staging_dir(apps_fd.as_fd())?;
    let mut guard = StagingCleanupGuard::new(apps_fd.as_fd(), c_staging_name);

    let t_write = Instant::now();
    let mut sink = UnpackSink::with_max_open_sync_fds(staging_fd, max_open_sync_fds);
    #[cfg(test)]
    {
        sink.fail_after_dir_chmods = fail_after_dir_chmods;
    }

    if let Err(source) = sink.write_manifest(&reader.header().manifest_bytes) {
        let symlink = sink.symlink_hit().map(str::to_owned);
        drop(sink);
        if let Some(path) = symlink {
            return Err(PackageError::SymlinkNotAllowed { path });
        }
        return Err(PackageError::Sink {
            path: MANIFEST_PATH.to_owned(),
            source,
        });
    }

    let header = match reader.stream_entries(&mut sink) {
        Ok(header) => header,
        Err(err) => {
            let symlink = sink.symlink_hit().map(str::to_owned);
            drop(sink);
            if let Some(path) = symlink {
                return Err(PackageError::SymlinkNotAllowed { path });
            }
            return Err(err);
        }
    };
    let verify_and_write = t_write.elapsed();

    let mut timings = match sink.finalize_inner() {
        Ok(t) => {
            drop(sink);
            t
        }
        Err(err) => {
            let symlink = sink.symlink_hit().map(str::to_owned);
            drop(sink);
            if let Some(path) = symlink {
                return Err(PackageError::SymlinkNotAllowed { path });
            }
            return Err(PackageError::Io(err));
        }
    };
    timings.verify_and_write = verify_and_write;

    guard.disarm();
    let staging_path = apps_dir.join(&staging_name);
    Ok(StagedPackage {
        apps_dir: apps_dir.to_path_buf(),
        staging_name,
        staging_path,
        header,
        timings,
        active: true,
    })
}

/// Open a `.frt` package file on disk, verify it with default limits, and unpack it to staging.
pub fn unpack_file(package_path: &Path, apps_dir: &Path) -> Result<StagedPackage, PackageError> {
    unpack_file_with_limits(package_path, apps_dir, &PackageLimits::default())
}

/// Open a `.frt` package file on disk, verify it with explicit limits, and unpack it to staging.
pub fn unpack_file_with_limits(
    package_path: &Path,
    apps_dir: &Path,
    limits: &PackageLimits,
) -> Result<StagedPackage, PackageError> {
    let file = File::open(package_path)?;
    let reader = PackageReader::open_with_limits(file, limits)?;
    unpack_reader(reader, apps_dir)
}

/// Ensure `apps_dir` exists as a non-symlink directory with mode `0700` and return its FD.
pub fn ensure_apps_dir(apps_dir: &Path) -> Result<OwnedFd, PackageError> {
    let fd = match open_dir_nofollow(apps_dir) {
        Ok(fd) => fd,
        Err(PackageError::Io(err)) if err.kind() == io::ErrorKind::NotFound => {
            let c_path = path_cstr(apps_dir)?;
            // SAFETY: `c_path` is a valid NUL-terminated C string.
            let rc = unsafe { libc::mkdir(c_path.as_ptr(), WRITABLE_DIR_MODE as libc::mode_t) };
            if rc < 0 {
                let mk_err = io::Error::last_os_error();
                if mk_err.raw_os_error() != Some(libc::EEXIST) {
                    return Err(PackageError::Io(mk_err));
                }
            }
            open_dir_nofollow(apps_dir)?
        }
        Err(err) => return Err(err),
    };

    let st = fstat_fd(fd.as_fd())?;
    if (st.st_mode & 0o7777) != WRITABLE_DIR_MODE {
        fchmod_retry(fd.as_fd(), WRITABLE_DIR_MODE)?;
    }
    Ok(fd)
}

/// Open a regular file inside a package directory (`staging_dir` or `apps/<hash>/`) walking every
/// component with `O_NOFOLLOW | O_CLOEXEC`.
pub fn open_package_file_nofollow(
    package_dir: &Path,
    rel_path: &str,
) -> Result<File, PackageError> {
    validate_path(rel_path)?;
    let root_fd = open_dir_nofollow(package_dir)?;

    let components: Vec<&str> = rel_path.split('/').collect();
    let (leaf, parents) = components.split_last().ok_or(PathError::Empty)?;

    let mut cur: Option<OwnedFd> = None;
    let mut built = String::new();
    for &comp in parents {
        if !built.is_empty() {
            built.push('/');
        }
        built.push_str(comp);
        let c_comp = component_cstr(comp)?;
        let parent_fd = cur.as_ref().map_or(root_fd.as_fd(), |f| f.as_fd());
        let child_fd = openat_dir_nofollow_io(parent_fd, &c_comp).map_err(|err| {
            if err.raw_os_error() == Some(libc::ELOOP) {
                PackageError::SymlinkNotAllowed {
                    path: built.clone(),
                }
            } else {
                PackageError::Io(err)
            }
        })?;
        cur = Some(child_fd);
    }

    let parent_fd = cur.as_ref().map_or(root_fd.as_fd(), |f| f.as_fd());
    let c_leaf = component_cstr(leaf)?;
    let flags = libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK;
    let fd = openat_retry(parent_fd, &c_leaf, flags, 0).map_err(|err| {
        if is_symlink_open_error(parent_fd, &c_leaf, &err) {
            PackageError::SymlinkNotAllowed {
                path: rel_path.to_owned(),
            }
        } else {
            PackageError::Io(err)
        }
    })?;

    let st = fstat_fd(fd.as_fd())?;
    if (st.st_mode & libc::S_IFMT) != libc::S_IFREG {
        return Err(PackageError::SpecialFileNotAllowed {
            path: rel_path.to_owned(),
        });
    }
    Ok(File::from(fd))
}

/// Remove a directory tree whose directories may be read-only (`0555`) by walking top-down,
/// `fchmod(..., 0o700)`ing each directory before unlinking its entries, and never following symlinks.
///
/// Succeeds silently if `root` does not exist (`ENOENT`). Refuses to follow a symlink at `root`.
pub fn remove_readonly_tree(root: &Path) -> io::Result<()> {
    let c_root = path_cstr_io(root)?;
    let flags = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC;
    let root_fd = match open_retry(&c_root, flags) {
        Ok(fd) => fd,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(err) => {
            if err.raw_os_error() == Some(libc::ENOTDIR)
                && std::fs::symlink_metadata(root)
                    .map(|m| m.file_type().is_symlink())
                    .unwrap_or(false)
            {
                return Err(io::Error::from_raw_os_error(libc::ELOOP));
            }
            return Err(err);
        }
    };

    remove_dir_contents(root_fd.as_fd())?;
    drop(root_fd);

    // SAFETY: `c_root` is a valid NUL-terminated C string.
    let rc = unsafe { libc::rmdir(c_root.as_ptr()) };
    if rc < 0 {
        let err = io::Error::last_os_error();
        if err.kind() != io::ErrorKind::NotFound {
            return Err(err);
        }
    }
    Ok(())
}

/// Clean up `apps_dir` at broker startup: delete every `.staging-*` entry and every `apps/<hash>`
/// entry not present in `referenced_hashes` using [`remove_readonly_tree`] (without following
/// symlinks), then `fsync` `apps_dir` if anything was removed.
///
/// Returns an empty report if `apps_dir` does not exist yet.
pub fn cleanup_apps_dir(
    apps_dir: &Path,
    referenced_hashes: &HashSet<[u8; 32]>,
) -> Result<CleanupReport, PackageError> {
    let apps_fd = match open_dir_nofollow(apps_dir) {
        Ok(fd) => fd,
        Err(PackageError::Io(err)) if err.kind() == io::ErrorKind::NotFound => {
            return Ok(CleanupReport::default());
        }
        Err(err) => return Err(err),
    };

    let keep: HashSet<String> = referenced_hashes.iter().map(format_hex_32).collect();
    let entries = read_dir_names(apps_fd.as_fd())?;
    let mut report = CleanupReport::default();

    for c_name in entries {
        let name_bytes = c_name.to_bytes();
        let is_staging = name_bytes.starts_with(STAGING_PREFIX.as_bytes());
        let should_keep = !is_staging
            && std::str::from_utf8(name_bytes)
                .map(|s| keep.contains(s))
                .unwrap_or(false);
        if should_keep {
            continue;
        }

        let st = match fstatat_nofollow(apps_fd.as_fd(), &c_name) {
            Ok(st) => st,
            Err(err) if err.kind() == io::ErrorKind::NotFound => continue,
            Err(err) => return Err(PackageError::Io(err)),
        };

        if (st.st_mode & libc::S_IFMT) == libc::S_IFDIR {
            remove_readonly_tree_at(apps_fd.as_fd(), &c_name)?;
        } else {
            unlinkat_ignore_enoent(apps_fd.as_fd(), &c_name, 0)?;
        }

        if is_staging {
            report.removed_staging += 1;
        } else {
            report.removed_packages += 1;
        }
    }

    if report.removed_staging > 0 || report.removed_packages > 0 {
        fsync_retry(apps_fd.as_fd())?;
    }

    Ok(report)
}

fn create_staging_dir(apps_fd: BorrowedFd<'_>) -> Result<(String, CString, OwnedFd), PackageError> {
    for _ in 0..STAGING_CREATE_RETRIES {
        let mut rand_bytes = [0u8; STAGING_RANDOM_BYTES];
        getrandom::fill(&mut rand_bytes).map_err(|_| PackageError::RngFailed)?;
        let name = format!("{STAGING_PREFIX}{}", format_hex_16(&rand_bytes));
        let c_name = CString::new(name.as_str()).map_err(|_| {
            PackageError::Io(io::Error::new(
                io::ErrorKind::InvalidInput,
                "staging name contains NUL",
            ))
        })?;

        // SAFETY: `apps_fd` is a valid directory FD and `c_name` is NUL-terminated.
        let rc = unsafe {
            libc::mkdirat(
                apps_fd.as_raw_fd(),
                c_name.as_ptr(),
                WRITABLE_DIR_MODE as libc::mode_t,
            )
        };
        if rc < 0 {
            let err = io::Error::last_os_error();
            if err.raw_os_error() == Some(libc::EEXIST) {
                continue;
            }
            return Err(PackageError::Io(err));
        }

        let fd = openat_dir_nofollow_io(apps_fd, &c_name).map_err(|err| {
            if err.raw_os_error() == Some(libc::ELOOP) {
                PackageError::SymlinkNotAllowed { path: name.clone() }
            } else {
                PackageError::Io(err)
            }
        })?;
        fchmod_retry(fd.as_fd(), WRITABLE_DIR_MODE)?;
        return Ok((name, c_name, fd));
    }

    Err(PackageError::Io(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "failed to create a unique staging directory",
    )))
}

fn format_hex_16(bytes: &[u8; 16]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(32);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

fn remove_readonly_tree_at(parent_fd: BorrowedFd<'_>, name: &CStr) -> io::Result<()> {
    let dir_fd = match openat_dir_nofollow_io(parent_fd, name) {
        Ok(fd) => fd,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(err),
    };
    remove_dir_contents(dir_fd.as_fd())?;
    drop(dir_fd);
    unlinkat_ignore_enoent(parent_fd, name, libc::AT_REMOVEDIR)
}

fn remove_dir_contents(root_fd: BorrowedFd<'_>) -> io::Result<()> {
    struct Frame {
        owned_fd: Option<OwnedFd>,
        name_in_parent: Option<CString>,
        entries: Vec<CString>,
    }

    fchmod_retry(root_fd, WRITABLE_DIR_MODE)?;
    let root_entries = read_dir_names(root_fd)?;
    let mut stack = vec![Frame {
        owned_fd: None,
        name_in_parent: None,
        entries: root_entries,
    }];

    while let Some(top) = stack.last_mut() {
        if let Some(name) = top.entries.pop() {
            let dir_fd = top.owned_fd.as_ref().map_or(root_fd, |f| f.as_fd());
            let st = match fstatat_nofollow(dir_fd, &name) {
                Ok(st) => st,
                Err(err) if err.kind() == io::ErrorKind::NotFound => continue,
                Err(err) => return Err(err),
            };

            if (st.st_mode & libc::S_IFMT) == libc::S_IFDIR {
                let child_fd = match openat_dir_nofollow_io(dir_fd, &name) {
                    Ok(fd) => fd,
                    Err(err) if err.kind() == io::ErrorKind::NotFound => continue,
                    Err(err) => return Err(err),
                };
                fchmod_retry(child_fd.as_fd(), WRITABLE_DIR_MODE)?;
                let child_entries = read_dir_names(child_fd.as_fd())?;
                stack.push(Frame {
                    owned_fd: Some(child_fd),
                    name_in_parent: Some(name),
                    entries: child_entries,
                });
            } else {
                // Regular file, symlink, FIFO, socket, etc. — unlink without ever following.
                unlinkat_ignore_enoent(dir_fd, &name, 0)?;
            }
        } else {
            let finished = stack.pop().expect("stack is non-empty");
            drop(finished.owned_fd);
            if let Some(name_in_parent) = finished.name_in_parent {
                let parent_fd = stack
                    .last()
                    .expect("non-root frame has parent")
                    .owned_fd
                    .as_ref()
                    .map_or(root_fd, |f| f.as_fd());
                unlinkat_ignore_enoent(parent_fd, &name_in_parent, libc::AT_REMOVEDIR)?;
            }
        }
    }

    Ok(())
}

struct DirGuard(*mut libc::DIR);

impl Drop for DirGuard {
    fn drop(&mut self) {
        // SAFETY: `self.0` is a valid non-null `DIR*` returned by `fdopendir`.
        unsafe {
            libc::closedir(self.0);
        }
    }
}

fn read_dir_names(dir_fd: BorrowedFd<'_>) -> io::Result<Vec<CString>> {
    // SAFETY: `dir_fd` is a valid open directory descriptor.
    let dup_fd = unsafe { libc::fcntl(dir_fd.as_raw_fd(), libc::F_DUPFD_CLOEXEC, 0) };
    if dup_fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `dup_fd` is owned and transferred to `fdopendir` on success.
    let dir = unsafe { libc::fdopendir(dup_fd) };
    if dir.is_null() {
        let err = io::Error::last_os_error();
        // SAFETY: `fdopendir` failed so we still own `dup_fd`.
        unsafe {
            libc::close(dup_fd);
        }
        return Err(err);
    }
    let guard = DirGuard(dir);
    // SAFETY: `guard.0` is a valid non-null `DIR*`.
    unsafe {
        libc::rewinddir(guard.0);
    }

    let mut names = Vec::new();
    loop {
        // SAFETY: `guard.0` is valid and errno is cleared right before `readdir`.
        let ent = unsafe {
            *libc::__errno_location() = 0;
            libc::readdir(guard.0)
        };
        if ent.is_null() {
            // SAFETY: thread-local errno pointer is always valid.
            let err = unsafe { *libc::__errno_location() };
            if err != 0 {
                return Err(io::Error::from_raw_os_error(err));
            }
            break;
        }
        // SAFETY: `ent` is non-null and `d_name` is NUL-terminated.
        let c_name = unsafe { CStr::from_ptr((*ent).d_name.as_ptr()) };
        let bytes = c_name.to_bytes();
        if bytes == b"." || bytes == b".." {
            continue;
        }
        names.push(c_name.to_owned());
    }
    Ok(names)
}

fn open_dir_nofollow(path: &Path) -> Result<OwnedFd, PackageError> {
    let c_path = path_cstr(path)?;
    let flags = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC;
    open_retry(&c_path, flags).map_err(|err| {
        if err.raw_os_error() == Some(libc::ELOOP)
            || (err.raw_os_error() == Some(libc::ENOTDIR)
                && std::fs::symlink_metadata(path)
                    .map(|m| m.file_type().is_symlink())
                    .unwrap_or(false))
        {
            PackageError::SymlinkNotAllowed {
                path: path.display().to_string(),
            }
        } else {
            PackageError::Io(err)
        }
    })
}

fn openat_dir_nofollow_io(dir_fd: BorrowedFd<'_>, name: &CStr) -> io::Result<OwnedFd> {
    let flags = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC;
    openat_retry(dir_fd, name, flags, 0).map_err(|err| {
        if is_symlink_open_error(dir_fd, name, &err) {
            io::Error::from_raw_os_error(libc::ELOOP)
        } else {
            err
        }
    })
}

fn is_symlink_open_error(dir_fd: BorrowedFd<'_>, name: &CStr, err: &io::Error) -> bool {
    if err.raw_os_error() == Some(libc::ELOOP) {
        return true;
    }
    if matches!(err.raw_os_error(), Some(libc::ENOTDIR) | Some(libc::EEXIST)) {
        return fstatat_nofollow(dir_fd, name)
            .map(|st| (st.st_mode & libc::S_IFMT) == libc::S_IFLNK)
            .unwrap_or(false);
    }
    false
}

fn open_retry(path: &CStr, flags: libc::c_int) -> io::Result<OwnedFd> {
    loop {
        // SAFETY: `path` is a valid NUL-terminated C string.
        let fd = unsafe { libc::open(path.as_ptr(), flags) };
        if fd >= 0 {
            // SAFETY: `fd` is a newly opened owned descriptor.
            return Ok(unsafe { OwnedFd::from_raw_fd(fd) });
        }
        let err = io::Error::last_os_error();
        if err.kind() != io::ErrorKind::Interrupted {
            return Err(err);
        }
    }
}

fn openat_retry(
    dir_fd: BorrowedFd<'_>,
    name: &CStr,
    flags: libc::c_int,
    mode: u32,
) -> io::Result<OwnedFd> {
    loop {
        // SAFETY: `dir_fd` is valid and `name` is a NUL-terminated C string.
        let fd = unsafe {
            libc::openat(
                dir_fd.as_raw_fd(),
                name.as_ptr(),
                flags,
                mode as libc::c_uint,
            )
        };
        if fd >= 0 {
            // SAFETY: `fd` is a newly opened owned descriptor.
            return Ok(unsafe { OwnedFd::from_raw_fd(fd) });
        }
        let err = io::Error::last_os_error();
        if err.kind() != io::ErrorKind::Interrupted {
            return Err(err);
        }
    }
}

fn fstat_fd(fd: BorrowedFd<'_>) -> io::Result<libc::stat> {
    let mut st = std::mem::MaybeUninit::<libc::stat>::uninit();
    // SAFETY: `fd` is valid and `st` is valid for writes.
    let rc = unsafe { libc::fstat(fd.as_raw_fd(), st.as_mut_ptr()) };
    if rc < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `fstat` succeeded and initialized `st`.
    Ok(unsafe { st.assume_init() })
}

fn fstatat_nofollow(dir_fd: BorrowedFd<'_>, name: &CStr) -> io::Result<libc::stat> {
    let mut st = std::mem::MaybeUninit::<libc::stat>::uninit();
    // SAFETY: `dir_fd` is valid, `name` is NUL-terminated, `st` is valid for writes.
    let rc = unsafe {
        libc::fstatat(
            dir_fd.as_raw_fd(),
            name.as_ptr(),
            st.as_mut_ptr(),
            libc::AT_SYMLINK_NOFOLLOW,
        )
    };
    if rc < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `fstatat` succeeded and initialized `st`.
    Ok(unsafe { st.assume_init() })
}

fn fchmod_retry(fd: BorrowedFd<'_>, mode: u32) -> io::Result<()> {
    loop {
        // SAFETY: `fd` is a valid open descriptor.
        let rc = unsafe { libc::fchmod(fd.as_raw_fd(), mode as libc::mode_t) };
        if rc == 0 {
            return Ok(());
        }
        let err = io::Error::last_os_error();
        if err.kind() != io::ErrorKind::Interrupted {
            return Err(err);
        }
    }
}

fn fdatasync_retry(fd: BorrowedFd<'_>) -> io::Result<()> {
    loop {
        // SAFETY: `fd` is a valid open descriptor.
        let rc = unsafe { libc::fdatasync(fd.as_raw_fd()) };
        if rc == 0 {
            return Ok(());
        }
        let err = io::Error::last_os_error();
        if err.kind() != io::ErrorKind::Interrupted {
            return Err(err);
        }
    }
}

fn fsync_retry(fd: BorrowedFd<'_>) -> io::Result<()> {
    loop {
        // SAFETY: `fd` is a valid open descriptor.
        let rc = unsafe { libc::fsync(fd.as_raw_fd()) };
        if rc == 0 {
            return Ok(());
        }
        let err = io::Error::last_os_error();
        if err.kind() != io::ErrorKind::Interrupted {
            return Err(err);
        }
    }
}

#[cfg(target_os = "linux")]
fn hint_async_writeback(fd: BorrowedFd<'_>) {
    // Best-effort hint to start writeback in parallel before `fdatasync`; ignore unsupported FS errors.
    // SAFETY: `fd` is a valid open file descriptor.
    let _ = unsafe { libc::sync_file_range(fd.as_raw_fd(), 0, 0, libc::SYNC_FILE_RANGE_WRITE) };
}

#[cfg(not(target_os = "linux"))]
fn hint_async_writeback(_fd: BorrowedFd<'_>) {}

fn write_all_fd(fd: BorrowedFd<'_>, mut buf: &[u8]) -> io::Result<()> {
    while !buf.is_empty() {
        // SAFETY: `fd` is valid and `buf` points to `buf.len()` readable bytes.
        let n = unsafe { libc::write(fd.as_raw_fd(), buf.as_ptr().cast(), buf.len()) };
        if n < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(err);
        }
        if n == 0 {
            return Err(io::Error::new(
                io::ErrorKind::WriteZero,
                "short write returned 0 bytes",
            ));
        }
        buf = &buf[n as usize..];
    }
    Ok(())
}

fn unlinkat_ignore_enoent(
    dir_fd: BorrowedFd<'_>,
    name: &CStr,
    flags: libc::c_int,
) -> io::Result<()> {
    // SAFETY: `dir_fd` is valid and `name` is NUL-terminated.
    let rc = unsafe { libc::unlinkat(dir_fd.as_raw_fd(), name.as_ptr(), flags) };
    if rc < 0 {
        let err = io::Error::last_os_error();
        if err.kind() != io::ErrorKind::NotFound {
            return Err(err);
        }
    }
    Ok(())
}

fn component_cstr(comp: &str) -> io::Result<CString> {
    if comp.is_empty() || comp == "." || comp == ".." || comp.contains('/') {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("invalid path component: {comp:?}"),
        ));
    }
    CString::new(comp).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("path component contains NUL: {comp:?}"),
        )
    })
}

fn path_cstr(path: &Path) -> Result<CString, PackageError> {
    path_cstr_io(path).map_err(PackageError::Io)
}

fn path_cstr_io(path: &Path) -> io::Result<CString> {
    CString::new(path.as_os_str().as_bytes())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "path contains NUL"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pack::pack_entries_to_vec;
    use crate::{SigningKey, format_publisher_key};
    use std::fs;
    use std::io::Cursor;
    use std::sync::atomic::{AtomicU64, Ordering};

    struct TestDir(PathBuf);

    impl TestDir {
        fn new(label: &str) -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let id = NEXT.fetch_add(1, Ordering::Relaxed);
            let path = PathBuf::from(format!(
                "/var/tmp/frt-unpack-unit-{label}-{}-{id}",
                std::process::id()
            ));
            let _ = remove_readonly_tree(&path);
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = remove_readonly_tree(&self.0);
        }
    }

    fn sample_pkg() -> Vec<u8> {
        let key = SigningKey::from_bytes(&[0x33; 32]);
        let manifest = format!(
            "[app]\nname = \"Unit\"\npublisher = \"{}\"\nversion = 1\nruntime = 1\n",
            format_publisher_key(&key.verifying_key().to_bytes()),
        );
        let (bytes, _) = pack_entries_to_vec(
            &[
                ("manifest.toml", manifest.as_bytes()),
                ("bin/app", b"binary-bytes"),
                ("assets/sub/a.txt", b"hello"),
                ("assets/sub/b.txt", b"world"),
                ("assets/other/c.txt", b"third"),
            ],
            &key,
        )
        .unwrap();
        bytes
    }

    #[test]
    fn failure_after_partial_dir_fchmod_leaves_no_staging_folder() {
        let tmp = TestDir::new("partial-chmod");
        let apps = tmp.path().join("apps");
        let pkg = sample_pkg();

        // Fail right after the 1st subdirectory (`assets/other` or `assets/sub`) is fchmod(0555).
        let reader = PackageReader::open(Cursor::new(&pkg)).unwrap();
        let err = unpack_reader_inner(reader, &apps, 2, Some(1))
            .expect_err("injected partial fchmod failure must return Err");
        assert!(
            matches!(err, PackageError::Io(_)),
            "expected Io error, got {err:?}"
        );

        let entries: Vec<_> = fs::read_dir(&apps)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert!(
            entries.is_empty(),
            "staging folder leaked after partial dir fchmod: {entries:?}"
        );
    }

    #[test]
    fn overflow_sync_path_unpacks_and_commits_cleanly() {
        let tmp = TestDir::new("overflow");
        let apps = tmp.path().join("apps");
        let pkg = sample_pkg();

        // Force overflow sync with max_open_sync_fds = 1 across 5 entries.
        let reader = PackageReader::open(Cursor::new(&pkg)).unwrap();
        let staged = unpack_reader_inner(reader, &apps, 1, None).unwrap();
        let installed = staged.commit().unwrap();
        assert!(!installed.already_existed);
        assert_eq!(
            fs::read(installed.path.join("assets/sub/a.txt")).unwrap(),
            b"hello"
        );
        assert_eq!(
            fs::read(installed.path.join("assets/other/c.txt")).unwrap(),
            b"third"
        );
        assert_eq!(
            fs::read(installed.path.join("bin/app")).unwrap(),
            b"binary-bytes"
        );
    }
}
