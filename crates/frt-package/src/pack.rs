//! Package builder and Ed25519 signer (used by tests now and `frt build` later).

use std::cmp::Ordering;
use std::ffi::{CStr, CString};
use std::fs::{self, File};
use std::io::{self, BufWriter, Read, Write};
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

use ed25519_dalek::SigningKey;

use crate::index::{
    Entry, MAGIC, PACKAGE_FORMAT, PackageIndex, PackageLimits, encode_index, index_hash, sign_index,
};
use crate::path::{
    MANIFEST_PATH, PathError, QUERIES_PATH, SCHEMA_PATH, validate_path, validate_source_dir_path,
};
use crate::verify::{STREAM_CHUNK_SIZE, extract_manifest_publisher};
use crate::{PackageError, format_hex_32};

/// Summary returned after packing and signing a package.
#[derive(Debug, Clone, PartialEq)]
pub struct PackedPackage {
    pub index: PackageIndex,
    pub index_hash: [u8; 32],
    pub total_bytes: u64,
}

impl PackedPackage {
    pub fn publisher(&self) -> &[u8; 32] {
        &self.index.publisher
    }

    pub fn index_hash_hex(&self) -> String {
        format_hex_32(&self.index_hash)
    }
}

/// Generate a fresh random Ed25519 signing key from OS randomness.
pub fn generate_signing_key() -> Result<SigningKey, PackageError> {
    let mut seed = [0u8; 32];
    getrandom::fill(&mut seed).map_err(|_| PackageError::RngFailed)?;
    Ok(SigningKey::from_bytes(&seed))
}

/// Pack and sign in-memory `(path, contents)` pairs into `out` using default limits.
pub fn pack_entries<W: Write>(
    entries: &[(&str, &[u8])],
    signing_key: &SigningKey,
    out: &mut W,
) -> Result<PackedPackage, PackageError> {
    pack_entries_with_limits(entries, signing_key, &PackageLimits::default(), out)
}

/// Pack and sign in-memory `(path, contents)` pairs into a `Vec<u8>` using default limits.
pub fn pack_entries_to_vec(
    entries: &[(&str, &[u8])],
    signing_key: &SigningKey,
) -> Result<(Vec<u8>, PackedPackage), PackageError> {
    let mut out = Vec::new();
    let packed = pack_entries(entries, signing_key, &mut out)?;
    Ok((out, packed))
}

/// Pack and sign in-memory `(path, contents)` pairs into `out` with explicit limits.
pub fn pack_entries_with_limits<W: Write>(
    entries: &[(&str, &[u8])],
    signing_key: &SigningKey,
    limits: &PackageLimits,
    out: &mut W,
) -> Result<PackedPackage, PackageError> {
    let mut ordered: Vec<(&str, &[u8])> = entries.to_vec();
    ordered.sort_by(|(a, _), (b, _)| cmp_entry_path(a, b));

    let mut index_entries = Vec::with_capacity(ordered.len());
    for &(path, data) in &ordered {
        let hash = *blake3::hash(data).as_bytes();
        index_entries.push(Entry {
            path: path.to_owned(),
            size: data.len() as u64,
            hash,
        });
    }

    let publisher = signing_key.verifying_key().to_bytes();
    let index = PackageIndex {
        format: PACKAGE_FORMAT,
        publisher,
        entries: index_entries,
    };

    let index_bytes = encode_index(&index, limits)?;
    let total_bytes = index.entries.iter().map(|e| e.size).sum();

    // `encode_index` already verified entry 0 is `manifest.toml`.
    let manifest_pub = extract_manifest_publisher(ordered[0].1)?;
    if manifest_pub != publisher {
        return Err(PackageError::PublisherMismatch {
            index: publisher,
            manifest: manifest_pub,
        });
    }

    let signature = sign_index(signing_key, &index_bytes);
    write_header(out, &index_bytes, &signature)?;
    for &(_, data) in &ordered {
        out.write_all(data)?;
    }

    Ok(PackedPackage {
        index,
        index_hash: index_hash(&index_bytes),
        total_bytes,
    })
}

/// Pack and sign `source_dir` into `out` using default limits.
///
/// Refuses symbolic links, special files (FIFOs, sockets, device nodes), disallowed paths,
/// and source files modified during packing.
pub fn pack_dir<W: Write>(
    source_dir: &Path,
    signing_key: &SigningKey,
    out: &mut W,
) -> Result<PackedPackage, PackageError> {
    pack_dir_with_limits(source_dir, signing_key, &PackageLimits::default(), out)
}

/// Pack and sign `source_dir` to `out_path` using default limits, removing `out_path` on error.
pub fn pack_dir_to_file(
    source_dir: &Path,
    signing_key: &SigningKey,
    out_path: &Path,
) -> Result<PackedPackage, PackageError> {
    let file = File::create(out_path)?;
    let mut writer = BufWriter::new(file);
    match pack_dir(source_dir, signing_key, &mut writer) {
        Ok(packed) => {
            writer.flush()?;
            Ok(packed)
        }
        Err(err) => {
            drop(writer);
            let _ = fs::remove_file(out_path);
            Err(err)
        }
    }
}

/// Pack and sign `source_dir` into `out` with explicit limits.
pub fn pack_dir_with_limits<W: Write>(
    source_dir: &Path,
    signing_key: &SigningKey,
    limits: &PackageLimits,
    out: &mut W,
) -> Result<PackedPackage, PackageError> {
    let root_fd = open_root_dir_nofollow(source_dir)?;
    let mut state = CollectState::default();
    let mut buf = vec![0u8; STREAM_CHUNK_SIZE];
    collect_dir_entries(root_fd.as_fd(), "", limits, &mut buf, &mut state)?;

    state
        .entries
        .sort_by(|a, b| cmp_entry_path(&a.path, &b.path));

    let publisher = signing_key.verifying_key().to_bytes();
    let index = PackageIndex {
        format: PACKAGE_FORMAT,
        publisher,
        entries: state.entries,
    };

    let index_bytes = encode_index(&index, limits)?;

    let manifest_bytes = state
        .manifest_bytes
        .as_deref()
        .ok_or(crate::path::PathListError::MissingManifest)?;
    let manifest_pub = extract_manifest_publisher(manifest_bytes)?;
    if manifest_pub != publisher {
        return Err(PackageError::PublisherMismatch {
            index: publisher,
            manifest: manifest_pub,
        });
    }

    let signature = sign_index(signing_key, &index_bytes);
    write_header(out, &index_bytes, &signature)?;

    for entry in &index.entries {
        let mut file = open_regular_rel_nofollow(root_fd.as_fd(), &entry.path)?;
        let mut hasher = blake3::Hasher::new();
        let mut written = 0u64;
        loop {
            let n = read_some(&mut file, &mut buf)?;
            if n == 0 {
                break;
            }
            written =
                written
                    .checked_add(n as u64)
                    .ok_or_else(|| PackageError::SourceModified {
                        path: entry.path.clone(),
                    })?;
            if written > entry.size {
                return Err(PackageError::SourceModified {
                    path: entry.path.clone(),
                });
            }
            hasher.update(&buf[..n]);
            out.write_all(&buf[..n])?;
        }
        if written != entry.size || hasher.finalize() != blake3::Hash::from_bytes(entry.hash) {
            return Err(PackageError::SourceModified {
                path: entry.path.clone(),
            });
        }
    }

    Ok(PackedPackage {
        index,
        index_hash: index_hash(&index_bytes),
        total_bytes: state.total_bytes,
    })
}

fn cmp_entry_path(a: &str, b: &str) -> Ordering {
    match (a == MANIFEST_PATH, b == MANIFEST_PATH) {
        (true, true) => Ordering::Equal,
        (true, false) => Ordering::Less,
        (false, true) => Ordering::Greater,
        (false, false) => a.as_bytes().cmp(b.as_bytes()),
    }
}

fn write_header<W: Write>(
    out: &mut W,
    index_bytes: &[u8],
    signature: &[u8; 64],
) -> Result<(), PackageError> {
    let index_len = u32::try_from(index_bytes.len()).map_err(|_| PackageError::IndexTooLarge {
        len: index_bytes.len(),
        max: crate::index::MAX_INDEX_BYTES,
    })?;
    out.write_all(MAGIC)?;
    out.write_all(&index_len.to_le_bytes())?;
    out.write_all(index_bytes)?;
    out.write_all(signature)?;
    Ok(())
}

#[derive(Default)]
struct CollectState {
    entries: Vec<Entry>,
    total_bytes: u64,
    manifest_bytes: Option<Vec<u8>>,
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

fn collect_dir_entries(
    dir_fd: BorrowedFd<'_>,
    rel_prefix: &str,
    limits: &PackageLimits,
    buf: &mut [u8],
    state: &mut CollectState,
) -> Result<(), PackageError> {
    let dir = open_dir_stream(dir_fd)?;

    loop {
        // SAFETY: `dir.0` is a valid `DIR*`; we reset errno immediately before `readdir`.
        let ent = unsafe {
            *libc::__errno_location() = 0;
            libc::readdir(dir.0)
        };
        if ent.is_null() {
            // SAFETY: thread-local errno pointer is always valid.
            let err = unsafe { *libc::__errno_location() };
            if err != 0 {
                return Err(PackageError::Io(io::Error::from_raw_os_error(err)));
            }
            break;
        }

        // SAFETY: `ent` is non-null and `d_name` is a NUL-terminated C string.
        let c_name = unsafe { CStr::from_ptr((*ent).d_name.as_ptr()) };
        let name_bytes = c_name.to_bytes();
        if name_bytes == b"." || name_bytes == b".." {
            continue;
        }

        let name = std::str::from_utf8(name_bytes).map_err(|_| PathError::InvalidUtf8)?;
        let rel_path = if rel_prefix.is_empty() {
            name.to_owned()
        } else {
            format!("{rel_prefix}/{name}")
        };

        let st = fstatat_nofollow(dir_fd, c_name)?;
        match st.st_mode & libc::S_IFMT {
            libc::S_IFLNK => {
                return Err(PackageError::SymlinkNotAllowed { path: rel_path });
            }
            libc::S_IFDIR => {
                validate_source_dir_path(&rel_path)?;
                let child_fd = openat_dir_nofollow(dir_fd, c_name, &rel_path)?;
                collect_dir_entries(child_fd.as_fd(), &rel_path, limits, buf, state)?;
            }
            libc::S_IFREG => {
                validate_path(&rel_path)?;
                if state.entries.len() >= limits.max_entries {
                    return Err(PackageError::TooManyEntries {
                        count: state.entries.len() + 1,
                        max: limits.max_entries,
                    });
                }

                let mut file = openat_regular_nofollow(dir_fd, c_name, &rel_path)?;
                let per_file_max = match rel_path.as_str() {
                    MANIFEST_PATH => Some(limits.max_manifest_bytes),
                    SCHEMA_PATH => Some(limits.max_schema_bytes),
                    QUERIES_PATH => Some(limits.max_queries_bytes),
                    _ => None,
                };
                let is_manifest = rel_path == MANIFEST_PATH;
                let mut manifest_buf = if is_manifest { Some(Vec::new()) } else { None };
                let mut hasher = blake3::Hasher::new();
                let mut size = 0u64;

                loop {
                    let n = read_some(&mut file, buf)?;
                    if n == 0 {
                        break;
                    }
                    size = size
                        .checked_add(n as u64)
                        .ok_or(PackageError::TotalSizeOverflow)?;
                    if let Some(max) = per_file_max
                        && size > max
                    {
                        return Err(PackageError::EntryTooLarge {
                            path: rel_path,
                            size,
                            max,
                        });
                    }
                    state.total_bytes = state
                        .total_bytes
                        .checked_add(n as u64)
                        .ok_or(PackageError::TotalSizeOverflow)?;
                    if state.total_bytes > limits.max_total_bytes {
                        return Err(PackageError::TotalSizeTooLarge {
                            total: state.total_bytes,
                            max: limits.max_total_bytes,
                        });
                    }
                    hasher.update(&buf[..n]);
                    if let Some(mb) = manifest_buf.as_mut() {
                        mb.extend_from_slice(&buf[..n]);
                    }
                }

                if let Some(mb) = manifest_buf {
                    state.manifest_bytes = Some(mb);
                }
                state.entries.push(Entry {
                    path: rel_path,
                    size,
                    hash: *hasher.finalize().as_bytes(),
                });
            }
            _ => {
                return Err(PackageError::SpecialFileNotAllowed { path: rel_path });
            }
        }
    }

    Ok(())
}

fn open_root_dir_nofollow(path: &Path) -> Result<OwnedFd, PackageError> {
    let c_path = CString::new(path.as_os_str().as_bytes()).map_err(|_| {
        PackageError::Io(io::Error::new(
            io::ErrorKind::InvalidInput,
            "source directory path contains NUL",
        ))
    })?;
    let flags = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC;
    // SAFETY: `c_path` is a valid NUL-terminated C string.
    let fd = unsafe { libc::open(c_path.as_ptr(), flags) };
    if fd < 0 {
        let err = io::Error::last_os_error();
        if err.raw_os_error() == Some(libc::ELOOP)
            || (err.raw_os_error() == Some(libc::ENOTDIR)
                && fs::symlink_metadata(path)
                    .map(|m| m.file_type().is_symlink())
                    .unwrap_or(false))
        {
            return Err(PackageError::SymlinkNotAllowed {
                path: path.display().to_string(),
            });
        }
        return Err(PackageError::Io(err));
    }
    // SAFETY: `fd` is a newly opened owned file descriptor.
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

fn open_dir_stream(dir_fd: BorrowedFd<'_>) -> Result<DirGuard, PackageError> {
    // SAFETY: `dir_fd` is a valid open directory descriptor.
    let dup_fd = unsafe { libc::fcntl(dir_fd.as_raw_fd(), libc::F_DUPFD_CLOEXEC, 0) };
    if dup_fd < 0 {
        return Err(PackageError::Io(io::Error::last_os_error()));
    }
    // SAFETY: `dup_fd` is an owned descriptor that `fdopendir` takes ownership of on success.
    let dir = unsafe { libc::fdopendir(dup_fd) };
    if dir.is_null() {
        let err = io::Error::last_os_error();
        // SAFETY: `fdopendir` failed, so we still own `dup_fd`.
        unsafe {
            libc::close(dup_fd);
        }
        return Err(PackageError::Io(err));
    }
    // Reset directory stream offset in case the underlying open file description was read before.
    // SAFETY: `dir` is a valid non-null `DIR*`.
    unsafe {
        libc::rewinddir(dir);
    }
    Ok(DirGuard(dir))
}

fn fstatat_nofollow(dir_fd: BorrowedFd<'_>, name: &CStr) -> Result<libc::stat, PackageError> {
    let mut st = std::mem::MaybeUninit::<libc::stat>::uninit();
    // SAFETY: `dir_fd` is a valid directory fd, `name` is NUL-terminated, `st` is valid for writes.
    let rc = unsafe {
        libc::fstatat(
            dir_fd.as_raw_fd(),
            name.as_ptr(),
            st.as_mut_ptr(),
            libc::AT_SYMLINK_NOFOLLOW,
        )
    };
    if rc < 0 {
        return Err(PackageError::Io(io::Error::last_os_error()));
    }
    // SAFETY: `fstatat` succeeded and initialized `st`.
    Ok(unsafe { st.assume_init() })
}

fn openat_dir_nofollow(
    dir_fd: BorrowedFd<'_>,
    name: &CStr,
    rel_path: &str,
) -> Result<OwnedFd, PackageError> {
    let flags = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC;
    // SAFETY: `dir_fd` is valid and `name` is NUL-terminated.
    let fd = unsafe { libc::openat(dir_fd.as_raw_fd(), name.as_ptr(), flags) };
    if fd < 0 {
        let err = io::Error::last_os_error();
        if err.raw_os_error() == Some(libc::ELOOP)
            || (err.raw_os_error() == Some(libc::ENOTDIR)
                && fstatat_nofollow(dir_fd, name)
                    .map(|st| (st.st_mode & libc::S_IFMT) == libc::S_IFLNK)
                    .unwrap_or(false))
        {
            return Err(PackageError::SymlinkNotAllowed {
                path: rel_path.to_owned(),
            });
        }
        return Err(PackageError::Io(err));
    }
    // SAFETY: `fd` is a newly opened owned descriptor.
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

fn openat_regular_nofollow(
    dir_fd: BorrowedFd<'_>,
    name: &CStr,
    rel_path: &str,
) -> Result<File, PackageError> {
    let flags = libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK;
    // SAFETY: `dir_fd` is valid and `name` is NUL-terminated.
    let fd = unsafe { libc::openat(dir_fd.as_raw_fd(), name.as_ptr(), flags) };
    if fd < 0 {
        let err = io::Error::last_os_error();
        if err.raw_os_error() == Some(libc::ELOOP)
            || (err.raw_os_error() == Some(libc::ENOTDIR)
                && fstatat_nofollow(dir_fd, name)
                    .map(|st| (st.st_mode & libc::S_IFMT) == libc::S_IFLNK)
                    .unwrap_or(false))
        {
            return Err(PackageError::SymlinkNotAllowed {
                path: rel_path.to_owned(),
            });
        }
        return Err(PackageError::Io(err));
    }
    // SAFETY: `fd` is a newly opened owned descriptor.
    let owned = unsafe { OwnedFd::from_raw_fd(fd) };

    let mut st = std::mem::MaybeUninit::<libc::stat>::uninit();
    // SAFETY: `owned` is a valid fd and `st` is valid for writes.
    let rc = unsafe { libc::fstat(owned.as_raw_fd(), st.as_mut_ptr()) };
    if rc < 0 {
        return Err(PackageError::Io(io::Error::last_os_error()));
    }
    // SAFETY: `fstat` succeeded and initialized `st`.
    let st = unsafe { st.assume_init() };
    if (st.st_mode & libc::S_IFMT) != libc::S_IFREG {
        return Err(PackageError::SpecialFileNotAllowed {
            path: rel_path.to_owned(),
        });
    }
    Ok(File::from(owned))
}

fn open_regular_rel_nofollow(
    root_fd: BorrowedFd<'_>,
    rel_path: &str,
) -> Result<File, PackageError> {
    let components: Vec<&str> = rel_path.split('/').collect();
    let (leaf, parents) = components.split_last().ok_or(PathError::Empty)?;

    let mut cur_owned: Option<OwnedFd> = None;
    let mut built = String::new();
    for &dir in parents {
        if !built.is_empty() {
            built.push('/');
        }
        built.push_str(dir);
        let c_dir = CString::new(dir).map_err(|_| PathError::ControlChar {
            path: rel_path.to_owned(),
        })?;
        let parent_fd = cur_owned.as_ref().map_or(root_fd, |fd| fd.as_fd());
        cur_owned = Some(openat_dir_nofollow(parent_fd, &c_dir, &built)?);
    }

    let c_leaf = CString::new(*leaf).map_err(|_| PathError::ControlChar {
        path: rel_path.to_owned(),
    })?;
    let parent_fd = cur_owned.as_ref().map_or(root_fd, |fd| fd.as_fd());
    openat_regular_nofollow(parent_fd, &c_leaf, rel_path)
}

fn read_some<R: Read>(reader: &mut R, buf: &mut [u8]) -> io::Result<usize> {
    loop {
        match reader.read(buf) {
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            other => return other,
        }
    }
}
