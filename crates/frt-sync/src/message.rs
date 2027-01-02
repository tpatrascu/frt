//! Authenticated wire messages exchanged between devices, and their canonical encoding.
//!
//! Every message on the wire is wrapped in a [`WireMessage`] signed by the sending device's
//! Ed25519 key (`DOMAIN_WIRE_MESSAGE`). Unauthenticated or forged wire messages are rejected
//! before touching any space state or per-device flood quota.
//!
//! Space messages carry an epoch-bound [`SpaceTag`] rather than a plaintext `space: u64` (except
//! for those of a join, `JoinRequest`, `Preview` and `JoinResponse`, and the signed `LeaveRequest` and
//! `RemovedNotice`).
//! The parts of a snapshot are encrypted before they get here.
//! Because `Changes` and `Entries` carry encrypted [`Envelope`]s and home-signed [`OrderBatch`]es,
//! decoding a [`WireMessage`] requires no [`Schema`](crate::schema::Schema).

use std::collections::BTreeMap;

use crate::change::{MAX_CHANGE_BYTES, Malformed, Reader, Writer};
use crate::contact::Contact;
use crate::crypto::{
    CryptoError, DOMAIN_LEAVE_REQUEST, DOMAIN_REMOVED_NOTICE, DOMAIN_WIRE_MESSAGE, DeviceKey,
    DeviceSecret, PersonKey, PersonSecret, Signature, SpaceTag,
};
use crate::envelope::{
    ENVELOPE_HEADER_LEN, Envelope, EpochKeyPackage, HomeCheckpoint, OrderBatch, WrappedKey,
};
use crate::governance::Role;
use crate::identity::JoinRequest;
use crate::names::PersonCard;
use crate::tx::{Hash, Limit};

/// The most changes or entries of one message. One change always fits, however large.
pub const MESSAGE_LIMIT: Limit = Limit {
    count: 500,
    bytes: MAX_CHANGE_BYTES,
};

/// The most bytes of an encoded wire message, with room for signatures, batch headers and AEAD.
pub const MAX_MESSAGE_BYTES: usize = MAX_CHANGE_BYTES + 512 * 1024;

/// Maximum entries in a `Have.seen` map. A space cannot have more devices or members, see
/// [`SpaceMembers::apply_gov`](crate::governance::SpaceMembers::apply_gov).
pub const MAX_SEEN_DEVICES: usize = 4_096;

/// The most notices in one `KeyWrap` message.
pub const MAX_NOTICES: usize = 2_048;

/// Maximum contacts in one `Contacts` message. The others follow after the next `Have`.
pub const MAX_CONTACTS: usize = 32;

/// The most names in one `Cards` message. The others follow after the next `Have`.
pub const MAX_CARDS: usize = 64;

/// The most bytes of a snapshot in one message.
pub const MAX_PART_BYTES: usize = 1024 * 1024;

const LENGTH: usize = 4;
const NUMBER: usize = 8;
const KEY_LEN: usize = 32;
const SIG_LEN: usize = 64;

/// Signed wire container wrapping every [`Message`] sent between devices.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WireMessage {
    pub from: DeviceKey,
    pub message: Message,
    /// Ed25519 signature by `from` over `DOMAIN_WIRE_MESSAGE` || `from` || `message.encode()`.
    pub sig: Signature,
}

impl WireMessage {
    fn signable_bytes(from: DeviceKey, message_bytes: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(KEY_LEN + LENGTH + message_bytes.len());
        out.extend_from_slice(&from.0);
        out.extend_from_slice(&(message_bytes.len() as u32).to_le_bytes());
        out.extend_from_slice(message_bytes);
        out
    }

    pub fn sign(sender: &DeviceSecret, message: Message) -> Self {
        let from = sender.public();
        let message_bytes = message.encode();
        let signable = Self::signable_bytes(from, &message_bytes);
        let sig = sender.sign(DOMAIN_WIRE_MESSAGE, &signable);
        Self { from, message, sig }
    }

    /// Strictly verify the sender's Ed25519 signature over this wire message.
    pub fn verify(&self) -> Result<(), CryptoError> {
        let message_bytes = self.message.encode();
        let signable = Self::signable_bytes(self.from, &message_bytes);
        self.from.verify(DOMAIN_WIRE_MESSAGE, &signable, &self.sig)
    }

    pub fn encode(&self) -> Vec<u8> {
        let msg_bytes = self.message.encode();
        let body_len = KEY_LEN + LENGTH + msg_bytes.len() + SIG_LEN;
        let mut out = Writer(Vec::with_capacity(LENGTH + body_len));
        out.length(body_len);
        out.bytes(&self.from.0);
        out.blob(&msg_bytes);
        out.bytes(&self.sig.0);
        out.0
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, Malformed> {
        if bytes.len() > MAX_MESSAGE_BYTES {
            return Err(Malformed::TooLarge);
        }
        let mut input = Reader(bytes);
        let mut rec = input.record()?;
        input.end()?;
        let from = DeviceKey(rec.array()?);
        let msg_bytes = rec.blob()?;
        let message = Message::decode(msg_bytes)?;
        let sig = Signature(rec.array()?);
        rec.end()?;
        Ok(Self { from, message, sig })
    }
}

/// All protocol messages exchanged between devices.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Message {
    Have(Have),
    Changes(Changes),
    Entries(Entries),
    KeyWrap(KeyWrap),
    JoinRequest(JoinRequest),
    JoinResponse(JoinResponse),
    RemovedNotice(RemovedNotice),
    Contacts(Contacts),
    SnapshotRequest(SnapshotRequest),
    SnapshotPart(SnapshotPart),
    Preview(Preview),
    LeaveRequest(LeaveRequest),
    Cards(Cards),
}

/// What a device has safely on its disk. Whoever gets it answers with what is missing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Have {
    pub space_tag: SpaceTag,
    pub term: u64,
    pub epoch: u64,
    /// When the sender has made this message, by its own clock in Unix milliseconds. Only compared
    /// with other messages of the same device, because an older one can arrive later.
    pub said_ms: u64,
    /// The number of the last entry in the log.
    pub log_number: u64,
    pub log_hash: Hash,
    /// Of the confirmed rows (`LtHash16::digest()`).
    pub row_hash: Hash,
    /// Home-signed checkpoint proving the sender's log prefix (None only before first checkpoint).
    pub checkpoint: Option<HomeCheckpoint>,
    /// The number of the last change of each device, for the sender including its outbox.
    pub seen: BTreeMap<DeviceKey, u64>,
    /// The number of the contact of each active device that the sender knows.
    pub contacts: BTreeMap<DeviceKey, u64>,
    /// The number of the card of each member that the sender knows.
    pub cards: BTreeMap<PersonKey, u64>,
    /// Only from the home: it does not know yet that somebody else has all of its changes. Whoever has
    /// them says so, although nothing is missing on either side.
    pub asks: bool,
}

/// Signed, encrypted envelopes of one device for the home, without a place in the log yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Changes {
    pub space_tag: SpaceTag,
    /// Signed envelopes of one author after the other, whoever sends them (total items
    /// `1..=MESSAGE_LIMIT.count`). Those of an author follow each other. The next one may repeat the
    /// last changes of the one before.
    pub envelopes: Vec<Envelope>,
}

/// Contiguous home-signed log batches.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entries {
    pub space_tag: SpaceTag,
    /// Contiguous home-signed [`OrderBatch`]es (total entries `1..=MESSAGE_LIMIT.count`).
    pub batches: Vec<OrderBatch>,
}

/// The key of the next epoch, for the receiver.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyWrap {
    pub space_tag: SpaceTag,
    pub key: WrappedKey,
    /// Only for the home, with a removal that it still has to confirm: what the removed devices
    /// will be told. It passes that on once the removal is in the log.
    pub notices: Vec<RemovedNotice>,
}

/// Contacts that the receiver does not have yet. Each is signed by its own device, so any member
/// can pass them on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Contacts {
    pub space_tag: SpaceTag,
    /// `1..=MAX_CONTACTS`, by device.
    pub contacts: Vec<Contact>,
}

/// Names that the receiver does not have yet. Each is signed by its own person, so any member can
/// pass them on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cards {
    pub space_tag: SpaceTag,
    /// `1..=MAX_CARDS`, by person.
    pub cards: Vec<PersonCard>,
}

/// Which copy of a space it is. Random, so a donor that has begun anew is noticed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CopyId(pub [u8; 16]);

/// A joining device asks a donor for the next part of the snapshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SnapshotRequest {
    pub space_tag: SpaceTag,
    /// The copy that the device has begun, `None` before the first part.
    pub copy: Option<CopyId>,
    /// How many bytes of it are saved. If these are all, the donor can delete its copy.
    pub from: u64,
}

/// Some bytes of an encrypted snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotPart {
    pub space_tag: SpaceTag,
    /// Another one than in the request means that the donor has begun anew.
    pub copy: CopyId,
    pub from: u64,
    /// The length of the whole copy.
    pub total: u64,
    /// At most [`MAX_PART_BYTES`], and never empty.
    pub bytes: Vec<u8>,
}

/// What an owner says to a [`JoinRequest`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JoinStatus {
    /// Always the same, whatever the reason.
    Refused,
    /// The owner agrees, but the home has not confirmed it yet. Ask again later.
    WaitingForHome,
    Accepted,
}

/// Owner's response to a [`JoinRequest`], delivering the wrapped epoch key on acceptance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JoinResponse {
    pub space: u64,
    pub status: JoinStatus,
    pub home: DeviceKey,
    /// Only if accepted.
    pub key_package: Option<EpochKeyPackage>,
    pub checkpoint: Option<HomeCheckpoint>,
}

impl JoinResponse {
    pub fn accepted(&self) -> bool {
        self.status == JoinStatus::Accepted
    }
}

/// The answer to a [`JoinRequest`] that only looks. The name of the space is in the invitation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Preview {
    pub space: u64,
    pub members: u32,
    /// How many rows would be copied.
    pub rows: u64,
}

/// A device asks to be removed. It cannot remove itself, because it would make the key that shuts it
/// out. An owner's device carries it out, or another one of the same person.
///
/// Signed by the person of the device, and it holds forever: a device that has left cannot come back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeaveRequest {
    pub space: u64,
    pub person: PersonKey,
    pub device: DeviceKey,
    pub sig: Signature,
}

impl LeaveRequest {
    pub const ENCODED_LEN: usize = LENGTH + 8 + 32 + 32 + SIG_LEN;

    fn signable_bytes(space: u64, person: PersonKey, device: DeviceKey) -> Vec<u8> {
        [&space.to_le_bytes()[..], &person.0, &device.0].concat()
    }

    pub fn sign(person: &PersonSecret, space: u64, device: DeviceKey) -> Self {
        let body = Self::signable_bytes(space, person.public(), device);
        Self {
            space,
            person: person.public(),
            device,
            sig: person.sign(DOMAIN_LEAVE_REQUEST, &body),
        }
    }

    /// Only the signature, not whether the device belongs to `person`.
    pub fn verify(&self) -> Result<(), CryptoError> {
        let body = Self::signable_bytes(self.space, self.person, self.device);
        self.person.verify(DOMAIN_LEAVE_REQUEST, &body, &self.sig)
    }

    pub fn write_to(&self, out: &mut Writer) {
        out.length(Self::ENCODED_LEN - LENGTH);
        out.long(self.space);
        out.bytes(&self.person.0);
        out.bytes(&self.device.0);
        out.bytes(&self.sig.0);
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut out = Writer(Vec::new());
        self.write_to(&mut out);
        out.0
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, Malformed> {
        let mut input = Reader(bytes);
        let request = Self::read_from(&mut input)?;
        input.end()?;
        Ok(request)
    }

    pub fn read_from(input: &mut Reader<'_>) -> Result<Self, Malformed> {
        let mut rec = input.record()?;
        let request = Self {
            space: rec.long()?,
            person: PersonKey(rec.array()?),
            device: DeviceKey(rec.array()?),
            sig: Signature(rec.array()?),
        };
        rec.end()?;
        Ok(request)
    }
}

/// Tells a device that it was removed. Signed by whoever has decided that: an owner, or the person
/// of the device.
///
/// A device that was removed never comes back, so an old notice can do no harm.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemovedNotice {
    pub space: u64,
    pub by: PersonKey,
    pub device: DeviceKey,
    pub sig: Signature,
}

impl RemovedNotice {
    pub const ENCODED_LEN: usize = LENGTH + 8 + 32 + 32 + SIG_LEN;

    fn signable_bytes(space: u64, by: PersonKey, device: DeviceKey) -> Vec<u8> {
        let mut out = Vec::with_capacity(8 + 32 + 32);
        out.extend_from_slice(&space.to_le_bytes());
        out.extend_from_slice(&by.0);
        out.extend_from_slice(&device.0);
        out
    }

    pub fn sign(by: &PersonSecret, space: u64, device: DeviceKey) -> Self {
        let body = Self::signable_bytes(space, by.public(), device);
        Self {
            space,
            by: by.public(),
            device,
            sig: by.sign(DOMAIN_REMOVED_NOTICE, &body),
        }
    }

    /// Whether this really comes from somebody who may remove the device, which belongs to `person`.
    pub fn is_valid(&self, person: PersonKey, members: &BTreeMap<PersonKey, Role>) -> bool {
        let owner = members.get(&self.by).is_some_and(|role| role.is_owner());
        (owner || self.by == person) && self.verify().is_ok()
    }

    /// Only the signature, not whether `by` may do this, see [`RemovedNotice::is_valid`].
    pub fn verify(&self) -> Result<(), CryptoError> {
        let body = Self::signable_bytes(self.space, self.by, self.device);
        self.by.verify(DOMAIN_REMOVED_NOTICE, &body, &self.sig)
    }

    pub fn write_to(&self, out: &mut Writer) {
        out.length(Self::ENCODED_LEN - LENGTH);
        out.long(self.space);
        out.bytes(&self.by.0);
        out.bytes(&self.device.0);
        out.bytes(&self.sig.0);
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut out = Writer(Vec::new());
        self.write_to(&mut out);
        out.0
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, Malformed> {
        let mut input = Reader(bytes);
        let notice = Self::read_from(&mut input)?;
        input.end()?;
        Ok(notice)
    }

    pub fn read_from(input: &mut Reader<'_>) -> Result<Self, Malformed> {
        let mut rec = input.record()?;
        let notice = Self {
            space: rec.long()?,
            by: PersonKey(rec.array()?),
            device: DeviceKey(rec.array()?),
            sig: Signature(rec.array()?),
        };
        rec.end()?;
        Ok(notice)
    }
}

impl Message {
    pub fn space_tag(&self) -> Option<SpaceTag> {
        match self {
            Message::Have(have) => Some(have.space_tag),
            Message::Changes(changes) => Some(changes.space_tag),
            Message::Entries(entries) => Some(entries.space_tag),
            Message::KeyWrap(kw) => Some(kw.space_tag),
            Message::Contacts(contacts) => Some(contacts.space_tag),
            Message::Cards(cards) => Some(cards.space_tag),
            Message::SnapshotRequest(request) => Some(request.space_tag),
            Message::SnapshotPart(part) => Some(part.space_tag),
            Message::JoinRequest(_)
            | Message::JoinResponse(_)
            | Message::RemovedNotice(_)
            | Message::Preview(_)
            | Message::LeaveRequest(_) => None,
        }
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut content = Writer(Vec::new());
        let out = &mut content;
        let case = match self {
            Message::Have(have) => {
                out.bytes(&have.space_tag.0);
                out.long(have.term);
                out.long(have.epoch);
                out.long(have.said_ms);
                out.long(have.log_number);
                out.bytes(&have.log_hash.0);
                out.bytes(&have.row_hash.0);
                match &have.checkpoint {
                    Some(cp) => {
                        out.bytes(&[1]);
                        cp.write_to(out);
                    }
                    None => out.bytes(&[0]),
                }
                write_numbers(have.seen.iter().map(|(device, n)| (&device.0, *n)), out);
                write_numbers(have.contacts.iter().map(|(device, n)| (&device.0, *n)), out);
                write_numbers(have.cards.iter().map(|(person, n)| (&person.0, *n)), out);
                out.bytes(&[u8::from(have.asks)]);
                0u16
            }
            Message::Changes(changes) => {
                out.bytes(&changes.space_tag.0);
                out.length(changes.envelopes.len());
                for env in &changes.envelopes {
                    env.write_to(out);
                }
                1u16
            }
            Message::Entries(entries) => {
                out.bytes(&entries.space_tag.0);
                out.length(entries.batches.len());
                for batch in &entries.batches {
                    batch.write_to(out);
                }
                2u16
            }
            Message::KeyWrap(kw) => {
                out.bytes(&kw.space_tag.0);
                kw.key.write_to(out);
                out.length(kw.notices.len());
                for notice in &kw.notices {
                    notice.write_to(out);
                }
                3u16
            }
            Message::JoinRequest(req) => {
                req.write_to(out);
                4u16
            }
            Message::JoinResponse(resp) => {
                resp.write_to(out);
                5u16
            }
            Message::RemovedNotice(notice) => {
                notice.write_to(out);
                6u16
            }
            Message::Contacts(contacts) => {
                out.bytes(&contacts.space_tag.0);
                out.length(contacts.contacts.len());
                for contact in &contacts.contacts {
                    contact.write_to(out);
                }
                7u16
            }
            Message::SnapshotRequest(request) => {
                out.bytes(&request.space_tag.0);
                match request.copy {
                    Some(copy) => {
                        out.byte(1);
                        out.bytes(&copy.0);
                    }
                    None => out.byte(0),
                }
                out.long(request.from);
                8u16
            }
            Message::SnapshotPart(part) => {
                out.bytes(&part.space_tag.0);
                out.bytes(&part.copy.0);
                out.long(part.from);
                out.long(part.total);
                out.blob(&part.bytes);
                9u16
            }
            Message::Preview(preview) => {
                out.long(preview.space);
                out.long(preview.members.into());
                out.long(preview.rows);
                10u16
            }
            Message::LeaveRequest(request) => {
                request.write_to(out);
                11u16
            }
            Message::Cards(cards) => {
                out.bytes(&cards.space_tag.0);
                out.length(cards.cards.len());
                for card in &cards.cards {
                    card.write_to(out);
                }
                12u16
            }
        };
        let mut message = Writer(Vec::with_capacity(2 + LENGTH + content.0.len()));
        message.number(case);
        message.length(content.0.len());
        message.bytes(&content.0);
        message.0
    }

    /// Strictly decode a message from untrusted bytes without needing a schema.
    pub fn decode(bytes: &[u8]) -> Result<Self, Malformed> {
        if bytes.len() > MAX_MESSAGE_BYTES {
            return Err(Malformed::TooLarge);
        }
        let mut input = Reader(bytes);
        let case = input.number()?;
        let mut content = input.record()?;
        input.end()?;
        let input = &mut content;
        let message = match case {
            0 => Message::Have(Have::decode(input)?),
            1 => Message::Changes(Changes::decode(input)?),
            2 => Message::Entries(Entries::decode(input)?),
            3 => Message::KeyWrap(KeyWrap::decode(input)?),
            4 => Message::JoinRequest(JoinRequest::read_from(input)?),
            5 => Message::JoinResponse(JoinResponse::decode(input)?),
            6 => Message::RemovedNotice(RemovedNotice::read_from(input)?),
            7 => Message::Contacts(Contacts::decode(input)?),
            8 => Message::SnapshotRequest(SnapshotRequest::decode(input)?),
            9 => Message::SnapshotPart(SnapshotPart::decode(input)?),
            10 => {
                let (space, members) = (input.long()?, input.long()?);
                Message::Preview(Preview {
                    space,
                    members: members
                        .try_into()
                        .map_err(|_| Malformed::WrongNumber(members))?,
                    rows: input.long()?,
                })
            }
            11 => Message::LeaveRequest(LeaveRequest::read_from(input)?),
            12 => Message::Cards(Cards::decode(input)?),
            other => return Err(Malformed::UnknownMessage(other)),
        };
        content.end()?;
        Ok(message)
    }
}

fn write_numbers<'a>(
    numbers: impl ExactSizeIterator<Item = (&'a [u8; KEY_LEN], u64)>,
    out: &mut Writer,
) {
    out.length(numbers.len());
    for (key, number) in numbers {
        out.length(KEY_LEN + NUMBER);
        out.bytes(key);
        out.long(number);
    }
}

/// One number for each device or person, by its key.
fn read_numbers<K: Ord + Copy>(
    input: &mut Reader<'_>,
    key: fn([u8; KEY_LEN]) -> K,
    wrong_order: fn(K) -> Malformed,
) -> Result<BTreeMap<K, u64>, Malformed> {
    let count = input.length()?;
    if count > MAX_SEEN_DEVICES {
        return Err(Malformed::WrongCount(count));
    }
    let list = input.list(count, LENGTH + KEY_LEN + NUMBER, |input| {
        let mut input = input.record()?;
        let key = key(input.array()?);
        let number = input.long()?;
        input.end()?;
        Ok((key, number))
    })?;
    let mut numbers = BTreeMap::new();
    for (key, number) in list {
        if number == 0 || number == u64::MAX {
            return Err(Malformed::WrongNumber(number));
        }
        if (numbers.last_key_value()).is_some_and(|(last, _)| *last >= key) {
            return Err(wrong_order(key));
        }
        numbers.insert(key, number);
    }
    Ok(numbers)
}

impl Contacts {
    fn decode(input: &mut Reader<'_>) -> Result<Self, Malformed> {
        let space_tag = SpaceTag(input.array()?);
        let count = input.length()?;
        if count == 0 || count > MAX_CONTACTS {
            return Err(Malformed::WrongCount(count));
        }
        let contacts = input.list(count, LENGTH + SIG_LEN, Contact::read_from)?;
        for pair in contacts.windows(2) {
            if pair[0].device() >= pair[1].device() {
                return Err(Malformed::DeviceOrder(pair[1].device()));
            }
        }
        Ok(Self {
            space_tag,
            contacts,
        })
    }
}

impl Cards {
    fn decode(input: &mut Reader<'_>) -> Result<Self, Malformed> {
        let space_tag = SpaceTag(input.array()?);
        let count = input.length()?;
        if count == 0 || count > MAX_CARDS {
            return Err(Malformed::WrongCount(count));
        }
        let cards = input.list(count, PersonCard::MIN_LEN, PersonCard::read_from)?;
        for pair in cards.windows(2) {
            if pair[0].person >= pair[1].person {
                return Err(Malformed::PersonOrder(pair[1].person));
            }
        }
        Ok(Self { space_tag, cards })
    }
}

impl SnapshotRequest {
    fn decode(input: &mut Reader<'_>) -> Result<Self, Malformed> {
        let space_tag = SpaceTag(input.array()?);
        let copy = match input.byte()? {
            0 => None,
            1 => Some(CopyId(input.array()?)),
            other => return Err(Malformed::UnknownCase(other.into())),
        };
        let from = input.long()?;
        if copy.is_none() && from != 0 {
            return Err(Malformed::WrongNumber(from));
        }
        Ok(Self {
            space_tag,
            copy,
            from,
        })
    }
}

impl SnapshotPart {
    fn decode(input: &mut Reader<'_>) -> Result<Self, Malformed> {
        let part = Self {
            space_tag: SpaceTag(input.array()?),
            copy: CopyId(input.array()?),
            from: input.long()?,
            total: input.long()?,
            bytes: input.blob()?.to_vec(),
        };
        if part.bytes.is_empty() || part.bytes.len() > MAX_PART_BYTES {
            return Err(Malformed::WrongLength);
        }
        let end = part.from.checked_add(part.bytes.len() as u64);
        if end.is_none_or(|end| end > part.total) {
            return Err(Malformed::WrongNumber(part.from));
        }
        Ok(part)
    }
}

impl Have {
    fn decode(input: &mut Reader<'_>) -> Result<Self, Malformed> {
        let space_tag = SpaceTag(input.array()?);
        let term = input.long()?;
        if term == 0 {
            return Err(Malformed::WrongNumber(term));
        }
        let epoch = input.long()?;
        if epoch == 0 {
            return Err(Malformed::WrongNumber(epoch));
        }
        let said_ms = input.long()?;
        let log_number = input.long()?;
        if log_number == u64::MAX {
            return Err(Malformed::WrongNumber(log_number));
        }
        let log_hash = Hash(input.array()?);
        let row_hash = Hash(input.array()?);
        let checkpoint = match input.array::<1>()?[0] {
            0 => None,
            1 => Some(HomeCheckpoint::read_from(input)?),
            other => return Err(Malformed::UnknownMessage(u16::from(other))),
        };
        let seen = read_numbers(input, DeviceKey, Malformed::DeviceOrder)?;
        let contacts = read_numbers(input, DeviceKey, Malformed::DeviceOrder)?;
        let cards = read_numbers(input, PersonKey, Malformed::PersonOrder)?;
        let asks = match input.array::<1>()?[0] {
            0 => false,
            1 => true,
            other => return Err(Malformed::UnknownMessage(u16::from(other))),
        };
        Ok(Self {
            space_tag,
            term,
            epoch,
            said_ms,
            log_number,
            log_hash,
            row_hash,
            checkpoint,
            seen,
            contacts,
            cards,
            asks,
        })
    }
}

impl Changes {
    fn decode(input: &mut Reader<'_>) -> Result<Self, Malformed> {
        let space_tag = SpaceTag(input.array()?);
        let count = input.length()?;
        if count == 0 || count > MESSAGE_LIMIT.count {
            return Err(Malformed::WrongCount(count));
        }
        let min_env = LENGTH + ENVELOPE_HEADER_LEN + LENGTH + 16 + SIG_LEN;
        let envelopes = input.list(count, min_env, Envelope::read_from)?;
        let mut total: u64 = 0;
        // The last change of each author so far.
        let mut last: BTreeMap<DeviceKey, u64> = BTreeMap::new();
        let mut author = None;
        for env in &envelopes {
            if env.space_tag != space_tag {
                return Err(Malformed::WrongLength);
            }
            let end = (env.number)
                .checked_add(u64::from(env.count) - 1)
                .ok_or(Malformed::WrongNumber(env.number))?;
            let before = last.insert(env.from, end);
            if before.is_some() != (author == Some(env.from)) {
                return Err(Malformed::DeviceOrder(env.from));
            }
            if before.is_some_and(|before| env.number > before.saturating_add(1) || end <= before) {
                return Err(Malformed::WrongNumber(env.number));
            }
            author = Some(env.from);
            total = total
                .checked_add(u64::from(env.count))
                .ok_or(Malformed::WrongCount(usize::MAX))?;
        }
        if total == 0 || total > MESSAGE_LIMIT.count as u64 {
            return Err(Malformed::WrongCount(total as usize));
        }
        Ok(Self {
            space_tag,
            envelopes,
        })
    }

    pub fn total_items(&self) -> usize {
        self.envelopes.iter().map(|e| e.count as usize).sum()
    }
}

impl Entries {
    fn decode(input: &mut Reader<'_>) -> Result<Self, Malformed> {
        let space_tag = SpaceTag(input.array()?);
        let count = input.length()?;
        if count == 0 || count > MESSAGE_LIMIT.count {
            return Err(Malformed::WrongCount(count));
        }
        let min_batch = LENGTH + 32 + 8 + 8 + 32 + 32 + LENGTH + SIG_LEN + SIG_LEN;
        let batches = input.list(count, min_batch, OrderBatch::read_from)?;
        let mut total: u64 = 0;
        let term = batches[0].term;
        for (idx, batch) in batches.iter().enumerate() {
            if batch.term != term {
                return Err(Malformed::WrongNumber(batch.term));
            }
            let batch_entries = batch
                .total_entries()
                .ok_or(Malformed::WrongCount(usize::MAX))?;
            total = total
                .checked_add(batch_entries)
                .ok_or(Malformed::WrongCount(usize::MAX))?;
            if idx > 0 {
                let prev = &batches[idx - 1];
                let prev_last = prev
                    .last_number()
                    .ok_or(Malformed::WrongNumber(prev.first_number))?;
                if batch.first_number != prev_last.saturating_add(1)
                    || batch.before_hash != prev.after_hash
                {
                    return Err(Malformed::WrongNumber(batch.first_number));
                }
            }
        }
        if total == 0 || total > MESSAGE_LIMIT.count as u64 {
            return Err(Malformed::WrongCount(total as usize));
        }
        Ok(Self { space_tag, batches })
    }

    pub fn total_entries(&self) -> usize {
        self.batches
            .iter()
            .filter_map(OrderBatch::total_entries)
            .sum::<u64>() as usize
    }
}

impl KeyWrap {
    fn decode(input: &mut Reader<'_>) -> Result<Self, Malformed> {
        let space_tag = SpaceTag(input.array()?);
        let key = WrappedKey::read_from(input)?;
        let count = input.length()?;
        if count > MAX_NOTICES {
            return Err(Malformed::WrongCount(count));
        }
        let notices = input.list(count, RemovedNotice::ENCODED_LEN, RemovedNotice::read_from)?;
        if let Some(two) = notices
            .windows(2)
            .find(|two| two[0].device >= two[1].device)
        {
            return Err(Malformed::DeviceOrder(two[1].device));
        }
        Ok(Self {
            space_tag,
            key,
            notices,
        })
    }
}

impl JoinResponse {
    pub(crate) fn write_to(&self, out: &mut Writer) {
        out.long(self.space);
        out.byte(match self.status {
            JoinStatus::Refused => 0,
            JoinStatus::Accepted => 1,
            JoinStatus::WaitingForHome => 2,
        });
        out.bytes(&self.home.0);
        match &self.key_package {
            Some(pkg) => {
                out.byte(1);
                pkg.write_to(out);
            }
            None => out.byte(0),
        }
        match &self.checkpoint {
            Some(cp) => {
                out.byte(1);
                cp.write_to(out);
            }
            None => out.byte(0),
        }
    }

    pub(crate) fn decode(input: &mut Reader<'_>) -> Result<Self, Malformed> {
        let space = input.long()?;
        let status = match input.byte()? {
            0 => JoinStatus::Refused,
            1 => JoinStatus::Accepted,
            2 => JoinStatus::WaitingForHome,
            other => return Err(Malformed::UnknownMessage(u16::from(other))),
        };
        let home = DeviceKey(input.array()?);
        let key_package = match input.array::<1>()?[0] {
            0 => None,
            1 => Some(EpochKeyPackage::read_from(input)?),
            other => return Err(Malformed::UnknownMessage(u16::from(other))),
        };
        let checkpoint = match input.array::<1>()?[0] {
            0 => None,
            1 => Some(HomeCheckpoint::read_from(input)?),
            other => return Err(Malformed::UnknownMessage(u16::from(other))),
        };
        if status == JoinStatus::Accepted {
            let Some(pkg) = &key_package else {
                return Err(Malformed::WrongCount(0));
            };
            if pkg.space != space {
                return Err(Malformed::WrongNumber(pkg.space));
            }
        } else if key_package.is_some() || checkpoint.is_some() {
            return Err(Malformed::WrongCount(1));
        }
        Ok(Self {
            space,
            status,
            home,
            key_package,
            checkpoint,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::change::Change;
    use crate::crypto::{ConnectionSecret, EpochKey, space_tag};
    use crate::envelope::OrderedItem;
    use crate::governance::LogPayload;
    use crate::identity::{DeviceCert, invitation};
    use crate::test_tables::{NOTE, insert, schema, text};

    fn sample_messages() -> Vec<WireMessage> {
        let owner = PersonSecret::from_seed([1; 32]);
        let home = DeviceSecret::from_seed([2; 32]);
        let ana = DeviceSecret::from_seed([3; 32]);
        let key = EpochKey::from_bytes([0x44; 32]);
        let tag = space_tag(&key, 7);

        let cp = HomeCheckpoint::sign(&home, 7, tag, 1, 3, Hash([1; 32]), Hash::default());
        let env1 = Envelope::seal(7, 1, &key, &ana, 4, &[b"a".to_vec(), b"b".to_vec()]).unwrap();
        let batch1 = OrderBatch::sign(
            &home,
            7,
            tag,
            1,
            1,
            Hash::default(),
            Hash([9; 32]),
            Hash::default(),
            vec![OrderedItem::full(env1.clone())],
        )
        .unwrap();
        let pkg =
            EpochKeyPackage::seal(7, 2, &key, &owner, ana.public(), ana.x25519_public()).unwrap();
        let inv = invitation();
        let cert = DeviceCert::for_device(&owner, &ana);
        let join_req = JoinRequest::create(&inv, &ana, cert).unwrap();
        let removed = RemovedNotice::sign(&owner, 7, ana.public());

        let connection = ConnectionSecret::from_seed([4; 32]).public();
        let contact = Contact::sign(&ana, connection, vec![], 3).unwrap();
        let refused = |status| {
            Message::JoinResponse(JoinResponse {
                space: 7,
                status,
                home: home.public(),
                key_package: None,
                checkpoint: None,
            })
        };
        let request = |copy, from| {
            Message::SnapshotRequest(SnapshotRequest {
                space_tag: tag,
                copy,
                from,
            })
        };
        let msgs = vec![
            Message::Have(Have {
                space_tag: tag,
                term: 1,
                epoch: 1,
                said_ms: 0,
                log_number: 3,
                log_hash: Hash([1; 32]),
                row_hash: Hash([2; 32]),
                checkpoint: Some(cp),
                seen: BTreeMap::from([(DeviceKey::from_u64_id(1), 2), (DeviceKey([255; 32]), 5)]),
                contacts: BTreeMap::from([(ana.public(), 3)]),
                cards: BTreeMap::from([(PersonKey([4; 32]), 3), (PersonKey([5; 32]), 1)]),
                asks: true,
            }),
            Message::Changes(Changes {
                space_tag: tag,
                envelopes: vec![env1],
            }),
            Message::Entries(Entries {
                space_tag: tag,
                batches: vec![batch1],
            }),
            Message::KeyWrap(KeyWrap {
                space_tag: tag,
                key: WrappedKey::seal(7, &key, ana.public(), ana.x25519_public()).unwrap(),
                notices: vec![removed.clone()],
            }),
            Message::JoinRequest(join_req),
            Message::JoinResponse(JoinResponse {
                space: 7,
                status: JoinStatus::Accepted,
                home: home.public(),
                key_package: Some(pkg),
                checkpoint: Some(cp),
            }),
            refused(JoinStatus::Refused),
            refused(JoinStatus::WaitingForHome),
            Message::RemovedNotice(removed),
            Message::Contacts(Contacts {
                space_tag: tag,
                contacts: vec![contact],
            }),
            request(None, 0),
            request(Some(CopyId([5; 16])), 1 << 40),
            Message::SnapshotPart(SnapshotPart {
                space_tag: tag,
                copy: CopyId([5; 16]),
                from: 10,
                total: 13,
                bytes: vec![1, 2, 3],
            }),
            Message::Preview(Preview {
                space: 7,
                members: 3,
                rows: 100_000,
            }),
            Message::LeaveRequest(LeaveRequest::sign(
                &PersonSecret::from_seed([2; 32]),
                7,
                DeviceKey([3; 32]),
            )),
        ];

        msgs.into_iter()
            .map(|m| WireMessage::sign(&home, m))
            .collect()
    }

    #[test]
    fn every_wire_message_round_trips_and_verifies() {
        for wm in sample_messages() {
            wm.verify().unwrap();
            let bytes = wm.encode();
            let decoded = WireMessage::decode(&bytes).unwrap();
            assert_eq!(decoded, wm);
            decoded.verify().unwrap();
        }
    }

    #[test]
    fn altered_wire_messages_are_canonical_and_reject_tampering() {
        for wm in sample_messages() {
            let bytes = wm.encode();
            for at in 0..bytes.len() {
                assert!(WireMessage::decode(&bytes[..at]).is_err());
            }
            let longer = [&bytes[..], &[0]].concat();
            assert_eq!(WireMessage::decode(&longer), Err(Malformed::BytesLeftOver));

            // Flipping any byte in the encoded wire message fails either decode or verify.
            for at in 0..bytes.len() {
                let mut mutated = bytes.clone();
                mutated[at] ^= 0x01;
                if let Ok(other) = WireMessage::decode(&mutated) {
                    assert_eq!(other.encode(), mutated, "non-canonical at {at}");
                    assert!(
                        other.verify().is_err(),
                        "signature accepted mutation at {at}"
                    );
                }
            }
        }
    }

    #[test]
    fn devices_and_people_come_once_and_in_order_in_have() {
        let tag = space_tag(&EpochKey::from_bytes([0x44; 32]), 7);
        let [first, second] = [[1u8; 32], [2u8; 32]];
        let have = Message::Have(Have {
            space_tag: tag,
            term: 1,
            epoch: 1,
            said_ms: 0,
            log_number: 0,
            log_hash: Hash::default(),
            row_hash: Hash::default(),
            checkpoint: None,
            seen: BTreeMap::new(),
            contacts: BTreeMap::from([(DeviceKey(first), 5), (DeviceKey(second), 5)]),
            cards: BTreeMap::from([(PersonKey(first), 5), (PersonKey(second), 5)]),
            asks: false,
        });
        let bytes = have.encode();
        let item = LENGTH + KEY_LEN + NUMBER;
        // Behind it is whether the home asks.
        let person_at = bytes.len() - 1 - (KEY_LEN + NUMBER);
        // Before it are the first person and how many there are.
        let device_at = person_at - 2 * item - LENGTH;
        for fill in [0u8, 1u8] {
            let key = [fill; 32];
            for (at, wrong) in [
                (device_at, Malformed::DeviceOrder(DeviceKey(key))),
                (person_at, Malformed::PersonOrder(PersonKey(key))),
            ] {
                let mut altered = bytes.clone();
                assert_eq!(altered[at..at + KEY_LEN], second);
                altered[at..at + KEY_LEN].fill(fill);
                assert_eq!(Message::decode(&altered), Err(wrong));
            }
        }
    }

    #[test]
    fn the_largest_change_fits_into_an_encrypted_wire_message() {
        let schema = schema();
        let home = DeviceSecret::from_seed([2; 32]);
        let key = EpochKey::from_bytes([0x44; 32]);
        let tag = space_tag(&key, 7);
        let with_note = |len: usize| {
            let mut step = insert(1, "a");
            step.set.push((NOTE, text(&"x".repeat(len))));
            Change::new(&schema, vec![step])
        };
        let around = with_note(0).unwrap().encoded_len();
        let largest = with_note(MAX_CHANGE_BYTES - around).unwrap();
        assert_eq!(largest.encoded_len(), MAX_CHANGE_BYTES);
        let payload = LogPayload::Data(largest).encode();
        let env = Envelope::seal(7, 1, &key, &home, 1, &[payload]).unwrap();
        let batch = OrderBatch::sign(
            &home,
            7,
            tag,
            1,
            1,
            Hash::default(),
            Hash([1; 32]),
            Hash::default(),
            vec![OrderedItem::full(env)],
        )
        .unwrap();
        let wm = WireMessage::sign(
            &home,
            Message::Entries(Entries {
                space_tag: tag,
                batches: vec![batch],
            }),
        );
        let bytes = wm.encode();
        let decoded = WireMessage::decode(&bytes).unwrap();
        assert_eq!(decoded, wm);
        decoded.verify().unwrap();
    }

    #[test]
    fn a_notice_counts_only_from_an_owner_or_the_person_of_the_device() {
        let [owner, ana, bob] = [1, 2, 3].map(|seed| PersonSecret::from_seed([seed; 32]));
        let device = DeviceSecret::from_seed([4; 32]).public();
        let members = BTreeMap::from([
            (owner.public(), Role::Owner),
            (ana.public(), Role::Reader),
            (bob.public(), Role::Writer),
        ]);
        let valid = |notice: &RemovedNotice| notice.is_valid(ana.public(), &members);
        assert!(valid(&RemovedNotice::sign(&owner, 7, device)));
        assert!(valid(&RemovedNotice::sign(&ana, 7, device)));
        let forged = RemovedNotice::sign(&bob, 7, device);
        assert!(forged.verify().is_ok() && !valid(&forged));

        let notice = RemovedNotice::sign(&owner, 7, device);
        for change in [
            |n: &mut RemovedNotice| n.by = PersonSecret::from_seed([2; 32]).public(),
            |n: &mut RemovedNotice| n.space = 8,
            |n: &mut RemovedNotice| n.device.0[0] ^= 1,
        ] {
            let mut altered = notice.clone();
            change(&mut altered);
            assert!(!valid(&altered));
        }
    }
}
