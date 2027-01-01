//! Identity certificates, 6-digit SAS pairing code, and one-time space invitations.
//!
//! All structures have a single canonical little-endian byte encoding with exact length prefixes
//! and zero trailing bytes.

use blake3::Hasher;

use crate::change::{Malformed, Reader, Writer};
use crate::contact::{Address, MAX_ADDRESSES, read_addresses, write_addresses};
use crate::crypto::{
    ConnectionKey, CryptoError, DOMAIN_CONNECTION_CERT, DOMAIN_DEVICE_CERT, DOMAIN_DEVICE_OWNER,
    DOMAIN_INVITE_HASH, DOMAIN_INVITE_TEXT, DOMAIN_JOIN_REQUEST, DOMAIN_PAIRING_CODE, DeviceKey,
    DeviceSecret, InviteSecret, PersonKey, PersonSecret, Signature, X25519Public, ct_eq_32,
    validate_ed25519_public, validate_x25519_public,
};
use crate::names::PersonCard;
use crate::tx::Hash;

/// Maximum UTF-8 byte length of a human-readable space name in an invitation.
pub const MAX_SPACE_NAME_BYTES: usize = 256;
/// 64 characters, the same limit as in the manifest of a package.
pub const MAX_APP_NAME_BYTES: usize = 256;
/// The same limit as in the manifest of a package.
pub const MAX_DATABASE_NAME_BYTES: usize = 64;

/// How long an invitation is valid unless somebody chooses another time: 7 days.
pub const INVITATION_SECS: u64 = 7 * 24 * 60 * 60;

/// Longer texts are refused before anything is read. The longest invitation has about 1,600
/// characters, and mail programs may add line breaks.
pub const MAX_INVITATION_TEXT_BYTES: usize = 4096;

const CHECKSUM_BYTES: usize = 4;

/// Certificate binding a device's Ed25519 and X25519 keys to a person, signed by both.
///
/// The person says that the device is theirs, and the device says whose it is. Without the second one,
/// any member could claim the device of somebody else, whose own certificate would then come too late.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceCert {
    pub person: PersonKey,
    pub device: DeviceKey,
    pub x25519: X25519Public,
    pub sig_by_person: Signature,
    pub sig_by_device: Signature,
}

impl DeviceCert {
    /// Certify that `device` belongs to `person`. This needs both secret keys.
    pub fn for_device(person: &PersonSecret, device: &DeviceSecret) -> Self {
        Self::sign(person, device, device.x25519_public())
    }

    /// The same with any key for encryption. Only tests need another one than that of the device.
    pub fn sign(person: &PersonSecret, device: &DeviceSecret, x25519: X25519Public) -> Self {
        let body = Self::signable_bytes(person.public(), device.public(), x25519);
        Self {
            person: person.public(),
            device: device.public(),
            x25519,
            sig_by_person: person.sign(DOMAIN_DEVICE_CERT, &body),
            sig_by_device: device.sign(DOMAIN_DEVICE_OWNER, &body),
        }
    }

    fn signable_bytes(person: PersonKey, device: DeviceKey, x25519: X25519Public) -> [u8; 96] {
        let mut out = [0u8; 96];
        out[0..32].copy_from_slice(&person.0);
        out[32..64].copy_from_slice(&device.0);
        out[64..96].copy_from_slice(&x25519.0);
        out
    }

    /// Strictly verify both signatures and validate the certified keys.
    pub fn verify(&self) -> Result<(), CryptoError> {
        validate_ed25519_public(&self.device.0)?;
        validate_x25519_public(self.x25519)?;
        let body = Self::signable_bytes(self.person, self.device, self.x25519);
        self.person
            .verify(DOMAIN_DEVICE_CERT, &body, &self.sig_by_person)?;
        self.device
            .verify(DOMAIN_DEVICE_OWNER, &body, &self.sig_by_device)
    }

    pub const ENCODED_LEN: usize = 4 + 32 + 32 + 32 + 64 + 64;

    pub fn write_to(&self, out: &mut Writer) {
        out.length(Self::ENCODED_LEN - 4);
        out.bytes(&self.person.0);
        out.bytes(&self.device.0);
        out.bytes(&self.x25519.0);
        out.bytes(&self.sig_by_person.0);
        out.bytes(&self.sig_by_device.0);
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut out = Writer(Vec::with_capacity(Self::ENCODED_LEN));
        self.write_to(&mut out);
        out.0
    }

    pub fn read_from(input: &mut Reader<'_>) -> Result<Self, Malformed> {
        let mut rec = input.record()?;
        let cert = Self {
            person: PersonKey(rec.array()?),
            device: DeviceKey(rec.array()?),
            x25519: X25519Public(rec.array()?),
            sig_by_person: Signature(rec.array()?),
            sig_by_device: Signature(rec.array()?),
        };
        rec.end()?;
        Ok(cert)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, Malformed> {
        let mut input = Reader(bytes);
        let cert = Self::read_from(&mut input)?;
        input.end()?;
        Ok(cert)
    }
}

/// Certificate binding a sync service connection key to a device, signed by the device key (Y3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectionCert {
    pub device: DeviceKey,
    pub connection: ConnectionKey,
    pub sig_by_device: Signature,
}

impl ConnectionCert {
    pub fn sign(device: &DeviceSecret, connection: ConnectionKey) -> Self {
        let device_pub = device.public();
        let body = Self::signable_bytes(device_pub, connection);
        let sig_by_device = device.sign(DOMAIN_CONNECTION_CERT, &body);
        Self {
            device: device_pub,
            connection,
            sig_by_device,
        }
    }

    fn signable_bytes(device: DeviceKey, connection: ConnectionKey) -> [u8; 64] {
        let mut out = [0u8; 64];
        out[0..32].copy_from_slice(&device.0);
        out[32..64].copy_from_slice(&connection.0);
        out
    }

    pub fn verify(&self) -> Result<(), CryptoError> {
        validate_ed25519_public(&self.connection.0)?;
        let body = Self::signable_bytes(self.device, self.connection);
        self.device
            .verify(DOMAIN_CONNECTION_CERT, &body, &self.sig_by_device)
    }

    pub const ENCODED_LEN: usize = 4 + 32 + 32 + 64;

    pub fn write_to(&self, out: &mut Writer) {
        out.length(32 + 32 + 64);
        out.bytes(&self.device.0);
        out.bytes(&self.connection.0);
        out.bytes(&self.sig_by_device.0);
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut out = Writer(Vec::with_capacity(Self::ENCODED_LEN));
        self.write_to(&mut out);
        out.0
    }

    pub fn read_from(input: &mut Reader<'_>) -> Result<Self, Malformed> {
        let mut rec = input.record()?;
        let cert = Self {
            device: DeviceKey(rec.array()?),
            connection: ConnectionKey(rec.array()?),
            sig_by_device: Signature(rec.array()?),
        };
        rec.end()?;
        Ok(cert)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, Malformed> {
        let mut input = Reader(bytes);
        let cert = Self::read_from(&mut input)?;
        input.end()?;
        Ok(cert)
    }
}

/// 6-digit decimal SAS pairing code shown on both devices when adding a new device.
///
/// Uses rejection sampling over BLAKE3 XOF so all 1,000,000 codes are uniformly distributed.
pub fn pairing_code(person: PersonKey, new_device: DeviceKey, nonce: &[u8; 32]) -> [u8; 6] {
    let mut hasher = Hasher::new_derive_key(DOMAIN_PAIRING_CODE);
    hasher.update(&person.0);
    hasher.update(&new_device.0);
    hasher.update(nonce);
    let mut xof = hasher.finalize_xof();
    // Largest multiple of 1_000_000 below 2^32 is 4_294_000_000.
    const LIMIT: u32 = 4_294_000_000;
    let value = loop {
        let mut buf = [0u8; 4];
        xof.fill(&mut buf);
        let raw = u32::from_le_bytes(buf);
        if raw < LIMIT {
            break raw % 1_000_000;
        }
    };
    let mut digits = [b'0'; 6];
    let mut n = value;
    for slot in digits.iter_mut().rev() {
        *slot = b'0' + (n % 10) as u8;
        n /= 10;
    }
    digits
}

/// Hash of an invitation secret stored in `frt_invites` and used as the keyed BLAKE3 MAC key.
pub fn invite_secret_hash(secret: &InviteSecret) -> Hash {
    Hash(blake3::derive_key(DOMAIN_INVITE_HASH, secret.as_bytes()))
}

/// Which tables the rows of a space belong to: a database, named by the app that defines it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpaceDatabase {
    /// The key of the app's publisher.
    pub publisher: [u8; 32],
    pub app: String,
    pub database: String,
    /// Of its `schema.sql`. With another one, the new device could not read the rows.
    pub schema_hash: [u8; 32],
    /// Of the app on the device that invites, only to tell the user which one is needed.
    pub version: u64,
}

/// One-time invitation link/code created by an owner.
///
/// It says everything that a new device needs to find the owner's device and to be sure that it is
/// the right one. Whoever has it can join, so it must travel in a way that only the invited person
/// can read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Invitation {
    pub space: u64,
    pub space_name: String,
    pub owner_person: PersonKey,
    pub owner_device: DeviceKey,
    /// Whom to expect at the addresses.
    pub connection: ConnectionKey,
    /// At most [`MAX_ADDRESSES`]. In the same local network, it also works without any.
    pub addresses: Vec<Address>,
    pub database: SpaceDatabase,
    /// Unix time in seconds. The owner's device decides, this is only to tell the user.
    pub expires: u64,
    pub secret: InviteSecret,
}

impl Invitation {
    pub fn secret_hash(&self) -> Hash {
        invite_secret_hash(&self.secret)
    }

    pub fn encode(&self) -> Result<Vec<u8>, Malformed> {
        let database = &self.database;
        if self.space_name.len() > MAX_SPACE_NAME_BYTES
            || database.app.len() > MAX_APP_NAME_BYTES
            || database.database.len() > MAX_DATABASE_NAME_BYTES
        {
            return Err(Malformed::TooLarge);
        }
        if self.addresses.len() > MAX_ADDRESSES {
            return Err(Malformed::WrongCount(self.addresses.len()));
        }
        let mut body = Writer(Vec::new());
        body.long(self.space);
        body.text(&self.space_name);
        body.bytes(&self.owner_person.0);
        body.bytes(&self.owner_device.0);
        body.bytes(&self.connection.0);
        write_addresses(&self.addresses, &mut body);
        body.bytes(&database.publisher);
        body.text(&database.app);
        body.text(&database.database);
        body.bytes(&database.schema_hash);
        body.long(database.version);
        body.long(self.expires);
        body.bytes(self.secret.as_bytes());
        let mut out = Writer(Vec::with_capacity(4 + body.0.len()));
        out.blob(&body.0);
        Ok(out.0)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, Malformed> {
        let name = |rec: &mut Reader<'_>, max: usize| {
            let name = rec.text()?;
            if name.len() > max {
                return Err(Malformed::TooLarge);
            }
            Ok(name.to_owned())
        };
        let mut input = Reader(bytes);
        let mut rec = input.record()?;
        let invitation = Self {
            space: rec.long()?,
            space_name: name(&mut rec, MAX_SPACE_NAME_BYTES)?,
            owner_person: PersonKey(rec.array()?),
            owner_device: DeviceKey(rec.array()?),
            connection: ConnectionKey(rec.array()?),
            addresses: read_addresses(&mut rec)?,
            database: SpaceDatabase {
                publisher: rec.array()?,
                app: name(&mut rec, MAX_APP_NAME_BYTES)?,
                database: name(&mut rec, MAX_DATABASE_NAME_BYTES)?,
                schema_hash: rec.array()?,
                version: rec.long()?,
            },
            expires: rec.long()?,
            secret: InviteSecret::from_bytes(rec.array()?),
        };
        rec.end()?;
        input.end()?;
        Ok(invitation)
    }

    /// For sending it as text: base32 (RFC 4648, small letters, no padding) of the encoding with a
    /// checksum behind it.
    pub fn to_text(&self) -> Result<String, Malformed> {
        let mut bytes = self.encode()?;
        let checksum = checksum(&bytes);
        bytes.extend_from_slice(&checksum);
        Ok(to_base32(&bytes))
    }

    /// Capital letters and white space anywhere make no difference, because programs that pass the
    /// text on can add both.
    pub fn from_text(text: &str) -> Result<Self, Malformed> {
        if text.len() > MAX_INVITATION_TEXT_BYTES {
            return Err(Malformed::TooLarge);
        }
        let bytes = from_base32(text)?;
        let (bytes, sum) = bytes
            .split_last_chunk::<CHECKSUM_BYTES>()
            .ok_or(Malformed::Truncated)?;
        if *sum != checksum(bytes) {
            return Err(Malformed::WrongChecksum);
        }
        Self::decode(bytes)
    }
}

fn checksum(bytes: &[u8]) -> [u8; CHECKSUM_BYTES] {
    let hash = blake3::derive_key(DOMAIN_INVITE_TEXT, bytes);
    std::array::from_fn(|i| hash[i])
}

const BASE32: &[u8; 32] = b"abcdefghijklmnopqrstuvwxyz234567";

fn to_base32(bytes: &[u8]) -> String {
    let mut text = String::with_capacity((bytes.len() * 8).div_ceil(5));
    let (mut bits, mut count) = (0u32, 0);
    let mut push = |bits: u32| text.push(char::from(BASE32[bits as usize & 31]));
    for &byte in bytes {
        bits = bits << 8 | u32::from(byte);
        count += 8;
        while count >= 5 {
            count -= 5;
            push(bits >> count);
        }
    }
    if count > 0 {
        push(bits << (5 - count));
    }
    text
}

fn from_base32(text: &str) -> Result<Vec<u8>, Malformed> {
    let mut bytes = Vec::with_capacity(text.len() * 5 / 8);
    let (mut bits, mut count) = (0u32, 0);
    for letter in text.bytes().filter(|byte| !byte.is_ascii_whitespace()) {
        let value = match letter.to_ascii_lowercase() {
            letter @ b'a'..=b'z' => letter - b'a',
            digit @ b'2'..=b'7' => digit - b'2' + 26,
            _ => return Err(Malformed::InvalidText),
        };
        bits = bits << 5 | u32::from(value);
        count += 5;
        if count >= 8 {
            count -= 8;
            bytes.push((bits >> count) as u8);
        }
    }
    // What is left fills the last letter with zeros, and no letter is there without need.
    if count >= 5 || bits & ((1 << count) - 1) != 0 {
        return Err(Malformed::BytesLeftOver);
    }
    Ok(bytes)
}

/// Request sent by a joiner to redeem an invitation.
///
/// Carries a keyed BLAKE3 MAC proving knowledge of the invitation secret bound to `(space, cert)`,
/// plus a device signature over the request so the secret cannot be hijacked in transit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JoinRequest {
    pub space: u64,
    /// Only to see what the space is. This uses up nothing.
    pub is_look: bool,
    pub cert: DeviceCert,
    /// What the person wants to be called. Without it, others hear it later.
    pub card: Option<PersonCard>,
    pub invite_mac: [u8; 32],
    pub sig_by_device: Signature,
}

impl JoinRequest {
    /// Compute the BLAKE3 keyed MAC binding `secret_hash` to `(space, cert)`.
    pub fn compute_mac(secret_hash: &Hash, space: u64, cert: &DeviceCert) -> [u8; 32] {
        let mut hasher = Hasher::new_keyed(&secret_hash.0);
        hasher.update(&space.to_le_bytes());
        hasher.update(&cert.encode());
        hasher.finalize().into()
    }

    fn signable_bytes(
        space: u64,
        is_look: bool,
        cert: &DeviceCert,
        card: Option<&PersonCard>,
        invite_mac: &[u8; 32],
    ) -> Vec<u8> {
        let mut out = Vec::with_capacity(Self::MIN_LEN);
        out.extend_from_slice(&space.to_le_bytes());
        out.push(is_look.into());
        out.extend_from_slice(&cert.encode());
        out.extend_from_slice(invite_mac);
        // Nothing comes behind it.
        out.extend(card.map(PersonCard::encode).unwrap_or_default());
        out
    }

    /// The same request, which also says what the person wants to be called.
    pub fn with_card(mut self, device: &DeviceSecret, card: Option<PersonCard>) -> Self {
        self.card = card;
        let card = self.card.as_ref();
        let signed =
            Self::signable_bytes(self.space, self.is_look, &self.cert, card, &self.invite_mac);
        self.sig_by_device = device.sign(DOMAIN_JOIN_REQUEST, &signed);
        self
    }

    /// Build a signed join request for an invitation.
    pub fn create(
        invitation: &Invitation,
        device: &DeviceSecret,
        cert: DeviceCert,
    ) -> Result<Self, CryptoError> {
        Self::sign(invitation, false, device, cert)
    }

    /// Ask only what the space is, before the user agrees to join.
    pub fn look(
        invitation: &Invitation,
        device: &DeviceSecret,
        cert: DeviceCert,
    ) -> Result<Self, CryptoError> {
        Self::sign(invitation, true, device, cert)
    }

    fn sign(
        invitation: &Invitation,
        is_look: bool,
        device: &DeviceSecret,
        cert: DeviceCert,
    ) -> Result<Self, CryptoError> {
        if cert.device != device.public() {
            return Err(CryptoError::InvalidKey);
        }
        cert.verify()?;
        let secret_hash = invitation.secret_hash();
        let invite_mac = Self::compute_mac(&secret_hash, invitation.space, &cert);
        let signable = Self::signable_bytes(invitation.space, is_look, &cert, None, &invite_mac);
        let sig_by_device = device.sign(DOMAIN_JOIN_REQUEST, &signable);
        Ok(Self {
            space: invitation.space,
            is_look,
            cert,
            card: None,
            invite_mac,
            sig_by_device,
        })
    }

    /// Verify certificate, name and device signature (without checking the invitation secret yet).
    pub fn verify_signatures(&self) -> Result<(), CryptoError> {
        self.cert.verify()?;
        if let Some(card) = &self.card {
            if card.person != self.cert.person {
                return Err(CryptoError::InvalidKey);
            }
            card.verify()?;
        }
        let card = self.card.as_ref();
        let signable =
            Self::signable_bytes(self.space, self.is_look, &self.cert, card, &self.invite_mac);
        self.cert
            .device
            .verify(DOMAIN_JOIN_REQUEST, &signable, &self.sig_by_device)
    }

    /// Verify certificate, device signature, and invitation secret MAC in constant time.
    pub fn verify(&self, secret_hash: &Hash) -> Result<(), CryptoError> {
        self.verify_signatures()?;
        let expected = Self::compute_mac(secret_hash, self.space, &self.cert);
        if !ct_eq_32(&self.invite_mac, &expected) {
            return Err(CryptoError::InvalidMac);
        }
        Ok(())
    }

    /// Without a name.
    const MIN_LEN: usize = 4 + 8 + 1 + DeviceCert::ENCODED_LEN + 1 + 32 + 64;

    pub fn write_to(&self, out: &mut Writer) {
        let mut request = Writer(Vec::with_capacity(Self::MIN_LEN));
        request.long(self.space);
        request.byte(self.is_look.into());
        self.cert.write_to(&mut request);
        request.byte(self.card.is_some().into());
        if let Some(card) = &self.card {
            card.write_to(&mut request);
        }
        request.bytes(&self.invite_mac);
        request.bytes(&self.sig_by_device.0);
        out.blob(&request.0);
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut out = Writer(Vec::with_capacity(Self::MIN_LEN));
        self.write_to(&mut out);
        out.0
    }

    pub fn read_from(input: &mut Reader<'_>) -> Result<Self, Malformed> {
        let mut rec = input.record()?;
        let space = rec.long()?;
        let is_look = match rec.byte()? {
            0 => false,
            1 => true,
            other => return Err(Malformed::InvalidBool(other)),
        };
        let cert = DeviceCert::read_from(&mut rec)?;
        let card = match rec.byte()? {
            0 => None,
            1 => Some(PersonCard::read_from(&mut rec)?),
            other => return Err(Malformed::InvalidBool(other)),
        };
        let invite_mac = rec.array()?;
        let sig_by_device = Signature(rec.array()?);
        rec.end()?;
        Ok(Self {
            space,
            is_look,
            cert,
            card,
            invite_mac,
            sig_by_device,
        })
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, Malformed> {
        let mut input = Reader(bytes);
        let req = Self::read_from(&mut input)?;
        input.end()?;
        Ok(req)
    }
}

#[cfg(test)]
pub(crate) fn assert_strictly_canonical<T>(
    value: &T,
    encode: impl Fn(&T) -> Vec<u8>,
    decode: impl Fn(&[u8]) -> Result<T, Malformed>,
) where
    T: PartialEq + std::fmt::Debug,
{
    let bytes = encode(value);
    assert_eq!(decode(&bytes).unwrap(), *value);
    // Every truncation fails.
    for len in 0..bytes.len() {
        assert!(decode(&bytes[..len]).is_err(), "truncated at {len}");
    }
    // Trailing byte fails.
    let mut longer = bytes.clone();
    longer.push(0);
    assert_eq!(decode(&longer), Err(Malformed::BytesLeftOver));
    // Any single-byte mutation either fails or decodes to a value that re-encodes identically.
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

#[cfg(test)]
pub(crate) fn invitation() -> Invitation {
    use crate::crypto::ConnectionSecret;

    let address = |ip: [u8; 4]| Address::new(ip.into(), 4433).unwrap();
    Invitation {
        space: u64::MAX - 41,
        space_name: "Project Atlas".into(),
        owner_person: PersonSecret::from_seed([1; 32]).public(),
        owner_device: DeviceSecret::from_seed([2; 32]).public(),
        connection: ConnectionSecret::from_seed([3; 32]).public(),
        addresses: vec![address([192, 168, 1, 7]), address([203, 0, 113, 9])],
        database: SpaceDatabase {
            publisher: [4; 32],
            app: "Tasks".into(),
            database: "tasks".into(),
            schema_hash: [5; 32],
            version: 3,
        },
        expires: 1_800_000_000,
        secret: InviteSecret::from_bytes([0x77; 32]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crypto::ConnectionSecret;
    use crate::names::Name;

    #[test]
    fn device_and_connection_certs_verify_and_reject_tampering() {
        let person = PersonSecret::from_seed([1; 32]);
        let device = DeviceSecret::from_seed([2; 32]);
        let conn = ConnectionSecret::from_seed([3; 32]);

        let dcert = DeviceCert::for_device(&person, &device);
        assert!(dcert.verify().is_ok());
        assert_strictly_canonical(&dcert, DeviceCert::encode, DeviceCert::decode);

        // Tampering any field breaks verification.
        let mut bad = dcert.clone();
        bad.x25519.0[0] ^= 1;
        assert_eq!(bad.verify(), Err(CryptoError::InvalidSignature));

        let mut bad_person = dcert.clone();
        bad_person.person = PersonSecret::from_seed([99; 32]).public();
        assert_eq!(bad_person.verify(), Err(CryptoError::InvalidSignature));

        // Each of the two has to agree: a person cannot claim a device, and a device no person.
        let other = PersonSecret::from_seed([98; 32]);
        let theirs = DeviceCert::for_device(&other, &DeviceSecret::from_seed([97; 32]));
        let claimed = DeviceCert {
            sig_by_device: theirs.sig_by_device,
            ..dcert.clone()
        };
        assert_eq!(claimed.verify(), Err(CryptoError::InvalidSignature));
        let claimed = DeviceCert {
            sig_by_person: theirs.sig_by_person,
            ..dcert.clone()
        };
        assert_eq!(claimed.verify(), Err(CryptoError::InvalidSignature));

        // Weak device Ed25519 key (identity point) or weak X25519 key in cert is rejected even if signed.
        let mut identity_ed = [0u8; 32];
        identity_ed[0] = 1;
        let weak_cert = DeviceCert {
            device: DeviceKey(identity_ed),
            ..dcert.clone()
        };
        assert_eq!(weak_cert.verify(), Err(CryptoError::WeakKey));

        let weak_x_cert = DeviceCert::sign(&person, &device, X25519Public([0u8; 32]));
        assert_eq!(weak_x_cert.verify(), Err(CryptoError::WeakKey));

        let ccert = ConnectionCert::sign(&device, conn.public());
        assert!(ccert.verify().is_ok());
        assert_strictly_canonical(&ccert, ConnectionCert::encode, ConnectionCert::decode);

        let mut bad_conn = ccert.clone();
        bad_conn.connection = ConnectionSecret::from_seed([99; 32]).public();
        assert_eq!(bad_conn.verify(), Err(CryptoError::InvalidSignature));
    }

    #[test]
    fn pairing_code_is_six_ascii_digits_and_sensitive_to_all_inputs() {
        let p = PersonSecret::from_seed([10; 32]).public();
        let d = DeviceSecret::from_seed([20; 32]).public();
        let n1 = [0xaa; 32];
        let n2 = [0xab; 32];

        let code = pairing_code(p, d, &n1);
        assert!(code.iter().all(u8::is_ascii_digit));
        assert_eq!(code, pairing_code(p, d, &n1));
        assert_ne!(code, pairing_code(p, d, &n2));
        let d2 = DeviceSecret::from_seed([21; 32]).public();
        assert_ne!(code, pairing_code(p, d2, &n1));
    }

    #[test]
    fn invitation_and_join_request_are_bound_and_canonical() {
        let owner_person = PersonSecret::from_seed([1; 32]);
        let owner_device = DeviceSecret::from_seed([2; 32]);
        let joiner_person = PersonSecret::from_seed([3; 32]);
        let joiner_device = DeviceSecret::from_seed([4; 32]);
        let attacker_person = PersonSecret::from_seed([5; 32]);
        let attacker_device = DeviceSecret::from_seed([6; 32]);

        let invite = Invitation {
            owner_person: owner_person.public(),
            owner_device: owner_device.public(),
            ..invitation()
        };
        assert_strictly_canonical(&invite, |v| v.encode().unwrap(), Invitation::decode);

        let joiner_cert = DeviceCert::for_device(&joiner_person, &joiner_device);
        let req = JoinRequest::create(&invite, &joiner_device, joiner_cert).unwrap();
        assert!(req.verify(&invite.secret_hash()).is_ok());
        assert_strictly_canonical(&req, JoinRequest::encode, JoinRequest::decode);

        // Nobody can turn a look into joining.
        let cert = DeviceCert::for_device(&joiner_person, &joiner_device);
        let mut look = JoinRequest::look(&invite, &joiner_device, cert).unwrap();
        assert!(look.verify(&invite.secret_hash()).is_ok());
        assert_strictly_canonical(&look, JoinRequest::encode, JoinRequest::decode);
        look.is_look = false;
        assert_eq!(look.verify_signatures(), Err(CryptoError::InvalidSignature));

        // Wrong secret hash fails.
        let wrong_hash = invite_secret_hash(&InviteSecret::from_bytes([0x78; 32]));
        assert_eq!(req.verify(&wrong_hash), Err(CryptoError::InvalidMac));

        // Attacker hijacking the invite MAC with their own cert fails.
        let attacker_cert = DeviceCert::for_device(&attacker_person, &attacker_device);
        let mut hijacked = JoinRequest {
            space: req.space,
            is_look: false,
            cert: attacker_cert,
            card: None,
            invite_mac: req.invite_mac,
            sig_by_device: Signature::default(),
        };
        let signable = JoinRequest::signable_bytes(
            hijacked.space,
            false,
            &hijacked.cert,
            None,
            &hijacked.invite_mac,
        );
        hijacked.sig_by_device = attacker_device.sign(DOMAIN_JOIN_REQUEST, &signable);
        assert!(hijacked.verify_signatures().is_ok());
        assert_eq!(
            hijacked.verify(&invite.secret_hash()),
            Err(CryptoError::InvalidMac)
        );

        // It can say what the person wants to be called, but not for anybody else.
        let card = |person| PersonCard::sign(person, Name::new("Ana").unwrap(), 1);
        let named = (req.clone()).with_card(&joiner_device, Some(card(&joiner_person)));
        assert_eq!(named.verify(&invite.secret_hash()), Ok(()));
        assert_strictly_canonical(&named, JoinRequest::encode, JoinRequest::decode);
        let other = (req.clone()).with_card(&joiner_device, Some(card(&attacker_person)));
        assert_eq!(other.verify_signatures(), Err(CryptoError::InvalidKey));
        // Nobody can take the name out on the way.
        let unnamed = JoinRequest {
            card: None,
            ..named
        };
        assert!(unnamed.verify_signatures().is_err());
    }

    #[test]
    fn everything_in_an_invitation_has_a_limit() {
        let mut largest = invitation();
        largest.space_name = "x".repeat(MAX_SPACE_NAME_BYTES);
        largest.database.app = "x".repeat(MAX_APP_NAME_BYTES);
        largest.database.database = "x".repeat(MAX_DATABASE_NAME_BYTES);
        let long = Address::new([0x2001u16, 0xdb8, 0, 0, 0, 0, 0, 1].into(), 1);
        largest.addresses = vec![long.unwrap(); MAX_ADDRESSES];
        let text = largest.to_text().unwrap();
        // Even with a line break after every second letter.
        assert!(
            text.len() * 3 / 2 < MAX_INVITATION_TEXT_BYTES,
            "{}",
            text.len()
        );
        assert_eq!(Invitation::from_text(&text), Ok(largest.clone()));

        let one_more = |change: fn(&mut Invitation)| {
            let mut invitation = largest.clone();
            change(&mut invitation);
            invitation.encode().unwrap_err()
        };
        let too_large = Malformed::TooLarge;
        assert_eq!(one_more(|i| i.space_name.push('x')), too_large);
        assert_eq!(one_more(|i| i.database.app.push('x')), too_large);
        assert_eq!(one_more(|i| i.database.database.push('x')), too_large);
        let again = |i: &mut Invitation| i.addresses.push(i.addresses[0]);
        assert_eq!(one_more(again), Malformed::WrongCount(9));
        let spaces = " ".repeat(MAX_INVITATION_TEXT_BYTES + 1);
        assert_eq!(Invitation::from_text(&spaces), Err(too_large));
    }

    #[test]
    fn an_invitation_survives_mail_but_not_a_mistake() {
        let invitation = invitation();
        let text = invitation.to_text().unwrap();
        assert!(text.bytes().all(|b| BASE32.contains(&b)));
        assert_eq!(Invitation::from_text(&text), Ok(invitation.clone()));
        let lines: Vec<_> = text.as_bytes().chunks(70).collect();
        let wrapped = lines.join(&b"\r\n  "[..]);
        let wrapped = String::from_utf8(wrapped).unwrap().to_uppercase();
        assert_eq!(Invitation::from_text(&wrapped), Ok(invitation));

        for at in 0..text.len() {
            assert!(Invitation::from_text(&text[..at]).is_err(), "cut at {at}");
            for other in ["a", "b", "7", "1", "-", "=", "\u{e9}"] {
                if text[at..].starts_with(other) {
                    continue;
                }
                let changed = format!("{}{other}{}", &text[..at], &text[at + 1..]);
                assert!(Invitation::from_text(&changed).is_err(), "{other} at {at}");
            }
        }
        for more in ["a", "aa", "aaaaaaaa"] {
            assert!(Invitation::from_text(&format!("{text}{more}")).is_err());
        }
    }

    #[test]
    fn base32_is_the_one_of_the_standard() {
        let known = [
            ("", ""),
            ("f", "my"),
            ("fo", "mzxq"),
            ("foo", "mzxw6"),
            ("foob", "mzxw6yq"),
            ("fooba", "mzxw6ytb"),
            ("foobar", "mzxw6ytboi"),
        ];
        for (bytes, text) in known {
            assert_eq!(to_base32(bytes.as_bytes()), text);
            assert_eq!(from_base32(text).unwrap(), bytes.as_bytes());
        }
        // Another text for "f", and a letter that no byte needs.
        for text in ["mz", "mya", "a"] {
            assert_eq!(from_base32(text), Err(Malformed::BytesLeftOver));
        }
    }

    #[test]
    fn nobody_sees_the_secret_of_an_invitation_by_printing_it() {
        let text = format!("{:?}", invitation());
        assert!(
            !text.contains("119, 119") && text.contains("redacted"),
            "{text}"
        );
    }
}
