//! The server that an owner has entered for a space.
//!
//! It is a decision like all others, see [`GovOp::SetServer`](crate::governance::GovOp::SetServer), so
//! every member sees which server it is. A device contacts no server that is not in the log of one of
//! its spaces.
//!
//! Whoever registers the devices of a space there needs the key of an account. All devices of the owner
//! who has entered the server need it, and nobody else may have it: with it, one could shut out the
//! others. So it is in the entry too, but only [this person](SealedAccount) can open it.

use std::fmt;

use blake3::Hasher;

use crate::change::{Malformed, Reader, Writer};
use crate::crypto::{
    CryptoError, EpochKey, Nonce, PersonSecret, aead_open, aead_seal_with_nonce,
    validate_ed25519_public,
};

const DOMAIN_ACCOUNT_BOX: &str = "frt v1 server account box";
const DOMAIN_ACCOUNT_NONCE: &str = "frt v1 server account nonce";

/// The most addresses of a server.
pub const MAX_SERVER_ADDRESSES: usize = 8;
/// The most bytes of one of them. It can be a name.
pub const MAX_SERVER_ADDRESS_BYTES: usize = 256;

const NONCE_BYTES: usize = 24;
const SEED_BYTES: usize = 32;
const SEALED_BYTES: usize = NONCE_BYTES + SEED_BYTES + 16;

/// By this key, a device knows that it talks to the right server.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ServerKey(pub [u8; 32]);

/// What the server is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Purpose {
    /// Keeps encrypted messages until all devices have them.
    Mailbox,
}

/// The seed of an account, which only the person who has sealed it can read.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct SealedAccount([u8; SEALED_BYTES]);

impl SealedAccount {
    fn key(person: &PersonSecret, server: ServerKey) -> EpochKey {
        let mut hasher = Hasher::new_derive_key(DOMAIN_ACCOUNT_BOX);
        hasher.update(&person.to_seed());
        hasher.update(&server.0);
        EpochKey::from_bytes(hasher.finalize().into())
    }

    pub fn seal(
        person: &PersonSecret,
        server: ServerKey,
        seed: &[u8; SEED_BYTES],
    ) -> Result<Self, CryptoError> {
        let key = Self::key(person, server);
        // Computed from the contents, so the same nonce never stands for two different ones.
        let mut hasher = Hasher::new_derive_key(DOMAIN_ACCOUNT_NONCE);
        hasher.update(key.as_bytes());
        hasher.update(seed);
        let mut nonce = [0; NONCE_BYTES];
        hasher.finalize_xof().fill(&mut nonce);
        let sealed = aead_seal_with_nonce(&key, Nonce(nonce), &server.0, seed)?;
        let mut all = [0; SEALED_BYTES];
        all[..NONCE_BYTES].copy_from_slice(&nonce);
        all[NONCE_BYTES..].copy_from_slice(&sealed);
        Ok(Self(all))
    }

    /// `None` for everybody else.
    pub fn open(&self, person: &PersonSecret, server: ServerKey) -> Option<[u8; SEED_BYTES]> {
        let (nonce, sealed) = self.0.split_first_chunk::<NONCE_BYTES>()?;
        let key = Self::key(person, server);
        let seed = aead_open(&key, Nonce(*nonce), &server.0, sealed).ok()?;
        seed.try_into().ok()
    }

    pub const fn from_bytes(bytes: [u8; SEALED_BYTES]) -> Self {
        Self(bytes)
    }

    pub const fn as_bytes(&self) -> &[u8; SEALED_BYTES] {
        &self.0
    }
}

impl fmt::Debug for SealedAccount {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SealedAccount")
    }
}

/// Where a server is. An invitation names it, so that whoever has it can find the inviting device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerPlace {
    pub key: ServerKey,
    /// See [`Server::addresses`].
    pub addresses: Vec<String>,
}

impl ServerPlace {
    fn is_valid(&self) -> bool {
        let is_address = |address: &String| {
            !address.is_empty()
                && address.len() <= MAX_SERVER_ADDRESS_BYTES
                && !address.chars().any(|c| c.is_control() || c.is_whitespace())
                && (address.rsplit_once(':')).is_some_and(|(host, port)| {
                    !host.is_empty() && port.parse::<u16>().is_ok_and(|port| port > 0)
                })
        };
        validate_ed25519_public(&self.key.0).is_ok()
            && self.addresses.len() <= MAX_SERVER_ADDRESSES
            && self.addresses.iter().all(is_address)
    }

    pub(crate) fn write_to(&self, out: &mut Writer) {
        out.bytes(&self.key.0);
        out.length(self.addresses.len());
        for address in &self.addresses {
            out.text(address);
        }
    }

    pub(crate) fn read_from(rec: &mut Reader<'_>) -> Result<Self, Malformed> {
        let key = ServerKey(rec.array()?);
        let count = rec.length()?;
        if count > MAX_SERVER_ADDRESSES {
            return Err(Malformed::WrongCount(count));
        }
        let addresses = rec.list(count, 4, |rec| Ok(rec.text()?.to_owned()))?;
        let place = Self { key, addresses };
        place
            .is_valid()
            .then_some(place)
            .ok_or(Malformed::WrongServer)
    }
}

/// A server as an owner has entered it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Server {
    pub key: ServerKey,
    /// Each is an IP address or a name, with a port. See [`Server::is_valid`].
    pub addresses: Vec<String>,
    pub purpose: Purpose,
    pub account: SealedAccount,
}

impl Server {
    /// Whether all members can read it.
    pub fn is_valid(&self) -> bool {
        self.place().is_valid()
    }

    pub fn place(&self) -> ServerPlace {
        ServerPlace {
            key: self.key,
            addresses: self.addresses.clone(),
        }
    }

    /// Whether only the addresses differ.
    pub fn is_same(&self, other: &Self) -> bool {
        self.key == other.key && self.account == other.account
    }

    pub fn write_to(&self, out: &mut Writer) {
        let mut inner = Writer(Vec::new());
        self.place().write_to(&mut inner);
        inner.number(match self.purpose {
            Purpose::Mailbox => 0,
        });
        inner.bytes(&self.account.0);
        out.blob(&inner.0);
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut out = Writer(Vec::new());
        self.write_to(&mut out);
        out.0
    }

    pub fn read_from(input: &mut Reader<'_>) -> Result<Self, Malformed> {
        let mut rec = input.record()?;
        let ServerPlace { key, addresses } = ServerPlace::read_from(&mut rec)?;
        let server = Self {
            key,
            addresses,
            purpose: match rec.number()? {
                0 => Purpose::Mailbox,
                other => return Err(Malformed::UnknownCase(other)),
            },
            account: SealedAccount(rec.array()?),
        };
        rec.end()?;
        Ok(server)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, Malformed> {
        let mut input = Reader(bytes);
        let server = Self::read_from(&mut input)?;
        input.end()?;
        Ok(server)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn person(seed: u8) -> PersonSecret {
        PersonSecret::from_seed([seed; 32])
    }

    fn server() -> Server {
        let key = ServerKey(person(9).public().0);
        Server {
            key,
            addresses: vec!["192.0.2.1:7843".into(), "box.example.org:443".into()],
            purpose: Purpose::Mailbox,
            account: SealedAccount::seal(&person(1), key, &[5; 32]).unwrap(),
        }
    }

    #[test]
    fn only_the_owner_who_entered_it_can_open_the_account() {
        let server = server();
        assert_eq!(server.account.open(&person(1), server.key), Some([5; 32]));
        assert_eq!(server.account.open(&person(2), server.key), None);
        let other = ServerKey(person(8).public().0);
        assert_eq!(server.account.open(&person(1), other), None);
    }

    #[test]
    fn what_cannot_be_a_server_is_refused() {
        let good = server();
        assert_eq!(Server::decode(&good.encode()), Ok(good.clone()));
        for len in 0..good.encode().len() {
            assert!(Server::decode(&good.encode()[..len]).is_err());
        }
        let with = |change: fn(&mut Server)| {
            let mut server = good.clone();
            change(&mut server);
            Server::decode(&server.encode())
        };
        assert!(with(|s| s.key = ServerKey([0; 32])).is_err());
        assert!(with(|s| s.addresses[0] = String::new()).is_err());
        assert!(with(|s| s.addresses[0] = "a b:1".into()).is_err());
        assert!(with(|s| s.addresses[0] = "a".repeat(257)).is_err());
        assert!(with(|s| s.addresses = vec!["a:1".into(); 9]).is_err());
        assert!(with(|s| s.addresses.clear()).is_ok());
    }
}
