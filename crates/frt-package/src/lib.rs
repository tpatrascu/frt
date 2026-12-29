//! Signed FRT package archive format, verification, and packing.
//!
//! Layout of a `.frt` package file:
//!
//! ```text
//! 0      magic "FRTPKG\0\x01"                      8 bytes
//! 8      length of the index, u32 little-endian    at most 4 MiB
//! 12     index: PackageIndex in our wire format    format, publisher (bytes32), entries
//!        signature: Ed25519, 64 bytes              over "frt-package-v1\0" + index bytes
//!        contents of every entry, in index order   no padding
//!        nothing may follow
//! ```

pub mod index;
pub mod items;
pub mod manifest;
pub mod pack;
pub mod path;
pub mod project;
pub mod unpack;
pub mod verify;
pub mod write;

use std::fmt;
use std::io;

pub use ed25519_dalek::{SigningKey, VerifyingKey};

pub use index::{
    DEFAULT_MAX_TOTAL_BYTES, Entry, MAGIC, MAX_ENTRIES, MAX_INDEX_BYTES, MAX_MANIFEST_BYTES,
    MAX_QUERIES_BYTES, MAX_SCHEMA_BYTES, PACKAGE_FORMAT, PackageIndex, PackageLimits,
    SIGNATURE_LEN, SIGNING_DOMAIN, decode_index, encode_index, index_hash, sign_index,
    validate_index, verify_index_signature,
};
pub use manifest::{
    AppMeta, DATABASE_ID_DOMAIN, DatabaseDecl, DatabaseNeed, DatabaseRef, DatabaseSource,
    InterfaceDecl, MAX_APP_NAME_CHARS, MAX_CONDITION_BYTES, MAX_DB_NAME_LEN,
    MAX_INTERFACE_NAME_LEN, MAX_REASON_CHARS, MAX_SERVER_URL_LEN, MAX_SQL_IDENT_LEN, Manifest,
    ManifestError, ManifestErrorKind, NeedDelta, NeedVerb, NeedsChange, NeedsDiff, OutsideDecl,
    OutsideServer, Reason, Right, RightsDecl, RuntimeSupport, SUPPORTED_RUNTIME_VERSION,
    TableGrant, UnsupportedItem, compare_needs, parse_database_need, parse_database_ref,
    parse_manifest, parse_manifest_bytes, validate_app_name, validate_db_name,
};
pub use pack::{
    PackedPackage, generate_signing_key, pack_dir, pack_dir_to_file, pack_dir_with_limits,
    pack_entries, pack_entries_to_vec, pack_entries_with_limits,
};
pub use path::{
    BIN_APP_PATH, MANIFEST_PATH, MAX_PATH_BYTES, MAX_PATH_DEPTH, PathError, PathListError,
    QUERIES_PATH, SCHEMA_PATH, validate_entry_paths, validate_path, validate_source_dir_path,
};
pub use project::{
    MAX_PROJECT_BYTES, Only, PROJECT_PATH, Project, ProjectDatabase, ProjectSource, parse_project,
};
pub use unpack::{
    CleanupReport, DEFAULT_MAX_OPEN_SYNC_FDS, InstalledPackage, READONLY_EXEC_MODE,
    READONLY_FILE_MODE, STAGING_PREFIX, StagedPackage, UnpackSink, UnpackTimings,
    WRITABLE_DIR_MODE, cleanup_apps_dir, ensure_apps_dir, entry_mode, open_package_file_nofollow,
    remove_readonly_tree, unpack_file, unpack_file_with_limits, unpack_reader,
};
pub use verify::{
    DiscardSink, EntrySink, PackageReader, VerifiedHeader, verify_file, verify_reader,
    verify_reader_with_limits,
};

/// Prefix for publisher public keys in manifests (`ed25519:<64 lowercase hex digits>`).
pub const PUBLISHER_PREFIX: &str = "ed25519:";

/// Format a 32-byte hash or key as 64 lowercase hexadecimal ASCII characters.
pub fn format_hex_32(bytes: &[u8; 32]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(64);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

/// Format a 32-byte Ed25519 publisher key as `"ed25519:<64 lowercase hex digits>"`.
pub fn format_publisher_key(key: &[u8; 32]) -> String {
    let mut out = String::with_capacity(PUBLISHER_PREFIX.len() + 64);
    out.push_str(PUBLISHER_PREFIX);
    out.push_str(&format_hex_32(key));
    out
}

/// Parse `"ed25519:<64 lowercase hex digits>"` into a 32-byte key.
///
/// Enforces lowercase hex strictly; cryptographic key validity (canonical point, non-weak)
/// is checked separately by [`validate_publisher_key`].
pub fn parse_publisher_key(s: &str) -> Result<[u8; 32], &'static str> {
    let Some(hex) = s.strip_prefix(PUBLISHER_PREFIX) else {
        return Err("publisher must start with \"ed25519:\"");
    };
    let bytes = hex.as_bytes();
    if bytes.len() != 64 {
        return Err("publisher key must be 64 lowercase hex digits");
    }
    let mut out = [0u8; 32];
    let (chunks, _) = bytes.as_chunks::<2>();
    for (slot, pair) in out.iter_mut().zip(chunks) {
        let hi = decode_lower_hex_nibble(pair[0])
            .ok_or("publisher key must contain only lowercase hex digits")?;
        let lo = decode_lower_hex_nibble(pair[1])
            .ok_or("publisher key must contain only lowercase hex digits")?;
        *slot = (hi << 4) | lo;
    }
    Ok(out)
}

fn decode_lower_hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        _ => None,
    }
}

/// Validate that `bytes` is a canonically encoded, non-weak Ed25519 public key.
pub fn validate_publisher_key(bytes: &[u8; 32]) -> Result<VerifyingKey, PackageError> {
    let vk = VerifyingKey::from_bytes(bytes).map_err(|_| PackageError::InvalidPublisherKey)?;
    if vk.to_bytes() != *bytes {
        return Err(PackageError::InvalidPublisherKey);
    }
    if vk.is_weak() {
        return Err(PackageError::WeakPublisherKey);
    }
    Ok(vk)
}

/// Errors produced when packing, decoding, or verifying a package.
#[derive(Debug)]
pub enum PackageError {
    BadMagic([u8; 8]),
    Truncated(&'static str),
    IndexTooLarge {
        len: usize,
        max: usize,
    },
    MalformedIndex(frt_ipc::Malformed),
    EncodeIndex(frt_ipc::EncodeError),
    UnsupportedFormat(u16),
    TooManyEntries {
        count: usize,
        max: usize,
    },
    InvalidPath(PathError),
    InvalidPathList(PathListError),
    EntryTooLarge {
        path: String,
        size: u64,
        max: u64,
    },
    TotalSizeOverflow,
    TotalSizeTooLarge {
        total: u64,
        max: u64,
    },
    InvalidPublisherKey,
    WeakPublisherKey,
    InvalidSignature,
    EntryTruncated {
        path: String,
        expected: u64,
        actual: u64,
    },
    HashMismatch {
        path: String,
    },
    TrailingBytes,
    ManifestInvalidUtf8,
    InvalidManifestPublisher(String),
    PublisherMismatch {
        index: [u8; 32],
        manifest: [u8; 32],
    },
    SymlinkNotAllowed {
        path: String,
    },
    SpecialFileNotAllowed {
        path: String,
    },
    SourceModified {
        path: String,
    },
    RngFailed,
    Sink {
        path: String,
        source: io::Error,
    },
    Io(io::Error),
}

impl fmt::Display for PackageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BadMagic(m) => write!(f, "invalid package magic: {m:02x?}"),
            Self::Truncated(part) => write!(f, "package truncated while reading {part}"),
            Self::IndexTooLarge { len, max } => {
                write!(f, "package index too large: {len} bytes (max {max})")
            }
            Self::MalformedIndex(e) => write!(f, "malformed package index: {e}"),
            Self::EncodeIndex(e) => write!(f, "failed to encode package index: {e}"),
            Self::UnsupportedFormat(v) => write!(f, "unsupported package format version: {v}"),
            Self::TooManyEntries { count, max } => {
                write!(f, "too many package entries: {count} (max {max})")
            }
            Self::InvalidPath(e) => write!(f, "{e}"),
            Self::InvalidPathList(e) => write!(f, "{e}"),
            Self::EntryTooLarge { path, size, max } => {
                write!(f, "entry {path:?} is too large: {size} bytes (max {max})")
            }
            Self::TotalSizeOverflow => write!(f, "total package entry size overflows u64"),
            Self::TotalSizeTooLarge { total, max } => {
                write!(f, "total package size too large: {total} bytes (max {max})")
            }
            Self::InvalidPublisherKey => {
                write!(f, "invalid or non-canonical Ed25519 publisher key")
            }
            Self::WeakPublisherKey => write!(f, "weak small-order Ed25519 publisher key"),
            Self::InvalidSignature => write!(f, "invalid Ed25519 package signature"),
            Self::EntryTruncated {
                path,
                expected,
                actual,
            } => write!(
                f,
                "entry {path:?} truncated: got {actual} bytes, expected {expected}"
            ),
            Self::HashMismatch { path } => write!(f, "BLAKE3 hash mismatch for entry {path:?}"),
            Self::TrailingBytes => write!(f, "unexpected trailing bytes after last package entry"),
            Self::ManifestInvalidUtf8 => write!(f, "manifest.toml is not valid UTF-8"),
            Self::InvalidManifestPublisher(reason) => {
                write!(f, "invalid publisher in manifest.toml: {reason}")
            }
            Self::PublisherMismatch { index, manifest } => write!(
                f,
                "manifest.toml publisher {} does not match signing key {}",
                format_publisher_key(manifest),
                format_publisher_key(index),
            ),
            Self::SymlinkNotAllowed { path } => {
                write!(f, "symbolic links are not allowed in packages: {path:?}")
            }
            Self::SpecialFileNotAllowed { path } => {
                write!(f, "special files are not allowed in packages: {path:?}")
            }
            Self::SourceModified { path } => {
                write!(f, "source file {path:?} changed while packing")
            }
            Self::RngFailed => write!(f, "OS random number generator failed"),
            Self::Sink { path, source } => {
                write!(f, "sink failed while writing entry {path:?}: {source}")
            }
            Self::Io(e) => write!(f, "I/O error: {e}"),
        }
    }
}

impl std::error::Error for PackageError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::MalformedIndex(e) => Some(e),
            Self::EncodeIndex(e) => Some(e),
            Self::InvalidPath(e) => Some(e),
            Self::InvalidPathList(e) => Some(e),
            Self::Sink { source, .. } => Some(source),
            Self::Io(e) => Some(e),
            _ => None,
        }
    }
}

impl From<io::Error> for PackageError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

impl From<PathError> for PackageError {
    fn from(e: PathError) -> Self {
        Self::InvalidPath(e)
    }
}

impl From<PathListError> for PackageError {
    fn from(e: PathListError) -> Self {
        Self::InvalidPathList(e)
    }
}
