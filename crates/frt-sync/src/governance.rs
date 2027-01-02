//! Deterministic space membership, roles, and signed governance log entries.
//!
//! All membership, role, device, and epoch changes are recorded as signed [`SignedGovOp`] entries
//! inside the ordered log (`LogPayload::Governance`). Every device applies them at the exact same
//! log index through [`SpaceMembers`], so authorization decisions are 100% deterministic everywhere.

use std::collections::BTreeMap;
use std::fmt;

use crate::change::{Change, MAX_CHANGE_BYTES, Malformed, Reader, Writer};
use crate::crypto::{
    CryptoError, DOMAIN_GOV_OP, DeviceKey, PersonKey, PersonSecret, Signature, SpaceTag,
    X25519Public, validate_ed25519_public,
};
use crate::identity::DeviceCert;
use crate::message::MAX_SEEN_DEVICES;
use crate::names::Name;
use crate::schema::Schema;
use crate::server::{
    Copies, MAX_COPIES, MAX_SIGNERS, Server, SignerKey, SignerLink, read_copies, write_copies,
};

/// Maximum encoded byte length of a single [`SignedGovOp`].
///
/// The longest one is for a server, with all keys that could ever sign for it.
pub const MAX_GOV_OP_BYTES: usize = 16 * 1024;

/// The most devices that a person can ever have in a space. Those that were removed count too,
/// because each device keeps the number of their last change. Otherwise, a single member could fill
/// the space with its devices, for which it needs no owner.
pub const MAX_DEVICES_PER_PERSON: usize = 64;

/// Role of a person within a space.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Role {
    Reader,
    Writer,
    Owner,
}

impl Role {
    pub const fn as_u16(self) -> u16 {
        match self {
            Role::Reader => 0,
            Role::Writer => 1,
            Role::Owner => 2,
        }
    }

    pub const fn from_u16(value: u16) -> Option<Self> {
        match value {
            0 => Some(Role::Reader),
            1 => Some(Role::Writer),
            2 => Some(Role::Owner),
            _ => None,
        }
    }

    pub const fn as_i32(self) -> i32 {
        self.as_u16() as i32
    }

    pub const fn from_i32(value: i32) -> Option<Self> {
        match value {
            0 => Some(Role::Reader),
            1 => Some(Role::Writer),
            2 => Some(Role::Owner),
            _ => None,
        }
    }

    pub const fn can_write(self) -> bool {
        matches!(self, Role::Writer | Role::Owner)
    }

    pub const fn is_owner(self) -> bool {
        matches!(self, Role::Owner)
    }
}

/// Governance operations recorded in the ordered log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GovOp {
    /// Owner adds a new person with `role`.
    AddMember { person: PersonKey, role: Role },
    /// Owner changes an active member's role (refused if it would leave zero owners).
    SetRole { person: PersonKey, role: Role },
    /// Owner removes a member, deactivating all their devices and beginning the next epoch.
    ///
    /// `new_tag` is the [`SpaceTag`] of its key, so nobody can be given another key. The number of
    /// the epoch is not in it. If two people remove somebody at the same time, both removals count,
    /// one epoch after the other.
    RemoveMember {
        person: PersonKey,
        new_tag: SpaceTag,
    },
    /// Certifies a new device for an active member (by the member themselves or an owner).
    AddDevice { cert: DeviceCert },
    /// Revokes an active device (by its owning person or an owner) and begins the next epoch.
    RemoveDevice {
        person: PersonKey,
        device: DeviceKey,
        new_tag: SpaceTag,
    },
    /// Owner gives the space a name, which everybody sees.
    SetSpaceName { name: Name },
    /// Owner enters the server that helps the devices of the space, or removes it. Everybody sees it.
    SetServer { server: Option<Server> },
    /// Owner gives others the key that signs for the server, or replaces it. That counts only while
    /// `base` is the last one. If two owners do it at the same time, the first one has done it.
    SetSigners {
        base: SignerKey,
        /// The key that replaces it, signed by it.
        next: Option<SignerLink>,
        /// Of the new key for everybody who may have it. Without a new one, for those who lack it.
        copies: Copies,
    },
}

impl GovOp {
    /// The tag of the key that has to come with this, if it begins an epoch.
    pub fn new_tag(&self) -> Option<SpaceTag> {
        match self {
            GovOp::RemoveMember { new_tag, .. } | GovOp::RemoveDevice { new_tag, .. } => {
                Some(*new_tag)
            }
            _ => None,
        }
    }

    pub fn write_to(&self, out: &mut Writer) {
        match self {
            GovOp::AddMember { person, role } => {
                out.number(0);
                out.length(32 + 2);
                out.bytes(&person.0);
                out.number(role.as_u16());
            }
            GovOp::SetRole { person, role } => {
                out.number(1);
                out.length(32 + 2);
                out.bytes(&person.0);
                out.number(role.as_u16());
            }
            GovOp::RemoveMember { person, new_tag } => {
                out.number(2);
                out.length(32 + 32);
                out.bytes(&person.0);
                out.bytes(&new_tag.0);
            }
            GovOp::AddDevice { cert } => {
                out.number(3);
                out.length(DeviceCert::ENCODED_LEN);
                cert.write_to(out);
            }
            GovOp::RemoveDevice {
                person,
                device,
                new_tag,
            } => {
                out.number(4);
                out.length(32 + 32 + 32);
                out.bytes(&person.0);
                out.bytes(&device.0);
                out.bytes(&new_tag.0);
            }
            GovOp::SetSpaceName { name } => {
                let mut inner = Writer(Vec::new());
                name.write_to(&mut inner);
                out.number(5);
                out.blob(&inner.0);
            }
            GovOp::SetServer { server } => {
                let mut inner = Writer(Vec::new());
                inner.byte(u8::from(server.is_some()));
                if let Some(server) = server {
                    server.write_to(&mut inner);
                }
                out.number(6);
                out.blob(&inner.0);
            }
            GovOp::SetSigners { base, next, copies } => {
                let mut inner = Writer(Vec::new());
                inner.bytes(base);
                inner.byte(u8::from(next.is_some()));
                if let Some(next) = next {
                    next.write_to(&mut inner);
                }
                write_copies(copies, &mut inner);
                out.number(7);
                out.blob(&inner.0);
            }
        }
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut out = Writer(Vec::with_capacity(256));
        self.write_to(&mut out);
        out.0
    }

    pub fn read_from(input: &mut Reader<'_>) -> Result<Self, Malformed> {
        let case = input.number()?;
        let mut rec = input.record()?;
        let op = match case {
            0 => {
                let person = PersonKey(rec.array()?);
                let role = Role::from_u16(rec.number()?).ok_or(Malformed::UnknownCase(case))?;
                GovOp::AddMember { person, role }
            }
            1 => {
                let person = PersonKey(rec.array()?);
                let role = Role::from_u16(rec.number()?).ok_or(Malformed::UnknownCase(case))?;
                GovOp::SetRole { person, role }
            }
            2 => {
                let person = PersonKey(rec.array()?);
                let new_tag = SpaceTag(rec.array()?);
                GovOp::RemoveMember { person, new_tag }
            }
            3 => {
                let cert = DeviceCert::read_from(&mut rec)?;
                GovOp::AddDevice { cert }
            }
            4 => {
                let person = PersonKey(rec.array()?);
                let device = DeviceKey(rec.array()?);
                let new_tag = SpaceTag(rec.array()?);
                GovOp::RemoveDevice {
                    person,
                    device,
                    new_tag,
                }
            }
            5 => GovOp::SetSpaceName {
                name: Name::read_from(&mut rec)?,
            },
            6 => GovOp::SetServer {
                server: match rec.byte()? {
                    0 => None,
                    1 => Some(Server::read_from(&mut rec)?),
                    other => return Err(Malformed::InvalidBool(other)),
                },
            },
            7 => GovOp::SetSigners {
                base: rec.array()?,
                next: match rec.byte()? {
                    0 => None,
                    1 => Some(SignerLink::read_from(&mut rec)?),
                    other => return Err(Malformed::InvalidBool(other)),
                },
                copies: read_copies(&mut rec)?,
            },
            other => return Err(Malformed::UnknownCase(other)),
        };
        rec.end()?;
        Ok(op)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, Malformed> {
        let mut input = Reader(bytes);
        let op = Self::read_from(&mut input)?;
        input.end()?;
        Ok(op)
    }
}

/// A [`GovOp`] signed by `author`'s person key and bound to `(space, device, device_number)`.
///
/// Binding to `(space, device, device_number)` prevents replaying an older signed governance
/// entry at another log position or in another space without needing extra sequence tables.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignedGovOp {
    pub space: u64,
    pub author: PersonKey,
    /// The author's device submitting this governance log entry.
    pub device: DeviceKey,
    /// The `device_number` of the log entry carrying this governance operation.
    pub device_number: u64,
    pub op: GovOp,
    pub sig_by_author: Signature,
}

impl SignedGovOp {
    fn signable_bytes(
        space: u64,
        author: PersonKey,
        device: DeviceKey,
        device_number: u64,
        op: &GovOp,
    ) -> Vec<u8> {
        let op_bytes = op.encode();
        let mut out = Vec::with_capacity(8 + 32 + 32 + 8 + op_bytes.len());
        out.extend_from_slice(&space.to_le_bytes());
        out.extend_from_slice(&author.0);
        out.extend_from_slice(&device.0);
        out.extend_from_slice(&device_number.to_le_bytes());
        out.extend_from_slice(&op_bytes);
        out
    }

    pub fn sign(
        space: u64,
        author: &PersonSecret,
        device: DeviceKey,
        device_number: u64,
        op: GovOp,
    ) -> Self {
        let author_pub = author.public();
        let body = Self::signable_bytes(space, author_pub, device, device_number, &op);
        let sig_by_author = author.sign(DOMAIN_GOV_OP, &body);
        Self {
            space,
            author: author_pub,
            device,
            device_number,
            op,
            sig_by_author,
        }
    }

    pub fn verify(&self) -> Result<(), CryptoError> {
        if self.device_number == 0 || self.device_number == u64::MAX {
            return Err(CryptoError::InvalidSignature);
        }
        let body = Self::signable_bytes(
            self.space,
            self.author,
            self.device,
            self.device_number,
            &self.op,
        );
        self.author
            .verify(DOMAIN_GOV_OP, &body, &self.sig_by_author)
    }

    pub fn encoded_len(&self) -> usize {
        self.encode().len()
    }

    pub fn write_to(&self, out: &mut Writer) {
        let mut inner = Writer(Vec::with_capacity(256));
        inner.long(self.space);
        inner.bytes(&self.author.0);
        inner.bytes(&self.device.0);
        inner.long(self.device_number);
        self.op.write_to(&mut inner);
        inner.bytes(&self.sig_by_author.0);
        out.blob(&inner.0);
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut out = Writer(Vec::with_capacity(256));
        self.write_to(&mut out);
        out.0
    }

    pub fn read_from(input: &mut Reader<'_>) -> Result<Self, Malformed> {
        let mut rec = input.record()?;
        if rec.0.len() > MAX_GOV_OP_BYTES {
            return Err(Malformed::TooLarge);
        }
        let space = rec.long()?;
        let author = PersonKey(rec.array()?);
        let device = DeviceKey(rec.array()?);
        let device_number = rec.long()?;
        if device_number == 0 || device_number == u64::MAX {
            return Err(Malformed::WrongNumber(device_number));
        }
        let op = GovOp::read_from(&mut rec)?;
        let sig_by_author = Signature(rec.array()?);
        rec.end()?;
        Ok(Self {
            space,
            author,
            device,
            device_number,
            op,
            sig_by_author,
        })
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, Malformed> {
        if bytes.len() > MAX_GOV_OP_BYTES {
            return Err(Malformed::TooLarge);
        }
        let mut input = Reader(bytes);
        let op = Self::read_from(&mut input)?;
        input.end()?;
        Ok(op)
    }
}

/// Payload carried by each log entry and outbox entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LogPayload {
    Data(Change),
    Governance(Box<SignedGovOp>),
}

impl LogPayload {
    pub fn as_change(&self) -> Option<&Change> {
        match self {
            LogPayload::Data(change) => Some(change),
            LogPayload::Governance(_) => None,
        }
    }

    pub fn encoded_len(&self) -> usize {
        match self {
            LogPayload::Data(change) => 2 + 4 + change.encoded_len(),
            LogPayload::Governance(op) => 2 + 4 + op.encoded_len(),
        }
    }

    pub fn write_to(&self, out: &mut Writer) {
        match self {
            LogPayload::Data(change) => {
                let bytes = change.encode();
                out.number(0);
                out.blob(&bytes);
            }
            LogPayload::Governance(op) => {
                let bytes = op.encode();
                out.number(1);
                out.blob(&bytes);
            }
        }
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut out = Writer(Vec::with_capacity(self.encoded_len()));
        self.write_to(&mut out);
        out.0
    }

    pub fn read_from(schema: &Schema, input: &mut Reader<'_>) -> Result<Self, Malformed> {
        let case = input.number()?;
        let mut rec = input.record()?;
        let payload = match case {
            0 => LogPayload::Data(Change::read(schema, &mut rec)?),
            1 => LogPayload::Governance(Box::new(SignedGovOp::read_from(&mut rec)?)),
            other => return Err(Malformed::UnknownCase(other)),
        };
        rec.end()?;
        Ok(payload)
    }

    pub fn decode(schema: &Schema, bytes: &[u8]) -> Result<Self, Malformed> {
        if bytes.len() > MAX_CHANGE_BYTES + 64 {
            return Err(Malformed::TooLarge);
        }
        let mut input = Reader(bytes);
        let payload = Self::read_from(schema, &mut input)?;
        input.end()?;
        Ok(payload)
    }
}

/// Stored record for a device known to a space (`frt_devices`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceRecord {
    pub device: DeviceKey,
    pub person: PersonKey,
    pub x25519: X25519Public,
    pub cert: DeviceCert,
    pub active: bool,
}

impl DeviceRecord {
    pub fn from_cert(cert: DeviceCert) -> Self {
        Self {
            device: cert.device,
            person: cert.person,
            x25519: cert.x25519,
            cert,
            active: true,
        }
    }
}

/// Mutations produced by applying one valid [`SignedGovOp`] to [`SpaceMembers`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GovDelta {
    /// `Some(role)` inserts/updates the member; `None` removes the member.
    pub members: BTreeMap<PersonKey, Option<Role>>,
    pub devices: BTreeMap<DeviceKey, DeviceRecord>,
    /// The number of the epoch that begins, and the tag of its key.
    pub new_epoch: Option<(u64, SpaceTag)>,
    /// What the space is called from now on.
    pub space_name: Option<Name>,
    /// The new server, or `Some(None)` if there is none from now on.
    pub server: Option<Option<Server>>,
}

/// Why a [`SignedGovOp`] did not apply (deterministic across all devices).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GovRefusal {
    WrongSpace,
    BindingMismatch,
    BadSignature,
    InactiveSubmitter,
    NotOwner,
    NotAuthorized,
    InvalidKey,
    AlreadyMember,
    UnknownMember,
    LastOwner,
    LastEpoch,
    /// The home has to move to another device first.
    IsHome,
    BadCert,
    DeviceAlreadyKnown,
    TooManyDevices,
    TooManyMembers,
    UnknownOrInactiveDevice,
}

impl fmt::Display for GovRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "governance operation refused: {self:?}")
    }
}

/// Pure deterministic state machine for space membership, certified devices, and epoch.
///
/// Used both in [`crate::ordered`] and in the `frt-sim` simple reference model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpaceMembers {
    pub space: u64,
    /// The device that decides the order. Without it nothing goes on, so it cannot be removed.
    pub home: DeviceKey,
    pub epoch: u64,
    pub members: BTreeMap<PersonKey, Role>,
    pub devices: BTreeMap<DeviceKey, DeviceRecord>,
    pub server: Option<Server>,
}

impl SpaceMembers {
    pub fn new(
        space: u64,
        home: DeviceKey,
        epoch: u64,
        members: BTreeMap<PersonKey, Role>,
        devices: BTreeMap<DeviceKey, DeviceRecord>,
    ) -> Self {
        Self {
            space,
            home,
            epoch,
            members,
            devices,
            server: None,
        }
    }

    pub fn with_server(self, server: Option<Server>) -> Self {
        Self { server, ..self }
    }

    /// Role of an active device's person, or `None` if the device is unknown, inactive, or its
    /// person is no longer a member.
    pub fn device_role(&self, device: DeviceKey) -> Option<Role> {
        let dev = self.devices.get(&device)?;
        if !dev.active {
            return None;
        }
        self.members.get(&dev.person).copied()
    }

    pub fn is_active_device(&self, device: DeviceKey) -> bool {
        self.device_role(device).is_some()
    }

    pub fn can_write(&self, device: DeviceKey) -> bool {
        self.device_role(device).is_some_and(Role::can_write)
    }

    pub fn is_owner_person(&self, person: PersonKey) -> bool {
        self.members.get(&person).copied() == Some(Role::Owner)
    }

    pub fn owner_count(&self) -> usize {
        self.members.values().filter(|&&r| r == Role::Owner).count()
    }

    /// Active `(DeviceKey, X25519Public)` pairs of all current members (for HPKE epoch rotation).
    pub fn active_devices(&self) -> Vec<(DeviceKey, X25519Public)> {
        self.devices
            .values()
            .filter(|d| d.active && self.members.contains_key(&d.person))
            .map(|d| (d.device, d.x25519))
            .collect()
    }

    /// Deterministic evaluation of a governance entry submitted at `(entry_device, entry_device_number)`.
    pub fn apply_gov(
        &mut self,
        entry_device: DeviceKey,
        entry_device_number: u64,
        signed: &SignedGovOp,
    ) -> Result<GovDelta, GovRefusal> {
        if signed.space != self.space {
            return Err(GovRefusal::WrongSpace);
        }
        if signed.device != entry_device || signed.device_number != entry_device_number {
            return Err(GovRefusal::BindingMismatch);
        }
        signed.verify().map_err(|_| GovRefusal::BadSignature)?;

        let submitter_dev = self
            .devices
            .get(&entry_device)
            .ok_or(GovRefusal::InactiveSubmitter)?;
        if !submitter_dev.active || submitter_dev.person != signed.author {
            return Err(GovRefusal::InactiveSubmitter);
        }
        let author_role = self
            .members
            .get(&signed.author)
            .copied()
            .ok_or(GovRefusal::InactiveSubmitter)?;

        let mut delta = GovDelta::default();
        match &signed.op {
            GovOp::AddMember { person, role } => {
                if !author_role.is_owner() {
                    return Err(GovRefusal::NotOwner);
                }
                validate_ed25519_public(&person.0).map_err(|_| GovRefusal::InvalidKey)?;
                if self.members.contains_key(person) {
                    return Err(GovRefusal::AlreadyMember);
                }
                if self.members.len() >= MAX_SEEN_DEVICES {
                    return Err(GovRefusal::TooManyMembers);
                }
                self.members.insert(*person, *role);
                delta.members.insert(*person, Some(*role));
            }
            GovOp::SetRole { person, role } => {
                if !author_role.is_owner() {
                    return Err(GovRefusal::NotOwner);
                }
                let old_role = self
                    .members
                    .get(person)
                    .copied()
                    .ok_or(GovRefusal::UnknownMember)?;
                if old_role.is_owner() && !role.is_owner() && self.owner_count() <= 1 {
                    return Err(GovRefusal::LastOwner);
                }
                self.members.insert(*person, *role);
                delta.members.insert(*person, Some(*role));
            }
            GovOp::RemoveMember { person, new_tag } => {
                if !author_role.is_owner() {
                    return Err(GovRefusal::NotOwner);
                }
                let old_role = self
                    .members
                    .get(person)
                    .copied()
                    .ok_or(GovRefusal::UnknownMember)?;
                let new_epoch = self.epoch.checked_add(1).ok_or(GovRefusal::LastEpoch)?;
                if old_role.is_owner() && self.owner_count() <= 1 {
                    return Err(GovRefusal::LastOwner);
                }
                if (self.devices.get(&self.home)).is_some_and(|home| home.person == *person) {
                    return Err(GovRefusal::IsHome);
                }
                self.members.remove(person);
                delta.members.insert(*person, None);
                for dev in self.devices.values_mut() {
                    if dev.person == *person && dev.active {
                        dev.active = false;
                        delta.devices.insert(dev.device, dev.clone());
                    }
                }
                self.epoch = new_epoch;
                delta.new_epoch = Some((new_epoch, *new_tag));
            }
            GovOp::AddDevice { cert } => {
                cert.verify().map_err(|_| GovRefusal::BadCert)?;
                if !self.members.contains_key(&cert.person) {
                    return Err(GovRefusal::UnknownMember);
                }
                if signed.author != cert.person && !author_role.is_owner() {
                    return Err(GovRefusal::NotAuthorized);
                }
                if self.devices.contains_key(&cert.device) {
                    return Err(GovRefusal::DeviceAlreadyKnown);
                }
                let theirs = self.devices.values().filter(|d| d.person == cert.person);
                if theirs.count() >= MAX_DEVICES_PER_PERSON
                    || self.devices.len() >= MAX_SEEN_DEVICES
                {
                    return Err(GovRefusal::TooManyDevices);
                }
                let record = DeviceRecord::from_cert(cert.clone());
                self.devices.insert(cert.device, record.clone());
                delta.devices.insert(cert.device, record);
            }
            GovOp::SetSpaceName { name } => {
                if !author_role.is_owner() {
                    return Err(GovRefusal::NotOwner);
                }
                delta.space_name = Some(name.clone());
            }
            GovOp::SetServer { server } => {
                if !author_role.is_owner() {
                    return Err(GovRefusal::NotOwner);
                }
                let mut server = server.clone();
                if let (Some(new), Some(old)) = (&mut server, &self.server)
                    && new.is_same(old)
                {
                    // Only the addresses are new. Whoever has entered them may not have known the last key.
                    (new.signers).clone_from(&old.signers);
                    new.copies.clone_from(&old.copies);
                }
                self.server.clone_from(&server);
                delta.server = Some(server);
            }
            GovOp::SetSigners { base, next, copies } => {
                if !author_role.is_owner() {
                    return Err(GovRefusal::NotOwner);
                }
                let server = self.server.as_mut().filter(|it| it.signer() == *base);
                // Otherwise another owner was faster, or the server is gone.
                if let Some(server) = server {
                    match next {
                        Some(next) if server.signers.len() < MAX_SIGNERS => {
                            server.signers.push(*next);
                            server.copies.clone_from(copies);
                        }
                        Some(_) => {}
                        None => {
                            for (person, copy) in copies {
                                if server.copies.len() < MAX_COPIES {
                                    server.copies.entry(*person).or_insert(*copy);
                                }
                            }
                        }
                    }
                    delta.server = Some(self.server.clone());
                }
            }
            GovOp::RemoveDevice {
                person,
                device,
                new_tag,
            } => {
                if signed.author != *person && !author_role.is_owner() {
                    return Err(GovRefusal::NotAuthorized);
                }
                if *device == self.home {
                    return Err(GovRefusal::IsHome);
                }
                let new_epoch = self.epoch.checked_add(1).ok_or(GovRefusal::LastEpoch)?;
                let dev = self
                    .devices
                    .get_mut(device)
                    .ok_or(GovRefusal::UnknownOrInactiveDevice)?;
                if dev.person != *person || !dev.active {
                    return Err(GovRefusal::UnknownOrInactiveDevice);
                }
                dev.active = false;
                delta.devices.insert(*device, dev.clone());
                self.epoch = new_epoch;
                delta.new_epoch = Some((new_epoch, *new_tag));
            }
        }
        Ok(delta)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crypto::DeviceSecret;
    use crate::server::example;
    use crate::test_tables::{insert, schema};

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
    fn signed_gov_ops_and_log_payload_are_strictly_canonical() {
        let owner = PersonSecret::from_seed([1; 32]);
        let dev = DeviceSecret::from_seed([2; 32]);
        let bob = PersonSecret::from_seed([3; 32]);
        let bob_dev = DeviceSecret::from_seed([4; 32]);
        let cert = DeviceCert::for_device(&bob, &bob_dev);

        let ops = [
            GovOp::AddMember {
                person: bob.public(),
                role: Role::Writer,
            },
            GovOp::SetRole {
                person: bob.public(),
                role: Role::Reader,
            },
            GovOp::RemoveMember {
                person: bob.public(),
                new_tag: SpaceTag([2; 32]),
            },
            GovOp::AddDevice { cert },
            GovOp::RemoveDevice {
                person: bob.public(),
                device: bob_dev.public(),
                new_tag: SpaceTag([3; 32]),
            },
            GovOp::SetServer { server: None },
            GovOp::SetServer {
                server: Some(example(&[owner.public(), bob.public()], [9; 32])),
            },
            GovOp::SetSigners {
                base: [7; 32],
                next: None,
                copies: BTreeMap::new(),
            },
            GovOp::SetSigners {
                base: [7; 32],
                next: Some(SignerLink {
                    key: [8; 32],
                    sig: Signature([6; 64]),
                }),
                copies: example(&[owner.public(), bob.public()], [9; 32]).copies,
            },
        ];

        let schema = schema();
        for (i, op) in ops.into_iter().enumerate() {
            let signed = SignedGovOp::sign(7, &owner, dev.public(), i as u64 + 1, op);
            assert!(signed.verify().is_ok());
            assert_strictly_canonical(&signed, SignedGovOp::encode, SignedGovOp::decode);

            let payload = LogPayload::Governance(Box::new(signed));
            assert_strictly_canonical(&payload, LogPayload::encode, |b| {
                LogPayload::decode(&schema, b)
            });
        }

        let data = LogPayload::Data(Change::new(&schema, vec![insert(1, "hi")]).unwrap());
        assert_strictly_canonical(&data, LogPayload::encode, |b| {
            LogPayload::decode(&schema, b)
        });
    }

    /// A device has the same key in all spaces of its person, so others learn it. Mallory, who may only
    /// read here, says that Bob's device is hers. It would stay so for good, and Bob could not come.
    #[test]
    fn nobody_can_claim_the_device_of_somebody_else() {
        let person = |seed| PersonSecret::from_seed([seed; 32]);
        let device = |seed| DeviceSecret::from_seed([seed; 32]);
        let (owner, mallory, bob) = (person(1), person(2), person(3));
        let (home, hers, his) = (device(11), device(12), device(13));
        let certified = |person, device| {
            let cert = DeviceCert::for_device(person, device);
            (device.public(), DeviceRecord::from_cert(cert))
        };
        let mut state = SpaceMembers::new(
            7,
            home.public(),
            1,
            BTreeMap::from([
                (owner.public(), Role::Owner),
                (mallory.public(), Role::Reader),
            ]),
            BTreeMap::from([certified(&owner, &home), certified(&mallory, &hers)]),
        );
        // She has only her own keys, and everything that Bob has ever signed elsewhere.
        let real = DeviceCert::for_device(&bob, &his);
        let own = DeviceCert::sign(&mallory, &hers, real.x25519);
        for sig_by_device in [own.sig_by_device, real.sig_by_device, real.sig_by_person] {
            let mut cert = own.clone();
            cert.device = his.public();
            cert.sig_by_device = sig_by_device;
            cert.sig_by_person = mallory.sign(
                crate::crypto::DOMAIN_DEVICE_CERT,
                &[cert.person.0, cert.device.0, cert.x25519.0].concat(),
            );
            let claim = SignedGovOp::sign(7, &mallory, hers.public(), 1, GovOp::AddDevice { cert });
            let refused = state.apply_gov(hers.public(), 1, &claim);
            assert_eq!(refused, Err(GovRefusal::BadCert));
        }

        let person = bob.public();
        let role = Role::Writer;
        let ops = [
            GovOp::AddMember { person, role },
            GovOp::AddDevice { cert: real },
        ];
        for (number, op) in (1..).zip(ops) {
            let op = SignedGovOp::sign(7, &owner, home.public(), number, op);
            state.apply_gov(home.public(), number, &op).unwrap();
        }
        assert!(state.can_write(his.public()));
    }

    /// Who can sign for the server follows from the order of the decisions, and from nothing else.
    #[test]
    fn only_the_last_key_can_be_replaced() {
        let (owner, bob, eva) = (person(1), person(2), person(3));
        let [home, his] = [11, 12].map(|seed| DeviceSecret::from_seed([seed; 32]));
        let certified = |person, device| {
            let cert = DeviceCert::for_device(person, device);
            (device.public(), DeviceRecord::from_cert(cert))
        };
        let roles = [(owner.public(), Role::Owner), (bob.public(), Role::Writer)];
        let devices = [certified(&owner, &home), certified(&bob, &his)];
        let mut state = SpaceMembers::new(7, home.public(), 1, roles.into(), devices.into());
        let mut number = 0;
        let mut decide = |state: &mut SpaceMembers, person: &PersonSecret, op| {
            number += 1;
            let device = match person.public() == owner.public() {
                true => home.public(),
                false => his.public(),
            };
            let op = SignedGovOp::sign(7, person, device, number, op);
            state.apply_gov(device, number, &op)
        };
        let first = example(&[owner.public()], [1; 32]);
        let link = |seed: u8| SignerLink {
            key: [seed; 32],
            sig: Signature([seed; 64]),
        };
        let copies = |of: &[&PersonSecret], seed| {
            let of: Vec<_> = of.iter().map(|person| person.public()).collect();
            example(&of, [seed; 32]).copies
        };
        let signers = |base, next, copies| GovOp::SetSigners { base, next, copies };
        let (base, all) = (first.signer(), copies(&[&owner, &bob], 1));

        // Without a server, nothing happens.
        let op = signers(base, None, all.clone());
        let delta = decide(&mut state, &owner, op.clone()).unwrap();
        assert_eq!(delta, GovDelta::default());

        let server = Some(first.clone());
        decide(&mut state, &owner, GovOp::SetServer { server }).unwrap();
        assert_eq!(
            decide(&mut state, &bob, op.clone()),
            Err(GovRefusal::NotOwner)
        );
        // Whoever has a copy keeps it.
        let other = copies(&[&owner], 9);
        decide(&mut state, &owner, signers(base, None, other)).unwrap();
        assert_eq!(state.server, Some(first.clone()));
        let delta = decide(&mut state, &owner, op.clone()).unwrap();
        assert_eq!(delta.server, Some(state.server.clone()));
        assert_eq!(state.server.as_ref().unwrap().copies, all);

        // Two replace the same key. The first one has done it, and the old key gets no more copies.
        let new = copies(&[&owner], 2);
        decide(
            &mut state,
            &owner,
            signers(base, Some(link(2)), new.clone()),
        )
        .unwrap();
        let late = [signers(base, Some(link(3)), all.clone()), op];
        for late in late {
            let delta = decide(&mut state, &owner, late).unwrap();
            assert_eq!(delta, GovDelta::default());
        }
        let server = state.server.clone().unwrap();
        assert_eq!((server.signer(), &server.copies), ([2; 32], &new));

        // Somebody who has not heard of it enters other addresses.
        let moved = Server {
            addresses: vec!["192.0.2.9:1".into()],
            ..first.clone()
        };
        let server = Some(moved.clone());
        decide(&mut state, &owner, GovOp::SetServer { server }).unwrap();
        let now = state.server.clone().unwrap();
        assert_eq!((now.addresses, now.copies), (moved.addresses, new.clone()));
        assert_eq!(now.signers.len(), 2);

        // The server knows only so many.
        for seed in 3..=MAX_SIGNERS as u8 + 1 {
            let base = state.server.as_ref().unwrap().signer();
            let all = copies(&[&owner, &eva], 7);
            decide(&mut state, &owner, signers(base, Some(link(seed)), all)).unwrap();
        }
        let last = state.server.clone().unwrap();
        assert!(last.signers.len() == MAX_SIGNERS && last.signer() == [MAX_SIGNERS as u8; 32]);
        assert!(last.is_valid());
    }

    fn person(seed: u8) -> PersonSecret {
        PersonSecret::from_seed([seed; 32])
    }

    #[test]
    fn governance_rules_enforce_roles_last_owner_and_self_device_management() {
        let owner = PersonSecret::from_seed([1; 32]);
        let owner_dev = DeviceSecret::from_seed([2; 32]);
        let owner_cert = DeviceCert::for_device(&owner, &owner_dev);

        let bob = PersonSecret::from_seed([3; 32]);
        let bob_dev1 = DeviceSecret::from_seed([4; 32]);
        let bob_dev2 = DeviceSecret::from_seed([5; 32]);
        let carol = PersonSecret::from_seed([6; 32]);

        let mut state = SpaceMembers::new(
            7,
            owner_dev.public(),
            1,
            BTreeMap::from([(owner.public(), Role::Owner)]),
            BTreeMap::from([(owner_dev.public(), DeviceRecord::from_cert(owner_cert))]),
        );

        // Cannot demote or remove the last owner.
        let demote_last = SignedGovOp::sign(
            7,
            &owner,
            owner_dev.public(),
            1,
            GovOp::SetRole {
                person: owner.public(),
                role: Role::Writer,
            },
        );
        assert_eq!(
            state.apply_gov(owner_dev.public(), 1, &demote_last),
            Err(GovRefusal::LastOwner)
        );
        let remove_last = SignedGovOp::sign(
            7,
            &owner,
            owner_dev.public(),
            1,
            GovOp::RemoveMember {
                person: owner.public(),
                new_tag: SpaceTag([2; 32]),
            },
        );
        assert_eq!(
            state.apply_gov(owner_dev.public(), 1, &remove_last),
            Err(GovRefusal::LastOwner)
        );

        // Owner adds Bob as Writer and certifies Bob's first device.
        let add_bob = SignedGovOp::sign(
            7,
            &owner,
            owner_dev.public(),
            1,
            GovOp::AddMember {
                person: bob.public(),
                role: Role::Writer,
            },
        );
        state.apply_gov(owner_dev.public(), 1, &add_bob).unwrap();

        let add_bob_dev1 = SignedGovOp::sign(
            7,
            &owner,
            owner_dev.public(),
            2,
            GovOp::AddDevice {
                cert: DeviceCert::for_device(&bob, &bob_dev1),
            },
        );
        state
            .apply_gov(owner_dev.public(), 2, &add_bob_dev1)
            .unwrap();
        assert!(state.can_write(bob_dev1.public()));

        // Writer (non-owner) cannot add Carol or change roles or remove members.
        let bob_add_carol = SignedGovOp::sign(
            7,
            &bob,
            bob_dev1.public(),
            1,
            GovOp::AddMember {
                person: carol.public(),
                role: Role::Reader,
            },
        );
        assert_eq!(
            state.apply_gov(bob_dev1.public(), 1, &bob_add_carol),
            Err(GovRefusal::NotOwner)
        );

        // Bob (even as non-owner) CAN add and revoke his own second device without an owner!
        let bob_add_dev2 = SignedGovOp::sign(
            7,
            &bob,
            bob_dev1.public(),
            1,
            GovOp::AddDevice {
                cert: DeviceCert::for_device(&bob, &bob_dev2),
            },
        );
        state
            .apply_gov(bob_dev1.public(), 1, &bob_add_dev2)
            .unwrap();
        assert!(state.can_write(bob_dev2.public()));

        let bob_revoke_dev2 = SignedGovOp::sign(
            7,
            &bob,
            bob_dev1.public(),
            2,
            GovOp::RemoveDevice {
                person: bob.public(),
                device: bob_dev2.public(),
                new_tag: SpaceTag([2; 32]),
            },
        );
        state
            .apply_gov(bob_dev1.public(), 2, &bob_revoke_dev2)
            .unwrap();
        assert_eq!(state.epoch, 2);
        assert!(!state.is_active_device(bob_dev2.public()));

        // Revoked device cannot be re-added.
        let readd = SignedGovOp::sign(
            7,
            &bob,
            bob_dev1.public(),
            3,
            GovOp::AddDevice {
                cert: DeviceCert::for_device(&bob, &bob_dev2),
            },
        );
        assert_eq!(
            state.apply_gov(bob_dev1.public(), 3, &readd),
            Err(GovRefusal::DeviceAlreadyKnown)
        );

        // Replaying an owner's signed op at a different device_number fails binding check.
        assert_eq!(
            state.apply_gov(owner_dev.public(), 99, &add_bob),
            Err(GovRefusal::BindingMismatch)
        );

        // Owner demotes Bob to Reader -> Bob can no longer write, still active.
        let demote_bob = SignedGovOp::sign(
            7,
            &owner,
            owner_dev.public(),
            3,
            GovOp::SetRole {
                person: bob.public(),
                role: Role::Reader,
            },
        );
        state.apply_gov(owner_dev.public(), 3, &demote_bob).unwrap();
        assert_eq!(state.device_role(bob_dev1.public()), Some(Role::Reader));
        assert!(!state.can_write(bob_dev1.public()));

        // Owner removes Bob -> epoch advances to 3, bob_dev1 deactivated.
        let remove_bob = SignedGovOp::sign(
            7,
            &owner,
            owner_dev.public(),
            4,
            GovOp::RemoveMember {
                person: bob.public(),
                new_tag: SpaceTag([3; 32]),
            },
        );
        state.apply_gov(owner_dev.public(), 4, &remove_bob).unwrap();
        assert_eq!(state.epoch, 3);
        assert!(!state.is_active_device(bob_dev1.public()));
    }

    /// Everybody has to be able to say what it has of each device.
    #[test]
    fn a_space_has_a_limit_for_devices_and_members() {
        let (owner, bob) = (
            PersonSecret::from_seed([1; 32]),
            PersonSecret::from_seed([2; 32]),
        );
        let device = |person: &PersonSecret, number: u64| {
            let mut seed = [0; 32];
            seed[..8].copy_from_slice(&number.to_le_bytes());
            let secret = DeviceSecret::from_seed(seed);
            DeviceRecord::from_cert(DeviceCert::for_device(person, &secret))
        };
        let (home, laptop) = (device(&owner, 1), device(&bob, 2));
        let mut state = SpaceMembers::new(
            7,
            home.device,
            1,
            BTreeMap::from([(owner.public(), Role::Owner), (bob.public(), Role::Writer)]),
            [&home, &laptop].map(|d| (d.device, d.clone())).into(),
        );
        let mut number = 0;
        let mut apply = |state: &mut SpaceMembers, op| {
            number += 1;
            let signed = SignedGovOp::sign(7, &bob, laptop.device, number, op);
            state.apply_gov(laptop.device, number, &signed).map(drop)
        };
        let add = |device: &DeviceRecord| GovOp::AddDevice {
            cert: device.cert.clone(),
        };
        for n in 0..MAX_DEVICES_PER_PERSON as u64 - 1 {
            let new = device(&bob, 100 + n);
            assert_eq!(apply(&mut state, add(&new)), Ok(()));
            // Removing them does not help.
            let remove = GovOp::RemoveDevice {
                person: bob.public(),
                device: new.device,
                new_tag: SpaceTag([n as u8; 32]),
            };
            assert_eq!(apply(&mut state, remove), Ok(()));
        }
        let one_more = device(&bob, 99);
        let refused = Err(GovRefusal::TooManyDevices);
        assert_eq!(apply(&mut state, add(&one_more)), refused);

        let sign = |op| SignedGovOp::sign(7, &owner, home.device, 1, op);
        let own = sign(add(&device(&owner, 98)));
        let mut full = state.clone();
        assert!(state.apply_gov(home.device, 1, &own).is_ok());
        let others = (0..).map(|n| (DeviceKey::from_u64_id(n), device(&bob, 97)));
        let missing = MAX_SEEN_DEVICES - full.devices.len();
        full.devices.extend(others.take(missing));
        assert_eq!(full.devices.len(), MAX_SEEN_DEVICES);
        assert_eq!(full.apply_gov(home.device, 1, &own).map(drop), refused);

        let carol = sign(GovOp::AddMember {
            person: PersonSecret::from_seed([3; 32]).public(),
            role: Role::Reader,
        });
        let person = |n: u64| {
            let mut key = [9; 32];
            key[..8].copy_from_slice(&n.to_le_bytes());
            (PersonKey(key), Role::Reader)
        };
        let missing = MAX_SEEN_DEVICES as u64 - 2;
        full.members.extend((0..missing).map(person));
        let refused = Err(GovRefusal::TooManyMembers);
        assert_eq!(full.apply_gov(home.device, 1, &carol).map(drop), refused);
    }
}
