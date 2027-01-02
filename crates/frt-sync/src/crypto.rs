//! Cryptographic primitives for `frt-sync`.
//!
//! All signatures use Ed25519 with strict verification (`verify_strict`), rejecting non-canonical
//! `S`, non-canonical public keys, and small-order points. All signatures and KDFs use explicit
//! `"frt v1 <purpose>"` domain separation.
//!
//! Symmetric encryption uses XChaCha20-Poly1305 with fresh 24-byte OS-random nonces and mandatory
//! AAD so backup restores can never cause nonce reuse.
//!
//! Epoch key wrapping uses RFC 9180 single-shot HPKE (`DHKEM(X25519, HKDF-SHA256)`, `HKDF-SHA256`,
//! `ChaCha20Poly1305`) binding `(space, epoch, recipient_device_key)` in `info`.

use std::fmt;

use blake3::Hasher;
use chacha20poly1305::XChaCha20Poly1305;
use chacha20poly1305::aead::array::Array;
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use ed25519_dalek::{Signer, SigningKey, VerifyingKey};
use hpke::aead::ChaCha20Poly1305 as HpkeAead;
use hpke::kdf::HkdfSha256 as HpkeKdf;
use hpke::kem::X25519HkdfSha256 as HpkeKem;
use hpke::rand_core::{Infallible, TryCryptoRng, TryRng};
use hpke::{
    Deserializable, OpModeR, OpModeS, Serializable, single_shot_open, single_shot_seal,
    single_shot_seal_with_rng,
};
use x25519_dalek::{PublicKey as X25519DalekPublic, StaticSecret};
use zeroize::{Zeroize, ZeroizeOnDrop};

/// Domain separation labels. Every signature and KDF starts with `"frt v1 "`.
pub const DOMAIN_DEVICE_CERT: &str = "frt v1 device cert";
pub const DOMAIN_DEVICE_OWNER: &str = "frt v1 device owner";
pub const DOMAIN_CONNECTION_CERT: &str = "frt v1 connection cert";
pub const DOMAIN_CONTACT: &str = "frt v1 contact";
pub const DOMAIN_PERSON_CARD: &str = "frt v1 person card";
pub const DOMAIN_ANNOUNCEMENT: &str = "frt v1 announcement";
pub const DOMAIN_ENVELOPE: &str = "frt v1 envelope";
pub const DOMAIN_ENVELOPE_HASH: &str = "frt v1 envelope hash";
pub const DOMAIN_ORDER_BATCH: &str = "frt v1 order batch";
pub const DOMAIN_HOME_CHECKPOINT: &str = "frt v1 home checkpoint";
pub const DOMAIN_KEY_WRAP: &str = "frt v1 key wrap";
pub const DOMAIN_GOV_OP: &str = "frt v1 governance op";
pub const DOMAIN_WIRE_MESSAGE: &str = "frt v1 wire message";
pub const DOMAIN_REMOVED_NOTICE: &str = "frt v1 removed notice";
pub const DOMAIN_JOIN_REQUEST: &str = "frt v1 join request";
pub const DOMAIN_LEAVE_REQUEST: &str = "frt v1 leave request";
pub const DOMAIN_JOIN_FRAME: &str = "frt v1 join frame";
pub const DOMAIN_SPACE_TAG: &str = "frt v1 space tag";
pub const DOMAIN_PAIRING_DIGITS: &str = "frt v1 pairing digits";
pub const DOMAIN_PAIRING_PROMISE: &str = "frt v1 pairing promise";
pub const DOMAIN_PAIRING_TALK: &str = "frt v1 pairing talk";
pub const DOMAIN_PAIRING_GIFT: &str = "frt v1 pairing gift";
pub const DOMAIN_PAIRING_SPACES: &str = "frt v1 pairing spaces";
pub const DOMAIN_PAIRING_TEXT: &str = "frt v1 pairing text";
pub const DOMAIN_INVITE_HASH: &str = "frt v1 invite secret hash";
pub const DOMAIN_INVITE_TEXT: &str = "frt v1 invitation text";
pub const DOMAIN_HPKE_INFO: &str = "frt v1 hpke epoch key";
pub const DOMAIN_DEVICE_ED_SEED: &str = "frt v1 device ed25519 seed";
pub const DOMAIN_DEVICE_X_SEED: &str = "frt v1 device x25519 seed";
pub const DOMAIN_ROW_LTHASH: &str = "frt v1 row lthash";
pub const DOMAIN_ROW_DIGEST: &str = "frt v1 row digest";
pub const DOMAIN_LOG_ENTRY: &str = "frt v1 log entry";
pub const DOMAIN_SPACE_STATE: &str = "frt v1 space state";

/// Errors from cryptographic operations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CryptoError {
    InvalidKey,
    WeakKey,
    InvalidSignature,
    InvalidDomain,
    AeadFailed,
    HpkeFailed,
    InvalidMac,
    RngFailed,
}

impl fmt::Display for CryptoError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CryptoError::InvalidKey => write!(f, "invalid cryptographic key"),
            CryptoError::WeakKey => write!(f, "weak or small-order public key"),
            CryptoError::InvalidSignature => write!(f, "invalid signature"),
            CryptoError::InvalidDomain => write!(f, "invalid domain separation label"),
            CryptoError::AeadFailed => write!(f, "AEAD encryption or decryption failed"),
            CryptoError::HpkeFailed => write!(f, "HPKE seal or open failed"),
            CryptoError::InvalidMac => write!(f, "MAC verification failed"),
            CryptoError::RngFailed => write!(f, "system random number generator failed"),
        }
    }
}

impl std::error::Error for CryptoError {}

/// Fill an array with OS cryptographically secure random bytes.
pub fn random_bytes<const N: usize>() -> Result<[u8; N], CryptoError> {
    let mut out = [0u8; N];
    getrandom::fill(&mut out).map_err(|_| CryptoError::RngFailed)?;
    Ok(out)
}

/// Constant-time equality for 32-byte values (MACs, tags, secrets).
pub fn ct_eq_32(a: &[u8; 32], b: &[u8; 32]) -> bool {
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// Ed25519 public key of a person (signs device certs and owner governance decisions).
#[derive(Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PersonKey(pub [u8; 32]);

/// Ed25519 public key of a device (signs changes, envelopes, wire messages).
#[derive(Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DeviceKey(pub [u8; 32]);

/// Ed25519 public key of a device's sync service connection (Y3).
#[derive(Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ConnectionKey(pub [u8; 32]);

/// X25519 public key of a device (receives HPKE-wrapped epoch keys).
#[derive(Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct X25519Public(pub [u8; 32]);

/// Ed25519 signature (64 bytes).
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Signature(pub [u8; 64]);

impl Default for Signature {
    fn default() -> Self {
        Self([0u8; 64])
    }
}

/// XChaCha20-Poly1305 24-byte nonce.
#[derive(Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Nonce(pub [u8; 24]);

/// Hidden 32-byte space routing tag derived from `(epoch_key, space)`.
#[derive(Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SpaceTag(pub [u8; 32]);

fn fmt_short_hex(f: &mut fmt::Formatter<'_>, name: &str, bytes: &[u8]) -> fmt::Result {
    write!(f, "{name}(")?;
    for b in bytes.iter().take(6) {
        write!(f, "{b:02x}")?;
    }
    write!(f, "..)")
}

impl fmt::Debug for PersonKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt_short_hex(f, "PersonKey", &self.0)
    }
}

impl fmt::Debug for DeviceKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt_short_hex(f, "DeviceKey", &self.0)
    }
}

impl fmt::Debug for ConnectionKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt_short_hex(f, "ConnectionKey", &self.0)
    }
}

impl fmt::Debug for X25519Public {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt_short_hex(f, "X25519Public", &self.0)
    }
}

impl fmt::Debug for Signature {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt_short_hex(f, "Signature", &self.0)
    }
}

impl fmt::Debug for Nonce {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt_short_hex(f, "Nonce", &self.0)
    }
}

impl fmt::Debug for SpaceTag {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt_short_hex(f, "SpaceTag", &self.0)
    }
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

/// Validate that `public` is not a low-order X25519 point (which yields an all-zero DH secret).
pub fn validate_x25519_public(public: X25519Public) -> Result<(), CryptoError> {
    // Any clamped scalar is a multiple of 8, so multiplying any point of order dividing 8 yields
    // the all-zero point (non-contributory).
    let probe = StaticSecret::from([0x42u8; 32]);
    let shared = probe.diffie_hellman(&X25519DalekPublic::from(public.0));
    if !shared.was_contributory() {
        return Err(CryptoError::WeakKey);
    }
    Ok(())
}

/// Prefix `msg` unambiguously with a `"frt v1 "` domain label.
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

/// Verify an Ed25519 signature strictly (`verify_strict`) with `"frt v1 "` domain separation.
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

impl PersonKey {
    pub fn verify(&self, domain: &str, msg: &[u8], sig: &Signature) -> Result<(), CryptoError> {
        verify_domain(&self.0, domain, msg, sig)
    }

    /// Somebody for whom nobody has a secret key. Only for tests.
    pub const fn from_u64_id(id: u64) -> Self {
        let mut bytes = [0u8; 32];
        let le = id.to_le_bytes();
        bytes[0] = le[0];
        bytes[1] = le[1];
        bytes[2] = le[2];
        bytes[3] = le[3];
        bytes[4] = le[4];
        bytes[5] = le[5];
        bytes[6] = le[6];
        bytes[7] = le[7];
        Self(bytes)
    }
}

impl DeviceKey {
    pub fn verify(&self, domain: &str, msg: &[u8], sig: &Signature) -> Result<(), CryptoError> {
        verify_domain(&self.0, domain, msg, sig)
    }

    /// Deterministic test-only/helper placeholder key from a `u64` (not a signing keypair).
    pub const fn from_u64_id(id: u64) -> Self {
        let mut bytes = [0u8; 32];
        let le = id.to_le_bytes();
        bytes[0] = le[0];
        bytes[1] = le[1];
        bytes[2] = le[2];
        bytes[3] = le[3];
        bytes[4] = le[4];
        bytes[5] = le[5];
        bytes[6] = le[6];
        bytes[7] = le[7];
        Self(bytes)
    }
}

impl ConnectionKey {
    pub fn verify(&self, domain: &str, msg: &[u8], sig: &Signature) -> Result<(), CryptoError> {
        verify_domain(&self.0, domain, msg, sig)
    }
}

/// Person Ed25519 secret key. Zeroized on drop.
#[derive(Clone, Zeroize, ZeroizeOnDrop)]
pub struct PersonSecret {
    seed: [u8; 32],
}

impl fmt::Debug for PersonSecret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "PersonSecret({:?})", self.public())
    }
}

impl PersonSecret {
    pub fn generate() -> Result<Self, CryptoError> {
        Ok(Self {
            seed: random_bytes()?,
        })
    }

    pub fn from_seed(seed: [u8; 32]) -> Self {
        Self { seed }
    }

    pub fn to_seed(&self) -> [u8; 32] {
        self.seed
    }

    pub fn public(&self) -> PersonKey {
        let sk = SigningKey::from_bytes(&self.seed);
        PersonKey(sk.verifying_key().to_bytes())
    }

    pub fn sign(&self, domain: &str, msg: &[u8]) -> Signature {
        let sk = SigningKey::from_bytes(&self.seed);
        sign_domain(&sk, domain, msg)
    }
}

impl PersonKey {
    /// The same key for encryption. What is encrypted for it says what it is for, as everything that is
    /// signed does, so neither can be taken for the other.
    pub fn x25519(&self) -> Result<X25519Public, CryptoError> {
        let public = validate_ed25519_public(&self.0)?;
        Ok(X25519Public(public.to_montgomery().to_bytes()))
    }
}

impl PersonSecret {
    /// Open what somebody has encrypted for [`PersonKey::x25519`].
    pub(crate) fn hpke_open(
        &self,
        enc_key: &[u8; 32],
        info: &[u8],
        ciphertext: &[u8],
    ) -> Result<Vec<u8>, CryptoError> {
        let mut secret = SigningKey::from_bytes(&self.seed).to_scalar_bytes();
        let opened = hpke_open_raw(&secret, enc_key, info, &[], ciphertext);
        secret.zeroize();
        opened
    }
}

/// Device secret keys: Ed25519 signing key + X25519 key-agreement key. Zeroized on drop.
#[derive(Clone, Zeroize, ZeroizeOnDrop)]
pub struct DeviceSecret {
    ed_seed: [u8; 32],
    x_seed: [u8; 32],
}

impl fmt::Debug for DeviceSecret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "DeviceSecret({:?})", self.public())
    }
}

impl DeviceSecret {
    pub fn generate() -> Result<Self, CryptoError> {
        Ok(Self {
            ed_seed: random_bytes()?,
            x_seed: random_bytes()?,
        })
    }

    pub fn from_seeds(ed_seed: [u8; 32], x_seed: [u8; 32]) -> Self {
        Self { ed_seed, x_seed }
    }

    /// Deterministically derive independent Ed25519 and X25519 secret keys from one 32-byte seed.
    pub fn from_seed(seed: [u8; 32]) -> Self {
        let ed_seed = blake3::derive_key(DOMAIN_DEVICE_ED_SEED, &seed);
        let x_seed = blake3::derive_key(DOMAIN_DEVICE_X_SEED, &seed);
        Self { ed_seed, x_seed }
    }

    pub fn to_seeds(&self) -> ([u8; 32], [u8; 32]) {
        (self.ed_seed, self.x_seed)
    }

    pub fn public(&self) -> DeviceKey {
        let sk = SigningKey::from_bytes(&self.ed_seed);
        DeviceKey(sk.verifying_key().to_bytes())
    }

    pub fn x25519_public(&self) -> X25519Public {
        let secret = StaticSecret::from(self.x_seed);
        X25519Public(X25519DalekPublic::from(&secret).to_bytes())
    }

    pub fn sign(&self, domain: &str, msg: &[u8]) -> Signature {
        let sk = SigningKey::from_bytes(&self.ed_seed);
        sign_domain(&sk, domain, msg)
    }

    /// Open an HPKE-wrapped epoch key or secret addressed to this device.
    pub fn hpke_open(
        &self,
        space: u64,
        epoch: u64,
        enc_key: &[u8; 32],
        aad: &[u8],
        ciphertext: &[u8],
    ) -> Result<Vec<u8>, CryptoError> {
        let secret = StaticSecret::from(self.x_seed);
        hpke_open(
            &secret,
            space,
            epoch,
            self.public(),
            enc_key,
            aad,
            ciphertext,
        )
    }

    /// Open what [`hpke_seal_raw`] has made for this device.
    pub fn hpke_open_raw(
        &self,
        info: &[u8],
        enc_key: &[u8; 32],
        aad: &[u8],
        ciphertext: &[u8],
    ) -> Result<Vec<u8>, CryptoError> {
        hpke_open_raw(&self.x_seed, enc_key, info, aad, ciphertext)
    }
}

/// Sync-service connection Ed25519 secret key (Y3). Zeroized on drop.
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

    pub fn from_seed(seed: [u8; 32]) -> Self {
        Self { seed }
    }

    pub fn to_seed(&self) -> [u8; 32] {
        self.seed
    }

    pub fn public(&self) -> ConnectionKey {
        let sk = SigningKey::from_bytes(&self.seed);
        ConnectionKey(sk.verifying_key().to_bytes())
    }

    pub fn sign(&self, domain: &str, msg: &[u8]) -> Signature {
        let sk = SigningKey::from_bytes(&self.seed);
        sign_domain(&sk, domain, msg)
    }
}

/// Shared symmetric key for one epoch of a space. Zeroized on drop.
#[derive(Clone, Zeroize, ZeroizeOnDrop)]
pub struct EpochKey([u8; 32]);

impl EpochKey {
    pub fn generate() -> Result<Self, CryptoError> {
        Ok(Self(random_bytes()?))
    }

    pub fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

impl PartialEq for EpochKey {
    fn eq(&self, other: &Self) -> bool {
        ct_eq_32(&self.0, &other.0)
    }
}

impl Eq for EpochKey {}

impl fmt::Debug for EpochKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("EpochKey(<redacted>)")
    }
}

/// One-time invitation secret. Zeroized on drop.
#[derive(Clone, Zeroize, ZeroizeOnDrop)]
pub struct InviteSecret([u8; 32]);

impl InviteSecret {
    pub fn generate() -> Result<Self, CryptoError> {
        Ok(Self(random_bytes()?))
    }

    pub fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

impl PartialEq for InviteSecret {
    fn eq(&self, other: &Self) -> bool {
        ct_eq_32(&self.0, &other.0)
    }
}

impl Eq for InviteSecret {}

impl fmt::Debug for InviteSecret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("InviteSecret(<redacted>)")
    }
}

/// Derive the hidden `space_tag` for an epoch. Changes completely whenever the epoch key rotates.
pub fn space_tag(epoch_key: &EpochKey, space: u64) -> SpaceTag {
    let mut hasher = Hasher::new_derive_key(DOMAIN_SPACE_TAG);
    hasher.update(epoch_key.as_bytes());
    hasher.update(&space.to_le_bytes());
    SpaceTag(hasher.finalize().into())
}

/// Encrypt with XChaCha20-Poly1305 using a fresh 24-byte random nonce and mandatory AAD.
pub fn aead_seal(
    key: &EpochKey,
    aad: &[u8],
    plaintext: &[u8],
) -> Result<(Nonce, Vec<u8>), CryptoError> {
    let nonce = Nonce(random_bytes()?);
    let ciphertext = aead_seal_with_nonce(key, nonce, aad, plaintext)?;
    Ok((nonce, ciphertext))
}

/// Encrypt with an explicit nonce (only for deterministic test vectors).
pub(crate) fn aead_seal_with_nonce(
    key: &EpochKey,
    nonce: Nonce,
    aad: &[u8],
    plaintext: &[u8],
) -> Result<Vec<u8>, CryptoError> {
    let cipher = XChaCha20Poly1305::new(&Array(*key.as_bytes()));
    let payload = Payload {
        msg: plaintext,
        aad,
    };
    cipher
        .encrypt(&Array(nonce.0), payload)
        .map_err(|_| CryptoError::AeadFailed)
}

/// Decrypt with XChaCha20-Poly1305 and mandatory AAD.
pub fn aead_open(
    key: &EpochKey,
    nonce: Nonce,
    aad: &[u8],
    ciphertext: &[u8],
) -> Result<Vec<u8>, CryptoError> {
    let cipher = XChaCha20Poly1305::new(&Array(*key.as_bytes()));
    let payload = Payload {
        msg: ciphertext,
        aad,
    };
    cipher
        .decrypt(&Array(nonce.0), payload)
        .map_err(|_| CryptoError::AeadFailed)
}

/// Domain-separated HPKE `info` binding `(space, epoch, recipient_device)`.
pub fn hpke_info(space: u64, epoch: u64, recipient_device: DeviceKey) -> Vec<u8> {
    let mut info = Vec::with_capacity(DOMAIN_HPKE_INFO.len() + 8 + 8 + 32);
    info.extend_from_slice(DOMAIN_HPKE_INFO.as_bytes());
    info.extend_from_slice(&space.to_le_bytes());
    info.extend_from_slice(&epoch.to_le_bytes());
    info.extend_from_slice(&recipient_device.0);
    info
}

/// Single-shot HPKE seal (`DHKEM(X25519, HKDF-SHA256)`, `HKDF-SHA256`, `ChaCha20Poly1305`).
pub fn hpke_seal(
    recipient_x25519: X25519Public,
    space: u64,
    epoch: u64,
    recipient_device: DeviceKey,
    aad: &[u8],
    plaintext: &[u8],
) -> Result<([u8; 32], Vec<u8>), CryptoError> {
    let info = hpke_info(space, epoch, recipient_device);
    hpke_seal_raw(recipient_x25519, &info, aad, plaintext)
}

/// The same with any `info`. Only [`DeviceSecret::hpke_open_raw`] with the same one can open it.
pub fn hpke_seal_raw(
    recipient_x25519: X25519Public,
    info: &[u8],
    aad: &[u8],
    plaintext: &[u8],
) -> Result<([u8; 32], Vec<u8>), CryptoError> {
    validate_x25519_public(recipient_x25519)?;
    let pk = <HpkeKem as hpke::Kem>::PublicKey::from_bytes(&recipient_x25519.0)
        .map_err(|_| CryptoError::InvalidKey)?;
    let (enc, ct) =
        single_shot_seal::<HpkeAead, HpkeKdf, HpkeKem>(&OpModeS::Base, &pk, info, plaintext, aad)
            .map_err(|_| CryptoError::HpkeFailed)?;
    let enc_bytes: [u8; 32] = enc
        .to_bytes()
        .as_slice()
        .try_into()
        .map_err(|_| CryptoError::HpkeFailed)?;
    Ok((enc_bytes, ct))
}

/// Numbers that follow from a secret.
struct Derived(blake3::OutputReader);

impl TryRng for Derived {
    type Error = Infallible;

    fn try_next_u32(&mut self) -> Result<u32, Infallible> {
        let mut bytes = [0; 4];
        self.0.fill(&mut bytes);
        Ok(u32::from_le_bytes(bytes))
    }

    fn try_next_u64(&mut self) -> Result<u64, Infallible> {
        let mut bytes = [0; 8];
        self.0.fill(&mut bytes);
        Ok(u64::from_le_bytes(bytes))
    }

    fn try_fill_bytes(&mut self, out: &mut [u8]) -> Result<(), Infallible> {
        self.0.fill(out);
        Ok(())
    }
}

impl TryCryptoRng for Derived {}

/// The same as [`hpke_seal_raw`], but always with the same result. `numbers` have to follow from the
/// contents, which nobody can guess, and from everything else that is given here. So the same ones never
/// stand for something else.
pub(crate) fn hpke_seal_repeatably(
    recipient_x25519: X25519Public,
    info: &[u8],
    plaintext: &[u8],
    numbers: blake3::OutputReader,
) -> Result<([u8; 32], Vec<u8>), CryptoError> {
    validate_x25519_public(recipient_x25519)?;
    let pk = <HpkeKem as hpke::Kem>::PublicKey::from_bytes(&recipient_x25519.0)
        .map_err(|_| CryptoError::InvalidKey)?;
    let mode = OpModeS::Base;
    let mut numbers = Derived(numbers);
    let (enc, sealed) = single_shot_seal_with_rng::<HpkeAead, HpkeKdf, HpkeKem>(
        &mode,
        &pk,
        info,
        plaintext,
        &[],
        &mut numbers,
    )
    .map_err(|_| CryptoError::HpkeFailed)?;
    let enc = enc.to_bytes().as_slice().try_into();
    Ok((enc.map_err(|_| CryptoError::HpkeFailed)?, sealed))
}

/// Single-shot HPKE open (`DHKEM(X25519, HKDF-SHA256)`, `HKDF-SHA256`, `ChaCha20Poly1305`).
pub fn hpke_open(
    recipient_x25519_secret: &StaticSecret,
    space: u64,
    epoch: u64,
    recipient_device: DeviceKey,
    enc_key: &[u8; 32],
    aad: &[u8],
    ciphertext: &[u8],
) -> Result<Vec<u8>, CryptoError> {
    let info = hpke_info(space, epoch, recipient_device);
    hpke_open_raw(
        recipient_x25519_secret.as_bytes(),
        enc_key,
        &info,
        aad,
        ciphertext,
    )
}

pub(crate) fn hpke_open_raw(
    recipient_sk_bytes: &[u8; 32],
    enc_key: &[u8; 32],
    info: &[u8],
    aad: &[u8],
    ciphertext: &[u8],
) -> Result<Vec<u8>, CryptoError> {
    let sk = <HpkeKem as hpke::Kem>::PrivateKey::from_bytes(recipient_sk_bytes)
        .map_err(|_| CryptoError::InvalidKey)?;
    let enc = <HpkeKem as hpke::Kem>::EncappedKey::from_bytes(enc_key)
        .map_err(|_| CryptoError::InvalidKey)?;
    single_shot_open::<HpkeAead, HpkeKdf, HpkeKem>(&OpModeR::Base, &sk, &enc, info, ciphertext, aad)
        .map_err(|_| CryptoError::HpkeFailed)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn from_hex(s: &str) -> Vec<u8> {
        let s: String = s.chars().filter(|c| !c.is_whitespace()).collect();
        assert!(s.len().is_multiple_of(2));
        (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
            .collect()
    }

    fn hex_array<const N: usize>(s: &str) -> [u8; N] {
        from_hex(s).try_into().unwrap()
    }

    /// Official RFC 8032 Section 7.1 TEST 1, TEST 2, and TEST 3 vectors verified with `verify_strict`.
    #[test]
    fn rfc8032_ed25519_vectors() {
        let vectors: [(&str, &str, &str, &str); 3] = [
            // TEST 1: empty message
            (
                "9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60",
                "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a",
                "",
                "e5564300c360ac729086e2cc806e828a84877f1eb8e5d974d873e06522490155\
                 5fb8821590a33bacc61e39701cf9b46bd25bf5f0595bbe24655141438e7a100b",
            ),
            // TEST 2: 1-byte message 0x72
            (
                "4ccd089b28ff96da9db6c346ec114e0f5b8a319f35aba624da8cf6ed4fb8a6fb",
                "3d4017c3e843895a92b70aa74d1b7ebc9c982ccf2ec4968cc0cd55f12af4660c",
                "72",
                "92a009a9f0d4cab8720e820b5f642540a2b27b5416503f8fb3762223ebdb69da\
                 085ac1e43e15996e458f3613d0f11d8c387b2eaeb4302aeeb00d291612bb0c00",
            ),
            // TEST 3: 2-byte message 0xaf82
            (
                "c5aa8df43f9f837bedb7442f31dcb7b166d38535076f094b85ce3a2e0b4458f7",
                "fc51cd8e6218a1a38da47ed00230f0580816ed13ba3303ac5deb911548908025",
                "af82",
                "6291d657deec24024827e69c3abe01a30ce548a284743a445e3680d7db5ac3ac\
                 18ff9b538d16f290ae67f760984dc6594a7c15e9716ed28dc027beceea1ec40a",
            ),
        ];

        for (sk_hex, pk_hex, msg_hex, sig_hex) in vectors {
            let sk = SigningKey::from_bytes(&hex_array::<32>(sk_hex));
            let expected_pk = hex_array::<32>(pk_hex);
            let msg = from_hex(msg_hex);
            let expected_sig = hex_array::<64>(sig_hex);

            assert_eq!(sk.verifying_key().to_bytes(), expected_pk);
            let sig = sk.sign(&msg);
            assert_eq!(sig.to_bytes(), expected_sig);

            let vk = validate_ed25519_public(&expected_pk).unwrap();
            assert!(vk.verify_strict(&msg, &sig).is_ok());

            // Non-canonical malleable S: adding curve order L to S must be rejected.
            let l_le: [u8; 32] = [
                0xed, 0xd3, 0xf5, 0x5c, 0x1a, 0x63, 0x12, 0x58, 0xd6, 0x9c, 0xf7, 0xa2, 0xde, 0xf9,
                0xde, 0x14, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
                0x00, 0x00, 0x00, 0x10,
            ];
            let mut malleable = expected_sig;
            let mut carry = 0u16;
            for i in 0..32 {
                let sum = u16::from(malleable[32 + i]) + u16::from(l_le[i]) + carry;
                malleable[32 + i] = sum as u8;
                carry = sum >> 8;
            }
            if carry == 0 {
                let mal_sig = ed25519_dalek::Signature::from_bytes(&malleable);
                assert!(vk.verify_strict(&msg, &mal_sig).is_err());
            }
        }
    }

    /// Reject small-order Ed25519 keys, small-order R, wrong domain, and tampered messages.
    #[test]
    fn ed25519_strict_rejects_weak_keys_malleability_and_wrong_domain() {
        let person = PersonSecret::from_seed([7u8; 32]);
        let sig = person.sign(DOMAIN_DEVICE_CERT, b"hello");
        assert!(
            person
                .public()
                .verify(DOMAIN_DEVICE_CERT, b"hello", &sig)
                .is_ok()
        );

        // Wrong domain fails.
        assert_eq!(
            person.public().verify(DOMAIN_GOV_OP, b"hello", &sig),
            Err(CryptoError::InvalidSignature)
        );
        // Domain without "frt v1 " prefix fails.
        assert_eq!(
            person.public().verify("other domain", b"hello", &sig),
            Err(CryptoError::InvalidDomain)
        );
        // Wrong message fails.
        assert_eq!(
            person.public().verify(DOMAIN_DEVICE_CERT, b"hellO", &sig),
            Err(CryptoError::InvalidSignature)
        );
        // Wrong key fails.
        let other = PersonSecret::from_seed([8u8; 32]);
        assert_eq!(
            other.public().verify(DOMAIN_DEVICE_CERT, b"hello", &sig),
            Err(CryptoError::InvalidSignature)
        );

        // Known small-order Curve25519 points (identity and 8-torsion points).
        let small_order_keys: [[u8; 32]; 4] = [
            // Identity point (0, 1)
            [
                1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
                0, 0, 0, 0,
            ],
            // Order-2 point (0, -1)
            [
                0xec, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
                0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
                0xff, 0xff, 0xff, 0x7f,
            ],
            // Order-8 torsion point
            [
                0xc7, 0x17, 0x6a, 0x70, 0x3d, 0x4d, 0xd8, 0x4f, 0xba, 0x3c, 0x0b, 0x76, 0x0d, 0x10,
                0x67, 0x0f, 0x2a, 0x20, 0x53, 0xfa, 0x2c, 0x39, 0xcc, 0xc6, 0x4e, 0xc7, 0xfd, 0x77,
                0x92, 0xac, 0x03, 0x7a,
            ],
            // Non-canonical encoding (y = p + 1, same as identity mod p)
            [
                0xee, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
                0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
                0xff, 0xff, 0xff, 0x7f,
            ],
        ];
        for bad_pk in small_order_keys {
            assert!(validate_ed25519_public(&bad_pk).is_err());
            assert!(
                PersonKey(bad_pk)
                    .verify(DOMAIN_DEVICE_CERT, b"hello", &sig)
                    .is_err()
            );
        }

        // Small-order R in signature must be rejected even with S = 0.
        let mut small_r_sig = [0u8; 64];
        small_r_sig[0] = 1; // R = identity, S = 0
        assert!(
            person
                .public()
                .verify(DOMAIN_DEVICE_CERT, b"hello", &Signature(small_r_sig))
                .is_err()
        );

        // Small-order R with matching S = (k * a) mod L satisfies the non-strict verification
        // equation [S]B - [k]A == R (identity), so `Verifier::verify` accepts it while
        // `verify_strict` MUST reject it because R has small order.
        let small_r_valid_non_strict = Signature([
            1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
            0, 0, 0, 51, 95, 40, 171, 54, 69, 148, 202, 215, 16, 92, 83, 96, 150, 76, 130, 87, 62,
            134, 126, 151, 81, 157, 32, 33, 131, 161, 237, 202, 65, 33, 14,
        ]);
        let vk = validate_ed25519_public(&person.public().0).unwrap();
        let dom_input = domain_input(DOMAIN_DEVICE_CERT, b"hello").unwrap();
        assert!(
            ed25519_dalek::Verifier::verify(
                &vk,
                &dom_input,
                &ed25519_dalek::Signature::from_bytes(&small_r_valid_non_strict.0)
            )
            .is_ok(),
            "test vector must satisfy non-strict verification so it isolates verify_strict"
        );
        assert_eq!(
            person
                .public()
                .verify(DOMAIN_DEVICE_CERT, b"hello", &small_r_valid_non_strict),
            Err(CryptoError::InvalidSignature)
        );
    }

    /// Official draft-irtf-cfrg-xchacha Appendix A.1 test vector.
    #[test]
    fn xchacha20_poly1305_official_vector() {
        let key = EpochKey::from_bytes([
            0x80, 0x81, 0x82, 0x83, 0x84, 0x85, 0x86, 0x87, 0x88, 0x89, 0x8a, 0x8b, 0x8c, 0x8d,
            0x8e, 0x8f, 0x90, 0x91, 0x92, 0x93, 0x94, 0x95, 0x96, 0x97, 0x98, 0x99, 0x9a, 0x9b,
            0x9c, 0x9d, 0x9e, 0x9f,
        ]);
        let nonce = Nonce([
            0x40, 0x41, 0x42, 0x43, 0x44, 0x45, 0x46, 0x47, 0x48, 0x49, 0x4a, 0x4b, 0x4c, 0x4d,
            0x4e, 0x4f, 0x50, 0x51, 0x52, 0x53, 0x54, 0x55, 0x56, 0x57,
        ]);
        let aad = [
            0x50, 0x51, 0x52, 0x53, 0xc0, 0xc1, 0xc2, 0xc3, 0xc4, 0xc5, 0xc6, 0xc7,
        ];
        let pt = b"Ladies and Gentlemen of the class of '99: \
                   If I could offer you only one tip for the future, sunscreen would be it.";
        let expected_ct = [
            0xbd, 0x6d, 0x17, 0x9d, 0x3e, 0x83, 0xd4, 0x3b, 0x95, 0x76, 0x57, 0x94, 0x93, 0xc0,
            0xe9, 0x39, 0x57, 0x2a, 0x17, 0x00, 0x25, 0x2b, 0xfa, 0xcc, 0xbe, 0xd2, 0x90, 0x2c,
            0x21, 0x39, 0x6c, 0xbb, 0x73, 0x1c, 0x7f, 0x1b, 0x0b, 0x4a, 0xa6, 0x44, 0x0b, 0xf3,
            0xa8, 0x2f, 0x4e, 0xda, 0x7e, 0x39, 0xae, 0x64, 0xc6, 0x70, 0x8c, 0x54, 0xc2, 0x16,
            0xcb, 0x96, 0xb7, 0x2e, 0x12, 0x13, 0xb4, 0x52, 0x2f, 0x8c, 0x9b, 0xa4, 0x0d, 0xb5,
            0xd9, 0x45, 0xb1, 0x1b, 0x69, 0xb9, 0x82, 0xc1, 0xbb, 0x9e, 0x3f, 0x3f, 0xac, 0x2b,
            0xc3, 0x69, 0x48, 0x8f, 0x76, 0xb2, 0x38, 0x35, 0x65, 0xd3, 0xff, 0xf9, 0x21, 0xf9,
            0x66, 0x4c, 0x97, 0x63, 0x7d, 0xa9, 0x76, 0x88, 0x12, 0xf6, 0x15, 0xc6, 0x8b, 0x13,
            0xb5, 0x2e, 0xc0, 0x87, 0x59, 0x24, 0xc1, 0xc7, 0x98, 0x79, 0x47, 0xde, 0xaf, 0xd8,
            0x78, 0x0a, 0xcf, 0x49,
        ];

        let ct = aead_seal_with_nonce(&key, nonce, &aad, pt).unwrap();
        assert_eq!(ct, expected_ct);
        assert_eq!(aead_open(&key, nonce, &aad, &ct).unwrap(), pt);

        // Tampered ciphertext, AAD, nonce, or key must fail.
        let mut bad_ct = ct.clone();
        bad_ct[0] ^= 1;
        assert_eq!(
            aead_open(&key, nonce, &aad, &bad_ct),
            Err(CryptoError::AeadFailed)
        );
        let mut bad_aad = aad;
        bad_aad[0] ^= 1;
        assert_eq!(
            aead_open(&key, nonce, &bad_aad, &ct),
            Err(CryptoError::AeadFailed)
        );
        let mut bad_nonce = nonce;
        bad_nonce.0[23] ^= 1;
        assert_eq!(
            aead_open(&key, bad_nonce, &aad, &ct),
            Err(CryptoError::AeadFailed)
        );
        let wrong_key = EpochKey::from_bytes([1u8; 32]);
        assert_eq!(
            aead_open(&wrong_key, nonce, &aad, &ct),
            Err(CryptoError::AeadFailed)
        );

        // Fresh random nonces differ across two seals of the same plaintext.
        let (n1, _) = aead_seal(&key, &aad, pt).unwrap();
        let (n2, _) = aead_seal(&key, &aad, pt).unwrap();
        assert_ne!(n1, n2);
    }

    /// Official RFC 9180 Appendix A.2.1 test vector (X25519 + HKDF-SHA256 + ChaCha20Poly1305).
    #[test]
    fn rfc9180_hpke_a2_1_vector() {
        let sk_rm =
            hex_array::<32>("8057991eef8f1f1af18f4a9491d16a1ce333f695d4db8e38da75975c4478e0fb");
        let pk_rm =
            hex_array::<32>("4310ee97d88cc1f088a5576c77ab0cf5c3ac797f3d95139c6c84b5429c59662a");
        let enc =
            hex_array::<32>("1afa08d3dec047a643885163f1180476fa7ddb54c6a8029ea33f95796bf2ac4a");
        let info = from_hex("4f6465206f6e2061204772656369616e2055726e");
        let pt = from_hex("4265617574792069732074727574682c20747275746820626561757479");
        let aad = from_hex("436f756e742d30");
        let ct = from_hex(
            "1c5250d8034ec2b784ba2cfd69dbdb8af406cfe3ff938e131f0def8c8b60b4db\
             21993c62ce81883d2dd1b51a28",
        );

        // Verify sk_rm -> pk_rm matches RFC 9180.
        let secret = StaticSecret::from(sk_rm);
        assert_eq!(X25519DalekPublic::from(&secret).to_bytes(), pk_rm);

        let opened = hpke_open_raw(&sk_rm, &enc, &info, &aad, &ct).unwrap();
        assert_eq!(opened, pt);

        // Tampered ciphertext, AAD, info, or enc must fail.
        let mut bad_ct = ct.clone();
        bad_ct[0] ^= 0x80;
        assert_eq!(
            hpke_open_raw(&sk_rm, &enc, &info, &aad, &bad_ct),
            Err(CryptoError::HpkeFailed)
        );
        assert_eq!(
            hpke_open_raw(&sk_rm, &enc, &info, b"wrong aad", &ct),
            Err(CryptoError::HpkeFailed)
        );
        assert_eq!(
            hpke_open_raw(&sk_rm, &enc, b"wrong info", &aad, &ct),
            Err(CryptoError::HpkeFailed)
        );
    }

    #[test]
    fn hpke_seal_open_binds_space_epoch_device_and_rejects_low_order_keys() {
        let dev = DeviceSecret::from_seed([11u8; 32]);
        let other = DeviceSecret::from_seed([12u8; 32]);
        let epoch_key = EpochKey::from_bytes([0x55; 32]);

        let (enc, ct) = hpke_seal(
            dev.x25519_public(),
            7,
            3,
            dev.public(),
            b"aad",
            epoch_key.as_bytes(),
        )
        .unwrap();

        let opened = dev.hpke_open(7, 3, &enc, b"aad", &ct).unwrap();
        assert_eq!(opened, epoch_key.as_bytes());

        // Wrong space, epoch, aad, or recipient device fails.
        assert!(dev.hpke_open(8, 3, &enc, b"aad", &ct).is_err());
        assert!(dev.hpke_open(7, 4, &enc, b"aad", &ct).is_err());
        assert!(dev.hpke_open(7, 3, &enc, b"bad", &ct).is_err());
        assert!(other.hpke_open(7, 3, &enc, b"aad", &ct).is_err());

        // Low-order X25519 recipient public key is rejected at seal time.
        assert_eq!(
            hpke_seal(X25519Public([0u8; 32]), 7, 3, dev.public(), b"aad", b"k"),
            Err(CryptoError::WeakKey)
        );
        let mut order2 = [0u8; 32];
        order2[0] = 1;
        assert_eq!(
            hpke_seal(X25519Public(order2), 7, 3, dev.public(), b"aad", b"k"),
            Err(CryptoError::WeakKey)
        );
    }

    #[test]
    fn space_tag_changes_on_epoch_key_rotation() {
        let k1 = EpochKey::from_bytes([1u8; 32]);
        let k2 = EpochKey::from_bytes([2u8; 32]);
        assert_ne!(space_tag(&k1, 7), space_tag(&k2, 7));
        assert_ne!(space_tag(&k1, 7), space_tag(&k1, 8));
        assert_eq!(space_tag(&k1, 7), space_tag(&k1, 7));
    }
}
