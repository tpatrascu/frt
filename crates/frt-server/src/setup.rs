//! Server identity persistence, first-start setup codes, and terminal QR rendering.
//!
//! On first start, `frt-server` generates its Ed25519 `ServerSecret` (persisted atomically with
//! mode `0600` in `<data_dir>/server.key`), creates a first admin account in the mailbox database,
//! and outputs a checksummed [`SetupCode`] containing the server key, addresses, and one-time
//! first-account seed as both text and a scannable Unicode QR code in the terminal.
//!
//! The first-account seed is never written to disk; only its public `AccountKey` is stored.

use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::Path;

use frt_box::{AccountSecret, ServerKey, ServerSecret, validate_ed25519_public};
use qrcodegen::{QrCode, QrCodeEcc};

/// Prefix of every V1 server setup code.
pub const SETUP_CODE_PREFIX: &str = "frt-server-1:";

/// Domain separation label for the 4-byte setup-code checksum.
const DOMAIN_SETUP_CHECKSUM: &str = "frt v1 server setup code checksum";

/// Maximum addresses encoded in one setup code.
pub const MAX_SETUP_ADDRS: usize = 8;

/// Maximum UTF-8 byte length of a single address entry inside a setup code.
pub const MAX_SETUP_ADDR_BYTES: usize = 256;

/// Decoded contents of a server setup code printed at first start (or `account new`).
#[derive(Clone, PartialEq, Eq)]
pub struct SetupCode {
    pub server_key: ServerKey,
    pub addresses: Vec<String>,
    /// Optional 32-byte seed for an admin-created first account (never persisted on the server).
    pub account_seed: Option<[u8; 32]>,
}

impl fmt::Debug for SetupCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SetupCode")
            .field("server_key", &self.server_key)
            .field("addresses", &self.addresses)
            .field("has_account_seed", &self.account_seed.is_some())
            .finish()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SetupCodeError {
    BadPrefix,
    BadBase32,
    Truncated,
    BadChecksum,
    UnsupportedVersion(u8),
    InvalidServerKey,
    TooManyAddresses,
    InvalidAddress,
    TrailingBytes,
}

impl fmt::Display for SetupCodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "invalid server setup code: {self:?}")
    }
}

impl std::error::Error for SetupCodeError {}

impl SetupCode {
    /// Encode as `frt-server-1:<RFC4648-base32-no-pad>` with a 4-byte BLAKE3 checksum.
    pub fn encode(&self) -> Result<String, SetupCodeError> {
        if validate_ed25519_public(&self.server_key.0).is_err() {
            return Err(SetupCodeError::InvalidServerKey);
        }
        if self.addresses.len() > MAX_SETUP_ADDRS {
            return Err(SetupCodeError::TooManyAddresses);
        }
        let mut body = Vec::new();
        body.push(1u8); // V1
        body.extend_from_slice(&self.server_key.0);
        body.push(self.addresses.len() as u8);
        for addr in &self.addresses {
            if addr.is_empty()
                || addr.len() > MAX_SETUP_ADDR_BYTES
                || addr.chars().any(char::is_control)
            {
                return Err(SetupCodeError::InvalidAddress);
            }
            body.extend_from_slice(&(addr.len() as u16).to_le_bytes());
            body.extend_from_slice(addr.as_bytes());
        }
        match self.account_seed {
            Some(seed) => {
                body.push(1);
                body.extend_from_slice(&seed);
            }
            None => body.push(0),
        }
        let csum = setup_checksum(&body);
        body.extend_from_slice(&csum);
        Ok(format!("{SETUP_CODE_PREFIX}{}", base32_encode(&body)))
    }

    /// Decode and strictly verify checksum, version, server key, and addresses.
    pub fn decode(text: &str) -> Result<Self, SetupCodeError> {
        let trimmed = text.trim();
        let Some(encoded) = trimmed.strip_prefix(SETUP_CODE_PREFIX) else {
            return Err(SetupCodeError::BadPrefix);
        };
        let bytes = base32_decode(encoded).ok_or(SetupCodeError::BadBase32)?;
        if bytes.len() < 1 + 32 + 1 + 1 + 4 {
            return Err(SetupCodeError::Truncated);
        }
        let (body, checksum) = bytes.split_at(bytes.len() - 4);
        if setup_checksum(body) != checksum {
            return Err(SetupCodeError::BadChecksum);
        }

        let mut cur = body;
        let version = take_u8(&mut cur)?;
        if version != 1 {
            return Err(SetupCodeError::UnsupportedVersion(version));
        }
        let server_key = ServerKey(take_array::<32>(&mut cur)?);
        if validate_ed25519_public(&server_key.0).is_err() {
            return Err(SetupCodeError::InvalidServerKey);
        }
        let addr_count = usize::from(take_u8(&mut cur)?);
        if addr_count > MAX_SETUP_ADDRS {
            return Err(SetupCodeError::TooManyAddresses);
        }
        let mut addresses = Vec::with_capacity(addr_count);
        for _ in 0..addr_count {
            let len = usize::from(take_u16(&mut cur)?);
            if len == 0 || len > MAX_SETUP_ADDR_BYTES || cur.len() < len {
                return Err(SetupCodeError::InvalidAddress);
            }
            let (raw, rest) = cur.split_at(len);
            cur = rest;
            let addr = std::str::from_utf8(raw).map_err(|_| SetupCodeError::InvalidAddress)?;
            if addr.chars().any(char::is_control) {
                return Err(SetupCodeError::InvalidAddress);
            }
            addresses.push(addr.to_owned());
        }
        let account_seed = match take_u8(&mut cur)? {
            0 => None,
            1 => Some(take_array::<32>(&mut cur)?),
            _ => return Err(SetupCodeError::Truncated),
        };
        if !cur.is_empty() {
            return Err(SetupCodeError::TrailingBytes);
        }
        Ok(Self {
            server_key,
            addresses,
            account_seed,
        })
    }

    /// Derive the [`AccountSecret`] if this setup code carried a first-account seed.
    pub fn account_secret(&self) -> Option<AccountSecret> {
        self.account_seed.map(AccountSecret::from_seed)
    }
}

fn setup_checksum(body: &[u8]) -> [u8; 4] {
    let mut hasher = blake3::Hasher::new_derive_key(DOMAIN_SETUP_CHECKSUM);
    hasher.update(body);
    let out = hasher.finalize();
    let mut tag = [0u8; 4];
    tag.copy_from_slice(&out.as_bytes()[..4]);
    tag
}

fn take_u8(cur: &mut &[u8]) -> Result<u8, SetupCodeError> {
    let (&b, rest) = cur.split_first().ok_or(SetupCodeError::Truncated)?;
    *cur = rest;
    Ok(b)
}

fn take_u16(cur: &mut &[u8]) -> Result<u16, SetupCodeError> {
    let bytes = take_array::<2>(cur)?;
    Ok(u16::from_le_bytes(bytes))
}

fn take_array<const N: usize>(cur: &mut &[u8]) -> Result<[u8; N], SetupCodeError> {
    let (arr, rest) = cur.split_first_chunk().ok_or(SetupCodeError::Truncated)?;
    *cur = rest;
    Ok(*arr)
}

/// Render `text` as a compact terminal QR code using Unicode half-block characters (`▀`, `▄`, `█`,
/// ` `) with a 2-module quiet zone around all four edges.
pub fn render_terminal_qr(text: &str) -> Result<String, qrcodegen::DataTooLong> {
    let qr = QrCode::encode_text(text, QrCodeEcc::Low)?;
    let size = qr.size();
    let border = 2i32;
    let total = size + 2 * border;
    let is_dark = |x: i32, y: i32| -> bool {
        let qx = x - border;
        let qy = y - border;
        if qx < 0 || qy < 0 || qx >= size || qy >= size {
            false
        } else {
            qr.get_module(qx, qy)
        }
    };

    // Light background (`█` for white-on-dark terminal? No: standard terminals are often dark
    // background with bright foreground, so invert modules: foreground = light module, space =
    // dark module gives a clean light quiet zone with dark modules inside on dark terminals!).
    // Using white-foreground modules (quiet zone = full block `█`, dark module = space ` `)
    // guarantees high-contrast scannability on dark terminals; every pair of rows packs into one
    // terminal line via half-blocks.
    let mut out = String::new();
    let mut y = 0;
    while y < total {
        for x in 0..total {
            let top_light = !is_dark(x, y);
            let bot_light = if y + 1 < total {
                !is_dark(x, y + 1)
            } else {
                true
            };
            let ch = match (top_light, bot_light) {
                (true, true) => '█',
                (true, false) => '▀',
                (false, true) => '▄',
                (false, false) => ' ',
            };
            out.push(ch);
        }
        out.push('\n');
        y += 2;
    }
    Ok(out)
}

/// The key of a server that was started before.
pub fn load_server_key(path: &Path) -> io::Result<ServerSecret> {
    let seed: [u8; 32] = fs::read(path)?.try_into().map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{} must contain exactly 32 seed bytes", path.display()),
        )
    })?;
    let secret = ServerSecret::from_seed(seed);
    if validate_ed25519_public(&secret.public().0).is_err() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{} produced invalid Ed25519 key", path.display()),
        ));
    }
    Ok(secret)
}

/// Load an existing `ServerSecret` from `path`, or generate and atomically persist a new one
/// (mode `0600`) on first start. Returns `(secret, created_new)`.
pub fn load_or_create_server_key(path: &Path) -> io::Result<(ServerSecret, bool)> {
    match load_server_key(path) {
        Ok(secret) => Ok((secret, false)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            let secret = ServerSecret::generate()
                .map_err(|err| io::Error::other(format!("RNG failed: {err}")))?;
            write_secret_file_atomic(path, &secret.to_seed())?;
            Ok((secret, true))
        }
        Err(e) => Err(e),
    }
}

/// Atomically create a `0600` secret file (`temp -> write -> fsync -> rename -> dir fsync`).
fn write_secret_file_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "key path has no parent"))?;
    fs::create_dir_all(parent)?;
    let tmp = parent.join(format!(".server.key.tmp.{}", std::process::id()));
    let _ = fs::remove_file(&tmp);
    let mut file = OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(&tmp)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);
    fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600))?;
    fs::rename(&tmp, path)?;
    if let Ok(dir) = File::open(parent) {
        let _ = dir.sync_all();
    }
    Ok(())
}

/// Lowercase hexadecimal encoder (zero extra dependencies).
pub fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

/// Decode a fixed 32-byte key from 64 hex characters (case-insensitive).
pub fn hex_decode_32(text: &str) -> Option<[u8; 32]> {
    let trimmed = text.trim();
    if trimmed.len() != 64 {
        return None;
    }
    let bytes = trimmed.as_bytes();
    let mut out = [0u8; 32];
    for i in 0..32 {
        let hi = hex_nibble(bytes[i * 2])?;
        let lo = hex_nibble(bytes[i * 2 + 1])?;
        out[i] = (hi << 4) | lo;
    }
    Some(out)
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// RFC 4648 base32 (uppercase, no padding) for compact, case-tolerant setup codes.
pub fn base32_encode(data: &[u8]) -> String {
    const ALPHABET: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
    let mut out = String::with_capacity((data.len() * 8).div_ceil(5));
    let mut buf: u32 = 0;
    let mut bits: u32 = 0;
    for &b in data {
        buf = (buf << 8) | u32::from(b);
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            out.push(ALPHABET[((buf >> bits) & 0x1f) as usize] as char);
        }
    }
    if bits > 0 {
        out.push(ALPHABET[((buf << (5 - bits)) & 0x1f) as usize] as char);
    }
    out
}

/// RFC 4648 base32 decoder (case-insensitive, rejects non-zero trailing pad bits).
pub fn base32_decode(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len() * 5 / 8);
    let mut buf: u32 = 0;
    let mut bits: u32 = 0;
    for b in text.bytes() {
        let val: u32 = match b {
            b'A'..=b'Z' => u32::from(b - b'A'),
            b'a'..=b'z' => u32::from(b - b'a'),
            b'2'..=b'7' => u32::from(b - b'2' + 26),
            _ => return None,
        };
        buf = (buf << 5) | val;
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            out.push(((buf >> bits) & 0xff) as u8);
        }
    }
    if bits > 0 && (buf & ((1 << bits) - 1)) != 0 {
        return None;
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn setup_code_round_trips_detects_bit_flips_and_renders_qr() {
        let srv = ServerSecret::from_seed([0x42; 32]);
        let acct = AccountSecret::from_seed([0x77; 32]);
        let code = SetupCode {
            server_key: srv.public(),
            addresses: vec!["203.0.113.10:4433".into(), "box.example.com:4433".into()],
            account_seed: Some(acct.to_seed()),
        };

        let encoded = code.encode().unwrap();
        assert!(encoded.starts_with(SETUP_CODE_PREFIX));
        let decoded = SetupCode::decode(&encoded).unwrap();
        assert_eq!(decoded, code);
        assert_eq!(decoded.account_secret().unwrap().public(), acct.public());

        // Single character corruption is caught by checksum.
        let mut bytes = encoded.as_bytes().to_vec();
        let idx = bytes.len() - 3;
        bytes[idx] = if bytes[idx] == b'A' { b'B' } else { b'A' };
        let damaged = String::from_utf8(bytes).unwrap();
        assert!(SetupCode::decode(&damaged).is_err());

        // Debug never exposes the raw seed.
        assert!(!format!("{code:?}").contains("7777"));

        // QR renders non-empty half-block rows.
        let qr = render_terminal_qr(&encoded).unwrap();
        assert!(qr.lines().count() >= 10);
        assert!(qr.contains('█'));
    }

    #[test]
    fn iroh_public_key_matches_frt_box_server_key() {
        let srv = ServerSecret::from_seed([0x5a; 32]);
        let iroh_secret = iroh::SecretKey::from_bytes(&srv.to_seed());
        assert_eq!(*iroh_secret.public().as_bytes(), srv.public().0);
    }

    #[test]
    fn server_key_persists_with_0600_mode_and_reloads_identically() {
        let dir = std::path::PathBuf::from(format!("/var/tmp/frt-srv-key-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let key_path = dir.join("server.key");

        let (k1, created1) = load_or_create_server_key(&key_path).unwrap();
        assert!(created1);
        let mode = fs::metadata(&key_path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);

        let (k2, created2) = load_or_create_server_key(&key_path).unwrap();
        assert!(!created2);
        assert_eq!(k1.public(), k2.public());
        assert_eq!(k1.to_seed(), k2.to_seed());

        let _ = fs::remove_dir_all(&dir);
    }
}
