//! The code with which an owner enters a server: the key of the server, its addresses and, if its
//! operator has made an account for the owner, the seed of that account.
//!
//! The server shows it at its first start, and the broker of the owner's device reads it.

use std::fmt;

use crate::{AccountSecret, ServerKey, validate_ed25519_public};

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
    use crate::ServerSecret;

    #[test]
    fn setup_code_round_trips_detects_bit_flips() {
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
    }
}
