//! Server identity persistence, first-start setup codes, and terminal QR rendering.
//!
//! On first start, `frt-server` generates its Ed25519 `ServerSecret` (persisted atomically with
//! mode `0600` in `<data_dir>/server.key`), creates a first admin account in the mailbox database,
//! and outputs a checksummed [`SetupCode`] containing the server key, addresses, and one-time
//! first-account seed as both text and a scannable Unicode QR code in the terminal.
//!
//! The first-account seed is never written to disk; only its public `AccountKey` is stored.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::Path;

pub use frt_box::setup::{SETUP_CODE_PREFIX, SetupCode, SetupCodeError};
use frt_box::{ServerSecret, validate_ed25519_public};
use qrcodegen::{QrCode, QrCodeEcc};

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_setup_code_fits_into_a_qr_code() {
        let code = SetupCode {
            server_key: ServerSecret::from_seed([0x42; 32]).public(),
            addresses: vec!["203.0.113.10:4433".into(), "box.example.com:4433".into()],
            account_seed: Some([0x77; 32]),
        };
        let qr = render_terminal_qr(&code.encode().unwrap()).unwrap();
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
