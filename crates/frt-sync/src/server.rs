//! The server that an owner has entered for a space.
//!
//! It is a decision like all others, see [`GovOp::SetServer`](crate::governance::GovOp::SetServer), so
//! every member sees which server it is. A device contacts no server that is not in the log of one of
//! its spaces.
//!
//! **Who may sign.** The server only lets devices in that are on a signed list. Every owner can sign it,
//! so that nobody has to wait for the one who has entered the server. All of them have the same secret
//! key for that. It is in the entry too, once for each of them, so that only [this person](SealedKey)
//! can open it.
//!
//! Nobody can take such a copy back. So if somebody who has one is no longer an owner, another key
//! [replaces](crate::governance::GovOp::SetSigners) it, signed by the last one. The server refuses all
//! keys before the newest one that it has seen.

use std::collections::BTreeMap;
use std::fmt;

use blake3::Hasher;

use crate::change::{Malformed, Reader, Writer};
use crate::crypto::{
    CryptoError, PersonKey, PersonSecret, Signature, SpaceTag, hpke_seal_repeatably,
    validate_ed25519_public,
};

const DOMAIN_SIGNER_BOX: &str = "frt v1 server signer box";
const DOMAIN_SIGNER_SEED: &str = "frt v1 server signer box seed";
const DOMAIN_SERVER_NAME: &str = "frt v1 server space name";

/// The most addresses of a server.
pub const MAX_SERVER_ADDRESSES: usize = 8;
/// The most bytes of one of them. It can be a name.
pub const MAX_SERVER_ADDRESS_BYTES: usize = 256;

/// The most keys that can have signed for a space, one after the other. The same as in `frt-box`.
pub const MAX_SIGNERS: usize = 64;
/// So many owners have a copy of the key at most.
pub const MAX_COPIES: usize = 32;

const SEED_BYTES: usize = 32;
const SEALED_BYTES: usize = 32 + SEED_BYTES + 16;

/// By this key, a device knows that it talks to the right server.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ServerKey(pub [u8; 32]);

/// What the server is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Purpose {
    /// Keeps encrypted messages until all devices have them.
    Mailbox,
}

/// The public key of whoever signs something for the server.
pub type SignerKey = [u8; 32];

/// A key that may sign lists for the server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SignerLink {
    pub key: SignerKey,
    /// By the account for the first one, and by the key before it for all others. Only the server needs
    /// it, and checks it.
    pub sig: Signature,
}

impl SignerLink {
    const BYTES: usize = 32 + 64;

    pub(crate) fn write_to(&self, out: &mut Writer) {
        out.bytes(&self.key);
        out.bytes(&self.sig.0);
    }

    pub(crate) fn read_from(rec: &mut Reader<'_>) -> Result<Self, Malformed> {
        Ok(Self {
            key: rec.array()?,
            sig: Signature(rec.array()?),
        })
    }
}

/// The seed of the key that signs, which only one person can read.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct SealedKey([u8; SEALED_BYTES]);

impl SealedKey {
    fn info(person: PersonKey, server: ServerKey) -> Vec<u8> {
        [DOMAIN_SIGNER_BOX.as_bytes(), &server.0, &person.0].concat()
    }

    /// Anybody can do this for anybody. The same contents are always the same bytes.
    pub fn seal(
        person: PersonKey,
        server: ServerKey,
        seed: &[u8; SEED_BYTES],
    ) -> Result<Self, CryptoError> {
        let mut hasher = Hasher::new_derive_key(DOMAIN_SIGNER_SEED);
        hasher.update(seed);
        hasher.update(&server.0);
        hasher.update(&person.0);
        let (enc, sealed) = hpke_seal_repeatably(
            person.x25519()?,
            &Self::info(person, server),
            seed,
            hasher.finalize_xof(),
        )?;
        let mut all = [0; SEALED_BYTES];
        all[..32].copy_from_slice(&enc);
        all[32..].copy_from_slice(&sealed);
        Ok(Self(all))
    }

    /// `None` for everybody else.
    pub fn open(&self, person: &PersonSecret, server: ServerKey) -> Option<[u8; SEED_BYTES]> {
        let (enc, sealed) = self.0.split_first_chunk::<32>()?;
        let info = Self::info(person.public(), server);
        person.hpke_open(enc, &info, sealed).ok()?.try_into().ok()
    }
}

impl fmt::Debug for SealedKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SealedKey")
    }
}

/// The copies of a key, by who can open them.
pub type Copies = BTreeMap<PersonKey, SealedKey>;

pub(crate) fn write_copies(copies: &Copies, out: &mut Writer) {
    out.length(copies.len());
    for (person, sealed) in copies {
        out.bytes(&person.0);
        out.bytes(&sealed.0);
    }
}

pub(crate) fn read_copies(rec: &mut Reader<'_>) -> Result<Copies, Malformed> {
    let count = rec.length()?;
    if count > MAX_COPIES {
        return Err(Malformed::WrongCount(count));
    }
    let list = rec.list(count, 32 + SEALED_BYTES, |rec| {
        Ok((PersonKey(rec.array()?), SealedKey(rec.array()?)))
    })?;
    // There is only one way to write the same.
    if !list.is_sorted_by(|a, b| a.0 < b.0) {
        return Err(Malformed::WrongServer);
    }
    Ok(list.into_iter().collect())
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
    /// The public key of the account that pays for what the server stores. Nobody in the space has its
    /// secret key.
    pub account: SignerKey,
    /// Who could sign, each in place of the one before. Never empty.
    pub signers: Vec<SignerLink>,
    /// Who can sign now.
    pub copies: Copies,
}

impl Server {
    /// Whether all members can read it.
    pub fn is_valid(&self) -> bool {
        self.place().is_valid()
            && (1..=MAX_SIGNERS).contains(&self.signers.len())
            && self.copies.len() <= MAX_COPIES
    }

    /// The key that signs now.
    pub fn signer(&self) -> SignerKey {
        self.signers.last().map_or(self.account, |last| last.key)
    }

    /// By which name the server knows a space. Another server could not tell that it is the same one,
    /// and if the same server is entered again, nobody who had a key before can say anything about it.
    pub fn name_of(&self, tag: SpaceTag) -> SpaceTag {
        let mut hasher = Hasher::new_derive_key(DOMAIN_SERVER_NAME);
        hasher.update(&self.key.0);
        hasher.update(&self.account);
        hasher.update(&self.signers.first().map_or([0; 32], |first| first.key));
        hasher.update(&tag.0);
        SpaceTag(hasher.finalize().into())
    }

    pub fn place(&self) -> ServerPlace {
        ServerPlace {
            key: self.key,
            addresses: self.addresses.clone(),
        }
    }

    /// Whether only the addresses and who may sign differ.
    pub fn is_same(&self, other: &Self) -> bool {
        let first = |server: &Self| server.signers.first().map(|first| first.key);
        self.key == other.key && self.account == other.account && first(self) == first(other)
    }

    pub fn write_to(&self, out: &mut Writer) {
        let mut inner = Writer(Vec::new());
        self.place().write_to(&mut inner);
        inner.number(match self.purpose {
            Purpose::Mailbox => 0,
        });
        inner.bytes(&self.account);
        inner.length(self.signers.len());
        for signer in &self.signers {
            signer.write_to(&mut inner);
        }
        write_copies(&self.copies, &mut inner);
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
            account: rec.array()?,
            signers: {
                let count = rec.length()?;
                rec.list(count, SignerLink::BYTES, SignerLink::read_from)?
            },
            copies: read_copies(&mut rec)?,
        };
        rec.end()?;
        (server.is_valid().then_some(server)).ok_or(Malformed::WrongServer)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, Malformed> {
        let mut input = Reader(bytes);
        let server = Self::read_from(&mut input)?;
        input.end()?;
        Ok(server)
    }
}

/// A server whose key `seed` all of `owners` have.
#[cfg(test)]
pub(crate) fn example(owners: &[PersonKey], seed: [u8; 32]) -> Server {
    let public = |seed| PersonSecret::from_seed(seed).public().0;
    let key = ServerKey(public([0x51; 32]));
    Server {
        key,
        addresses: vec!["192.0.2.1:7843".into(), "box.example.org:443".into()],
        purpose: Purpose::Mailbox,
        account: public([0x52; 32]),
        signers: vec![SignerLink {
            key: public(seed),
            sig: Signature([0x53; 64]),
        }],
        copies: (owners.iter())
            .map(|&owner| (owner, SealedKey::seal(owner, key, &seed).unwrap()))
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn person(seed: u8) -> PersonSecret {
        PersonSecret::from_seed([seed; 32])
    }

    fn server() -> Server {
        example(&[person(1).public(), person(2).public()], [5; 32])
    }

    #[test]
    fn everybody_opens_only_the_own_copy() {
        let server = server();
        for (owner, other) in [(1, 2), (2, 1)].map(|(a, b)| (person(a), person(b))) {
            let copy = server.copies[&owner.public()];
            assert_eq!(copy.open(&owner, server.key), Some([5; 32]));
            assert_eq!(copy.open(&other, server.key), None);
            assert_eq!(copy.open(&owner, ServerKey(person(8).public().0)), None);
        }
        let again = self::server();
        assert_eq!(server, again, "a simulation can be repeated");
        let [one, other] = [5, 6].map(|seed| {
            let sealed = SealedKey::seal(person(1).public(), server.key, &[seed; 32]);
            sealed.unwrap().0
        });
        assert_ne!(one[..32], other[..32], "a key is never used for two");
    }

    #[test]
    fn a_name_belongs_to_one_entry_of_one_server() {
        let (one, tag) = (server(), SpaceTag([7; 32]));
        let mut later = one.clone();
        later.addresses.clear();
        later.signers.push(SignerLink {
            key: [9; 32],
            ..one.signers[0]
        });
        assert!(one.is_same(&later));
        assert_eq!(one.name_of(tag), later.name_of(tag));

        let mut others = [one.clone(), one.clone(), one.clone()];
        others[0].key = ServerKey(person(8).public().0);
        others[1].account = [8; 32];
        others[2].signers[0].key = [8; 32];
        for other in others {
            assert!(!one.is_same(&other));
            assert_ne!(one.name_of(tag), other.name_of(tag));
        }
        assert_ne!(one.name_of(tag), one.name_of(SpaceTag([6; 32])));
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
        assert!(with(|s| s.signers.clear()).is_err());
        assert!(with(|s| s.signers = vec![s.signers[0]; MAX_SIGNERS + 1]).is_err());
        assert!(with(|s| s.signers = vec![s.signers[0]; MAX_SIGNERS]).is_ok());
        assert!(with(|s| s.copies.clear()).is_ok());
        let many = |s: &mut Server| {
            let copy = *s.copies.values().next().unwrap();
            let persons = (0..=MAX_COPIES as u8).map(|n| PersonKey([n; 32]));
            s.copies = persons.map(|person| (person, copy)).collect();
        };
        assert!(with(many).is_err());
    }
}
