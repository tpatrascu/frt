//! Package index wire encoding, decoding, signing, and limit checks.

use ed25519_dalek::{Signer, SigningKey};
use frt_ipc::{Decoder, Encoder, HandleCursor, HandleSet};

use crate::path::{MANIFEST_PATH, QUERIES_PATH, SCHEMA_PATH, validate_entry_paths};
use crate::{PackageError, validate_publisher_key};

mod wire {
    include!(concat!(env!("OUT_DIR"), "/package_wire.rs"));
}

pub use wire::{Entry, PackageIndex};

/// 8-byte magic header at offset 0 of every `.frt` package file.
pub const MAGIC: &[u8; 8] = b"FRTPKG\0\x01";

/// Current package index format number.
pub const PACKAGE_FORMAT: u16 = 1;

/// Domain separator prefixed to raw index bytes before Ed25519 signing/verification.
pub const SIGNING_DOMAIN: &[u8] = b"frt-package-v1\0";

/// Byte length of an Ed25519 signature.
pub const SIGNATURE_LEN: usize = 64;

/// Maximum wire-encoded index size (4 MiB).
pub const MAX_INDEX_BYTES: usize = 4 * 1024 * 1024;

/// Maximum number of entries in a package.
pub const MAX_ENTRIES: usize = 20_000;

/// Default maximum total size across all entries (1 GiB).
pub const DEFAULT_MAX_TOTAL_BYTES: u64 = 1024 * 1024 * 1024;

/// Maximum size of `manifest.toml` (64 KiB).
pub const MAX_MANIFEST_BYTES: u64 = 64 * 1024;

/// Maximum size of `schema.sql` (1 MiB).
pub const MAX_SCHEMA_BYTES: u64 = 1024 * 1024;

/// Maximum size of `queries.sql` (1 MiB).
pub const MAX_QUERIES_BYTES: u64 = 1024 * 1024;

/// Size and entry-count limits enforced while packing and verifying packages.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PackageLimits {
    pub max_index_bytes: usize,
    pub max_entries: usize,
    pub max_total_bytes: u64,
    pub max_manifest_bytes: u64,
    pub max_schema_bytes: u64,
    pub max_queries_bytes: u64,
}

impl Default for PackageLimits {
    fn default() -> Self {
        Self {
            max_index_bytes: MAX_INDEX_BYTES,
            max_entries: MAX_ENTRIES,
            max_total_bytes: DEFAULT_MAX_TOTAL_BYTES,
            max_manifest_bytes: MAX_MANIFEST_BYTES,
            max_schema_bytes: MAX_SCHEMA_BYTES,
            max_queries_bytes: MAX_QUERIES_BYTES,
        }
    }
}

/// Validate a decoded or constructed [`PackageIndex`] against format, path, and size limits.
///
/// Returns the checked total byte size of all entry bodies.
pub fn validate_index(index: &PackageIndex, limits: &PackageLimits) -> Result<u64, PackageError> {
    if index.format != PACKAGE_FORMAT {
        return Err(PackageError::UnsupportedFormat(index.format));
    }
    if index.entries.len() > limits.max_entries {
        return Err(PackageError::TooManyEntries {
            count: index.entries.len(),
            max: limits.max_entries,
        });
    }

    let paths: Vec<&str> = index.entries.iter().map(|e| e.path.as_str()).collect();
    validate_entry_paths(&paths)?;

    let mut total = 0u64;
    for entry in &index.entries {
        let per_file_max = match entry.path.as_str() {
            MANIFEST_PATH => Some(limits.max_manifest_bytes),
            SCHEMA_PATH => Some(limits.max_schema_bytes),
            QUERIES_PATH => Some(limits.max_queries_bytes),
            _ => None,
        };
        if let Some(max) = per_file_max
            && entry.size > max
        {
            return Err(PackageError::EntryTooLarge {
                path: entry.path.clone(),
                size: entry.size,
                max,
            });
        }
        total = total
            .checked_add(entry.size)
            .ok_or(PackageError::TotalSizeOverflow)?;
        if total > limits.max_total_bytes {
            return Err(PackageError::TotalSizeTooLarge {
                total,
                max: limits.max_total_bytes,
            });
        }
    }

    Ok(total)
}

/// Validate and encode a [`PackageIndex`] into the canonical FRT wire format.
pub fn encode_index(index: &PackageIndex, limits: &PackageLimits) -> Result<Vec<u8>, PackageError> {
    validate_index(index, limits)?;
    let mut enc = Encoder::with_max_bytes(limits.max_index_bytes);
    index
        .encode_for(PACKAGE_FORMAT, &mut enc)
        .map_err(PackageError::EncodeIndex)?;
    Ok(enc.into_parts().0)
}

/// Decode and validate a wire-encoded [`PackageIndex`] directly via [`Decoder::new`].
///
/// Bypasses `frt_ipc::decode`'s 64 KiB message cap while still enforcing `limits.max_index_bytes`,
/// `MAX_DEPTH`, zero trailing bytes, format version 1, path rules, and entry size limits.
pub fn decode_index(
    bytes: &[u8],
    limits: &PackageLimits,
) -> Result<(PackageIndex, u64), PackageError> {
    if bytes.len() > limits.max_index_bytes {
        return Err(PackageError::IndexTooLarge {
            len: bytes.len(),
            max: limits.max_index_bytes,
        });
    }
    let mut cursor = HandleCursor::new(HandleSet::new());
    let mut dec = Decoder::new(bytes, &mut cursor);
    let index =
        PackageIndex::decode_for(PACKAGE_FORMAT, &mut dec).map_err(PackageError::MalformedIndex)?;
    dec.finish().map_err(PackageError::MalformedIndex)?;
    let total = validate_index(&index, limits)?;
    Ok((index, total))
}

/// Compute the package identity hash (`BLAKE3(index_bytes)`), used as the `apps/<hash>/` folder name.
pub fn index_hash(index_bytes: &[u8]) -> [u8; 32] {
    *blake3::hash(index_bytes).as_bytes()
}

fn signing_input(index_bytes: &[u8]) -> Vec<u8> {
    let mut msg = Vec::with_capacity(SIGNING_DOMAIN.len() + index_bytes.len());
    msg.extend_from_slice(SIGNING_DOMAIN);
    msg.extend_from_slice(index_bytes);
    msg
}

/// Sign raw wire-encoded index bytes with Ed25519 under `"frt-package-v1\0"`.
pub fn sign_index(signing_key: &SigningKey, index_bytes: &[u8]) -> [u8; SIGNATURE_LEN] {
    let msg = signing_input(index_bytes);
    signing_key.sign(&msg).to_bytes()
}

/// Validate `publisher` as a canonical non-weak Ed25519 key and strictly verify `signature`
/// over `"frt-package-v1\0" + index_bytes`.
pub fn verify_index_signature(
    publisher: &[u8; 32],
    index_bytes: &[u8],
    signature: &[u8; SIGNATURE_LEN],
) -> Result<(), PackageError> {
    let vk = validate_publisher_key(publisher)?;
    let msg = signing_input(index_bytes);
    let sig = ed25519_dalek::Signature::from_bytes(signature);
    vk.verify_strict(&msg, &sig)
        .map_err(|_| PackageError::InvalidSignature)
}
