//! How a second device of the same person gets their key.
//!
//! The new device shows a [`PairingCode`]: where it is, which key it has there, and a promise. The old
//! one reads it and connects. Then they talk like this:
//!
//! ```text
//! old                                                 new
//!      Hello: its person, its number               ->
//!      <-  Reveal: its number, a key to encrypt for
//!          both show six digits, and the user compares them on the old device
//!      Gift: the key of the person, encrypted      ->
//!      <-  Taken
//!      Space: an invitation to each space, sealed  ->
//!      End                                         ->
//! ```
//!
//! The digits are made from both numbers and all keys. The promise is the hash of the number and the
//! key that the new device reveals later. So it cannot choose its number after it has seen the other
//! one, and the old device has no time to choose: it says its number first. Somebody between the two
//! who exchanges keys gets other digits, except once in a million. A code is good for one attempt,
//! because each one would be another chance.
//!
//! The services that carry these messages face the network, and nobody trusts them. They see
//! everything up to the digits, and nothing of what comes behind them. They cannot give the new device
//! another person either, because the key has to be the one of the person in the digits.
//!
//! No clock, no network, no files.

use std::fmt;

use blake3::Hasher;
use zeroize::Zeroize;

use crate::change::{Malformed, Reader, Writer};
use crate::contact::{Address, MAX_ADDRESSES, read_addresses, write_addresses};
use crate::crypto::{
    ConnectionKey, CryptoError, DOMAIN_PAIRING_DIGITS, DOMAIN_PAIRING_GIFT, DOMAIN_PAIRING_PROMISE,
    DOMAIN_PAIRING_SPACES, DOMAIN_PAIRING_TALK, DOMAIN_PAIRING_TEXT, DeviceSecret, EpochKey, Nonce,
    PersonKey, PersonSecret, X25519Public, aead_open, aead_seal, ct_eq_32, hpke_seal_raw,
    random_bytes,
};
use crate::identity::{Invitation, from_text, to_text};
use crate::names::{Name, PersonCard};

/// Longer messages are refused before anything is read.
pub const MAX_PAIRING_BYTES: usize = 8 * 1024;
/// The longest code has about 380 characters, and white space can come between them.
const MAX_CODE_TEXT_BYTES: usize = 4_096;

/// What the new device shows, as text or as a picture. It is no secret.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PairingCode {
    /// Whom to expect at the addresses.
    pub connection: ConnectionKey,
    /// At most [`MAX_ADDRESSES`].
    pub addresses: Vec<Address>,
    pub promise: [u8; 32],
}

impl PairingCode {
    pub fn encode(&self) -> Result<Vec<u8>, Malformed> {
        if self.addresses.len() > MAX_ADDRESSES {
            return Err(Malformed::WrongCount(self.addresses.len()));
        }
        let mut body = Writer(Vec::new());
        body.bytes(&self.connection.0);
        write_addresses(&self.addresses, &mut body);
        body.bytes(&self.promise);
        let mut out = Writer(Vec::with_capacity(4 + body.0.len()));
        out.blob(&body.0);
        Ok(out.0)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, Malformed> {
        let mut input = Reader(bytes);
        let mut rec = input.record()?;
        let code = Self {
            connection: ConnectionKey(rec.array()?),
            addresses: read_addresses(&mut rec)?,
            promise: rec.array()?,
        };
        rec.end()?;
        input.end()?;
        Ok(code)
    }

    /// In the same letters as an invitation, but nobody can take one for the other.
    pub fn to_text(&self) -> Result<String, Malformed> {
        Ok(to_text(DOMAIN_PAIRING_TEXT, self.encode()?))
    }

    pub fn from_text(text: &str) -> Result<Self, Malformed> {
        if text.len() > MAX_CODE_TEXT_BYTES {
            return Err(Malformed::TooLarge);
        }
        Self::decode(&from_text(DOMAIN_PAIRING_TEXT, text)?)
    }
}

/// What one of the two says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PairingMessage {
    Hello {
        person: PersonKey,
        number: [u8; 32],
    },
    Reveal {
        number: [u8; 32],
        /// Only the new device can read what is encrypted for it.
        key: X25519Public,
    },
    Gift {
        for_key: [u8; 32],
        sealed: Vec<u8>,
    },
    Taken {
        nonce: Nonce,
        sealed: Vec<u8>,
    },
    Space {
        nonce: Nonce,
        sealed: Vec<u8>,
    },
    End {
        nonce: Nonce,
        sealed: Vec<u8>,
    },
}

impl PairingMessage {
    pub fn encode(&self) -> Vec<u8> {
        let mut body = Writer(Vec::new());
        let kind = match self {
            Self::Hello { person, number } => {
                body.bytes(&person.0);
                body.bytes(number);
                0
            }
            Self::Reveal { number, key } => {
                body.bytes(number);
                body.bytes(&key.0);
                1
            }
            Self::Gift { for_key, sealed } => {
                body.bytes(for_key);
                body.blob(sealed);
                2
            }
            Self::Taken { nonce, sealed }
            | Self::Space { nonce, sealed }
            | Self::End { nonce, sealed } => {
                body.bytes(&nonce.0);
                body.blob(sealed);
                match self {
                    Self::Taken { .. } => 3,
                    Self::Space { .. } => 4,
                    _ => 5,
                }
            }
        };
        let mut out = Writer(Vec::with_capacity(6 + body.0.len()));
        out.number(kind);
        out.blob(&body.0);
        out.0
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, Malformed> {
        if bytes.len() > MAX_PAIRING_BYTES {
            return Err(Malformed::TooLarge);
        }
        let mut input = Reader(bytes);
        let kind = input.number()?;
        let mut rec = input.record()?;
        let message = match kind {
            0 => Self::Hello {
                person: PersonKey(rec.array()?),
                number: rec.array()?,
            },
            1 => Self::Reveal {
                number: rec.array()?,
                key: X25519Public(rec.array()?),
            },
            2 => Self::Gift {
                for_key: rec.array()?,
                sealed: rec.blob()?.to_vec(),
            },
            3..=5 => {
                let nonce = Nonce(rec.array()?);
                let sealed = rec.blob()?.to_vec();
                match kind {
                    3 => Self::Taken { nonce, sealed },
                    4 => Self::Space { nonce, sealed },
                    _ => Self::End { nonce, sealed },
                }
            }
            other => return Err(Malformed::UnknownCase(other)),
        };
        rec.end()?;
        input.end()?;
        Ok(message)
    }
}

/// Why pairing ends. The user has to begin again with a new code.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PairingError {
    /// The other side says something that does not belong here.
    OutOfTurn,
    Malformed(Malformed),
    /// What the new device reveals is not what its code has promised.
    BrokenPromise,
    /// It cannot be opened, or it is the key of somebody else.
    NotForUs,
    Crypto(CryptoError),
}

impl fmt::Display for PairingError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::OutOfTurn => f.write_str("the other device said something unexpected"),
            Self::Malformed(err) => write!(f, "a message is damaged: {err}"),
            Self::BrokenPromise => f.write_str("this is not the device that has shown the code"),
            Self::NotForUs => f.write_str("a message is not from the device with these digits"),
            Self::Crypto(err) => write!(f, "{err}"),
        }
    }
}

impl std::error::Error for PairingError {}

impl From<Malformed> for PairingError {
    fn from(err: Malformed) -> Self {
        Self::Malformed(err)
    }
}

impl From<CryptoError> for PairingError {
    fn from(err: CryptoError) -> Self {
        Self::Crypto(err)
    }
}

type Result<T, E = PairingError> = std::result::Result<T, E>;

/// Six digits, each from `0` to `9`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Digits([u8; 6]);

impl fmt::Display for Digits {
    /// In two groups, because that is easier to compare.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [a, b, c, d, e, g] = self.0.map(char::from);
        write!(f, "{a}{b}{c} {d}{e}{g}")
    }
}

/// Everything that both have to agree on.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Talk {
    old: ConnectionKey,
    new: ConnectionKey,
    person: PersonKey,
    key: X25519Public,
    old_number: [u8; 32],
    new_number: [u8; 32],
}

impl Talk {
    fn hash(&self, domain: &str) -> Hasher {
        let mut hasher = Hasher::new_derive_key(domain);
        // All of them have a fixed length.
        for part in [
            &self.old.0,
            &self.new.0,
            &self.person.0,
            &self.key.0,
            &self.old_number,
            &self.new_number,
        ] {
            hasher.update(part);
        }
        hasher
    }

    /// All 1,000,000 are equally likely.
    fn digits(&self) -> Digits {
        // The largest multiple of 1,000,000 below 2^32.
        const LIMIT: u32 = 4_294_000_000;
        let mut xof = self.hash(DOMAIN_PAIRING_DIGITS).finalize_xof();
        let mut left = loop {
            let mut bytes = [0; 4];
            xof.fill(&mut bytes);
            let number = u32::from_le_bytes(bytes);
            if number < LIMIT {
                break number % 1_000_000;
            }
        };
        let mut digits = [b'0'; 6];
        for digit in digits.iter_mut().rev() {
            *digit += (left % 10) as u8;
            left /= 10;
        }
        Digits(digits)
    }

    /// What everything encrypted is bound to.
    fn context(&self) -> [u8; 32] {
        self.hash(DOMAIN_PAIRING_TALK).finalize().into()
    }
}

fn promise(connection: ConnectionKey, number: &[u8; 32], key: X25519Public) -> [u8; 32] {
    let mut hasher = Hasher::new_derive_key(DOMAIN_PAIRING_PROMISE);
    hasher.update(&connection.0);
    hasher.update(number);
    hasher.update(&key.0);
    hasher.finalize().into()
}

/// What the new device gets to know about its person.
#[derive(PartialEq, Eq)]
pub struct Gift {
    pub person: PersonKey,
    /// Of the key of the person.
    pub seed: [u8; 32],
    /// What the person calls themselves, if they have said so.
    pub card: Option<PersonCard>,
    /// What the user calls the old device.
    pub device_name: Option<Name>,
}

impl fmt::Debug for Gift {
    /// Without the seed.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Gift({:?}, {:?})", self.person, self.card)
    }
}

impl Drop for Gift {
    fn drop(&mut self) {
        self.seed.zeroize();
    }
}

const KIND_TAKEN: u8 = 3;
const KIND_SPACE: u8 = 4;
const KIND_END: u8 = 5;

/// What follows the gift. Each message has a number, so none of them can be left out or repeated.
struct Sealed {
    key: EpochKey,
    context: [u8; 32],
    next: u64,
}

impl Sealed {
    fn new(talk: &Talk, secret: &[u8; 32]) -> Self {
        let key = blake3::derive_key(DOMAIN_PAIRING_SPACES, secret);
        Self {
            key: EpochKey::from_bytes(key),
            context: talk.context(),
            next: 0,
        }
    }

    fn about(&self, kind: u8) -> Vec<u8> {
        [&self.context[..], &[kind], &self.next.to_le_bytes()].concat()
    }

    fn seal(&mut self, kind: u8, content: &[u8]) -> Result<(Nonce, Vec<u8>)> {
        let sealed = aead_seal(&self.key, &self.about(kind), content)?;
        self.next += 1;
        Ok(sealed)
    }

    fn open(&mut self, kind: u8, nonce: Nonce, sealed: &[u8]) -> Result<Vec<u8>> {
        let content = aead_open(&self.key, nonce, &self.about(kind), sealed)
            .map_err(|_| PairingError::NotForUs)?;
        self.next += 1;
        Ok(content)
    }
}

fn write_name(name: Option<&Name>, out: &mut Writer) {
    out.byte(name.is_some().into());
    if let Some(name) = name {
        name.write_to(out);
    }
}

fn read_name(input: &mut Reader<'_>) -> Result<Option<Name>, Malformed> {
    match input.byte()? {
        0 => Ok(None),
        1 => Name::read_from(input).map(Some),
        other => Err(Malformed::UnknownCase(other.into())),
    }
}

enum NewStage {
    /// Nobody has come with the code yet.
    Waiting,
    /// The digits are on the screen.
    Comparing(Talk),
    Taking(Sealed),
    Over,
}

/// The side of the new device. It decides nothing: what it gets is for the person in its digits, and
/// the user agrees on the other device.
pub struct NewDevice {
    connection: ConnectionKey,
    number: [u8; 32],
    /// Only for the gift, and only for this code.
    secret: DeviceSecret,
    stage: NewStage,
}

/// What the new device has heard.
#[derive(Debug, PartialEq, Eq)]
pub enum HeardByNew {
    /// Send this, and show the digits.
    Show {
        reply: Box<PairingMessage>,
        digits: Digits,
    },
    /// It belongs to this person from now on, as soon as the caller has saved that. Then comes
    /// [`NewDevice::taken`].
    Gift(Box<Gift>),
    Space(Box<Invitation>),
    End,
}

impl NewDevice {
    pub fn new(connection: ConnectionKey) -> Result<Self> {
        Ok(Self {
            connection,
            number: random_bytes()?,
            secret: DeviceSecret::generate()?,
            stage: NewStage::Waiting,
        })
    }

    pub fn code(&self, addresses: Vec<Address>) -> PairingCode {
        let key = self.secret.x25519_public();
        PairingCode {
            connection: self.connection,
            addresses,
            promise: promise(self.connection, &self.number, key),
        }
    }

    /// Whether the code can still be used.
    pub fn is_waiting(&self) -> bool {
        matches!(self.stage, NewStage::Waiting)
    }

    /// The device with the key `from` has said this. After an error, nothing more counts.
    pub fn hear(&mut self, from: ConnectionKey, message: PairingMessage) -> Result<HeardByNew> {
        // Whatever goes wrong, nobody gets a second attempt.
        match (std::mem::replace(&mut self.stage, NewStage::Over), message) {
            (NewStage::Waiting, PairingMessage::Hello { person, number }) => {
                let talk = Talk {
                    old: from,
                    new: self.connection,
                    person,
                    key: self.secret.x25519_public(),
                    old_number: number,
                    new_number: self.number,
                };
                let digits = talk.digits();
                let reply = PairingMessage::Reveal {
                    number: self.number,
                    key: talk.key,
                };
                self.stage = NewStage::Comparing(talk);
                Ok(HeardByNew::Show {
                    reply: Box::new(reply),
                    digits,
                })
            }
            (NewStage::Comparing(talk), PairingMessage::Gift { for_key, sealed })
                if from == talk.old =>
            {
                let (gift, secret) = self.open_gift(&talk, &for_key, &sealed)?;
                self.stage = NewStage::Taking(Sealed::new(&talk, &secret));
                Ok(HeardByNew::Gift(Box::new(gift)))
            }
            (NewStage::Taking(mut talk), PairingMessage::Space { nonce, sealed }) => {
                let invitation = talk.open(KIND_SPACE, nonce, &sealed)?;
                let invitation = Invitation::decode(&invitation)?;
                self.stage = NewStage::Taking(talk);
                Ok(HeardByNew::Space(Box::new(invitation)))
            }
            (NewStage::Taking(mut talk), PairingMessage::End { nonce, sealed }) => {
                talk.open(KIND_END, nonce, &sealed)?;
                Ok(HeardByNew::End)
            }
            _ => Err(PairingError::OutOfTurn),
        }
    }

    fn open_gift(
        &self,
        talk: &Talk,
        for_key: &[u8; 32],
        sealed: &[u8],
    ) -> Result<(Gift, [u8; 32])> {
        let info = DOMAIN_PAIRING_GIFT.as_bytes();
        let content = (self.secret).hpke_open_raw(info, for_key, &talk.context(), sealed);
        let mut content = content.map_err(|_| PairingError::NotForUs)?;
        let read = || -> Result<_, Malformed> {
            let mut input = Reader(&content);
            let seed = input.array()?;
            let secret = input.array()?;
            let card = match input.byte()? {
                0 => None,
                1 => Some(PersonCard::decode(input.blob()?)?),
                other => return Err(Malformed::UnknownCase(other.into())),
            };
            let device_name = read_name(&mut input)?;
            input.end()?;
            let gift = Gift {
                person: talk.person,
                seed,
                card,
                device_name,
            };
            Ok((gift, secret))
        };
        let read = read();
        content.zeroize();
        let (gift, secret) = read?;
        // Whoever does not have the key of this person could otherwise give another one.
        let is_theirs = PersonSecret::from_seed(gift.seed).public() == talk.person;
        let has_own_card = (gift.card.as_ref())
            .is_none_or(|card| card.person == talk.person && card.verify().is_ok());
        if !is_theirs || !has_own_card {
            return Err(PairingError::NotForUs);
        }
        Ok((gift, secret))
    }

    /// Say that the gift is saved.
    pub fn taken(&mut self, own_name: Option<&Name>) -> Result<PairingMessage> {
        let NewStage::Taking(talk) = &mut self.stage else {
            return Err(PairingError::OutOfTurn);
        };
        let mut content = Writer(Vec::new());
        write_name(own_name, &mut content);
        let (nonce, sealed) = talk.seal(KIND_TAKEN, &content.0)?;
        Ok(PairingMessage::Taken { nonce, sealed })
    }
}

enum OldStage {
    /// It has said its number.
    Asking([u8; 32]),
    /// The user has to say whether the digits are the same.
    Comparing(Talk),
    Giving(Sealed),
    /// The new device has the key of the person.
    Inviting(Sealed),
    Over,
}

/// The side of the device that has the key of the person. Only its user can agree.
pub struct OldDevice {
    connection: ConnectionKey,
    person: PersonKey,
    code: PairingCode,
    stage: OldStage,
}

/// What the old device has heard.
#[derive(Debug, PartialEq, Eq)]
pub enum HeardByOld {
    /// Ask the user whether both show these digits.
    Compare(Digits),
    /// The new device belongs to the person now, and is called like this.
    Taken(Option<Name>),
}

impl OldDevice {
    /// Returns what to say first.
    pub fn new(
        connection: ConnectionKey,
        person: PersonKey,
        code: PairingCode,
    ) -> Result<(Self, PairingMessage)> {
        let number = random_bytes()?;
        let device = Self {
            connection,
            person,
            code,
            stage: OldStage::Asking(number),
        };
        Ok((device, PairingMessage::Hello { person, number }))
    }

    /// The device of the code has said this. After an error, nothing more counts.
    pub fn hear(&mut self, message: PairingMessage) -> Result<HeardByOld> {
        match (std::mem::replace(&mut self.stage, OldStage::Over), message) {
            (OldStage::Asking(own), PairingMessage::Reveal { number, key }) => {
                let revealed = promise(self.code.connection, &number, key);
                if !ct_eq_32(&revealed, &self.code.promise) {
                    return Err(PairingError::BrokenPromise);
                }
                let talk = Talk {
                    old: self.connection,
                    new: self.code.connection,
                    person: self.person,
                    key,
                    old_number: own,
                    new_number: number,
                };
                let digits = talk.digits();
                self.stage = OldStage::Comparing(talk);
                Ok(HeardByOld::Compare(digits))
            }
            (OldStage::Giving(mut talk), PairingMessage::Taken { nonce, sealed }) => {
                let content = talk.open(KIND_TAKEN, nonce, &sealed)?;
                let mut input = Reader(&content);
                let name = read_name(&mut input)?;
                input.end()?;
                self.stage = OldStage::Inviting(talk);
                Ok(HeardByOld::Taken(name))
            }
            _ => Err(PairingError::OutOfTurn),
        }
    }

    /// The user has compared the digits on this device, and they are the same. This is the only way
    /// in which the key of a person leaves a device.
    pub fn agreed(
        &mut self,
        person: &PersonSecret,
        card: Option<&PersonCard>,
        device_name: Option<&Name>,
    ) -> Result<PairingMessage> {
        let OldStage::Comparing(talk) = std::mem::replace(&mut self.stage, OldStage::Over) else {
            return Err(PairingError::OutOfTurn);
        };
        if person.public() != talk.person {
            return Err(PairingError::NotForUs);
        }
        let secret: [u8; 32] = random_bytes()?;
        let mut content = Writer(Vec::new());
        content.bytes(&person.to_seed());
        content.bytes(&secret);
        content.byte(card.is_some().into());
        if let Some(card) = card {
            content.blob(&card.encode());
        }
        write_name(device_name, &mut content);
        let info = DOMAIN_PAIRING_GIFT.as_bytes();
        let sealed = hpke_seal_raw(talk.key, info, &talk.context(), &content.0);
        content.0.zeroize();
        let (for_key, sealed) = sealed?;
        self.stage = OldStage::Giving(Sealed::new(&talk, &secret));
        Ok(PairingMessage::Gift { for_key, sealed })
    }

    /// An invitation to a space, for the new device.
    pub fn space(&mut self, invitation: &Invitation) -> Result<PairingMessage> {
        let OldStage::Inviting(talk) = &mut self.stage else {
            return Err(PairingError::OutOfTurn);
        };
        let (nonce, sealed) = talk.seal(KIND_SPACE, &invitation.encode()?)?;
        Ok(PairingMessage::Space { nonce, sealed })
    }

    /// There are no more spaces.
    pub fn end(&mut self) -> Result<PairingMessage> {
        let OldStage::Inviting(mut talk) = std::mem::replace(&mut self.stage, OldStage::Over)
        else {
            return Err(PairingError::OutOfTurn);
        };
        let (nonce, sealed) = talk.seal(KIND_END, &[])?;
        Ok(PairingMessage::End { nonce, sealed })
    }
}

#[cfg(test)]
#[path = "pairing_tests.rs"]
mod tests;
