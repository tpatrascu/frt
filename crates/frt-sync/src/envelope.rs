//! Encrypted/signed envelopes, HPKE epoch key packages, and home-signed order batches/checkpoints.
//!
//! - [`Envelope`] batches 1 to [`MESSAGE_LIMIT`](crate::message::MESSAGE_LIMIT)`.count` canonical
//!   payload items under one XChaCha20-Poly1305 encryption (fresh 24-byte random nonce, full header
//!   as AAD) and one Ed25519 device signature.
//! - [`EpochKeyPackage`] distributes a space's epoch key to a single certified device using RFC
//!   9180 HPKE (`DHKEM(X25519, HKDF-SHA256)`, `HKDF-SHA256`, `ChaCha20Poly1305`), signed by an
//!   owner's person key.
//! - [`OrderBatch`] and [`HomeCheckpoint`] carry home signatures so honest devices never trigger
//!   `HistoriesDiffer` or `NumberUsedTwice` from an unverified non-home peer.

use blake3::Hasher;

use crate::change::{MAX_CHANGE_BYTES, Malformed, Reader, Writer};
use crate::crypto::{
    CryptoError, DOMAIN_ENVELOPE, DOMAIN_ENVELOPE_HASH, DOMAIN_HOME_CHECKPOINT, DOMAIN_KEY_WRAP,
    DOMAIN_ORDER_BATCH, DeviceKey, DeviceSecret, EpochKey, Nonce, PersonKey, PersonSecret,
    Signature, SpaceTag, X25519Public, aead_open, aead_seal_with_nonce, ct_eq_32, hpke_seal,
    random_bytes, space_tag,
};
use crate::message::MESSAGE_LIMIT;
use crate::tx::Hash;

/// Poly1305 authentication tag length in bytes.
const AEAD_TAG_LEN: usize = 16;
/// Fixed byte length of the authenticated header of an [`Envelope`].
pub const ENVELOPE_HEADER_LEN: usize = 32 + 8 + 32 + 8 + 4 + 24;
/// Maximum plaintext size inside one envelope (accommodates a full `MAX_CHANGE_BYTES` batch plus
/// per-item framing overhead).
pub const MAX_ENVELOPE_PLAINTEXT_BYTES: usize = MAX_CHANGE_BYTES + 65_536;
/// Maximum ciphertext body length inside one envelope.
pub const MAX_ENVELOPE_BODY_BYTES: usize = MAX_ENVELOPE_PLAINTEXT_BYTES + AEAD_TAG_LEN;
/// Maximum ciphertext size of an HPKE-wrapped 32-byte epoch key (32 + 16 tag = 48 bytes).
pub const EPOCH_KEY_CIPHERTEXT_LEN: usize = 32 + AEAD_TAG_LEN;
/// Maximum total wire bytes for one [`OrderBatch`]. A single envelope always fits. Several of them may
/// not, although they came in one message.
pub const MAX_ORDER_BATCH_BYTES: usize = MAX_ENVELOPE_BODY_BYTES + 256 * 1024;

/// A batch of 1..=500 encrypted payloads from one device, covered by one Ed25519 signature.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Envelope {
    pub space_tag: SpaceTag,
    pub epoch: u64,
    pub from: DeviceKey,
    /// Device sequence number of the first payload in this envelope.
    pub number: u64,
    /// Number of payloads in this envelope (`1..=MESSAGE_LIMIT.count`).
    pub count: u32,
    pub nonce: Nonce,
    /// XChaCha20-Poly1305 ciphertext (including 16-byte Poly1305 tag).
    pub body: Vec<u8>,
    /// Ed25519 signature by `from` over `"frt v1 envelope"` || header || ciphertext.
    pub sig: Signature,
}

impl Envelope {
    fn header_bytes(
        space_tag: SpaceTag,
        epoch: u64,
        from: DeviceKey,
        number: u64,
        count: u32,
        nonce: Nonce,
    ) -> [u8; ENVELOPE_HEADER_LEN] {
        let mut out = [0u8; ENVELOPE_HEADER_LEN];
        out[0..32].copy_from_slice(&space_tag.0);
        out[32..40].copy_from_slice(&epoch.to_le_bytes());
        out[40..72].copy_from_slice(&from.0);
        out[72..80].copy_from_slice(&number.to_le_bytes());
        out[80..84].copy_from_slice(&count.to_le_bytes());
        out[84..108].copy_from_slice(&nonce.0);
        out
    }

    pub fn header(&self) -> [u8; ENVELOPE_HEADER_LEN] {
        Self::header_bytes(
            self.space_tag,
            self.epoch,
            self.from,
            self.number,
            self.count,
            self.nonce,
        )
    }

    fn signable_bytes(header: &[u8; ENVELOPE_HEADER_LEN], body: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(header.len() + 4 + body.len());
        out.extend_from_slice(header);
        out.extend_from_slice(&(body.len() as u32).to_le_bytes());
        out.extend_from_slice(body);
        out
    }

    /// Seal `items` (1..=500 canonical payload byte strings) into an encrypted, signed envelope.
    pub fn seal(
        space: u64,
        epoch: u64,
        epoch_key: &EpochKey,
        author: &DeviceSecret,
        number: u64,
        items: &[Vec<u8>],
    ) -> Result<Self, CryptoError> {
        let count_usize = items.len();
        if count_usize == 0 || count_usize > MESSAGE_LIMIT.count {
            return Err(CryptoError::AeadFailed);
        }
        let count = u32::try_from(count_usize).map_err(|_| CryptoError::AeadFailed)?;
        if number == 0 || number.checked_add(u64::from(count)).is_none() {
            return Err(CryptoError::AeadFailed);
        }

        let plaintext = encode_plaintext_items(items).map_err(|_| CryptoError::AeadFailed)?;
        let tag = space_tag(epoch_key, space);
        let from = author.public();
        let nonce = Nonce(random_bytes()?);
        let header = Self::header_bytes(tag, epoch, from, number, count, nonce);
        let body = aead_seal_with_nonce(epoch_key, nonce, &header, &plaintext)?;
        let signable = Self::signable_bytes(&header, &body);
        let sig = author.sign(DOMAIN_ENVELOPE, &signable);

        Ok(Self {
            space_tag: tag,
            epoch,
            from,
            number,
            count,
            nonce,
            body,
            sig,
        })
    }

    /// Strictly verify the Ed25519 signature and header bounds without needing the epoch key.
    ///
    /// This allows a relay or blind home to authenticate envelopes without decrypting them.
    pub fn verify_signature(&self) -> Result<(), CryptoError> {
        if self.count == 0 || (self.count as usize) > MESSAGE_LIMIT.count {
            return Err(CryptoError::InvalidSignature);
        }
        if self.number == 0 || self.number.checked_add(u64::from(self.count)).is_none() {
            return Err(CryptoError::InvalidSignature);
        }
        if self.body.len() < AEAD_TAG_LEN || self.body.len() > MAX_ENVELOPE_BODY_BYTES {
            return Err(CryptoError::InvalidSignature);
        }
        let header = self.header();
        let signable = Self::signable_bytes(&header, &self.body);
        self.from.verify(DOMAIN_ENVELOPE, &signable, &self.sig)
    }

    /// Verify signature, check `space_tag` matches `(epoch_key, space)`, decrypt, and decode items.
    pub fn open(&self, space: u64, epoch_key: &EpochKey) -> Result<Vec<Vec<u8>>, CryptoError> {
        self.verify_signature()?;
        let expected_tag = space_tag(epoch_key, space);
        if !ct_eq_32(&self.space_tag.0, &expected_tag.0) {
            return Err(CryptoError::AeadFailed);
        }
        let header = self.header();
        let plaintext = aead_open(epoch_key, self.nonce, &header, &self.body)?;
        let items =
            decode_plaintext_items(&plaintext, self.count).map_err(|_| CryptoError::AeadFailed)?;
        Ok(items)
    }

    /// Canonical BLAKE3 hash of this envelope (signed inside [`OrderBatch`]).
    pub fn content_hash(&self) -> Hash {
        let mut hasher = Hasher::new_derive_key(DOMAIN_ENVELOPE_HASH);
        hasher.update(&self.encode());
        Hash(hasher.finalize().into())
    }

    /// The device sequence number of the last payload.
    pub fn last_number(&self) -> u64 {
        let more = u64::from(self.count).saturating_sub(1);
        self.number.saturating_add(more)
    }

    pub fn encoded_len(&self) -> usize {
        4 + ENVELOPE_HEADER_LEN + 4 + self.body.len() + 64
    }

    pub fn write_to(&self, out: &mut Writer) {
        let content_len = ENVELOPE_HEADER_LEN + 4 + self.body.len() + 64;
        out.length(content_len);
        out.bytes(&self.header());
        out.blob(&self.body);
        out.bytes(&self.sig.0);
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut out = Writer(Vec::with_capacity(self.encoded_len()));
        self.write_to(&mut out);
        out.0
    }

    pub fn read_from(input: &mut Reader<'_>) -> Result<Self, Malformed> {
        let mut rec = input.record()?;
        let space_tag = SpaceTag(rec.array()?);
        let epoch = rec.long()?;
        let from = DeviceKey(rec.array()?);
        let number = rec.long()?;
        let count = u32::from_le_bytes(rec.array()?);
        if count == 0 || (count as usize) > MESSAGE_LIMIT.count {
            return Err(Malformed::WrongCount(count as usize));
        }
        if number == 0 || number.checked_add(u64::from(count)).is_none() {
            return Err(Malformed::WrongNumber(number));
        }
        let nonce = Nonce(rec.array()?);
        let body = rec.blob()?;
        if body.len() < AEAD_TAG_LEN {
            return Err(Malformed::Truncated);
        }
        if body.len() > MAX_ENVELOPE_BODY_BYTES {
            return Err(Malformed::TooLarge);
        }
        let sig = Signature(rec.array()?);
        rec.end()?;
        Ok(Self {
            space_tag,
            epoch,
            from,
            number,
            count,
            nonce,
            body: body.to_vec(),
            sig,
        })
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, Malformed> {
        if bytes.len() > MAX_ORDER_BATCH_BYTES {
            return Err(Malformed::TooLarge);
        }
        let mut input = Reader(bytes);
        let env = Self::read_from(&mut input)?;
        input.end()?;
        Ok(env)
    }
}

fn encode_plaintext_items(items: &[Vec<u8>]) -> Result<Vec<u8>, Malformed> {
    let total = 4usize
        .checked_add(
            items
                .iter()
                .try_fold(0usize, |acc, item| acc.checked_add(4 + item.len()))
                .ok_or(Malformed::TooLarge)?,
        )
        .ok_or(Malformed::TooLarge)?;
    if total > MAX_ENVELOPE_PLAINTEXT_BYTES {
        return Err(Malformed::TooLarge);
    }
    let mut out = Writer(Vec::with_capacity(total));
    out.length(items.len());
    for item in items {
        out.blob(item);
    }
    Ok(out.0)
}

fn decode_plaintext_items(bytes: &[u8], expected_count: u32) -> Result<Vec<Vec<u8>>, Malformed> {
    if bytes.len() > MAX_ENVELOPE_PLAINTEXT_BYTES {
        return Err(Malformed::TooLarge);
    }
    let mut input = Reader(bytes);
    let count = input.length()?;
    if count != expected_count as usize {
        return Err(Malformed::WrongCount(count));
    }
    let items = input.list(count, 4, |r| Ok(r.blob()?.to_vec()))?;
    input.end()?;
    Ok(items)
}

/// HPKE-wrapped epoch key for one certified recipient device, signed by an owner's person key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EpochKeyPackage {
    pub space: u64,
    pub epoch: u64,
    pub owner: PersonKey,
    pub device: DeviceKey,
    pub enc_key: [u8; 32],
    pub ciphertext: Vec<u8>,
    pub sig_by_owner: Signature,
}

impl EpochKeyPackage {
    fn aad(space: u64, epoch: u64, owner: PersonKey, device: DeviceKey) -> [u8; 80] {
        let mut out = [0u8; 80];
        out[0..8].copy_from_slice(&space.to_le_bytes());
        out[8..16].copy_from_slice(&epoch.to_le_bytes());
        out[16..48].copy_from_slice(&owner.0);
        out[48..80].copy_from_slice(&device.0);
        out
    }

    fn signable_bytes(
        space: u64,
        epoch: u64,
        owner: PersonKey,
        device: DeviceKey,
        enc_key: &[u8; 32],
        ciphertext: &[u8],
    ) -> Vec<u8> {
        let mut out = Vec::with_capacity(80 + 32 + 4 + ciphertext.len());
        out.extend_from_slice(&Self::aad(space, epoch, owner, device));
        out.extend_from_slice(enc_key);
        out.extend_from_slice(&(ciphertext.len() as u32).to_le_bytes());
        out.extend_from_slice(ciphertext);
        out
    }

    /// Seal `epoch_key` to `recipient_x25519` and sign with `owner`'s person key.
    pub fn seal(
        space: u64,
        epoch: u64,
        epoch_key: &EpochKey,
        owner: &PersonSecret,
        recipient_device: DeviceKey,
        recipient_x25519: X25519Public,
    ) -> Result<Self, CryptoError> {
        let owner_pub = owner.public();
        let aad = Self::aad(space, epoch, owner_pub, recipient_device);
        let (enc_key, ciphertext) = hpke_seal(
            recipient_x25519,
            space,
            epoch,
            recipient_device,
            &aad,
            epoch_key.as_bytes(),
        )?;
        let signable = Self::signable_bytes(
            space,
            epoch,
            owner_pub,
            recipient_device,
            &enc_key,
            &ciphertext,
        );
        let sig_by_owner = owner.sign(DOMAIN_KEY_WRAP, &signable);
        Ok(Self {
            space,
            epoch,
            owner: owner_pub,
            device: recipient_device,
            enc_key,
            ciphertext,
            sig_by_owner,
        })
    }

    /// Strictly verify the owner's person-key signature over the package.
    ///
    /// This does not say who the owner is. Whoever has the invitation must compare `self.owner` with
    /// the person who invited.
    pub fn verify_owner_sig(&self) -> Result<(), CryptoError> {
        if self.ciphertext.len() != EPOCH_KEY_CIPHERTEXT_LEN {
            return Err(CryptoError::InvalidSignature);
        }
        let signable = Self::signable_bytes(
            self.space,
            self.epoch,
            self.owner,
            self.device,
            &self.enc_key,
            &self.ciphertext,
        );
        self.owner
            .verify(DOMAIN_KEY_WRAP, &signable, &self.sig_by_owner)
    }

    /// Verify the owner signature and unwrap the epoch key for `recipient`.
    pub fn open(&self, recipient: &DeviceSecret) -> Result<EpochKey, CryptoError> {
        if recipient.public() != self.device {
            return Err(CryptoError::InvalidKey);
        }
        self.verify_owner_sig()?;
        let aad = Self::aad(self.space, self.epoch, self.owner, self.device);
        let raw = recipient.hpke_open(
            self.space,
            self.epoch,
            &self.enc_key,
            &aad,
            &self.ciphertext,
        )?;
        let key_bytes: [u8; 32] = raw.try_into().map_err(|_| CryptoError::HpkeFailed)?;
        Ok(EpochKey::from_bytes(key_bytes))
    }

    pub const ENCODED_LEN: usize = 4 + 8 + 8 + 32 + 32 + 32 + 4 + EPOCH_KEY_CIPHERTEXT_LEN + 64;

    pub fn write_to(&self, out: &mut Writer) {
        let content_len = 8 + 8 + 32 + 32 + 32 + 4 + self.ciphertext.len() + 64;
        out.length(content_len);
        out.long(self.space);
        out.long(self.epoch);
        out.bytes(&self.owner.0);
        out.bytes(&self.device.0);
        out.bytes(&self.enc_key);
        out.blob(&self.ciphertext);
        out.bytes(&self.sig_by_owner.0);
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut out = Writer(Vec::with_capacity(Self::ENCODED_LEN));
        self.write_to(&mut out);
        out.0
    }

    pub fn read_from(input: &mut Reader<'_>) -> Result<Self, Malformed> {
        let mut rec = input.record()?;
        let space = rec.long()?;
        let epoch = rec.long()?;
        let owner = PersonKey(rec.array()?);
        let device = DeviceKey(rec.array()?);
        let enc_key = rec.array()?;
        let ciphertext = rec.blob()?;
        if ciphertext.len() != EPOCH_KEY_CIPHERTEXT_LEN {
            return Err(Malformed::WrongLength);
        }
        let sig_by_owner = Signature(rec.array()?);
        rec.end()?;
        Ok(Self {
            space,
            epoch,
            owner,
            device,
            enc_key,
            ciphertext: ciphertext.to_vec(),
            sig_by_owner,
        })
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, Malformed> {
        let mut input = Reader(bytes);
        let pkg = Self::read_from(&mut input)?;
        input.end()?;
        Ok(pkg)
    }
}

/// The key of an epoch that a removal has begun, sealed for one device.
///
/// It needs no signature. The removal in the log says which `tag` belongs to the epoch, and only the
/// right key has it. So whoever has the key can pass it on, and nobody can give out another one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WrappedKey {
    pub tag: SpaceTag,
    pub enc_key: [u8; 32],
    pub ciphertext: Vec<u8>,
}

impl WrappedKey {
    pub const ENCODED_LEN: usize = 32 + 32 + 4 + EPOCH_KEY_CIPHERTEXT_LEN;

    /// Not the number of a real epoch. The author does not know which one it will be.
    const NO_EPOCH: u64 = 0;

    fn aad(space: u64, tag: SpaceTag, device: DeviceKey) -> [u8; 72] {
        let mut out = [0u8; 72];
        out[0..8].copy_from_slice(&space.to_le_bytes());
        out[8..40].copy_from_slice(&tag.0);
        out[40..72].copy_from_slice(&device.0);
        out
    }

    pub fn seal(
        space: u64,
        key: &EpochKey,
        device: DeviceKey,
        x25519: X25519Public,
    ) -> Result<Self, CryptoError> {
        let tag = space_tag(key, space);
        let aad = Self::aad(space, tag, device);
        let (enc_key, ciphertext) =
            hpke_seal(x25519, space, Self::NO_EPOCH, device, &aad, key.as_bytes())?;
        Ok(Self {
            tag,
            enc_key,
            ciphertext,
        })
    }

    /// Fails if it is for another device, or if the key does not have the tag.
    pub fn open(&self, space: u64, secret: &DeviceSecret) -> Result<EpochKey, CryptoError> {
        let aad = Self::aad(space, self.tag, secret.public());
        let (enc, sealed) = (&self.enc_key, &self.ciphertext);
        let raw = secret.hpke_open(space, Self::NO_EPOCH, enc, &aad, sealed)?;
        let key: [u8; 32] = raw.try_into().map_err(|_| CryptoError::HpkeFailed)?;
        let key = EpochKey::from_bytes(key);
        if space_tag(&key, space) != self.tag {
            return Err(CryptoError::InvalidKey);
        }
        Ok(key)
    }

    pub fn write_to(&self, out: &mut Writer) {
        out.bytes(&self.tag.0);
        out.bytes(&self.enc_key);
        out.blob(&self.ciphertext);
    }

    pub fn read_from(input: &mut Reader<'_>) -> Result<Self, Malformed> {
        let tag = SpaceTag(input.array()?);
        let enc_key = input.array()?;
        let ciphertext = input.blob()?;
        if ciphertext.len() != EPOCH_KEY_CIPHERTEXT_LEN {
            return Err(Malformed::WrongLength);
        }
        Ok(Self {
            tag,
            enc_key,
            ciphertext: ciphertext.to_vec(),
        })
    }
}

/// Home-signed checkpoint committing to `(space, space_tag, term, log_number, log_hash, state)`.
///
/// The space is signed but not sent: whoever checks it says which space it is for. A home can order
/// several spaces with the same key, and every member of two of them could show a real checkpoint of
/// one in the other. The tag alone does not help, because a partner may be at an epoch that is not
/// known here.
///
/// Stored on every device when `log_number` advances and attached to `Have` messages so a hostile
/// non-home peer can never trigger `HistoriesDiffer`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HomeCheckpoint {
    pub space_tag: SpaceTag,
    pub term: u64,
    pub log_number: u64,
    pub log_hash: Hash,
    /// What the log up to there leads to, see [`SpaceState`](crate::hash::SpaceState). Whoever gets a
    /// copy can compare it, and does not have to trust the device that it comes from.
    pub state: Hash,
    pub home_sig: Signature,
}

impl HomeCheckpoint {
    fn signable_bytes(
        space: u64,
        space_tag: SpaceTag,
        term: u64,
        log_number: u64,
        log_hash: Hash,
        state: Hash,
    ) -> [u8; 120] {
        let mut out = [0u8; 120];
        out[0..32].copy_from_slice(&space_tag.0);
        out[32..40].copy_from_slice(&term.to_le_bytes());
        out[40..48].copy_from_slice(&log_number.to_le_bytes());
        out[48..80].copy_from_slice(&log_hash.0);
        out[80..88].copy_from_slice(&space.to_le_bytes());
        out[88..120].copy_from_slice(&state.0);
        out
    }

    pub fn sign(
        home: &DeviceSecret,
        space: u64,
        space_tag: SpaceTag,
        term: u64,
        log_number: u64,
        log_hash: Hash,
        state: Hash,
    ) -> Self {
        let body = Self::signable_bytes(space, space_tag, term, log_number, log_hash, state);
        let home_sig = home.sign(DOMAIN_HOME_CHECKPOINT, &body);
        Self {
            space_tag,
            term,
            log_number,
            log_hash,
            state,
            home_sig,
        }
    }

    /// Strictly verify this checkpoint of `space` against the space's home key.
    pub fn verify(&self, home: DeviceKey, space: u64) -> Result<(), CryptoError> {
        let body = Self::signable_bytes(
            space,
            self.space_tag,
            self.term,
            self.log_number,
            self.log_hash,
            self.state,
        );
        home.verify(DOMAIN_HOME_CHECKPOINT, &body, &self.home_sig)
    }

    pub const ENCODED_LEN: usize = 4 + 32 + 8 + 8 + 32 + 32 + 64;

    pub fn write_to(&self, out: &mut Writer) {
        out.length(Self::ENCODED_LEN - 4);
        out.bytes(&self.space_tag.0);
        out.long(self.term);
        out.long(self.log_number);
        out.bytes(&self.log_hash.0);
        out.bytes(&self.state.0);
        out.bytes(&self.home_sig.0);
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut out = Writer(Vec::with_capacity(Self::ENCODED_LEN));
        self.write_to(&mut out);
        out.0
    }

    pub fn read_from(input: &mut Reader<'_>) -> Result<Self, Malformed> {
        let mut rec = input.record()?;
        let space_tag = SpaceTag(rec.array()?);
        let term = rec.long()?;
        let log_number = rec.long()?;
        if log_number == u64::MAX {
            return Err(Malformed::WrongNumber(log_number));
        }
        let log_hash = Hash(rec.array()?);
        let state = Hash(rec.array()?);
        let home_sig = Signature(rec.array()?);
        rec.end()?;
        Ok(Self {
            space_tag,
            term,
            log_number,
            log_hash,
            state,
            home_sig,
        })
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, Malformed> {
        let mut input = Reader(bytes);
        let cp = Self::read_from(&mut input)?;
        input.end()?;
        Ok(cp)
    }
}

/// One ordered slice of an [`Envelope`] inside an [`OrderBatch`].
///
/// Usually `skip == 0` and `take == envelope.count`. When the home splits a multi-item envelope
/// across database transactions (at `MAX_PORTION_ROW_BYTES`) or skips an already-ordered prefix,
/// `skip` and `take` select the exact sub-slice while preserving the author's original signature.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrderedItem {
    pub envelope: Envelope,
    pub skip: u32,
    pub take: u32,
}

impl OrderedItem {
    pub fn full(envelope: Envelope) -> Self {
        let take = envelope.count;
        Self {
            envelope,
            skip: 0,
            take,
        }
    }

    pub fn slice(envelope: Envelope, skip: u32, take: u32) -> Result<Self, Malformed> {
        if take == 0
            || skip
                .checked_add(take)
                .is_none_or(|end| end > envelope.count)
        {
            return Err(Malformed::WrongCount(take as usize));
        }
        Ok(Self {
            envelope,
            skip,
            take,
        })
    }

    pub fn encoded_len(&self) -> usize {
        Self::len_with(&self.envelope)
    }

    /// Also a slice carries the whole envelope, because its author has signed all of it.
    pub(crate) fn len_with(envelope: &Envelope) -> usize {
        4 + envelope.encoded_len() + 4 + 4
    }

    pub fn write_to(&self, out: &mut Writer) {
        let content_len = self.envelope.encoded_len() + 4 + 4;
        out.length(content_len);
        self.envelope.write_to(out);
        out.bytes(&self.skip.to_le_bytes());
        out.bytes(&self.take.to_le_bytes());
    }

    pub fn read_from(input: &mut Reader<'_>) -> Result<Self, Malformed> {
        let mut rec = input.record()?;
        let envelope = Envelope::read_from(&mut rec)?;
        let skip = u32::from_le_bytes(rec.array()?);
        let take = u32::from_le_bytes(rec.array()?);
        rec.end()?;
        Self::slice(envelope, skip, take)
    }
}

/// Home-signed batch of ordered encrypted envelopes.
///
/// The home signs
/// `(space, space_tag, term, first_number, before_hash, after_hash, [slice+envelope_hash])` without needing to decrypt the envelopes, enabling both blind mailbox homes (O2) and
/// peer-to-peer relaying of authentic log slices. Each batch also carries the home's
/// `HomeCheckpoint` signature at `last_number()` so any receiving peer immediately holds a
/// verifiable checkpoint at the end of the batch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrderBatch {
    pub space_tag: SpaceTag,
    pub term: u64,
    pub first_number: u64,
    pub before_hash: Hash,
    pub after_hash: Hash,
    /// That of the checkpoint at the end.
    pub state: Hash,
    pub entries: Vec<OrderedItem>,
    pub home_sig: Signature,
    pub checkpoint_sig: Signature,
}

impl OrderBatch {
    /// Without any entries.
    pub(crate) const EMPTY_LEN: usize = 4 + 32 + 8 + 8 + 32 + 32 + 32 + 4 + 64 + 64;

    fn signable_bytes(
        space: u64,
        space_tag: SpaceTag,
        term: u64,
        first_number: u64,
        before_hash: Hash,
        after_hash: Hash,
        entries: &[OrderedItem],
    ) -> Vec<u8> {
        let mut out = Vec::with_capacity(8 + 32 + 8 + 8 + 32 + 32 + 4 + entries.len() * 40);
        out.extend_from_slice(&space.to_le_bytes());
        out.extend_from_slice(&space_tag.0);
        out.extend_from_slice(&term.to_le_bytes());
        out.extend_from_slice(&first_number.to_le_bytes());
        out.extend_from_slice(&before_hash.0);
        out.extend_from_slice(&after_hash.0);
        out.extend_from_slice(&(entries.len() as u32).to_le_bytes());
        for item in entries {
            out.extend_from_slice(&item.skip.to_le_bytes());
            out.extend_from_slice(&item.take.to_le_bytes());
            out.extend_from_slice(&item.envelope.content_hash().0);
        }
        out
    }

    /// Total number of individual log entries carried across all envelope slices in this batch.
    pub fn total_entries(&self) -> Option<u64> {
        self.entries
            .iter()
            .try_fold(0u64, |acc, item| acc.checked_add(u64::from(item.take)))
    }

    /// Log number of the last entry in this batch.
    pub fn last_number(&self) -> Option<u64> {
        let total = self.total_entries()?;
        if total == 0 || self.first_number == 0 {
            return None;
        }
        self.first_number.checked_add(total - 1)
    }

    /// Extract the home-signed checkpoint at the end of this batch (`last_number()`, `after_hash`).
    pub fn checkpoint(&self) -> Option<HomeCheckpoint> {
        Some(HomeCheckpoint {
            space_tag: self.space_tag,
            term: self.term,
            log_number: self.last_number()?,
            log_hash: self.after_hash,
            state: self.state,
            home_sig: self.checkpoint_sig,
        })
    }

    /// Construct and sign an `OrderBatch` (and its trailing `HomeCheckpoint`) with the home key.
    #[allow(clippy::too_many_arguments)]
    pub fn sign(
        home: &DeviceSecret,
        space: u64,
        space_tag: SpaceTag,
        term: u64,
        first_number: u64,
        before_hash: Hash,
        after_hash: Hash,
        state: Hash,
        entries: Vec<OrderedItem>,
    ) -> Result<Self, CryptoError> {
        for item in &entries {
            if item.take == 0
                || item
                    .skip
                    .checked_add(item.take)
                    .is_none_or(|end| end > item.envelope.count)
            {
                return Err(CryptoError::InvalidSignature);
            }
        }
        let total = entries
            .iter()
            .try_fold(0u64, |acc, item| acc.checked_add(u64::from(item.take)))
            .ok_or(CryptoError::InvalidSignature)?;
        if total == 0 || total > MESSAGE_LIMIT.count as u64 {
            return Err(CryptoError::InvalidSignature);
        }
        if first_number == 0 || first_number.checked_add(total).is_none() {
            return Err(CryptoError::InvalidSignature);
        }
        // Nobody could read it, and the log cannot be changed anymore.
        let items: usize = entries.iter().map(OrderedItem::encoded_len).sum();
        if Self::EMPTY_LEN + items > MAX_ORDER_BATCH_BYTES {
            return Err(CryptoError::InvalidSignature);
        }
        let body = Self::signable_bytes(
            space,
            space_tag,
            term,
            first_number,
            before_hash,
            after_hash,
            &entries,
        );
        let home_sig = home.sign(DOMAIN_ORDER_BATCH, &body);
        let last_number = first_number + total - 1;
        let cp = HomeCheckpoint::sign(home, space, space_tag, term, last_number, after_hash, state);
        Ok(Self {
            space_tag,
            term,
            first_number,
            before_hash,
            after_hash,
            state,
            entries,
            home_sig,
            checkpoint_sig: cp.home_sig,
        })
    }

    /// Strictly verify the home's signatures over this batch and its trailing checkpoint.
    pub fn verify_home(&self, home: DeviceKey, space: u64) -> Result<(), CryptoError> {
        for item in &self.entries {
            if item.take == 0
                || item
                    .skip
                    .checked_add(item.take)
                    .is_none_or(|end| end > item.envelope.count)
            {
                return Err(CryptoError::InvalidSignature);
            }
        }
        let total = self.total_entries().ok_or(CryptoError::InvalidSignature)?;
        if total == 0 || total > MESSAGE_LIMIT.count as u64 {
            return Err(CryptoError::InvalidSignature);
        }
        if self.first_number == 0 || self.first_number.checked_add(total).is_none() {
            return Err(CryptoError::InvalidSignature);
        }
        let body = Self::signable_bytes(
            space,
            self.space_tag,
            self.term,
            self.first_number,
            self.before_hash,
            self.after_hash,
            &self.entries,
        );
        home.verify(DOMAIN_ORDER_BATCH, &body, &self.home_sig)?;
        let cp = self.checkpoint().ok_or(CryptoError::InvalidSignature)?;
        cp.verify(home, space)
    }

    /// Strictly verify both the home's batch signature and every contained envelope's signature.
    pub fn verify_all(&self, home: DeviceKey, space: u64) -> Result<(), CryptoError> {
        self.verify_home(home, space)?;
        for item in &self.entries {
            item.envelope.verify_signature()?;
        }
        Ok(())
    }

    pub fn encoded_len(&self) -> usize {
        let items_len: usize = self.entries.iter().map(OrderedItem::encoded_len).sum();
        Self::EMPTY_LEN + items_len
    }

    pub fn write_to(&self, out: &mut Writer) {
        let items_len: usize = self.entries.iter().map(OrderedItem::encoded_len).sum();
        let content_len = Self::EMPTY_LEN - 4 + items_len;
        out.length(content_len);
        out.bytes(&self.space_tag.0);
        out.long(self.term);
        out.long(self.first_number);
        out.bytes(&self.before_hash.0);
        out.bytes(&self.after_hash.0);
        out.bytes(&self.state.0);
        out.length(self.entries.len());
        for item in &self.entries {
            item.write_to(out);
        }
        out.bytes(&self.home_sig.0);
        out.bytes(&self.checkpoint_sig.0);
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut out = Writer(Vec::with_capacity(self.encoded_len()));
        self.write_to(&mut out);
        out.0
    }

    pub fn read_from(input: &mut Reader<'_>) -> Result<Self, Malformed> {
        let mut rec = input.record()?;
        let space_tag = SpaceTag(rec.array()?);
        let term = rec.long()?;
        let first_number = rec.long()?;
        let before_hash = Hash(rec.array()?);
        let after_hash = Hash(rec.array()?);
        let state = Hash(rec.array()?);
        let count = rec.length()?;
        if count == 0 || count > MESSAGE_LIMIT.count {
            return Err(Malformed::WrongCount(count));
        }
        let min_item = 4 + 4 + ENVELOPE_HEADER_LEN + 4 + AEAD_TAG_LEN + 64 + 8;
        let entries = rec.list(count, min_item, OrderedItem::read_from)?;
        let total = entries
            .iter()
            .try_fold(0u64, |acc, item| acc.checked_add(u64::from(item.take)))
            .ok_or(Malformed::WrongCount(usize::MAX))?;
        if total == 0 || total > MESSAGE_LIMIT.count as u64 {
            return Err(Malformed::WrongCount(total as usize));
        }
        if first_number == 0 || first_number.checked_add(total).is_none() {
            return Err(Malformed::WrongNumber(first_number));
        }
        let home_sig = Signature(rec.array()?);
        let checkpoint_sig = Signature(rec.array()?);
        rec.end()?;
        Ok(Self {
            space_tag,
            term,
            first_number,
            before_hash,
            after_hash,
            state,
            entries,
            home_sig,
            checkpoint_sig,
        })
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, Malformed> {
        if bytes.len() > MAX_ORDER_BATCH_BYTES {
            return Err(Malformed::TooLarge);
        }
        let mut input = Reader(bytes);
        let batch = Self::read_from(&mut input)?;
        input.end()?;
        Ok(batch)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_strictly_canonical<T>(
        value: &T,
        encode: impl Fn(&T) -> Vec<u8>,
        decode: impl Fn(&[u8]) -> Result<T, Malformed>,
    ) where
        T: PartialEq + std::fmt::Debug,
    {
        let bytes = encode(value);
        assert_eq!(decode(&bytes).unwrap(), *value);
        for len in 0..bytes.len() {
            assert!(decode(&bytes[..len]).is_err(), "truncated at {len}");
        }
        let mut longer = bytes.clone();
        longer.push(0);
        assert_eq!(decode(&longer), Err(Malformed::BytesLeftOver));
        for at in 0..bytes.len() {
            for val in [0u8, 1, 127, 255] {
                let mut mutated = bytes.clone();
                mutated[at] = val;
                if let Ok(other) = decode(&mutated) {
                    assert_eq!(encode(&other), mutated, "non-canonical mutation at {at}");
                }
            }
        }
    }

    #[test]
    fn envelope_batches_1_to_500_items_and_rejects_any_bit_flip() {
        let dev = DeviceSecret::from_seed([1u8; 32]);
        let key = EpochKey::from_bytes([0x44; 32]);

        // Test 1, 10, and 500 items in a single envelope (one signature check).
        for count in [1usize, 10, MESSAGE_LIMIT.count] {
            let items: Vec<Vec<u8>> = (0..count)
                .map(|i| format!("payload-{i}").into_bytes())
                .collect();
            let env = Envelope::seal(7, 1, &key, &dev, 1, &items).unwrap();
            assert_eq!(env.count as usize, count);
            let encoded = env.encode();
            let decoded = Envelope::decode(&encoded).unwrap();
            assert_eq!(decoded, env);
            assert_eq!(decoded.open(7, &key).unwrap(), items);
        }

        // Over MESSAGE_LIMIT is refused.
        let too_many: Vec<Vec<u8>> = (0..MESSAGE_LIMIT.count + 1).map(|_| vec![1]).collect();
        assert!(Envelope::seal(7, 1, &key, &dev, 1, &too_many).is_err());

        // Single-item envelope: flipping ANY bit in space_tag, epoch, from, number, count,
        // nonce, body, or sig must fail open() / verify_signature().
        let env = Envelope::seal(7, 2, &key, &dev, 5, &[b"secret change".to_vec()]).unwrap();
        assert_strictly_canonical(&env, Envelope::encode, Envelope::decode);

        let tamper_cases: Vec<Envelope> = vec![
            {
                let mut e = env.clone();
                e.space_tag.0[0] ^= 1;
                e
            },
            {
                let mut e = env.clone();
                e.epoch ^= 1;
                e
            },
            {
                let mut e = env.clone();
                e.from = DeviceSecret::from_seed([99u8; 32]).public();
                e
            },
            {
                let mut e = env.clone();
                e.number ^= 1;
                e
            },
            {
                let mut e = env.clone();
                e.count = 2;
                e
            },
            {
                let mut e = env.clone();
                e.nonce.0[0] ^= 1;
                e
            },
            {
                let mut e = env.clone();
                e.body[0] ^= 1;
                e
            },
            {
                let mut e = env.clone();
                e.sig.0[0] ^= 1;
                e
            },
        ];
        for tampered in tamper_cases {
            assert!(tampered.verify_signature().is_err());
            assert!(tampered.open(7, &key).is_err());
        }

        // Even if an attacker re-signs after modifying header AAD fields (space_tag, epoch, number),
        // XChaCha20-Poly1305 AEAD must still reject because header is AAD!
        let re_sign = |mut e: Envelope| -> Envelope {
            let h = e.header();
            let s = Envelope::signable_bytes(&h, &e.body);
            e.sig = dev.sign(DOMAIN_ENVELOPE, &s);
            e
        };
        let mut bad_epoch = env.clone();
        bad_epoch.epoch = 3;
        assert_eq!(
            re_sign(bad_epoch).open(7, &key),
            Err(CryptoError::AeadFailed)
        );

        let mut bad_number = env.clone();
        bad_number.number = 6;
        assert_eq!(
            re_sign(bad_number).open(7, &key),
            Err(CryptoError::AeadFailed)
        );

        let mut bad_space_tag = env.clone();
        bad_space_tag.space_tag = space_tag(&key, 8);
        assert_eq!(
            re_sign(bad_space_tag).open(8, &key),
            Err(CryptoError::AeadFailed)
        );
    }

    #[test]
    fn epoch_rotation_delivers_new_key_via_hpke_and_excludes_removed_device() {
        let owner = PersonSecret::from_seed([1u8; 32]);
        let alice = DeviceSecret::from_seed([2u8; 32]);
        let bob = DeviceSecret::from_seed([3u8; 32]);
        let removed = DeviceSecret::from_seed([4u8; 32]);

        let key1 = EpochKey::from_bytes([0x11; 32]);
        let key2 = EpochKey::from_bytes([0x22; 32]);
        assert_ne!(space_tag(&key1, 7), space_tag(&key2, 7));

        let recipients = [
            (alice.public(), alice.x25519_public()),
            (bob.public(), bob.x25519_public()),
        ];
        for ((device, x25519), secret) in recipients.into_iter().zip([&alice, &bob]) {
            let package = EpochKeyPackage::seal(7, 2, &key2, &owner, device, x25519).unwrap();
            assert_strictly_canonical(&package, EpochKeyPackage::encode, EpochKeyPackage::decode);
            assert_eq!(package.open(secret).unwrap(), key2);
            assert!(package.open(&removed).is_err());

            let wrapped = WrappedKey::seal(7, &key2, device, x25519).unwrap();
            assert_eq!(wrapped.tag, space_tag(&key2, 7));
            assert_eq!(wrapped.open(7, secret).unwrap(), key2);
            assert!(wrapped.open(7, &removed).is_err() && wrapped.open(8, secret).is_err());
            // Whoever passes it on cannot say that it is the key of another epoch.
            let mut other = wrapped.clone();
            other.tag = space_tag(&key1, 7);
            assert!(other.open(7, secret).is_err());
        }
        let package =
            EpochKeyPackage::seal(7, 2, &key2, &owner, alice.public(), alice.x25519_public())
                .unwrap();

        // New epoch envelope has different space_tag and cannot be opened with epoch 1 key.
        let env2 = Envelope::seal(7, 2, &key2, &alice, 1, &[b"post-removal".to_vec()]).unwrap();
        assert_ne!(env2.space_tag, space_tag(&key1, 7));
        assert_eq!(env2.open(7, &key1), Err(CryptoError::AeadFailed));
        assert_eq!(env2.open(7, &key2).unwrap(), vec![b"post-removal".to_vec()]);

        // Tampering owner signature on KeyWrap fails.
        let mut bad_pkg = package.clone();
        bad_pkg.sig_by_owner.0[0] ^= 1;
        assert_eq!(bad_pkg.open(&alice), Err(CryptoError::InvalidSignature));
    }

    #[test]
    fn order_batch_and_home_checkpoint_verify_strictly_against_home() {
        let home = DeviceSecret::from_seed([10u8; 32]);
        let alice = DeviceSecret::from_seed([11u8; 32]);
        let fake_home = DeviceSecret::from_seed([12u8; 32]);
        let key = EpochKey::from_bytes([0x99; 32]);
        let tag = space_tag(&key, 7);

        let env = Envelope::seal(7, 1, &key, &alice, 1, &[b"c1".to_vec(), b"c2".to_vec()]).unwrap();
        let before = Hash::default();
        let after = Hash([0xab; 32]);

        let batch = OrderBatch::sign(
            &home,
            7,
            tag,
            1,
            1,
            before,
            after,
            Hash([0x5a; 32]),
            vec![OrderedItem::full(env.clone())],
        )
        .unwrap();
        assert_eq!(batch.total_entries(), Some(2));
        assert_eq!(batch.last_number(), Some(2));
        assert!(batch.verify_home(home.public(), 7).is_ok());
        assert!(batch.verify_all(home.public(), 7).is_ok());
        assert!(batch.verify_home(fake_home.public(), 7).is_err());
        assert_strictly_canonical(&batch, OrderBatch::encode, OrderBatch::decode);

        // Slicing an envelope preserves author signature and updates total_entries/last_number.
        let sliced = OrderBatch::sign(
            &home,
            7,
            tag,
            1,
            5,
            before,
            after,
            Hash([0x5a; 32]),
            vec![OrderedItem::slice(env, 1, 1).unwrap()],
        )
        .unwrap();
        assert_eq!(sliced.total_entries(), Some(1));
        assert_eq!(sliced.last_number(), Some(5));
        assert!(sliced.verify_all(home.public(), 7).is_ok());
        assert_strictly_canonical(&sliced, OrderBatch::encode, OrderBatch::decode);
        assert_eq!(
            sliced.checkpoint().unwrap(),
            HomeCheckpoint::sign(&home, 7, tag, 1, 5, after, Hash([0x5a; 32]))
        );

        // Altering after_hash, term, first_number, checkpoint_sig, skip/take, or envelope fails.
        let mut bad_after = batch.clone();
        bad_after.after_hash.0[0] ^= 1;
        assert!(bad_after.verify_home(home.public(), 7).is_err());

        let mut bad_state = batch.clone();
        bad_state.state.0[0] ^= 1;
        assert!(bad_state.verify_home(home.public(), 7).is_err());

        let mut bad_term = batch.clone();
        bad_term.term = 2;
        assert!(bad_term.verify_home(home.public(), 7).is_err());

        let mut bad_env = batch.clone();
        bad_env.entries[0].envelope.body[0] ^= 1;
        assert!(bad_env.verify_home(home.public(), 7).is_err());

        let mut bad_cp_sig = batch.clone();
        bad_cp_sig.checkpoint_sig.0[0] ^= 1;
        assert!(bad_cp_sig.verify_home(home.public(), 7).is_err());

        let mut bad_slice = batch.clone();
        bad_slice.entries[0].take = 1;
        assert!(bad_slice.verify_home(home.public(), 7).is_err());

        let cp = HomeCheckpoint::sign(&home, 7, tag, 1, 2, after, Hash([0x5a; 32]));
        assert!(cp.verify(home.public(), 7).is_ok());
        assert!(cp.verify(fake_home.public(), 7).is_err());
        assert_strictly_canonical(&cp, HomeCheckpoint::encode, HomeCheckpoint::decode);

        let mut bad_cp = cp;
        bad_cp.log_hash.0[0] ^= 1;
        assert!(bad_cp.verify(home.public(), 7).is_err());
        let mut bad_cp = cp;
        bad_cp.state.0[0] ^= 1;
        assert!(bad_cp.verify(home.public(), 7).is_err());
    }
}
