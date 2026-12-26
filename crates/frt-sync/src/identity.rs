//! Identity certificates, 6-digit SAS pairing code, and one-time space invitations.
//!
//! All structures have a single canonical little-endian byte encoding with exact length prefixes
//! and zero trailing bytes.

use blake3::Hasher;

use crate::change::{Malformed, Reader, Writer};
use crate::crypto::{
    ConnectionKey, CryptoError, DOMAIN_CONNECTION_CERT, DOMAIN_DEVICE_CERT, DOMAIN_INVITE_HASH,
    DOMAIN_JOIN_REQUEST, DOMAIN_PAIRING_CODE, DeviceKey, DeviceSecret, InviteSecret, PersonKey,
    PersonSecret, Signature, X25519Public, ct_eq_32, validate_ed25519_public,
    validate_x25519_public,
};
use crate::tx::Hash;

/// Maximum UTF-8 byte length of a human-readable space name in an invitation.
pub const MAX_SPACE_NAME_BYTES: usize = 256;

/// Certificate binding a device's Ed25519 and X25519 keys to a person, signed by the person key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceCert {
    pub person: PersonKey,
    pub device: DeviceKey,
    pub x25519: X25519Public,
    pub sig_by_person: Signature,
}

impl DeviceCert {
    /// Sign a new device certificate with the person's secret key.
    pub fn sign(person: &PersonSecret, device: DeviceKey, x25519: X25519Public) -> Self {
        let person_pub = person.public();
        let body = Self::signable_bytes(person_pub, device, x25519);
        let sig_by_person = person.sign(DOMAIN_DEVICE_CERT, &body);
        Self {
            person: person_pub,
            device,
            x25519,
            sig_by_person,
        }
    }

    /// Convenience helper for certifying a [`DeviceSecret`].
    pub fn for_device(person: &PersonSecret, device: &DeviceSecret) -> Self {
        Self::sign(person, device.public(), device.x25519_public())
    }

    fn signable_bytes(person: PersonKey, device: DeviceKey, x25519: X25519Public) -> [u8; 96] {
        let mut out = [0u8; 96];
        out[0..32].copy_from_slice(&person.0);
        out[32..64].copy_from_slice(&device.0);
        out[64..96].copy_from_slice(&x25519.0);
        out
    }

    /// Strictly verify the person-key signature and validate the certified keys.
    pub fn verify(&self) -> Result<(), CryptoError> {
        validate_ed25519_public(&self.device.0)?;
        validate_x25519_public(self.x25519)?;
        let body = Self::signable_bytes(self.person, self.device, self.x25519);
        self.person
            .verify(DOMAIN_DEVICE_CERT, &body, &self.sig_by_person)
    }

    pub const ENCODED_LEN: usize = 4 + 32 + 32 + 32 + 64;

    pub fn write_to(&self, out: &mut Writer) {
        out.length(32 + 32 + 32 + 64);
        out.bytes(&self.person.0);
        out.bytes(&self.device.0);
        out.bytes(&self.x25519.0);
        out.bytes(&self.sig_by_person.0);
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

/// One-time invitation link/code created by an owner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Invitation {
    pub space: u64,
    pub space_name: String,
    pub owner_person: PersonKey,
    pub owner_device: DeviceKey,
    pub secret: InviteSecret,
}

impl Invitation {
    pub fn secret_hash(&self) -> Hash {
        invite_secret_hash(&self.secret)
    }

    pub fn encode(&self) -> Result<Vec<u8>, Malformed> {
        if self.space_name.len() > MAX_SPACE_NAME_BYTES {
            return Err(Malformed::TooLarge);
        }
        let body_len = 8 + 4 + self.space_name.len() + 32 + 32 + 32;
        let mut out = Writer(Vec::with_capacity(4 + body_len));
        out.length(body_len);
        out.long(self.space);
        out.text(&self.space_name);
        out.bytes(&self.owner_person.0);
        out.bytes(&self.owner_device.0);
        out.bytes(self.secret.as_bytes());
        Ok(out.0)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, Malformed> {
        let mut input = Reader(bytes);
        let mut rec = input.record()?;
        let space = rec.long()?;
        let space_name = rec.text()?;
        if space_name.len() > MAX_SPACE_NAME_BYTES {
            return Err(Malformed::TooLarge);
        }
        let owner_person = PersonKey(rec.array()?);
        let owner_device = DeviceKey(rec.array()?);
        let secret = InviteSecret::from_bytes(rec.array()?);
        rec.end()?;
        input.end()?;
        Ok(Self {
            space,
            space_name: space_name.to_owned(),
            owner_person,
            owner_device,
            secret,
        })
    }
}

/// Request sent by a joiner to redeem an invitation.
///
/// Carries a keyed BLAKE3 MAC proving knowledge of the invitation secret bound to `(space, cert)`,
/// plus a device signature over the request so the secret cannot be hijacked in transit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JoinRequest {
    pub space: u64,
    pub cert: DeviceCert,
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

    fn signable_bytes(space: u64, cert: &DeviceCert, invite_mac: &[u8; 32]) -> Vec<u8> {
        let mut out = Vec::with_capacity(8 + DeviceCert::ENCODED_LEN + 32);
        out.extend_from_slice(&space.to_le_bytes());
        out.extend_from_slice(&cert.encode());
        out.extend_from_slice(invite_mac);
        out
    }

    /// Build a signed join request for an invitation.
    pub fn create(
        invitation: &Invitation,
        device: &DeviceSecret,
        cert: DeviceCert,
    ) -> Result<Self, CryptoError> {
        if cert.device != device.public() {
            return Err(CryptoError::InvalidKey);
        }
        cert.verify()?;
        let secret_hash = invitation.secret_hash();
        let invite_mac = Self::compute_mac(&secret_hash, invitation.space, &cert);
        let signable = Self::signable_bytes(invitation.space, &cert, &invite_mac);
        let sig_by_device = device.sign(DOMAIN_JOIN_REQUEST, &signable);
        Ok(Self {
            space: invitation.space,
            cert,
            invite_mac,
            sig_by_device,
        })
    }

    /// Verify certificate and device signature (without checking the invitation secret yet).
    pub fn verify_signatures(&self) -> Result<(), CryptoError> {
        self.cert.verify()?;
        let signable = Self::signable_bytes(self.space, &self.cert, &self.invite_mac);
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

    pub const ENCODED_LEN: usize = 4 + 8 + DeviceCert::ENCODED_LEN + 32 + 64;

    pub fn write_to(&self, out: &mut Writer) {
        out.length(8 + DeviceCert::ENCODED_LEN + 32 + 64);
        out.long(self.space);
        self.cert.write_to(out);
        out.bytes(&self.invite_mac);
        out.bytes(&self.sig_by_device.0);
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut out = Writer(Vec::with_capacity(Self::ENCODED_LEN));
        self.write_to(&mut out);
        out.0
    }

    pub fn read_from(input: &mut Reader<'_>) -> Result<Self, Malformed> {
        let mut rec = input.record()?;
        let space = rec.long()?;
        let cert = DeviceCert::read_from(&mut rec)?;
        let invite_mac = rec.array()?;
        let sig_by_device = Signature(rec.array()?);
        rec.end()?;
        Ok(Self {
            space,
            cert,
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
mod tests {
    use super::*;
    use crate::crypto::ConnectionSecret;

    fn assert_strictly_canonical<T>(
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

        // Weak device Ed25519 key (identity point) or weak X25519 key in cert is rejected even if signed.
        let mut identity_ed = [0u8; 32];
        identity_ed[0] = 1;
        let weak_cert = DeviceCert::sign(&person, DeviceKey(identity_ed), device.x25519_public());
        assert_eq!(weak_cert.verify(), Err(CryptoError::WeakKey));

        let weak_x_cert = DeviceCert::sign(&person, device.public(), X25519Public([0u8; 32]));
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
            space: 42,
            space_name: "Project Atlas".into(),
            owner_person: owner_person.public(),
            owner_device: owner_device.public(),
            secret: InviteSecret::from_bytes([0x77; 32]),
        };
        assert_strictly_canonical(&invite, |v| v.encode().unwrap(), Invitation::decode);

        let joiner_cert = DeviceCert::for_device(&joiner_person, &joiner_device);
        let req = JoinRequest::create(&invite, &joiner_device, joiner_cert).unwrap();
        assert!(req.verify(&invite.secret_hash()).is_ok());
        assert_strictly_canonical(&req, JoinRequest::encode, JoinRequest::decode);

        // Wrong secret hash fails.
        let wrong_hash = invite_secret_hash(&InviteSecret::from_bytes([0x78; 32]));
        assert_eq!(req.verify(&wrong_hash), Err(CryptoError::InvalidMac));

        // Attacker hijacking the invite MAC with their own cert fails.
        let attacker_cert = DeviceCert::for_device(&attacker_person, &attacker_device);
        let mut hijacked = JoinRequest {
            space: req.space,
            cert: attacker_cert,
            invite_mac: req.invite_mac,
            sig_by_device: Signature::default(),
        };
        let signable =
            JoinRequest::signable_bytes(hijacked.space, &hijacked.cert, &hijacked.invite_mac);
        hijacked.sig_by_device = attacker_device.sign(DOMAIN_JOIN_REQUEST, &signable);
        assert!(hijacked.verify_signatures().is_ok());
        assert_eq!(
            hijacked.verify(&invite.secret_hash()),
            Err(CryptoError::InvalidMac)
        );

        // Space name over MAX_SPACE_NAME_BYTES is refused.
        let mut too_long = invite;
        too_long.space_name = "x".repeat(MAX_SPACE_NAME_BYTES + 1);
        assert_eq!(too_long.encode(), Err(Malformed::TooLarge));
    }
}
