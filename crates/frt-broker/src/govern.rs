//! Decisions about members and devices, as they travel between the broker and a store.
//!
//! The store never gets the key of the person. It says which number the change will have, and the
//! broker signs what the user has decided, not what the store asks for. The space belongs to the
//! database, because the user has named both.

use std::io;

use frt_sync::crypto::{DeviceKey, DeviceSecret, PersonKey, SpaceTag};
use frt_sync::decide::{Signed, Wish};
use frt_sync::governance::{Role, SignedGovOp};
use frt_sync::identity::DeviceCert;
use frt_sync::message::RemovedNotice;

use crate::person::Person;
use crate::proto::Wish as Sent;

/// A person has no more devices than this in a space. A store that was taken over could otherwise
/// keep the broker busy with signatures.
const MAX_REMOVED: usize = 1_024;

impl From<&Wish> for Sent {
    fn from(wish: &Wish) -> Self {
        match wish {
            Wish::AddMember { person, role } => Sent::AddMember {
                person: person.0.to_vec(),
                role: role.as_u16() as u8,
            },
            Wish::SetRole { person, role } => Sent::SetRole {
                person: person.0.to_vec(),
                role: role.as_u16() as u8,
            },
            Wish::RemoveMember { person } => Sent::RemoveMember {
                person: person.0.to_vec(),
            },
            Wish::AddDevice { cert } => Sent::AddDevice {
                cert: cert.encode(),
            },
            Wish::RemoveDevice { person, device } => Sent::RemoveDevice {
                person: person.0.to_vec(),
                device: device.0.to_vec(),
            },
        }
    }
}

fn key(bytes: &[u8]) -> Result<[u8; 32], String> {
    bytes.try_into().map_err(|_| "not a key".into())
}

fn role(number: u8) -> Result<Role, String> {
    Role::from_u16(number.into()).ok_or_else(|| "unknown role".into())
}

impl TryFrom<Sent> for Wish {
    type Error = String;

    fn try_from(sent: Sent) -> Result<Self, String> {
        let person = |bytes: &[u8]| key(bytes).map(PersonKey);
        Ok(match sent {
            Sent::AddMember {
                person: who,
                role: may,
            } => Wish::AddMember {
                person: person(&who)?,
                role: role(may)?,
            },
            Sent::SetRole {
                person: who,
                role: may,
            } => Wish::SetRole {
                person: person(&who)?,
                role: role(may)?,
            },
            Sent::RemoveMember { person: who } => Wish::RemoveMember {
                person: person(&who)?,
            },
            Sent::AddDevice { cert } => Wish::AddDevice {
                cert: DeviceCert::decode(&cert).map_err(|err| err.to_string())?,
            },
            Sent::RemoveDevice {
                person: who,
                device,
            } => Wish::RemoveDevice {
                person: person(&who)?,
                device: DeviceKey(key(&device)?),
            },
        })
    }
}

/// What a store says is missing for a signature.
pub(crate) struct Missing {
    pub number: u64,
    pub new_tag: Option<Vec<u8>>,
    pub removed: Vec<Vec<u8>>,
}

/// Sign what the user has decided about `space`, for the database with this device key.
pub(crate) fn sign(
    person: &Person,
    device: &DeviceSecret,
    space: u64,
    wish: &Wish,
    missing: &Missing,
) -> io::Result<(Vec<u8>, Vec<Vec<u8>>)> {
    let wrong = |text: &str| io::Error::other(format!("the store wants a signature for {text}"));
    let new_tag = (missing.new_tag.as_deref())
        .map(|tag| tag.try_into().map(SpaceTag))
        .transpose()
        .map_err(|_| wrong("something without a tag"))?;
    let op = (wish.op(new_tag)).ok_or_else(|| wrong("something else"))?;
    if missing.removed.len() > MAX_REMOVED {
        return Err(wrong("too many devices"));
    }
    let removed: Vec<_> = (missing.removed.iter())
        .map(|device| key(device).map(DeviceKey))
        .collect::<Result<_, _>>()
        .map_err(io::Error::other)?;
    // The broker does not know which devices a person has.
    let expected = |removed: &DeviceKey| match wish {
        Wish::RemoveMember { .. } => true,
        Wish::RemoveDevice { device, .. } => device == removed,
        _ => false,
    };
    if !removed.iter().all(expected) {
        return Err(wrong("another device"));
    }
    let op = person.decide(space, device.public(), missing.number, op);
    let notices = removed
        .iter()
        .map(|&gone| person.removed(space, gone).encode());
    Ok((op.encode(), notices.collect()))
}

/// The other end of it, in the store.
pub(crate) fn signed(op: &[u8], notices: &[Vec<u8>]) -> Result<Signed, String> {
    let notices = notices.iter().map(|notice| RemovedNotice::decode(notice));
    Ok(Signed {
        ops: vec![SignedGovOp::decode(op).map_err(|err| err.to_string())?],
        removed: notices
            .collect::<Result<_, _>>()
            .map_err(|err| err.to_string())?,
    })
}
