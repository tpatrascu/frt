//! Decisions about members and devices, in three steps: a device drafts one, the person signs it,
//! and the device saves it.
//!
//! The key of the person is somewhere else than the database, and asking for a signature can take
//! long. So nothing is locked in between. If the device has given the next number to another change
//! meanwhile, the signature is useless, and all of it begins again.

use std::collections::BTreeMap;

use crate::crypto::{
    CryptoError, DeviceKey, EpochKey, PersonKey, PersonSecret, SpaceTag, X25519Public, space_tag,
};
use crate::envelope::EpochKeyPackage;
use crate::errors::{Error, Result};
use crate::exchange::{Outgoing, Session};
use crate::governance::{GovOp, Role, SignedGovOp};
use crate::identity::{DeviceCert, JoinRequest};
use crate::message::{JoinResponse, JoinStatus, RemovedNotice};
use crate::names::{Name, PersonCard};
use crate::ordered::Rotation;
use crate::server::{Copies, Server, SignerKey, SignerLink};
use crate::tx::{InviteRecord, Tx};

/// Everything that a person signs for a space. There is deliberately nothing for bytes of somebody
/// else.
pub trait Signer {
    fn person(&self) -> PersonKey;

    /// It counts only as the change with this number of this device.
    fn decide(&self, space: u64, device: DeviceKey, number: u64, op: GovOp) -> SignedGovOp;

    /// Tell a device that it was removed.
    fn removed(&self, space: u64, device: DeviceKey) -> RemovedNotice;

    /// Give the key of an epoch to a device that joins.
    fn key_package(
        &self,
        space: u64,
        epoch: u64,
        key: &EpochKey,
        device: DeviceKey,
        x25519: X25519Public,
    ) -> std::result::Result<EpochKeyPackage, CryptoError>;
}

impl Signer for PersonSecret {
    fn person(&self) -> PersonKey {
        self.public()
    }

    fn decide(&self, space: u64, device: DeviceKey, number: u64, op: GovOp) -> SignedGovOp {
        SignedGovOp::sign(space, self, device, number, op)
    }

    fn removed(&self, space: u64, device: DeviceKey) -> RemovedNotice {
        RemovedNotice::sign(self, space, device)
    }

    fn key_package(
        &self,
        space: u64,
        epoch: u64,
        key: &EpochKey,
        device: DeviceKey,
        x25519: X25519Public,
    ) -> std::result::Result<EpochKeyPackage, CryptoError> {
        EpochKeyPackage::seal(space, epoch, key, self, device, x25519)
    }
}

/// What a person can decide about a space.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Wish {
    AddMember {
        person: PersonKey,
        role: Role,
    },
    SetRole {
        person: PersonKey,
        role: Role,
    },
    /// With all devices. A new epoch begins.
    RemoveMember {
        person: PersonKey,
    },
    AddDevice {
        cert: DeviceCert,
    },
    /// A new epoch begins.
    RemoveDevice {
        person: PersonKey,
        device: DeviceKey,
    },
    SetSpaceName {
        name: Name,
    },
    SetServer {
        server: Option<Server>,
    },
    /// See [`GovOp::SetSigners`]. No user decides this. It follows from who is an owner, see
    /// [`Session::signers_due`].
    SetSigners {
        base: SignerKey,
        next: Option<SignerLink>,
        copies: Copies,
    },
}

impl Wish {
    /// What the person signs. A removal needs the `space_tag` of the epoch that it begins, and
    /// nothing else has one.
    pub fn op(&self, new_tag: Option<SpaceTag>) -> Option<GovOp> {
        Some(match (self, new_tag) {
            (&Wish::AddMember { person, role }, None) => GovOp::AddMember { person, role },
            (&Wish::SetRole { person, role }, None) => GovOp::SetRole { person, role },
            (Wish::AddDevice { cert }, None) => GovOp::AddDevice { cert: cert.clone() },
            (Wish::SetSpaceName { name }, None) => GovOp::SetSpaceName { name: name.clone() },
            (Wish::SetServer { server }, None) => GovOp::SetServer {
                server: server.clone(),
            },
            (Wish::SetSigners { base, next, copies }, None) => GovOp::SetSigners {
                base: *base,
                next: *next,
                copies: copies.clone(),
            },
            (&Wish::RemoveMember { person }, Some(new_tag)) => {
                GovOp::RemoveMember { person, new_tag }
            }
            (&Wish::RemoveDevice { person, device }, Some(new_tag)) => GovOp::RemoveDevice {
                person,
                device,
                new_tag,
            },
            _ => return None,
        })
    }
}

/// A decision that nobody has signed yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Draft {
    pub space: u64,
    /// Which device will save it.
    pub device: DeviceKey,
    /// The number of the first of `ops`. The others follow.
    pub number: u64,
    pub ops: Vec<GovOp>,
    /// The devices that are told that they were removed.
    pub removed: Vec<DeviceKey>,
    /// Of the epoch that begins. It never leaves the device in this way.
    key: Option<EpochKey>,
    /// The invitation that is used up with it.
    invite: Option<InviteRecord>,
    /// What whoever joins wants to be called.
    card: Option<PersonCard>,
}

/// The signatures for a [`Draft`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Signed {
    pub ops: Vec<SignedGovOp>,
    pub removed: Vec<RemovedNotice>,
}

/// What has become of a decision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decided {
    /// On the home it counts now. Everywhere else, the home can still refuse it.
    Saved(Vec<Outgoing>),
    /// The number was given to another change meanwhile. Nothing was saved. Begin again.
    Again,
    /// The rules do not allow it, or the signatures are for something else. Nothing was saved.
    Refused,
}

impl Draft {
    /// What `wish` means for this device now. Whether it is allowed shows only in [`Draft::save`].
    pub fn new<T: Tx>(session: &Session, tx: &T, wish: &Wish) -> Result<Self> {
        Self::with_key(session, tx, wish, None)
    }

    /// The same with a chosen key for the next epoch. Only simulations choose it, so that they can
    /// be repeated. It must be a new one each time.
    pub fn with_key<T: Tx>(
        session: &Session,
        tx: &T,
        wish: &Wish,
        key: Option<EpochKey>,
    ) -> Result<Self> {
        let (space, device) = (session.member().space, session.member().device);
        let meta = session.can_change(tx)?;
        let mut draft = Self {
            space,
            device,
            number: meta.next_number,
            ops: Vec::new(),
            removed: Vec::new(),
            key: None,
            invite: None,
            card: None,
        };
        let (person, one) = match *wish {
            Wish::RemoveMember { person } => (person, None),
            Wish::RemoveDevice { person, device } => (person, Some(device)),
            _ => {
                draft.ops.extend(wish.op(None));
                return Ok(draft);
            }
        };
        // With the own decisions that still wait for the home.
        let members = session.member().expected_members(tx, &meta)?;
        draft.removed = (members.devices.values())
            .filter(|d| d.person == person && one.is_none_or(|one| one == d.device))
            .filter(|d| members.is_active_device(d.device))
            .map(|d| d.device)
            .collect();
        if draft.removed.contains(&device) {
            // It makes the new key, so it would not be shut out.
            return Err(Error::Device("a device cannot remove itself".into()));
        }
        let key = match key {
            Some(key) => key,
            None => EpochKey::generate()
                .map_err(|err| Error::Device(format!("failed to generate new epoch key: {err}")))?,
        };
        draft.ops.extend(wish.op(Some(space_tag(&key, space))));
        draft.key = Some(key);
        Ok(draft)
    }

    /// The key of the epoch that begins with it.
    pub(crate) fn new_key(&self) -> Option<&EpochKey> {
        self.key.as_ref()
    }

    /// Let the person sign it. This needs no database.
    pub fn sign(&self, signer: &dyn Signer) -> Signed {
        let ops = (self.number..).zip(&self.ops);
        Signed {
            ops: ops
                .map(|(number, op)| signer.decide(self.space, self.device, number, op.clone()))
                .collect(),
            removed: (self.removed.iter())
                .map(|&device| signer.removed(self.space, device))
                .collect(),
        }
    }

    /// Save it with everything that belongs to it, in one transaction.
    pub fn save<T: Tx>(self, session: &mut Session, tx: &mut T, signed: Signed) -> Result<Decided> {
        if session.can_change(tx)?.next_number != self.number {
            return Ok(Decided::Again);
        }
        let same = signed.ops.iter().map(|signed| &signed.op).eq(&self.ops);
        let author = signed.ops.first().map(|op| op.author);
        let told = |notice: &RemovedNotice| {
            notice.space == self.space && Some(notice.by) == author && notice.verify().is_ok()
        };
        let devices = signed.removed.iter().map(|notice| &notice.device);
        if !same || !devices.eq(&self.removed) || !signed.removed.iter().all(told) {
            return Ok(Decided::Refused);
        }
        let (applied, mut outgoing) = match (self.key, &signed.ops[..]) {
            (Some(key), [op]) => {
                let notices = signed.removed.into_iter();
                let notices = notices.map(|notice| (notice.device, notice)).collect();
                let rotation = Rotation { key, notices };
                session.local_gov_with_rotation(tx, op, Some(rotation))?
            }
            (Some(_), _) => return Err(Error::Bug("one removal at a time".into())),
            (None, ops) => {
                let invites = self.invite.map(|invite| (invite.secret_hash, invite));
                let invites = BTreeMap::from_iter(invites);
                let (applied, _, outgoing) =
                    session.local_gov_batch_with_invites(tx, ops, invites)?;
                (applied, outgoing)
            }
        };
        if !applied {
            return Ok(Decided::Refused);
        }
        for &device in &self.removed {
            session.flood_guard_mut().forget(device);
        }
        if let Some(card) = self.card {
            // If this device crashes before, the name comes later like all others.
            outgoing.extend(session.take_cards(tx, &[card])?);
        }
        Ok(Decided::Saved(outgoing))
    }
}

/// What comes next for a device that wants to join.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Admission {
    /// Nothing more. This is the answer, which never says why a request was refused.
    Answer(Box<JoinResponse>),
    /// It only looks, and may. How many members the space has.
    Look { members: u32 },
    /// It can join. Save this, and look again.
    Admit(Box<Draft>),
    /// It is in the log. Give it the key of the current epoch, see [`KeyFor::answer`].
    Key(Box<KeyFor>),
}

/// The key of the current epoch for a device that joins.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyFor {
    epoch: u64,
    key: EpochKey,
    cert: DeviceCert,
    /// Everything but the key.
    response: JoinResponse,
}

impl KeyFor {
    /// The epoch and its key, for a signer in another process.
    pub fn key(&self) -> (u64, &EpochKey) {
        (self.epoch, &self.key)
    }

    /// The answer with a package that the signer has made elsewhere.
    pub fn with(self, package: EpochKeyPackage) -> JoinResponse {
        JoinResponse {
            key_package: Some(package),
            ..self.response
        }
    }

    pub fn answer(self, signer: &dyn Signer) -> Result<JoinResponse> {
        let (space, cert) = (self.response.space, &self.cert);
        let package = signer.key_package(space, self.epoch, &self.key, cert.device, cert.x25519);
        let package = package
            .map_err(|err| Error::Device(format!("failed to wrap epoch key for joiner: {err}")))?;
        Ok(self.with(package))
    }
}

impl Draft {
    /// For a device that joins: whether its person comes with it.
    pub fn adds_member(&self) -> bool {
        matches!(self.ops.first(), Some(GovOp::AddMember { .. }))
    }
}

/// What whoever has made an invitation decides when a device comes with it. `None` if its person would
/// be a new member without a role.
pub fn admitting(cert: &DeviceCert, role: Option<Role>, adds_member: bool) -> Option<Vec<GovOp>> {
    let person = cert.person;
    let member = match (adds_member, role) {
        (false, _) => None,
        (true, Some(role)) => Some(GovOp::AddMember { person, role }),
        (true, None) => return None,
    };
    let device = GovOp::AddDevice { cert: cert.clone() };
    Some(member.into_iter().chain([device]).collect())
}

/// Look at a one-time [`JoinRequest`] on a device of `owner`, who has made the invitation. Without a
/// role in it, only another device of the same person can come, and the person does not have to be an
/// owner.
///
/// An invitation admits at most one device even across crashes, because it is noted in the same
/// transaction as the device itself. This device can ask again, because answers get lost and the
/// home may have to confirm first. `now_secs` is the Unix time of this device, which alone decides
/// whether it is too late.
pub fn admission<T: Tx>(
    session: &Session,
    tx: &T,
    owner: PersonKey,
    request: &JoinRequest,
    now_secs: u64,
) -> Result<Admission> {
    let space = session.member().space;
    let Some(meta) = tx.meta()? else {
        return Err(Error::Device(format!("space {space} does not exist")));
    };
    if let Some(stop) = meta.stopped {
        return Err(Error::Stop(stop));
    }
    let response = |status| JoinResponse {
        space,
        status,
        home: meta.home,
        key_package: None,
        checkpoint: None,
    };
    let refused = Ok(Admission::Answer(Box::new(response(JoinStatus::Refused))));
    let own = tx.members()?.get(&owner).copied();
    let is_allowed = |role: Option<Role>| match role {
        Some(_) => own.is_some_and(Role::is_owner),
        None => own.is_some() && request.cert.person == owner,
    };
    if request.space != space {
        return refused;
    }
    // Checks certificate, signature of the device, and in constant time whether it knows the secret.
    let device = request.cert.device;
    let invites = tx.invites()?;
    let matched = (invites.values())
        .filter(|inv| inv.is_open(now_secs) || inv.used_by == Some(device))
        .find(|inv| request.verify(&inv.secret_hash).is_ok());
    let Some(&(mut invite)) = matched.filter(|invite| is_allowed(invite.role)) else {
        return refused;
    };
    // With the own decisions that the home has not confirmed yet.
    let expected = session.member().expected_members(tx, &meta)?;
    let members = expected.members.len() as u32;
    let look = Admission::Look { members };
    if invite.used_by.is_none() {
        if expected.devices.contains_key(&device) {
            return refused;
        }
        if request.is_look {
            return Ok(look);
        }
        let is_new = !expected.members.contains_key(&request.cert.person);
        let Some(ops) = admitting(&request.cert, invite.role, is_new) else {
            // The own removal is on its way.
            return refused;
        };
        invite.used_by = Some(device);
        return Ok(Admission::Admit(Box::new(Draft {
            space,
            device: session.member().device,
            number: session.can_change(tx)?.next_number,
            ops,
            removed: Vec::new(),
            key: None,
            invite: Some(invite),
            card: request.card.clone(),
        })));
    }
    if !expected.is_active_device(device) {
        // Removed since then, or the home has not accepted it.
        return refused;
    }
    if request.is_look {
        return Ok(look);
    }
    if !tx.devices()?.contains_key(&device) {
        return Ok(Admission::Answer(Box::new(response(
            JoinStatus::WaitingForHome,
        ))));
    }
    // Always the current key, since the epoch can have changed after an earlier answer.
    let epoch = meta.epoch;
    let Some(record) = tx.epochs()?.remove(&epoch) else {
        // The entry with the new epoch is here, and its key is still on the way.
        return Ok(Admission::Answer(Box::new(response(
            JoinStatus::WaitingForHome,
        ))));
    };
    Ok(Admission::Key(Box::new(KeyFor {
        epoch,
        key: record.key,
        cert: request.cert.clone(),
        response: JoinResponse {
            checkpoint: meta.checkpoint,
            ..response(JoinStatus::Accepted)
        },
    })))
}
