//! Decisions about members and devices, as they travel between the broker and a store.
//!
//! The store never gets the key of the person. It says which number the change will have, and the
//! broker signs what the user has decided, not what the store asks for. The space belongs to the
//! database, because the user has named both.

use std::io;

use frt_sync::crypto::{DeviceKey, DeviceSecret, PersonKey, SpaceTag};
use frt_sync::decide::{Signed, Wish, admitting};
use frt_sync::governance::{GovOp, Role, SignedGovOp};
use frt_sync::identity::{DeviceCert, JoinRequest};
use frt_sync::message::RemovedNotice;
use frt_sync::names::Name;
use frt_sync::server::Server;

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
            Wish::SetSpaceName { name } => Sent::SetSpaceName {
                name: name.to_string(),
            },
            Wish::SetServer { server } => Sent::SetServer {
                server: server.as_ref().map(Server::encode),
            },
            Wish::SetSigners { .. } => Sent::SetSigners {
                op: wish.op(None).expect("it begins no epoch").encode(),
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
            Sent::SetSpaceName { name } => Wish::SetSpaceName {
                name: Name::new(&name).map_err(|err| err.to_string())?,
            },
            Sent::SetServer { server } => {
                let server = server.as_deref().map(Server::decode).transpose();
                Wish::SetServer {
                    server: server.map_err(|err| err.to_string())?,
                }
            }
            Sent::SetSigners { op } => match GovOp::decode(&op) {
                Ok(GovOp::SetSigners { base, next, copies }) => {
                    Wish::SetSigners { base, next, copies }
                }
                _ => return Err("not a key for a server".into()),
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

/// The arguments of `Decide`.
pub(crate) struct Signatures {
    pub ops: Vec<Vec<u8>>,
    pub notices: Vec<Vec<u8>>,
}

/// Sign what the user has decided about `space`, for the database with this device key.
pub(crate) fn sign(
    person: &Person,
    device: &DeviceSecret,
    space: u64,
    wish: &Wish,
    missing: &Missing,
) -> io::Result<Signatures> {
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
    Ok(Signatures {
        ops: vec![op.encode()],
        notices: notices.collect(),
    })
}

/// Sign that a device joins, because the user has invited somebody with this role. The store says
/// only the number of the first change, and whether the person is new. `None` if it says that an own
/// device brings a new member.
pub(crate) fn admit(
    person: &Person,
    device: &DeviceSecret,
    request: &JoinRequest,
    role: Option<Role>,
    number: u64,
    adds_member: bool,
) -> Option<Signatures> {
    let ops = admitting(&request.cert, role, adds_member)?.into_iter();
    let ops = ops.zip(number..).map(|(op, number)| {
        let op = person.decide(request.space, device.public(), number, op);
        op.encode()
    });
    Some(Signatures {
        ops: ops.collect(),
        notices: vec![],
    })
}

/// The other end of it, in the store.
pub(crate) fn signed(ops: &[Vec<u8>], notices: &[Vec<u8>]) -> Result<Signed, String> {
    let ops = ops.iter().map(|op| SignedGovOp::decode(op));
    let notices = notices.iter().map(|notice| RemovedNotice::decode(notice));
    Ok(Signed {
        ops: (ops.collect::<Result<_, _>>()).map_err(|err| err.to_string())?,
        removed: notices
            .collect::<Result<_, _>>()
            .map_err(|err| err.to_string())?,
    })
}
