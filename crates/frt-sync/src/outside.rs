//! Spaces that a device does not have: those that it is about to join, and those that it has left.
//!
//! There is no [`Session`](crate::exchange::Session) for them. All that is known is one record in
//! `frt_outside`, which survives a restart:
//!
//! - **Joining:** the invitation. The device asks the one that has invited it, again on each new
//!   connection, until that one has its [`Contact`]. Before that, it would be a stranger there after
//!   every interruption, also when it has the space already.
//! - **Leaving:** the signed request, and who can carry it out. The rows are deleted meanwhile. The
//!   record goes when somebody has said that the device was removed.
//! - **Deleting:** somebody else had removed the device, and the user does not need the copy anymore.

use std::collections::BTreeSet;

use crate::change::{Malformed, Reader, Writer};
use crate::contact::Contact;
use crate::crypto::{DeviceKey, PersonKey};
use crate::governance::SpaceMembers;
use crate::identity::Invitation;
use crate::message::{LeaveRequest, RemovedNotice};

/// So many devices are asked at most.
pub const MAX_HELPERS: usize = 64;
const MAX_OWNERS: usize = 1_024;

const JOINING: u8 = 0;
const LEAVING: u8 = 1;
const DELETING: u8 = 2;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outside {
    Joining(Box<Invitation>),
    Leaving(Box<Leaving>),
    /// The rows are being deleted, and nobody has to know.
    Deleting,
}

/// What is left of a space after leaving it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Leaving {
    pub request: LeaveRequest,
    /// Whose word counts that the device was removed.
    pub owners: BTreeSet<PersonKey>,
    /// The devices that can remove it, at most [`MAX_HELPERS`]. Without an invitation, at least one.
    pub helpers: Vec<Contact>,
    /// With which this device has joined, if the one that has sent it may not know yet how to
    /// recognize this one. Then it first has to hear it once more.
    pub invitation: Option<Invitation>,
}

/// Why a device cannot leave a space.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CannotLeave {
    /// The home decides the order of all changes. It has to move first.
    IsHome,
    /// Nobody else may remove the device.
    NobodyCan,
    /// Somebody may, but this device does not know yet how to reach them.
    NobodyKnown,
}

impl Leaving {
    /// `request` is signed by the person of the device. `contacts` are all that are known.
    pub fn new(
        request: LeaveRequest,
        members: &SpaceMembers,
        contacts: impl IntoIterator<Item = Contact>,
        invitation: Option<Invitation>,
    ) -> Result<Self, CannotLeave> {
        if members.home == request.device {
            return Err(CannotLeave::IsHome);
        }
        let can_help = |device: DeviceKey| {
            device != request.device
                && members.is_active_device(device)
                && members.devices.get(&device).is_some_and(|record| {
                    record.person == request.person || members.is_owner_person(record.person)
                })
        };
        if !members.devices.keys().any(|&device| can_help(device)) {
            return Err(CannotLeave::NobodyCan);
        }
        let contacts = contacts.into_iter();
        let mut helpers: Vec<_> = contacts.filter(|c| can_help(c.device())).collect();
        if helpers.is_empty() && invitation.is_none() {
            return Err(CannotLeave::NobodyKnown);
        }
        // The numbers are times, so these were seen last.
        helpers.sort_by_key(|contact| std::cmp::Reverse(contact.number));
        helpers.truncate(MAX_HELPERS);
        let owners = members.members.iter();
        let owners = owners.filter(|(_, role)| role.is_owner()).map(|(&p, _)| p);
        Ok(Self {
            owners: owners.take(MAX_OWNERS).collect(),
            request,
            helpers,
            invitation,
        })
    }

    /// Whether this notice is the end of it.
    pub fn is_done_by(&self, notice: &RemovedNotice) -> bool {
        let may = notice.by == self.request.person || self.owners.contains(&notice.by);
        may && self.is_about_this(notice)
    }

    /// The same if `from` has passed it on. A new owner can have decided it, of whom this device has
    /// never heard, and it would go on asking forever. So it believes those that could remove it
    /// themselves. A member that wants to stay needs more, because it would lose its rows. Here they
    /// are gone already.
    pub fn is_done_through(&self, from: DeviceKey, notice: &RemovedNotice) -> bool {
        let host = self.invitation.as_ref().map(|i| i.owner_device);
        let can_help = host == Some(from) || self.helpers.iter().any(|c| c.device() == from);
        self.is_done_by(notice) || (can_help && self.is_about_this(notice))
    }

    fn is_about_this(&self, notice: &RemovedNotice) -> bool {
        notice.space == self.request.space
            && notice.device == self.request.device
            && notice.verify().is_ok()
    }
}

impl Outside {
    pub fn encode(&self) -> Result<Vec<u8>, Malformed> {
        let mut out = Writer(Vec::new());
        match self {
            Outside::Joining(invitation) => {
                out.byte(JOINING);
                out.bytes(&invitation.encode()?);
            }
            Outside::Leaving(leaving) => {
                out.byte(LEAVING);
                leaving.request.write_to(&mut out);
                out.length(leaving.owners.len());
                for owner in &leaving.owners {
                    out.bytes(&owner.0);
                }
                out.length(leaving.helpers.len());
                for contact in &leaving.helpers {
                    out.blob(&contact.encode());
                }
                out.byte(leaving.invitation.is_some().into());
                if let Some(invitation) = &leaving.invitation {
                    out.bytes(&invitation.encode()?);
                }
            }
            Outside::Deleting => out.byte(DELETING),
        }
        Ok(out.0)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, Malformed> {
        let mut input = Reader(bytes);
        match input.byte()? {
            JOINING => Ok(Outside::Joining(Box::new(Invitation::decode(input.0)?))),
            LEAVING => {
                let request = LeaveRequest::read_from(&mut input)?;
                let count = input.length()?;
                if count > MAX_OWNERS {
                    return Err(Malformed::WrongCount(count));
                }
                let mut owners = BTreeSet::new();
                for _ in 0..count {
                    let owner = PersonKey(input.array()?);
                    if owners.last().is_some_and(|last| *last >= owner) {
                        return Err(Malformed::WrongCount(count));
                    }
                    owners.insert(owner);
                }
                let count = input.length()?;
                if count > MAX_HELPERS {
                    return Err(Malformed::WrongCount(count));
                }
                let helpers = (0..count).map(|_| Contact::decode(input.blob()?));
                let helpers = helpers.collect::<Result<_, _>>()?;
                let invitation = match input.byte()? {
                    0 if count == 0 => return Err(Malformed::WrongCount(count)),
                    0 => input.end().map(|()| None)?,
                    1 => Some(Invitation::decode(input.0)?),
                    other => return Err(Malformed::UnknownCase(other.into())),
                };
                Ok(Outside::Leaving(Box::new(Leaving {
                    request,
                    owners,
                    helpers,
                    invitation,
                })))
            }
            DELETING => input.end().map(|()| Outside::Deleting),
            other => Err(Malformed::UnknownCase(other.into())),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::crypto::{ConnectionSecret, DeviceSecret, PersonSecret};
    use crate::governance::{DeviceRecord, Role};
    use crate::identity::{DeviceCert, assert_strictly_canonical, invitation};

    fn person(number: u8) -> PersonSecret {
        PersonSecret::from_seed([number; 32])
    }

    fn device(number: u8) -> DeviceSecret {
        DeviceSecret::from_seed([number; 32])
    }

    fn contact(number: u8) -> Contact {
        let connection = ConnectionSecret::from_seed([number; 32]).public();
        Contact::sign(&device(number), connection, vec![], number.into()).unwrap()
    }

    /// Persons with a role, and devices with their person. The first device is the home.
    fn members(roles: &[(u8, Role)], devices: &[(u8, u8)]) -> SpaceMembers {
        let record = |&(number, of): &(u8, u8)| {
            let cert = DeviceCert::for_device(&person(of), &device(number));
            (device(number).public(), DeviceRecord::from_cert(cert))
        };
        let roles = roles
            .iter()
            .map(|&(number, role)| (person(number).public(), role));
        SpaceMembers::new(
            7,
            device(devices[0].0).public(),
            1,
            roles.collect(),
            devices.iter().map(record).collect::<BTreeMap<_, _>>(),
        )
    }

    #[test]
    fn only_devices_that_may_remove_it_are_asked() {
        let roles = [(1, Role::Owner), (2, Role::Writer), (3, Role::Writer)];
        let members = members(&roles, &[(10, 1), (11, 1), (20, 2), (21, 2), (30, 3)]);
        let leave = |of: u8, number: u8, known: &[u8]| {
            let request = LeaveRequest::sign(&person(of), 7, device(number).public());
            Leaving::new(request, &members, known.iter().copied().map(contact), None)
        };
        let leaving = leave(2, 20, &[10, 11, 20, 21, 30]).unwrap();
        let expected = [21, 11, 10].map(contact);
        assert_eq!(leaving.helpers, expected);
        assert_eq!(leaving.owners, BTreeSet::from([person(1).public()]));
        assert_eq!(leave(1, 10, &[11]), Err(CannotLeave::IsHome));
        // The other device of the owner stays, and it is enough.
        assert!(leave(1, 11, &[10]).is_ok());
        assert_eq!(leave(3, 30, &[20]), Err(CannotLeave::NobodyKnown));
        // An invitation says how to reach somebody.
        let request = LeaveRequest::sign(&person(3), 7, device(30).public());
        let leaving_soon = Leaving::new(request, &members, [], Some(invitation())).unwrap();
        assert_eq!(leaving_soon.helpers, []);

        for (by, is_done) in [(1, true), (2, true), (3, false)] {
            let notice = RemovedNotice::sign(&person(by), 7, device(20).public());
            assert_eq!(leaving.is_done_by(&notice), is_done, "{by}");
        }
        for (space, other) in [(8, 20), (7, 21)] {
            let notice = RemovedNotice::sign(&person(1), space, device(other).public());
            assert!(!leaving.is_done_by(&notice));
        }
    }

    #[test]
    fn whoever_leaves_believes_a_new_owner_if_a_known_one_passes_it_on() {
        let roles = [(1, Role::Owner), (2, Role::Writer), (3, Role::Writer)];
        let members = members(&roles, &[(10, 1), (20, 2), (30, 3)]);
        let request = LeaveRequest::sign(&person(2), 7, device(20).public());
        let known = [10, 30].map(contact);
        let leaving = Leaving::new(request, &members, known, None).unwrap();
        let from = |number| device(number).public();
        let notice = RemovedNotice::sign(&person(4), 7, from(20));
        assert!(!leaving.is_done_by(&notice));
        assert!(leaving.is_done_through(from(10), &notice));
        // A writer could have made it up.
        assert!(!leaving.is_done_through(from(30), &notice));
        // Of a known owner, it counts from anybody.
        let known = RemovedNotice::sign(&person(1), 7, from(20));
        assert!(leaving.is_done_through(from(30), &known));
        // It has to be about this, and signed.
        for wrong in [
            RemovedNotice::sign(&person(4), 8, from(20)),
            RemovedNotice::sign(&person(4), 7, from(30)),
            RemovedNotice {
                by: person(5).public(),
                ..notice
            },
        ] {
            assert!(!leaving.is_done_through(from(10), &wrong));
        }
    }

    #[test]
    fn the_last_owner_cannot_leave() {
        let members = members(&[(1, Role::Owner), (2, Role::Writer)], &[(20, 2), (10, 1)]);
        let request = LeaveRequest::sign(&person(1), 7, device(10).public());
        let known = [contact(20)];
        assert_eq!(
            Leaving::new(request, &members, known, None),
            Err(CannotLeave::NobodyCan)
        );
    }

    #[test]
    fn records_and_requests_are_strictly_canonical() {
        let request = LeaveRequest::sign(&person(2), 7, device(20).public());
        assert!(request.verify().is_ok());
        assert_strictly_canonical(&request, LeaveRequest::encode, LeaveRequest::decode);
        let other = LeaveRequest {
            space: 8,
            ..request.clone()
        };
        assert!(other.verify().is_err());
        let leaving = Outside::Leaving(Box::new(Leaving {
            request,
            owners: [1, 3].map(|number| person(number).public()).into(),
            helpers: vec![contact(10), contact(30)],
            invitation: None,
        }));
        let Outside::Leaving(known) = &leaving else {
            unreachable!();
        };
        let unknown = Outside::Leaving(Box::new(Leaving {
            invitation: Some(invitation()),
            helpers: vec![],
            ..(**known).clone()
        }));
        let joining = Outside::Joining(Box::new(invitation()));
        for record in [leaving, unknown, joining, Outside::Deleting] {
            assert_strictly_canonical(&record, |r| r.encode().unwrap(), Outside::decode);
        }
    }
}
