//! One-pass streaming verifier for `.frt` package files.

use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

use crate::index::{
    Entry, MAGIC, PackageIndex, PackageLimits, SIGNATURE_LEN, decode_index, index_hash,
    verify_index_signature,
};
use crate::manifest::{Manifest, ManifestError, parse_manifest_bytes};
use crate::path::MANIFEST_PATH;
use crate::{PackageError, format_hex_32, parse_publisher_key};

/// Fixed chunk size used when streaming entry bodies into BLAKE3 and an [`EntrySink`].
pub const STREAM_CHUNK_SIZE: usize = 64 * 1024;

/// Sink receiving entry bytes in a single forward pass as they are hashed and verified.
///
/// Entries are delivered in index order starting from entry 1 (after `manifest.toml`, which is
/// already verified and available on [`VerifiedHeader::manifest_bytes`]).
pub trait EntrySink {
    /// Called before streaming bytes for `entry`.
    fn start_entry(&mut self, entry: &Entry) -> io::Result<()>;

    /// Called with each non-empty chunk read for the current entry.
    fn write_chunk(&mut self, chunk: &[u8]) -> io::Result<()>;

    /// Called after all `entry.size` bytes have been read and the entry's BLAKE3 hash matched.
    fn finish_entry(&mut self, entry: &Entry) -> io::Result<()>;
}

/// An [`EntrySink`] that discards all bytes (used for integrity verification without unpacking).
#[derive(Debug, Default, Clone, Copy)]
pub struct DiscardSink;

impl EntrySink for DiscardSink {
    fn start_entry(&mut self, _entry: &Entry) -> io::Result<()> {
        Ok(())
    }

    fn write_chunk(&mut self, _chunk: &[u8]) -> io::Result<()> {
        Ok(())
    }

    fn finish_entry(&mut self, _entry: &Entry) -> io::Result<()> {
        Ok(())
    }
}

/// Verified package header, index, index hash, and `manifest.toml` bytes.
#[derive(Debug, Clone, PartialEq)]
pub struct VerifiedHeader {
    pub index: PackageIndex,
    pub index_hash: [u8; 32],
    pub total_bytes: u64,
    pub manifest_bytes: Vec<u8>,
}

impl VerifiedHeader {
    /// Signing publisher's Ed25519 public key bytes.
    pub fn publisher(&self) -> &[u8; 32] {
        &self.index.publisher
    }

    /// Lowercase hexadecimal `BLAKE3(index_bytes)`, used as the `apps/<hash>/` directory name.
    pub fn index_hash_hex(&self) -> String {
        format_hex_32(&self.index_hash)
    }

    /// `manifest.toml` contents as UTF-8 text.
    pub fn manifest_str(&self) -> Result<&str, std::str::Utf8Error> {
        std::str::from_utf8(&self.manifest_bytes)
    }

    /// Parse and strictly validate `manifest.toml`, also checking that `[app].publisher` matches
    /// the package signing key and that `schema.sql` exists when a database `defines` it.
    pub fn parse_manifest(&self) -> Result<Manifest, ManifestError> {
        let manifest = parse_manifest_bytes(&self.manifest_bytes)?;
        manifest.validate_against_header(self)?;
        Ok(manifest)
    }

    /// Look up an entry by path.
    pub fn entry(&self, path: &str) -> Option<&Entry> {
        if path == MANIFEST_PATH {
            return self.index.entries.first();
        }
        let rest = self.index.entries.get(1..)?;
        let pos = rest
            .binary_search_by(|e| e.path.as_bytes().cmp(path.as_bytes()))
            .ok()?;
        Some(&rest[pos])
    }
}

/// One-pass streaming package verifier positioned right after `manifest.toml`.
///
/// Opening a [`PackageReader`] completes steps 1–4 of package verification:
/// 1. reads magic, bounded index length, raw index bytes, and signature,
/// 2. decodes the index and enforces format, path, and size limits,
/// 3. validates the publisher key as canonical and non-weak, and verifies the Ed25519 signature
///    strictly over `"frt-package-v1\0" + index_bytes`,
/// 4. reads `manifest.toml`, verifies its BLAKE3 hash, and checks that `[app].publisher` matches
///    the signing key.
///
/// The caller may inspect [`header`](Self::header) and reject the package before streaming large
/// entries via [`stream_entries`](Self::stream_entries) or [`verify_remaining`](Self::verify_remaining).
pub struct PackageReader<R> {
    header: VerifiedHeader,
    reader: R,
}

impl<R: Read> PackageReader<R> {
    /// Open and verify the package header, signature, and `manifest.toml` with default limits.
    pub fn open(reader: R) -> Result<Self, PackageError> {
        Self::open_with_limits(reader, &PackageLimits::default())
    }

    /// Open and verify the package header, signature, and `manifest.toml` with explicit limits.
    pub fn open_with_limits(mut reader: R, limits: &PackageLimits) -> Result<Self, PackageError> {
        let mut magic = [0u8; 8];
        if !read_exact_or_eof(&mut reader, &mut magic)? {
            return Err(PackageError::Truncated("magic"));
        }
        if &magic != MAGIC {
            return Err(PackageError::BadMagic(magic));
        }

        let mut len_bytes = [0u8; 4];
        if !read_exact_or_eof(&mut reader, &mut len_bytes)? {
            return Err(PackageError::Truncated("index length"));
        }
        let index_len = u32::from_le_bytes(len_bytes) as usize;
        if index_len == 0 {
            return Err(PackageError::MalformedIndex(frt_ipc::Malformed::Truncated));
        }
        if index_len > limits.max_index_bytes {
            return Err(PackageError::IndexTooLarge {
                len: index_len,
                max: limits.max_index_bytes,
            });
        }

        let index_bytes = match read_exact_bounded(&mut reader, index_len)? {
            Ok(bytes) => bytes,
            Err(_) => return Err(PackageError::Truncated("index")),
        };

        let mut signature = [0u8; SIGNATURE_LEN];
        if !read_exact_or_eof(&mut reader, &mut signature)? {
            return Err(PackageError::Truncated("signature"));
        }

        let (index, total_bytes) = decode_index(&index_bytes, limits)?;
        verify_index_signature(&index.publisher, &index_bytes, &signature)?;
        let hash = index_hash(&index_bytes);

        let manifest_entry = &index.entries[0];
        let manifest_size =
            usize::try_from(manifest_entry.size).map_err(|_| PackageError::EntryTooLarge {
                path: manifest_entry.path.clone(),
                size: manifest_entry.size,
                max: limits.max_manifest_bytes,
            })?;
        let manifest_bytes = match read_exact_bounded(&mut reader, manifest_size)? {
            Ok(bytes) => bytes,
            Err(actual) => {
                return Err(PackageError::EntryTruncated {
                    path: manifest_entry.path.clone(),
                    expected: manifest_entry.size,
                    actual: actual as u64,
                });
            }
        };
        let actual_manifest_hash = blake3::hash(&manifest_bytes);
        if actual_manifest_hash != blake3::Hash::from_bytes(manifest_entry.hash) {
            return Err(PackageError::HashMismatch {
                path: manifest_entry.path.clone(),
            });
        }

        let manifest_publisher = extract_manifest_publisher(&manifest_bytes)?;
        if manifest_publisher != index.publisher {
            return Err(PackageError::PublisherMismatch {
                index: index.publisher,
                manifest: manifest_publisher,
            });
        }

        Ok(Self {
            header: VerifiedHeader {
                index,
                index_hash: hash,
                total_bytes,
                manifest_bytes,
            },
            reader,
        })
    }

    /// Inspect the verified header, index, and `manifest.toml` before streaming entry bodies.
    pub fn header(&self) -> &VerifiedHeader {
        &self.header
    }

    /// Stream every entry after `manifest.toml` in fixed 64 KiB chunks simultaneously into BLAKE3
    /// and `sink`, then require exact EOF immediately after the last entry.
    pub fn stream_entries<S: EntrySink>(
        mut self,
        sink: &mut S,
    ) -> Result<VerifiedHeader, PackageError> {
        let mut buf = vec![0u8; STREAM_CHUNK_SIZE];

        for entry in &self.header.index.entries[1..] {
            sink.start_entry(entry)
                .map_err(|source| PackageError::Sink {
                    path: entry.path.clone(),
                    source,
                })?;

            let mut hasher = blake3::Hasher::new();
            let mut remaining = entry.size;
            while remaining > 0 {
                let want = usize::try_from(remaining)
                    .unwrap_or(buf.len())
                    .min(buf.len());
                let n = read_some(&mut self.reader, &mut buf[..want])?;
                if n == 0 {
                    return Err(PackageError::EntryTruncated {
                        path: entry.path.clone(),
                        expected: entry.size,
                        actual: entry.size - remaining,
                    });
                }
                hasher.update(&buf[..n]);
                sink.write_chunk(&buf[..n])
                    .map_err(|source| PackageError::Sink {
                        path: entry.path.clone(),
                        source,
                    })?;
                remaining -= n as u64;
            }

            let actual_hash = hasher.finalize();
            if actual_hash != blake3::Hash::from_bytes(entry.hash) {
                return Err(PackageError::HashMismatch {
                    path: entry.path.clone(),
                });
            }

            sink.finish_entry(entry)
                .map_err(|source| PackageError::Sink {
                    path: entry.path.clone(),
                    source,
                })?;
        }

        let mut trailing = [0u8; 1];
        if read_some(&mut self.reader, &mut trailing)? != 0 {
            return Err(PackageError::TrailingBytes);
        }

        Ok(self.header)
    }

    /// Verify every remaining entry's BLAKE3 hash and trailing EOF without writing them out.
    pub fn verify_remaining(self) -> Result<VerifiedHeader, PackageError> {
        self.stream_entries(&mut DiscardSink)
    }
}

/// Verify an entire package from `reader` in one pass using default limits.
pub fn verify_reader<R: Read>(reader: R) -> Result<VerifiedHeader, PackageError> {
    verify_reader_with_limits(reader, &PackageLimits::default())
}

/// Verify an entire package from `reader` in one pass using explicit limits.
pub fn verify_reader_with_limits<R: Read>(
    reader: R,
    limits: &PackageLimits,
) -> Result<VerifiedHeader, PackageError> {
    PackageReader::open_with_limits(reader, limits)?.verify_remaining()
}

/// Open and verify an entire package file on disk in one pass using default limits.
pub fn verify_file(path: &Path) -> Result<VerifiedHeader, PackageError> {
    let file = File::open(path)?;
    verify_reader(file)
}

fn read_some<R: Read>(reader: &mut R, buf: &mut [u8]) -> io::Result<usize> {
    loop {
        match reader.read(buf) {
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            other => return other,
        }
    }
}

/// Read exactly `buf.len()` bytes, returning `Ok(false)` if EOF is reached early.
fn read_exact_or_eof<R: Read>(reader: &mut R, mut buf: &mut [u8]) -> io::Result<bool> {
    while !buf.is_empty() {
        let n = read_some(reader, buf)?;
        if n == 0 {
            return Ok(false);
        }
        buf = &mut buf[n..];
    }
    Ok(true)
}

/// Read `exact_len` bytes in bounded chunks so a truncated input claiming a huge length does not
/// pre-allocate `exact_len` bytes.
fn read_exact_bounded<R: Read>(
    reader: &mut R,
    exact_len: usize,
) -> io::Result<Result<Vec<u8>, usize>> {
    let mut out = Vec::with_capacity(exact_len.min(STREAM_CHUNK_SIZE));
    let mut chunk = [0u8; 16 * 1024];
    while out.len() < exact_len {
        let want = (exact_len - out.len()).min(chunk.len());
        let n = read_some(reader, &mut chunk[..want])?;
        if n == 0 {
            return Ok(Err(out.len()));
        }
        out.extend_from_slice(&chunk[..n]);
    }
    Ok(Ok(out))
}

/// Extract `[app].publisher` from `manifest.toml` bytes.
///
/// Enforces UTF-8, a single `[app]` table, a single `publisher = "ed25519:<64 lowercase hex>"`
/// entry inside `[app]`, and rejects multi-line or unterminated strings that could confuse section
/// scanning. Full TOML subset validation lives in `manifest.rs`.
pub(crate) fn extract_manifest_publisher(manifest_bytes: &[u8]) -> Result<[u8; 32], PackageError> {
    let text =
        std::str::from_utf8(manifest_bytes).map_err(|_| PackageError::ManifestInvalidUtf8)?;

    let mut seen_app = false;
    let mut in_app = false;
    let mut array_depth = 0usize;
    let mut found_publisher: Option<[u8; 32]> = None;

    for raw_line in text.split('\n') {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        let stripped = strip_line_comment(line)?;
        let trimmed = stripped.trim_matches(|c| c == ' ' || c == '\t');
        if trimmed.is_empty() {
            continue;
        }

        if array_depth == 0 && trimmed.starts_with('[') {
            if trimmed.starts_with("[[") {
                in_app = false;
            } else if let Some(inner) = trimmed.strip_prefix('[').and_then(|s| s.strip_suffix(']'))
            {
                let section = inner.trim_matches(|c| c == ' ' || c == '\t');
                if section == "app" {
                    if seen_app {
                        return Err(PackageError::InvalidManifestPublisher(
                            "duplicate [app] section".into(),
                        ));
                    }
                    seen_app = true;
                    in_app = true;
                } else {
                    in_app = false;
                }
            } else {
                in_app = false;
            }
            continue;
        }

        if array_depth == 0
            && in_app
            && let Some((raw_key, raw_val)) = trimmed.split_once('=')
        {
            let key = raw_key.trim_matches(|c| c == ' ' || c == '\t');
            if key == "publisher" {
                if found_publisher.is_some() {
                    return Err(PackageError::InvalidManifestPublisher(
                        "duplicate publisher key in [app]".into(),
                    ));
                }
                let val = raw_val.trim_matches(|c| c == ' ' || c == '\t');
                let decoded = decode_toml_basic_string(val)?;
                let key_bytes = parse_publisher_key(&decoded)
                    .map_err(|msg| PackageError::InvalidManifestPublisher(msg.into()))?;
                found_publisher = Some(key_bytes);
            }
        }

        update_array_depth(trimmed, &mut array_depth)?;
    }

    found_publisher
        .ok_or_else(|| PackageError::InvalidManifestPublisher("missing [app].publisher".into()))
}

fn strip_line_comment(line: &str) -> Result<&str, PackageError> {
    let bytes = line.as_bytes();
    let mut i = 0usize;
    let mut in_str = false;
    let mut escaped = false;
    while i < bytes.len() {
        let b = bytes[i];
        if in_str {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_str = false;
            }
            i += 1;
        } else {
            if b == b'#' {
                return Ok(&line[..i]);
            }
            if bytes[i..].starts_with(b"\"\"\"") || bytes[i..].starts_with(b"'''") {
                return Err(PackageError::InvalidManifestPublisher(
                    "multi-line strings are not allowed".into(),
                ));
            }
            if b == b'"' {
                in_str = true;
            }
            i += 1;
        }
    }
    if in_str {
        return Err(PackageError::InvalidManifestPublisher(
            "unterminated string literal".into(),
        ));
    }
    Ok(line)
}

fn update_array_depth(line: &str, depth: &mut usize) -> Result<(), PackageError> {
    let bytes = line.as_bytes();
    let mut in_str = false;
    let mut escaped = false;
    for &b in bytes {
        if in_str {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_str = false;
            }
        } else {
            match b {
                b'"' => in_str = true,
                b'[' => {
                    *depth = depth.checked_add(1).ok_or_else(|| {
                        PackageError::InvalidManifestPublisher("array nesting too deep".into())
                    })?;
                }
                b']' => {
                    *depth = depth.checked_sub(1).ok_or_else(|| {
                        PackageError::InvalidManifestPublisher("unexpected ']' in manifest".into())
                    })?;
                }
                _ => {}
            }
        }
    }
    Ok(())
}

fn decode_toml_basic_string(raw: &str) -> Result<String, PackageError> {
    let Some(inner) = raw.strip_prefix('"').and_then(|s| s.strip_suffix('"')) else {
        return Err(PackageError::InvalidManifestPublisher(
            "publisher must be a double-quoted string".into(),
        ));
    };
    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.chars();
    while let Some(ch) = chars.next() {
        match ch {
            '"' => {
                return Err(PackageError::InvalidManifestPublisher(
                    "unexpected quote in publisher string".into(),
                ));
            }
            '\\' => match chars.next() {
                Some('"') => out.push('"'),
                Some('\\') => out.push('\\'),
                Some('n') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some('u') => {
                    let mut code = 0u32;
                    for _ in 0..4 {
                        let digit = chars.next().ok_or_else(|| {
                            PackageError::InvalidManifestPublisher(
                                "incomplete \\uXXXX escape".into(),
                            )
                        })?;
                        let val = digit.to_digit(16).ok_or_else(|| {
                            PackageError::InvalidManifestPublisher(
                                "invalid hex digit in \\uXXXX escape".into(),
                            )
                        })?;
                        code = (code << 4) | val;
                    }
                    let decoded = char::from_u32(code).ok_or_else(|| {
                        PackageError::InvalidManifestPublisher(
                            "invalid Unicode scalar in \\uXXXX escape".into(),
                        )
                    })?;
                    out.push(decoded);
                }
                _ => {
                    return Err(PackageError::InvalidManifestPublisher(
                        "unsupported escape sequence in publisher string".into(),
                    ));
                }
            },
            c => out.push(c),
        }
    }
    Ok(out)
}
