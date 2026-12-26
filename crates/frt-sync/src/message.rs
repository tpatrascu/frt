//! Authenticated wire messages exchanged between devices, and their canonical encoding.
//!
//! Every message on the wire is wrapped in a [`WireMessage`] signed by the sending device's
//! Ed25519 key (`DOMAIN_WIRE_MESSAGE`). Unauthenticated or forged wire messages are rejected
//! before touching any space state or per-device flood quota.
//!
//! Space messages carry an epoch-bound [`SpaceTag`] rather than a plaintext `space: u64` (except
//! for the join handshake messages `JoinRequest`/`JoinResponse` and owner-signed `RemovedNotice`).
//! Because `Changes` and `Entries` carry encrypted [`Envelope`]s and home-signed [`OrderBatch`]es,
//! decoding a [`WireMessage`] requires no [`Schema`](crate::schema::Schema).

use std::collections::BTreeMap;

use crate::change::{MAX_CHANGE_BYTES, Malformed, Reader, Writer};
use crate::crypto::{
    CryptoError, DOMAIN_REMOVED_NOTICE, DOMAIN_WIRE_MESSAGE, DeviceKey, DeviceSecret, PersonKey,
    PersonSecret, Signature, SpaceTag,
};
use crate::envelope::{ENVELOPE_HEADER_LEN, Envelope, EpochKeyPackage, HomeCheckpoint, OrderBatch};
use crate::identity::JoinRequest;
use crate::tx::{Hash, Limit};

/// The most changes or entries of one message. One change always fits, however large.
pub const MESSAGE_LIMIT: Limit = Limit {
    count: 500,
    bytes: MAX_CHANGE_BYTES,
};

/// The most bytes of an encoded wire message, with room for signatures, batch headers and AEAD.
pub const MAX_MESSAGE_BYTES: usize = MAX_CHANGE_BYTES + 512 * 1024;

/// Maximum entries in a `Have.seen` map.
pub const MAX_SEEN_DEVICES: usize = 4_096;

/// Maximum `EpochKeyPackage` items in one `KeyWrap` message.
pub const MAX_KEY_WRAP_PACKAGES: usize = 2_048;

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
}

/// What a device has safely on its disk. Whoever gets it answers with what is missing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Have {
    pub space_tag: SpaceTag,
    pub term: u64,
    pub epoch: u64,
    /// The number of the last entry in the log.
    pub log_number: u64,
    pub log_hash: Hash,
    /// Of the confirmed rows (`LtHash16::digest()`).
    pub row_hash: Hash,
    /// Home-signed checkpoint proving the sender's log prefix (None only before first checkpoint).
    pub checkpoint: Option<HomeCheckpoint>,
    /// The number of the last change of each device, for the sender including its outbox.
    pub seen: BTreeMap<DeviceKey, u64>,
}

/// Signed, encrypted envelopes of one device for the home, without a place in the log yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Changes {
    pub space_tag: SpaceTag,
    /// Contiguous signed envelopes from a single device (total items `1..=MESSAGE_LIMIT.count`).
    pub envelopes: Vec<Envelope>,
}

/// Contiguous home-signed log batches.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entries {
    pub space_tag: SpaceTag,
    /// Contiguous home-signed [`OrderBatch`]es (total entries `1..=MESSAGE_LIMIT.count`).
    pub batches: Vec<OrderBatch>,
}

/// HPKE-wrapped epoch keys distributed by an owner or relayed by peers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyWrap {
    pub space_tag: SpaceTag,
    pub packages: Vec<EpochKeyPackage>,
}

/// Owner's response to a [`JoinRequest`], delivering the wrapped epoch key on acceptance.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JoinResponse {
    pub space: u64,
    pub accepted: bool,
    pub home: DeviceKey,
    pub key_package: Option<EpochKeyPackage>,
    pub checkpoint: Option<HomeCheckpoint>,
}

/// Owner-signed notification telling a removed member or device that it has been removed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemovedNotice {
    pub space: u64,
    /// Space tag of the epoch prior to removal so the removed device matches its local space.
    pub space_tag: SpaceTag,
    /// New epoch number after removal.
    pub epoch: u64,
    pub owner: PersonKey,
    pub removed_person: Option<PersonKey>,
    pub removed_device: Option<DeviceKey>,
    pub sig_by_owner: Signature,
}

impl RemovedNotice {
    fn signable_bytes(
        space: u64,
        space_tag: SpaceTag,
        epoch: u64,
        owner: PersonKey,
        removed_person: Option<PersonKey>,
        removed_device: Option<DeviceKey>,
    ) -> Vec<u8> {
        let mut out = Vec::with_capacity(8 + 32 + 8 + 32 + 1 + 32 + 1 + 32);
        out.extend_from_slice(&space.to_le_bytes());
        out.extend_from_slice(&space_tag.0);
        out.extend_from_slice(&epoch.to_le_bytes());
        out.extend_from_slice(&owner.0);
        match removed_person {
            Some(p) => {
                out.push(1);
                out.extend_from_slice(&p.0);
            }
            None => out.push(0),
        }
        match removed_device {
            Some(d) => {
                out.push(1);
                out.extend_from_slice(&d.0);
            }
            None => out.push(0),
        }
        out
    }

    pub fn sign(
        owner: &PersonSecret,
        space: u64,
        space_tag: SpaceTag,
        epoch: u64,
        removed_person: Option<PersonKey>,
        removed_device: Option<DeviceKey>,
    ) -> Result<Self, CryptoError> {
        if removed_person.is_none() && removed_device.is_none() {
            return Err(CryptoError::InvalidSignature);
        }
        let owner_pub = owner.public();
        let body = Self::signable_bytes(
            space,
            space_tag,
            epoch,
            owner_pub,
            removed_person,
            removed_device,
        );
        let sig_by_owner = owner.sign(DOMAIN_REMOVED_NOTICE, &body);
        Ok(Self {
            space,
            space_tag,
            epoch,
            owner: owner_pub,
            removed_person,
            removed_device,
            sig_by_owner,
        })
    }

    /// Strictly verify the owner's person-key signature over this removal notice.
    pub fn verify(&self) -> Result<(), CryptoError> {
        if self.removed_person.is_none() && self.removed_device.is_none() {
            return Err(CryptoError::InvalidSignature);
        }
        let body = Self::signable_bytes(
            self.space,
            self.space_tag,
            self.epoch,
            self.owner,
            self.removed_person,
            self.removed_device,
        );
        self.owner
            .verify(DOMAIN_REMOVED_NOTICE, &body, &self.sig_by_owner)
    }

    pub fn write_to(&self, out: &mut Writer) {
        let body_len = 8
            + 32
            + 8
            + 32
            + 1
            + self.removed_person.map_or(0, |_| 32)
            + 1
            + self.removed_device.map_or(0, |_| 32)
            + SIG_LEN;
        out.length(body_len);
        out.long(self.space);
        out.bytes(&self.space_tag.0);
        out.long(self.epoch);
        out.bytes(&self.owner.0);
        match self.removed_person {
            Some(p) => {
                out.bytes(&[1]);
                out.bytes(&p.0);
            }
            None => out.bytes(&[0]),
        }
        match self.removed_device {
            Some(d) => {
                out.bytes(&[1]);
                out.bytes(&d.0);
            }
            None => out.bytes(&[0]),
        }
        out.bytes(&self.sig_by_owner.0);
    }

    pub fn read_from(input: &mut Reader<'_>) -> Result<Self, Malformed> {
        let mut rec = input.record()?;
        let space = rec.long()?;
        let space_tag = SpaceTag(rec.array()?);
        let epoch = rec.long()?;
        if epoch == 0 {
            return Err(Malformed::WrongNumber(epoch));
        }
        let owner = PersonKey(rec.array()?);
        let removed_person = match rec.array::<1>()?[0] {
            0 => None,
            1 => Some(PersonKey(rec.array()?)),
            other => return Err(Malformed::UnknownMessage(u16::from(other))),
        };
        let removed_device = match rec.array::<1>()?[0] {
            0 => None,
            1 => Some(DeviceKey(rec.array()?)),
            other => return Err(Malformed::UnknownMessage(u16::from(other))),
        };
        if removed_person.is_none() && removed_device.is_none() {
            return Err(Malformed::WrongCount(0));
        }
        let sig_by_owner = Signature(rec.array()?);
        rec.end()?;
        Ok(Self {
            space,
            space_tag,
            epoch,
            owner,
            removed_person,
            removed_device,
            sig_by_owner,
        })
    }
}

impl Message {
    pub fn space_tag(&self) -> Option<SpaceTag> {
        match self {
            Message::Have(have) => Some(have.space_tag),
            Message::Changes(changes) => Some(changes.space_tag),
            Message::Entries(entries) => Some(entries.space_tag),
            Message::KeyWrap(kw) => Some(kw.space_tag),
            Message::RemovedNotice(notice) => Some(notice.space_tag),
            Message::JoinRequest(_) | Message::JoinResponse(_) => None,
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
                out.length(have.seen.len());
                for (device, number) in &have.seen {
                    out.length(KEY_LEN + NUMBER);
                    out.bytes(&device.0);
                    out.long(*number);
                }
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
                out.length(kw.packages.len());
                for pkg in &kw.packages {
                    pkg.write_to(out);
                }
                3u16
            }
            Message::JoinRequest(req) => {
                req.write_to(out);
                4u16
            }
            Message::JoinResponse(resp) => {
                out.long(resp.space);
                out.bytes(&[u8::from(resp.accepted)]);
                out.bytes(&resp.home.0);
                match &resp.key_package {
                    Some(pkg) => {
                        out.bytes(&[1]);
                        pkg.write_to(out);
                    }
                    None => out.bytes(&[0]),
                }
                match &resp.checkpoint {
                    Some(cp) => {
                        out.bytes(&[1]);
                        cp.write_to(out);
                    }
                    None => out.bytes(&[0]),
                }
                5u16
            }
            Message::RemovedNotice(notice) => {
                notice.write_to(out);
                6u16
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
            other => return Err(Malformed::UnknownMessage(other)),
        };
        content.end()?;
        Ok(message)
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
        let count = input.length()?;
        if count > MAX_SEEN_DEVICES {
            return Err(Malformed::WrongCount(count));
        }
        let list = input.list(count, LENGTH + KEY_LEN + NUMBER, |input| {
            let mut input = input.record()?;
            let device = DeviceKey(input.array()?);
            let number = input.long()?;
            input.end()?;
            Ok((device, number))
        })?;
        let mut seen = BTreeMap::new();
        for (device, number) in list {
            if number == 0 || number == u64::MAX {
                return Err(Malformed::WrongNumber(number));
            }
            if seen
                .last_key_value()
                .is_some_and(|(last, _)| *last >= device)
            {
                return Err(Malformed::DeviceOrder(device));
            }
            seen.insert(device, number);
        }
        Ok(Self {
            space_tag,
            term,
            epoch,
            log_number,
            log_hash,
            row_hash,
            checkpoint,
            seen,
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
        let first_from = envelopes[0].from;
        let mut expected_next = envelopes[0].number;
        for env in &envelopes {
            if env.space_tag != space_tag {
                return Err(Malformed::WrongLength);
            }
            if env.from != first_from {
                return Err(Malformed::DeviceOrder(env.from));
            }
            if env.number != expected_next {
                return Err(Malformed::WrongNumber(env.number));
            }
            expected_next = env
                .number
                .checked_add(u64::from(env.count))
                .ok_or(Malformed::WrongNumber(env.number))?;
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
        let count = input.length()?;
        if count == 0 || count > MAX_KEY_WRAP_PACKAGES {
            return Err(Malformed::WrongCount(count));
        }
        let packages = input.list(
            count,
            EpochKeyPackage::ENCODED_LEN,
            EpochKeyPackage::read_from,
        )?;
        let (space, epoch) = (packages[0].space, packages[0].epoch);
        for (i, pkg) in packages.iter().enumerate() {
            if pkg.space != space || pkg.epoch != epoch {
                return Err(Malformed::WrongNumber(pkg.epoch));
            }
            if i > 0 && packages[i - 1].device >= pkg.device {
                return Err(Malformed::DeviceOrder(pkg.device));
            }
        }
        Ok(Self {
            space_tag,
            packages,
        })
    }
}

impl JoinResponse {
    fn decode(input: &mut Reader<'_>) -> Result<Self, Malformed> {
        let space = input.long()?;
        let accepted = match input.array::<1>()?[0] {
            0 => false,
            1 => true,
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
        if accepted {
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
            accepted,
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
    use crate::crypto::{EpochKey, InviteSecret, space_tag};
    use crate::envelope::OrderedItem;
    use crate::governance::LogPayload;
    use crate::identity::{DeviceCert, Invitation};
    use crate::test_tables::{NOTE, insert, schema, text};

    fn sample_messages() -> Vec<WireMessage> {
        let owner = PersonSecret::from_seed([1; 32]);
        let home = DeviceSecret::from_seed([2; 32]);
        let ana = DeviceSecret::from_seed([3; 32]);
        let key = EpochKey::from_bytes([0x44; 32]);
        let tag = space_tag(&key, 7);

        let cp = HomeCheckpoint::sign(&home, tag, 1, 3, Hash([1; 32]));
        let env1 = Envelope::seal(7, 1, &key, &ana, 4, &[b"a".to_vec(), b"b".to_vec()]).unwrap();
        let batch1 = OrderBatch::sign(
            &home,
            tag,
            1,
            1,
            Hash::default(),
            Hash([9; 32]),
            vec![OrderedItem::full(env1.clone())],
        )
        .unwrap();
        let pkg =
            EpochKeyPackage::seal(7, 2, &key, &owner, ana.public(), ana.x25519_public()).unwrap();
        let inv = Invitation {
            space: 7,
            space_name: "Team".into(),
            owner_person: owner.public(),
            owner_device: home.public(),
            secret: InviteSecret::from_bytes([0x77; 32]),
        };
        let cert = DeviceCert::for_device(&owner, &ana);
        let join_req = JoinRequest::create(&inv, &ana, cert).unwrap();
        let removed = RemovedNotice::sign(&owner, 7, tag, 2, None, Some(ana.public())).unwrap();

        let msgs = vec![
            Message::Have(Have {
                space_tag: tag,
                term: 1,
                epoch: 1,
                log_number: 3,
                log_hash: Hash([1; 32]),
                row_hash: Hash([2; 32]),
                checkpoint: Some(cp),
                seen: BTreeMap::from([(DeviceKey::from_u64_id(1), 2), (DeviceKey([255; 32]), 5)]),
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
                packages: vec![pkg.clone()],
            }),
            Message::JoinRequest(join_req),
            Message::JoinResponse(JoinResponse {
                space: 7,
                accepted: true,
                home: home.public(),
                key_package: Some(pkg),
                checkpoint: Some(cp),
            }),
            Message::JoinResponse(JoinResponse {
                space: 7,
                accepted: false,
                home: home.public(),
                key_package: None,
                checkpoint: None,
            }),
            Message::RemovedNotice(removed),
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
    fn devices_come_once_and_in_order_in_have() {
        let home = DeviceSecret::from_seed([2; 32]);
        let key = EpochKey::from_bytes([0x44; 32]);
        let tag = space_tag(&key, 7);
        let d1 = DeviceKey([1u8; 32]);
        let d2 = DeviceKey([2u8; 32]);
        let have = Message::Have(Have {
            space_tag: tag,
            term: 1,
            epoch: 1,
            log_number: 0,
            log_hash: Hash::default(),
            row_hash: Hash::default(),
            checkpoint: None,
            seen: BTreeMap::from([(d1, 5), (d2, 5)]),
        });
        let bytes = have.encode();
        let last_device_start = bytes.len() - (KEY_LEN + NUMBER);
        for fill in [0u8, 1u8] {
            let mut altered = bytes.clone();
            altered[last_device_start..last_device_start + KEY_LEN].fill(fill);
            let refused = Err(Malformed::DeviceOrder(DeviceKey([fill; 32])));
            assert_eq!(Message::decode(&altered), refused);
        }
        let _ = home;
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
            tag,
            1,
            1,
            Hash::default(),
            Hash([1; 32]),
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
    fn removed_notice_verifies_owner_signature_strictly() {
        let owner = PersonSecret::from_seed([1; 32]);
        let attacker = PersonSecret::from_seed([9; 32]);
        let target = DeviceSecret::from_seed([3; 32]);
        let tag = SpaceTag([0xaa; 32]);

        let notice = RemovedNotice::sign(&owner, 7, tag, 2, None, Some(target.public())).unwrap();
        notice.verify().unwrap();

        let mut spoofed = notice.clone();
        spoofed.owner = attacker.public();
        assert!(spoofed.verify().is_err());

        let mut altered_epoch = notice;
        altered_epoch.epoch = 3;
        assert!(altered_epoch.verify().is_err());
    }
}
