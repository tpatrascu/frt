//! Signed space lists, accounts, limits, and strict Ed25519 verification.
//!
//! All signatures use Ed25519 strict verification (`verify_strict`), rejecting non-canonical
//! keys, weak small-order points, malleable signatures, and mismatched domain separation labels.
//! Account keys are derived from both the owner's secret seed and the server's public key so
//! two servers cannot correlate the same customer (D5).

use std::fmt;

use ed25519_dalek::{Signer, SigningKey, VerifyingKey};
use zeroize::{Zeroize, ZeroizeOnDrop};

use crate::{
    AccountKey, ConnectionKey, DOMAIN_ACCOUNT_SEED, DOMAIN_SPACE_LIST, MAX_CONTACT_BYTES,
    MAX_LIST_KEYS, MAX_MESSAGE_BYTES, MAX_RETENTION_SECS, ServerKey, Signature, SpaceTag,
};

/// Default per-space storage quota (1 GB, per D8).
pub const DEFAULT_SPACE_BYTES: u64 = 1_000_000_000;
/// Default total storage quota across all spaces of a standard account (10 GB).
pub const DEFAULT_ACCOUNT_BYTES: u64 = 10_000_000_000;
/// Default maximum active spaces per standard account.
pub const DEFAULT_MAX_SPACES: u32 = 32;
/// Default maximum connection keys per space (1,000).
pub const DEFAULT_MAX_KEYS_PER_SPACE: u32 = 1_000;
/// Default maximum concurrent streams per space.
pub const DEFAULT_MAX_STREAMS_PER_SPACE: u32 = 8_192;
/// Default maximum pieces uploaded per device per hour.
pub const DEFAULT_MAX_PIECES_PER_DEVICE_HOUR: u32 = 3_600;
/// Default maximum payload bytes uploaded per device per hour (100 MB).
pub const DEFAULT_MAX_BYTES_PER_DEVICE_HOUR: u64 = 100_000_000;

/// Tight defaults for open self-registration accounts (per D5).
pub const OPEN_ACCOUNT_BYTES: u64 = 500_000_000;
pub const OPEN_SPACE_BYTES: u64 = 250_000_000;
pub const OPEN_MAX_SPACES: u32 = 4;
pub const OPEN_MAX_KEYS_PER_SPACE: u32 = 32;
pub const OPEN_MAX_STREAMS_PER_SPACE: u32 = 512;
pub const OPEN_MAX_PIECES_PER_DEVICE_HOUR: u32 = 1_200;
pub const OPEN_MAX_BYTES_PER_DEVICE_HOUR: u64 = 25_000_000;
pub const DEFAULT_MAX_OPEN_ACCOUNTS: u32 = 1_000;
pub const DEFAULT_MAX_SIGNUPS_PER_IP_HOUR: u32 = 5;

/// Errors from cryptographic validation or signing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CryptoError {
    InvalidKey,
    WeakKey,
    InvalidSignature,
    InvalidDomain,
    RngFailed,
}

impl fmt::Display for CryptoError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CryptoError::InvalidKey => write!(f, "invalid cryptographic key"),
            CryptoError::WeakKey => write!(f, "weak or small-order public key"),
            CryptoError::InvalidSignature => write!(f, "invalid signature"),
            CryptoError::InvalidDomain => write!(f, "invalid domain separation label"),
            CryptoError::RngFailed => write!(f, "system random number generator failed"),
        }
    }
}

impl std::error::Error for CryptoError {}

fn random_bytes<const N: usize>() -> Result<[u8; N], CryptoError> {
    let mut out = [0u8; N];
    getrandom::fill(&mut out).map_err(|_| CryptoError::RngFailed)?;
    Ok(out)
}

/// Validate that `bytes` is a canonically encoded, non-weak Ed25519 public key.
pub fn validate_ed25519_public(bytes: &[u8; 32]) -> Result<VerifyingKey, CryptoError> {
    let vk = VerifyingKey::from_bytes(bytes).map_err(|_| CryptoError::InvalidKey)?;
    if vk.to_bytes() != *bytes {
        return Err(CryptoError::InvalidKey);
    }
    if vk.is_weak() {
        return Err(CryptoError::WeakKey);
    }
    Ok(vk)
}

fn domain_input(domain: &str, msg: &[u8]) -> Result<Vec<u8>, CryptoError> {
    if !domain.starts_with("frt v1 ") {
        return Err(CryptoError::InvalidDomain);
    }
    let domain_len = u32::try_from(domain.len()).map_err(|_| CryptoError::InvalidDomain)?;
    let mut out = Vec::with_capacity(4 + domain.len() + msg.len());
    out.extend_from_slice(&domain_len.to_le_bytes());
    out.extend_from_slice(domain.as_bytes());
    out.extend_from_slice(msg);
    Ok(out)
}

fn sign_domain(key: &SigningKey, domain: &str, msg: &[u8]) -> Signature {
    let input = domain_input(domain, msg).expect("domain must start with 'frt v1 '");
    Signature(key.sign(&input).to_bytes())
}

/// Strictly verify an Ed25519 signature (`verify_strict`) with `"frt v1 "` domain separation.
pub fn verify_domain(
    public: &[u8; 32],
    domain: &str,
    msg: &[u8],
    sig: &Signature,
) -> Result<(), CryptoError> {
    let vk = validate_ed25519_public(public)?;
    let input = domain_input(domain, msg)?;
    let ed_sig = ed25519_dalek::Signature::from_bytes(&sig.0);
    vk.verify_strict(&input, &ed_sig)
        .map_err(|_| CryptoError::InvalidSignature)
}

impl AccountKey {
    pub fn verify(&self, domain: &str, msg: &[u8], sig: &Signature) -> Result<(), CryptoError> {
        verify_domain(&self.0, domain, msg, sig)
    }
}

impl ConnectionKey {
    pub fn verify(&self, domain: &str, msg: &[u8], sig: &Signature) -> Result<(), CryptoError> {
        verify_domain(&self.0, domain, msg, sig)
    }
}

/// Account Ed25519 secret key. Zeroized on drop and never printed in `Debug`.
#[derive(Clone, Zeroize, ZeroizeOnDrop)]
pub struct AccountSecret {
    seed: [u8; 32],
}

impl fmt::Debug for AccountSecret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "AccountSecret({:?})", self.public())
    }
}

impl AccountSecret {
    pub fn generate() -> Result<Self, CryptoError> {
        Ok(Self {
            seed: random_bytes()?,
        })
    }

    pub const fn from_seed(seed: [u8; 32]) -> Self {
        Self { seed }
    }

    pub const fn to_seed(&self) -> [u8; 32] {
        self.seed
    }

    /// Derive a server-specific account secret from the owner's secret seed and the server's key.
    ///
    /// Two different servers receive unrelated account keys for the same owner (D5).
    pub fn derive(owner_seed: &[u8; 32], server_key: ServerKey) -> Self {
        let mut hasher = blake3::Hasher::new_derive_key(DOMAIN_ACCOUNT_SEED);
        hasher.update(owner_seed);
        hasher.update(&server_key.0);
        Self {
            seed: *hasher.finalize().as_bytes(),
        }
    }

    pub fn public(&self) -> AccountKey {
        let signing = SigningKey::from_bytes(&self.seed);
        AccountKey(signing.verifying_key().to_bytes())
    }

    pub fn sign(&self, domain: &str, msg: &[u8]) -> Signature {
        let signing = SigningKey::from_bytes(&self.seed);
        sign_domain(&signing, domain, msg)
    }
}

/// Device connection Ed25519 secret key. Zeroized on drop and never printed in `Debug`.
#[derive(Clone, Zeroize, ZeroizeOnDrop)]
pub struct ConnectionSecret {
    seed: [u8; 32],
}

impl fmt::Debug for ConnectionSecret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ConnectionSecret({:?})", self.public())
    }
}

impl ConnectionSecret {
    pub fn generate() -> Result<Self, CryptoError> {
        Ok(Self {
            seed: random_bytes()?,
        })
    }

    pub const fn from_seed(seed: [u8; 32]) -> Self {
        Self { seed }
    }

    pub const fn to_seed(&self) -> [u8; 32] {
        self.seed
    }

    pub fn public(&self) -> ConnectionKey {
        let signing = SigningKey::from_bytes(&self.seed);
        ConnectionKey(signing.verifying_key().to_bytes())
    }
}

/// Server Ed25519 secret key. Zeroized on drop and never printed in `Debug`.
#[derive(Clone, Zeroize, ZeroizeOnDrop)]
pub struct ServerSecret {
    seed: [u8; 32],
}

impl fmt::Debug for ServerSecret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ServerSecret({:?})", self.public())
    }
}

impl ServerSecret {
    pub fn generate() -> Result<Self, CryptoError> {
        Ok(Self {
            seed: random_bytes()?,
        })
    }

    pub const fn from_seed(seed: [u8; 32]) -> Self {
        Self { seed }
    }

    pub const fn to_seed(&self) -> [u8; 32] {
        self.seed
    }

    pub fn public(&self) -> ServerKey {
        let signing = SigningKey::from_bytes(&self.seed);
        ServerKey(signing.verifying_key().to_bytes())
    }
}

/// How an account was created.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccountOrigin {
    /// Created manually by the server operator (`frt-server account new` / first-start code).
    Admin,
    /// Self-registered via `CreateAccount` while open registration was enabled (D5).
    OpenRegistration,
}

/// Limits enforced for an account on the mailbox shelf.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AccountLimits {
    /// Total stored payload bytes across all spaces of the account.
    pub max_bytes: u64,
    /// Maximum stored payload bytes for any single space of this account (default: 1 GB).
    pub max_space_bytes: u64,
    /// Maximum active spaces registered under this account.
    pub max_spaces: u32,
    /// Maximum connection keys allowed in a single space's list (default: 1,000).
    pub max_keys_per_space: u32,
    /// Maximum concurrent streams allowed in a single logical space.
    pub max_streams_per_space: u32,
    /// Maximum pieces a single device may upload to a space per hour.
    pub max_pieces_per_device_hour: u32,
    /// Maximum payload bytes a single device may upload to a space per hour.
    pub max_bytes_per_device_hour: u64,
}

impl Default for AccountLimits {
    fn default() -> Self {
        Self {
            max_bytes: DEFAULT_ACCOUNT_BYTES,
            max_space_bytes: DEFAULT_SPACE_BYTES,
            max_spaces: DEFAULT_MAX_SPACES,
            max_keys_per_space: DEFAULT_MAX_KEYS_PER_SPACE,
            max_streams_per_space: DEFAULT_MAX_STREAMS_PER_SPACE,
            max_pieces_per_device_hour: DEFAULT_MAX_PIECES_PER_DEVICE_HOUR,
            max_bytes_per_device_hour: DEFAULT_MAX_BYTES_PER_DEVICE_HOUR,
        }
    }
}

impl AccountLimits {
    /// Tight default limits for accounts created via open self-registration (D5).
    pub const fn open_registration() -> Self {
        Self {
            max_bytes: OPEN_ACCOUNT_BYTES,
            max_space_bytes: OPEN_SPACE_BYTES,
            max_spaces: OPEN_MAX_SPACES,
            max_keys_per_space: OPEN_MAX_KEYS_PER_SPACE,
            max_streams_per_space: OPEN_MAX_STREAMS_PER_SPACE,
            max_pieces_per_device_hour: OPEN_MAX_PIECES_PER_DEVICE_HOUR,
            max_bytes_per_device_hour: OPEN_MAX_BYTES_PER_DEVICE_HOUR,
        }
    }

    /// Check that all limit values are non-zero and consistent with wire bounds.
    pub fn validate(&self) -> Result<(), AccountError> {
        if self.max_bytes == 0
            || self.max_space_bytes == 0
            || self.max_spaces == 0
            || self.max_keys_per_space == 0
            || self.max_keys_per_space as usize > MAX_LIST_KEYS
            || self.max_streams_per_space == 0
            || self.max_pieces_per_device_hour == 0
            || self.max_bytes_per_device_hour == 0
        {
            return Err(AccountError::InvalidLimits);
        }
        Ok(())
    }

    /// Effective byte limit for a single space (never exceeds the account's total limit).
    pub const fn effective_space_bytes(&self) -> u64 {
        if self.max_space_bytes < self.max_bytes {
            self.max_space_bytes
        } else {
            self.max_bytes
        }
    }

    /// Public limits advertised to devices in `Hello -> Welcome`.
    pub const fn space_limits(&self) -> SpaceLimits {
        let space_bytes = self.effective_space_bytes();
        let max_piece = if (MAX_MESSAGE_BYTES as u64) < space_bytes {
            MAX_MESSAGE_BYTES as u32
        } else {
            space_bytes as u32
        };
        SpaceLimits {
            max_piece_bytes: max_piece,
            max_space_bytes: space_bytes,
            max_pieces_per_hour: self.max_pieces_per_device_hour,
            max_bytes_per_hour: self.max_bytes_per_device_hour,
            retention_secs: MAX_RETENTION_SECS,
        }
    }
}

/// Limits returned to an authorized device in `Hello -> Welcome`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpaceLimits {
    pub max_piece_bytes: u32,
    pub max_space_bytes: u64,
    pub max_pieces_per_hour: u32,
    pub max_bytes_per_hour: u64,
    pub retention_secs: u32,
}

/// Server-wide registration policy (D5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RegistrationPolicy {
    /// Invite-only (`false`) by default for self-hosted servers; `true` allows `CreateAccount`.
    pub open_registration: bool,
    /// Limits assigned to accounts created via `CreateAccount`.
    pub open_limits: AccountLimits,
    /// Maximum total open-registered accounts allowed on the server.
    pub max_open_accounts: u32,
    /// Maximum `CreateAccount` signups permitted per client IP (IPv4 `/32` or IPv6 `/64`) per hour.
    pub max_signups_per_ip_hour: u32,
}

impl Default for RegistrationPolicy {
    fn default() -> Self {
        Self {
            open_registration: false,
            open_limits: AccountLimits::open_registration(),
            max_open_accounts: DEFAULT_MAX_OPEN_ACCOUNTS,
            max_signups_per_ip_hour: DEFAULT_MAX_SIGNUPS_PER_IP_HOUR,
        }
    }
}

/// Persistent record of one account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountRecord {
    pub key: AccountKey,
    pub contact: Option<String>,
    pub limits: AccountLimits,
    pub created_at_ms: u64,
    pub origin: AccountOrigin,
}

/// Errors from account management or validation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccountError {
    InvalidKey(CryptoError),
    InvalidContact,
    InvalidLimits,
    AlreadyExists,
    NotFound,
}

impl fmt::Display for AccountError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AccountError::InvalidKey(err) => write!(f, "invalid account key: {err}"),
            AccountError::InvalidContact => write!(f, "invalid account contact"),
            AccountError::InvalidLimits => write!(f, "invalid account limits"),
            AccountError::AlreadyExists => write!(f, "account already exists"),
            AccountError::NotFound => write!(f, "account not found"),
        }
    }
}

impl std::error::Error for AccountError {}

/// Validate an optional contact string: non-empty, within [`MAX_CONTACT_BYTES`], no control chars.
pub fn validate_contact(contact: Option<&str>) -> Result<(), AccountError> {
    if let Some(text) = contact
        && (text.is_empty() || text.len() > MAX_CONTACT_BYTES || text.chars().any(char::is_control))
    {
        return Err(AccountError::InvalidContact);
    }
    Ok(())
}

/// Why creating or verifying a [`SpaceList`] failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpaceListError {
    InvalidNumber(u64),
    TooManyKeys(usize),
    UnsortedOrDuplicateKey,
    SelfReplacement,
    Crypto(CryptoError),
}

impl fmt::Display for SpaceListError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SpaceListError::InvalidNumber(n) => write!(f, "invalid space list number {n}"),
            SpaceListError::TooManyKeys(n) => write!(f, "too many keys in space list ({n})"),
            SpaceListError::UnsortedOrDuplicateKey => {
                write!(
                    f,
                    "space list keys must be strictly sorted without duplicates"
                )
            }
            SpaceListError::SelfReplacement => {
                write!(f, "space list cannot replace its own tag")
            }
            SpaceListError::Crypto(err) => write!(f, "space list crypto error: {err}"),
        }
    }
}

impl std::error::Error for SpaceListError {}

/// Account-signed list of device connection keys authorized for one space tag.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpaceList {
    pub account: AccountKey,
    pub tag: SpaceTag,
    /// Strictly increasing list sequence number (`1 <= number < u64::MAX`).
    pub number: u64,
    /// Authorized device connection keys, strictly sorted ascending with no duplicates.
    pub keys: Vec<ConnectionKey>,
    /// Previous active space tag replaced by this epoch rotation, if any.
    pub replaces: Option<SpaceTag>,
    /// Ed25519 signature by `account` over [`DOMAIN_SPACE_LIST`] and the canonical list body.
    pub sig: Signature,
}

impl SpaceList {
    pub(crate) fn signable_bytes_parts(
        account: AccountKey,
        tag: SpaceTag,
        number: u64,
        keys: &[ConnectionKey],
        replaces: Option<SpaceTag>,
    ) -> Vec<u8> {
        let cap = 32 + 32 + 8 + 4 + keys.len() * 32 + 1 + replaces.map_or(0, |_| 32);
        let mut out = Vec::with_capacity(cap);
        out.extend_from_slice(&account.0);
        out.extend_from_slice(&tag.0);
        out.extend_from_slice(&number.to_le_bytes());
        let count = u32::try_from(keys.len()).expect("key count fits in u32");
        out.extend_from_slice(&count.to_le_bytes());
        for key in keys {
            out.extend_from_slice(&key.0);
        }
        match replaces {
            Some(old) => {
                out.push(1);
                out.extend_from_slice(&old.0);
            }
            None => out.push(0),
        }
        out
    }

    /// Sort `keys`, validate all fields and public keys, and sign the space list with `secret`.
    pub fn sign(
        secret: &AccountSecret,
        tag: SpaceTag,
        number: u64,
        mut keys: Vec<ConnectionKey>,
        replaces: Option<SpaceTag>,
    ) -> Result<Self, SpaceListError> {
        if number == 0 || number == u64::MAX {
            return Err(SpaceListError::InvalidNumber(number));
        }
        if replaces == Some(tag) {
            return Err(SpaceListError::SelfReplacement);
        }
        if keys.len() > MAX_LIST_KEYS {
            return Err(SpaceListError::TooManyKeys(keys.len()));
        }
        keys.sort_unstable();
        for pair in keys.windows(2) {
            if pair[0] == pair[1] {
                return Err(SpaceListError::UnsortedOrDuplicateKey);
            }
        }
        for key in &keys {
            validate_ed25519_public(&key.0).map_err(SpaceListError::Crypto)?;
        }
        let account = secret.public();
        validate_ed25519_public(&account.0).map_err(SpaceListError::Crypto)?;
        let body = Self::signable_bytes_parts(account, tag, number, &keys, replaces);
        let sig = secret.sign(DOMAIN_SPACE_LIST, &body);
        Ok(Self {
            account,
            tag,
            number,
            keys,
            replaces,
            sig,
        })
    }

    /// Strictly verify structure, canonical key ordering, all Ed25519 public keys, and signature.
    pub fn verify(&self) -> Result<(), SpaceListError> {
        if self.number == 0 || self.number == u64::MAX {
            return Err(SpaceListError::InvalidNumber(self.number));
        }
        if self.replaces == Some(self.tag) {
            return Err(SpaceListError::SelfReplacement);
        }
        if self.keys.len() > MAX_LIST_KEYS {
            return Err(SpaceListError::TooManyKeys(self.keys.len()));
        }
        for pair in self.keys.windows(2) {
            if pair[0] >= pair[1] {
                return Err(SpaceListError::UnsortedOrDuplicateKey);
            }
        }
        let body = Self::signable_bytes_parts(
            self.account,
            self.tag,
            self.number,
            &self.keys,
            self.replaces,
        );
        self.account
            .verify(DOMAIN_SPACE_LIST, &body, &self.sig)
            .map_err(SpaceListError::Crypto)?;
        for key in &self.keys {
            validate_ed25519_public(&key.0).map_err(SpaceListError::Crypto)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn derived_account_keys_differ_across_servers() {
        let owner_seed = [0x11u8; 32];
        let s1 = ServerSecret::from_seed([0x22; 32]).public();
        let s2 = ServerSecret::from_seed([0x33; 32]).public();
        let a1 = AccountSecret::derive(&owner_seed, s1);
        let a2 = AccountSecret::derive(&owner_seed, s2);
        let a1_again = AccountSecret::derive(&owner_seed, s1);
        assert_eq!(a1.public(), a1_again.public());
        assert_ne!(a1.public(), a2.public());
    }

    #[test]
    fn space_list_sign_and_strict_verify() {
        let acct = AccountSecret::from_seed([1; 32]);
        let k1 = ConnectionSecret::from_seed([10; 32]).public();
        let k2 = ConnectionSecret::from_seed([20; 32]).public();
        let tag = SpaceTag([7; 32]);
        let list = SpaceList::sign(&acct, tag, 1, vec![k2, k1], None).unwrap();
        assert_eq!(list.keys, vec![k1.min(k2), k1.max(k2)]);
        assert_eq!(list.verify(), Ok(()));

        // Mutating any field invalidates the signature.
        let mut bad = list.clone();
        bad.number = 2;
        assert!(matches!(
            bad.verify(),
            Err(SpaceListError::Crypto(CryptoError::InvalidSignature))
        ));

        let mut bad_replaces = list.clone();
        bad_replaces.replaces = Some(tag);
        assert_eq!(bad_replaces.verify(), Err(SpaceListError::SelfReplacement));

        // Weak / small-order key (identity point: [1, 0, ..., 0]) is refused.
        let mut identity = [0u8; 32];
        identity[0] = 1;
        assert_eq!(
            SpaceList::sign(&acct, tag, 1, vec![ConnectionKey(identity)], None),
            Err(SpaceListError::Crypto(CryptoError::WeakKey))
        );
    }

    #[test]
    fn debug_never_exposes_secret_bytes() {
        let acct = AccountSecret::from_seed([0xab; 32]);
        let conn = ConnectionSecret::from_seed([0xcd; 32]);
        let srv = ServerSecret::from_seed([0xef; 32]);
        assert!(!format!("{acct:?}").contains("abab"));
        assert!(!format!("{conn:?}").contains("cdcd"));
        assert!(!format!("{srv:?}").contains("efef"));
    }
}
