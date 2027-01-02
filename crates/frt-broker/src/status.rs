//! Spaces, people and invitations in the words of the UI service.
//!
//! The broker says what is true, and the UI service makes sentences out of it. Listing the spaces starts
//! no store, because the titles of all panes need it again after each change. A store that does not run
//! has nothing new either, so its last word still counts.

use std::io;

use frt_ipc::Encoder;
use frt_ipc::wire::EncodeError;
use frt_store::outside::Stage;
use frt_store::own::Role;
use frt_store::sync::Decision;
use frt_sync::crypto::{ConnectionKey, DeviceKey, PersonKey};
use frt_sync::decide::Wish;
use frt_sync::identity::Invitation;
use frt_sync::names::Name;
use frt_sync::outside::CannotLeave;

use crate::devices::Kept;
use crate::flow::{Flows, Rights, SpaceKey};
use crate::grants::{DatabaseId, now_unix_secs};
use crate::install::Manager;
use crate::names::{Named, Names, fit, person_name};
use crate::pairing::PairingState;
use crate::proto::SpaceStateRecord;
use crate::proto::store_control::Call;
use crate::sharing::readable;
use crate::shell_proto::shell::VERSION;
use crate::shell_proto::{
    Computer, Contact, KeptIn, KeptWhy, MemberInfo, Nameable, Path, PersonName, Place,
    Role as RoleInfo, ShellInviteReply, ShellLookReply, ShellPairingReply, SpaceInfo, SpaceStatus,
    SpaceWay,
};
use crate::spaces::{Seen, SpaceEvent, Why};
use crate::state::{find_app, find_database};

/// What an error says, for the user. Texts of the system and of stores have no limit.
pub(crate) fn reason(err: &io::Error) -> String {
    err.to_string().chars().take(300).collect()
}

fn role_info(role: Role) -> RoleInfo {
    match role {
        Role::Reader => RoleInfo::Reader,
        Role::Writer => RoleInfo::Writer,
        Role::Owner => RoleInfo::Owner,
    }
}

pub(crate) fn role_of(info: &RoleInfo) -> Role {
    match info {
        RoleInfo::Reader => Role::Reader,
        RoleInfo::Writer => Role::Writer,
        RoleInfo::Owner => Role::Owner,
    }
}

/// A key that the UI service has sent back.
pub(crate) fn key(bytes: &[u8]) -> Option<[u8; 32]> {
    bytes.try_into().ok()
}

/// Ways for data that exist as soon as somebody else joins.
pub(crate) struct Grown {
    pub paths: Vec<Path>,
    pub more: u32,
    pub may_miss_paths: bool,
}

impl Named for Grown {
    fn for_each_name(&mut self, change: &mut dyn FnMut(&mut String)) {
        for path in &mut self.paths {
            path.for_each_name(change);
        }
    }

    fn trim(&mut self) {
        let more = self.paths.len().saturating_sub(crate::names::MAX_PATHS);
        self.paths.truncate(crate::names::MAX_PATHS);
        self.more += more as u32;
        self.paths.iter_mut().for_each(Path::trim);
    }

    fn leave_out(&mut self) -> bool {
        let is_left = self.paths.pop().is_some();
        self.more += u32::from(is_left);
        is_left
    }

    fn write(&self, to: &mut Encoder) -> Result<(), EncodeError> {
        self.paths
            .iter()
            .try_for_each(|path| path.encode_for(VERSION, to))
    }
}

/// What somebody could see who joins this space, and does not see now. Nobody knows yet who comes, so it
/// is somebody who is in no other space.
pub(crate) fn grown(rights: &Rights, names: &Names, space: SpaceKey) -> Grown {
    let nobody = PersonKey([0; 32]);
    let before = Flows::of(rights);
    let mut after = rights.clone();
    if let Some(audience) = after.spaces.get_mut(&space) {
        audience.people.insert(nobody);
    }
    let after = Flows::of(&after);
    let paths = after.new_since(&before);
    let paths = paths.iter().map(|way| {
        let mut path = names.path(way);
        // The page says it itself.
        path.seen_by.retain(|person| person.key != nobody.0);
        path
    });
    let mut grown = Grown {
        paths: paths.collect(),
        more: 0,
        may_miss_paths: !rights.is_complete,
    };
    // Without any path it always fits.
    fit(&mut grown);
    grown
}

impl SpaceStatus {
    fn of(state: &SpaceStateRecord, seen: Seen, contact: Option<Contact>) -> Self {
        let refused = state.refused.iter().filter(|&&one| one > seen.refused);
        let refused_count = refused.count() as u32;
        // A change that was refused waits for nobody.
        let last = state.own_last.saturating_sub(state.arrived_through);
        let gone = state.refused.iter();
        let gone = gone.filter(|&&one| one > state.arrived_through).count() as u64;
        let is_alone = state.devices.is_empty();
        Self {
            is_alone,
            waiting: match is_alone {
                true => 0,
                false => last.saturating_sub(gone),
            },
            refused: refused_count,
            stopped: state.stopped.clone().filter(|_| !seen.stopped),
            contact,
        }
    }
}

impl Manager {
    /// Of the stores that run. All others have said it before, or nothing.
    fn last_state(&mut self, key: SpaceKey) -> Option<SpaceStateRecord> {
        let (id, space) = key;
        if let Ok(Some(run)) = self.control.serving(id)
            && let Ok(state) = self.state_from(run, id, space)
        {
            return Some(state);
        }
        self.states.get(&key).cloned()
    }

    /// The person of a device, and what they are called in the space.
    fn owner_of(
        &self,
        key: SpaceKey,
        people: &[PersonName],
        device: DeviceKey,
    ) -> Option<PersonName> {
        let spaces = self.directory.lock();
        let members = spaces.members(key.0, key.1)?;
        let member = members.iter().find(|it| it.devices.contains(&device))?;
        let person = people.iter().find(|one| one.key == member.person.0);
        Some(person.map_or_else(|| person_name(&member.person), PersonName::clone))
    }

    /// Somebody else who is there, or who was there last.
    fn last_contact(
        &self,
        key: SpaceKey,
        people: &[PersonName],
        state: &SpaceStateRecord,
    ) -> Option<Contact> {
        let devices = state.devices.iter();
        let seen = devices.filter(|one| one.connected || one.last_contact_ms.is_some());
        let last = seen.max_by_key(|one| (one.connected, one.last_contact_ms))?;
        let who = self.owner_of(key, people, DeviceKey(last.device))?;
        Some(Contact {
            is_me: who.key == self.person().key().0,
            who,
            is_connected: last.connected,
            at_ms: last.last_contact_ms,
        })
    }

    pub(crate) fn space_infos(&mut self) -> Vec<SpaceInfo> {
        let names = self.names();
        let mut all = Vec::new();
        for id in self.database_ids() {
            let (here, away) = {
                let spaces = self.directory.lock();
                (spaces.spaces_of(id), spaces.all_away(id))
            };
            for &space in &here {
                all.extend(self.space_info(&names, (id, space)));
            }
            for (space, away) in away {
                let way = match away.stage {
                    _ if here.contains(&space) || away.why == Why::Look => continue,
                    Stage::Asking | Stage::Preview { .. } => SpaceWay::Asking,
                    Stage::WaitingForHome => SpaceWay::WaitingForHome,
                    Stage::Copying { done, total } => SpaceWay::Copying { done, total },
                    Stage::Joined => SpaceWay::Copying { done: 1, total: 1 },
                    Stage::Refused => SpaceWay::Refused,
                    Stage::Leaving { .. } | Stage::Deleting => SpaceWay::Leaving,
                    Stage::Gone => continue,
                };
                all.push(self.space_away(&names, (id, space), way));
            }
        }
        all.extend(self.spaces_offered());
        all
    }

    /// The app that a database belongs to.
    fn app_of(&self, id: DatabaseId) -> String {
        let app = find_database(&self.state, &id).map(|db| db.defining_app);
        let app = app.and_then(|app| find_app(&self.state, app));
        app.map_or(String::new(), |app| app.name.clone())
    }

    /// Who may see it, for the titles of their panes.
    fn seen_by_apps(&self, key: SpaceKey) -> Vec<u64> {
        use crate::proto::GrantObject;
        let grants = self.state.grants.iter().filter(|grant| {
            let GrantObject::Database(id) = grant.object;
            let spaces = grant.choices.spaces.as_ref();
            id == key.0 && spaces.is_none_or(|spaces| spaces.contains(&key.1))
        });
        let mut apps: Vec<_> = grants.map(|grant| grant.holder).collect();
        apps.sort_unstable();
        apps.dedup();
        apps
    }

    fn space_away(&self, names: &Names, key: SpaceKey, way: SpaceWay) -> SpaceInfo {
        SpaceInfo {
            database: key.0.to_vec(),
            name: names.space(key),
            app: self.app_of(key.0),
            apps: vec![],
            way,
            role: None,
            members: 0,
            home: None,
            is_home: false,
            status: None,
        }
    }

    fn space_info(&mut self, names: &Names, key: SpaceKey) -> Option<SpaceInfo> {
        let (id, space) = key;
        // The store has no state of a space that it deletes.
        let was_removed = self.directory.lock().was_removed(id, space);
        let state = match was_removed {
            true => None,
            false => self.last_state(key),
        };
        let me = self.person().key();
        let people = names.members(key);
        let (role, members, is_removed, mut seen) = {
            let spaces = self.directory.lock();
            let members = spaces.members(id, space)?;
            let own = members.iter().find(|member| member.person == me);
            (
                own.map(|own| role_info(own.role)),
                members.len() as u32,
                spaces.was_removed(id, space),
                spaces.seen(id, space),
            )
        };
        if seen.stopped && state.as_ref().is_some_and(|it| it.stopped.is_none()) {
            // If it ever stops again, the user has to hear of that.
            seen.stopped = false;
            self.directory.lock().set_seen(id, space, seen);
        }
        let home = state.as_ref().map(|state| DeviceKey(state.home));
        let status = state.as_ref().map(|state| {
            let contact = self.last_contact(key, &people, state);
            SpaceStatus::of(state, seen, contact)
        });
        let record = find_database(&self.state, &id);
        let own = record.map(crate::install::own_device);
        Some(SpaceInfo {
            apps: self.seen_by_apps(key),
            way: match is_removed {
                true => SpaceWay::Removed,
                false => SpaceWay::Here,
            },
            role,
            members,
            home: home.and_then(|home| self.owner_of(key, &people, home)),
            is_home: home.is_some() && home == own,
            status,
            ..self.space_away(names, key, SpaceWay::Here)
        })
    }

    /// Those of the other device of the user that wait for their apps.
    pub(crate) fn spaces_offered(&self) -> Vec<SpaceInfo> {
        let offered = self.directory.lock().offered().to_vec();
        let now = now_unix_secs();
        let read = offered
            .iter()
            .filter_map(|text| Invitation::from_text(text).ok());
        read.filter(|invitation| invitation.expires > now)
            .map(|invitation| {
                let app = invitation.database.app.clone();
                SpaceInfo {
                    database: vec![],
                    name: crate::shell_proto::SpaceName {
                        id: invitation.space,
                        text: invitation.space_name.chars().take(64).collect(),
                        by: crate::shell_proto::NamedBy::Owner,
                    },
                    app: app.clone(),
                    apps: vec![],
                    way: SpaceWay::NeedsApp {
                        app,
                        version: invitation.database.version,
                    },
                    role: None,
                    members: 0,
                    home: None,
                    is_home: false,
                    status: None,
                }
            })
            .collect()
    }

    /// Who is in a space, and when they were there last. This starts its store.
    pub(crate) fn member_infos(&mut self, key: SpaceKey) -> io::Result<Vec<MemberInfo>> {
        let (id, space) = key;
        if self.directory.lock().was_removed(id, space) {
            return Ok(vec![]);
        }
        let state = self.space_state(id, space)?;
        let names = self.names().members(key);
        let me = self.person().key();
        let spaces = self.directory.lock();
        let members = spaces.members(id, space).unwrap_or_default();
        let info = |member: &frt_store::sync::Member| {
            let name = names.iter().find(|one| one.key == member.person.0);
            let devices = state.devices.iter();
            let devices = devices.filter(|one| member.devices.contains(&DeviceKey(one.device)));
            MemberInfo {
                person: name.map_or_else(|| person_name(&member.person), PersonName::clone),
                role: role_info(member.role),
                is_me: member.person == me,
                devices: member.devices.len() as u32,
                is_connected: devices.clone().any(|one| one.connected),
                last_contact_ms: devices.filter_map(|one| one.last_contact_ms).max(),
            }
        };
        Ok(members.iter().map(info).collect())
    }

    /// The user knows now what has gone wrong in a space.
    pub(crate) fn set_seen(&mut self, key: SpaceKey) -> io::Result<()> {
        let Some(state) = self.last_state(key) else {
            return Ok(());
        };
        let before = self.directory.lock().seen(key.0, key.1);
        let refused = state.refused.iter().copied().max().unwrap_or(0);
        let seen = Seen {
            refused: refused.max(before.refused),
            stopped: state.stopped.is_some(),
        };
        if seen != before {
            self.directory.lock().set_seen(key.0, key.1, seen);
            self.keep_spaces()?;
            self.directory.log().tell(SpaceEvent::PairingChanged);
        }
        Ok(())
    }

    /// Where a space can be made.
    pub(crate) fn places(&self) -> Vec<Place> {
        let all = self.state.databases.iter().filter_map(|db| {
            let app = find_app(&self.state, db.defining_app)?;
            app.installed.as_ref()?;
            Some(Place {
                database: db.id.to_vec(),
                name: db.name.chars().take(64).collect(),
                app: app.name.chars().take(64).collect(),
            })
        });
        all.collect()
    }

    pub(crate) fn new_space(&mut self, id: DatabaseId, name: &str) -> io::Result<()> {
        let name = readable(name)?;
        let mut number = [0; 8];
        getrandom::fill(&mut number).map_err(|err| io::Error::other(err.to_string()))?;
        let space = u64::from_le_bytes(number);
        let run = self.need_store(id)?;
        self.command(run, Call::CreateSpace { space })?;
        let named = self.govern(id, space, &Wish::SetSpaceName { name })?;
        match named {
            Decision::Saved { .. } => Ok(()),
            Decision::Again | Decision::Refused => {
                Err(io::Error::other("the new space has no name yet"))
            }
        }
    }

    /// An invitation, unless the user has to know something first.
    pub(crate) fn invite_or_ask(
        &mut self,
        key: SpaceKey,
        role: Role,
        agreed: bool,
        addresses: Vec<String>,
    ) -> io::Result<ShellInviteReply> {
        let names = self.names();
        if !agreed {
            let grown = grown(&self.rights()?, &names, key);
            if !grown.paths.is_empty() || grown.more > 0 || grown.may_miss_paths {
                return Ok(ShellInviteReply::Ask {
                    paths: grown.paths,
                    more: grown.more,
                    may_miss_paths: grown.may_miss_paths,
                });
            }
        }
        let name = names.space(key).text;
        let invited = self.invite(key.0, key.1, name, Some(role), None, addresses)?;
        Ok(ShellInviteReply::Invited {
            text: invited.text,
            expires: invited.expires,
        })
    }

    /// Whether nobody can come with this invitation anymore, because somebody has.
    pub(crate) fn is_used(&self, invitation: &Invitation) -> bool {
        let hash = invitation.secret_hash();
        self.directory.lock().is_used(&hash)
    }

    /// The first call asks, and the next ones say what has come since.
    pub(crate) fn look_on(
        &mut self,
        text: &str,
        invitation: &Invitation,
    ) -> io::Result<ShellLookReply> {
        let owner = || {
            let mut people = self.state.people.iter();
            let given = people.find(|one| one.person == invitation.owner_person.0);
            let mut name = person_name(&invitation.owner_person);
            if let Some(given) = given {
                name.text.clone_from(&given.name);
                name.by = crate::shell_proto::NamedBy::User;
            }
            name
        };
        let owner = owner();
        let asked = self.looks_at(invitation);
        Ok(match asked {
            Some(Stage::Preview { members, rows }) => ShellLookReply::Preview {
                name: invitation.space_name.chars().take(64).collect(),
                app: invitation.database.app.chars().take(64).collect(),
                owner,
                members,
                rows,
            },
            Some(Stage::Refused) => ShellLookReply::Refused,
            Some(_) => ShellLookReply::Asking { owner },
            None => match self.look(text.to_owned(), invitation)? {
                Ok(_) => ShellLookReply::Asking { owner },
                Err(obstacle) => ShellLookReply::Cannot {
                    reason: obstacle.to_string(),
                },
            },
        })
    }

    /// How far a question about this invitation is.
    fn looks_at(&self, invitation: &Invitation) -> Option<Stage> {
        let id = self.place(invitation).ok()?;
        let away = self.directory.lock().away(id, invitation.space)?;
        (away.why == Why::Look).then_some(away.stage)
    }

    pub(crate) fn stop_looking_at(&mut self, invitation: &Invitation) -> io::Result<()> {
        match self.place(invitation) {
            Ok(id) => self.stop_looking(id, invitation.space),
            Err(_) => Ok(()),
        }
    }

    pub(crate) fn set_name(&mut self, what: &Nameable, name: Option<&str>) -> io::Result<()> {
        let invalid = |text: &str| io::Error::new(io::ErrorKind::InvalidInput, text.to_owned());
        let wrong = || invalid("this is not a key");
        let name: Option<Name> = name.map(readable).transpose()?;
        let needed = || name.clone().ok_or_else(|| invalid("a name is missing"));
        match what {
            Nameable::Me => self.set_my_name(&needed()?),
            Nameable::Person { key: person } => {
                let person = PersonKey(key(person).ok_or_else(wrong)?);
                self.set_name_of(person, name.as_ref())
            }
            Nameable::Space { database, space } => {
                let id = key(database).ok_or_else(wrong)?;
                let wish = Wish::SetSpaceName { name: needed()? };
                match self.govern(id, *space, &wish)? {
                    Decision::Saved { .. } => Ok(()),
                    _ => Err(io::Error::other("only an owner can name a space")),
                }
            }
            Nameable::Computer { connection } => {
                let connection = ConnectionKey(key(connection).ok_or_else(wrong)?);
                self.name_device(connection, name.as_ref())
            }
        }
    }

    pub(crate) fn computers(&mut self) -> Vec<Computer> {
        let devices = self.own_devices().into_iter();
        let info = devices.map(|device| Computer {
            connection: device.connection.0.to_vec(),
            name: device.name,
            is_here: device.is_here,
            is_connected: device.is_connected,
            last_contact_ms: device.last_contact_ms,
            spaces: device.spaces,
        });
        info.collect()
    }

    pub(crate) fn remove_computer(
        &mut self,
        connection: ConnectionKey,
    ) -> io::Result<(u32, Vec<KeptIn>)> {
        let removed = self.remove_own_device(connection)?;
        let names = self.names();
        let kept = removed.kept.into_iter().map(|(key, why)| KeptIn {
            space: names.space(key),
            why: match why {
                Kept::IsHome => KeptWhy::IsHome,
                Kept::Failed => KeptWhy::Failed,
                Kept::NotHere => KeptWhy::NotHere,
            },
        });
        let offered = self.spaces_offered().into_iter().map(|space| KeptIn {
            space: space.name,
            why: KeptWhy::NotHere,
        });
        let kept = kept.chain(offered);
        // More than anybody reads.
        Ok((removed.spaces, kept.take(100).collect()))
    }
}

pub(crate) fn pairing_reply(state: Option<PairingState>) -> ShellPairingReply {
    match state {
        None => ShellPairingReply::None,
        Some(PairingState::Waiting { code }) => ShellPairingReply::Waiting { code },
        Some(PairingState::Connecting) => ShellPairingReply::Connecting,
        Some(PairingState::Compare { digits, is_old }) => {
            ShellPairingReply::Compare { digits, is_old }
        }
        Some(PairingState::Giving) => ShellPairingReply::Giving,
        Some(PairingState::Done { spaces }) => ShellPairingReply::Done { spaces },
        Some(PairingState::Failed { reason }) => ShellPairingReply::Failed { reason },
    }
}

/// Why the user cannot leave.
pub(crate) fn why_not(err: CannotLeave) -> String {
    match err {
        CannotLeave::IsHome => {
            "This computer decides the order of all changes there, and nobody else can do that yet"
        }
        CannotLeave::NobodyCan => "You are the only owner, so nobody could remove you",
        CannotLeave::NobodyKnown => "Nobody is known who could remove this computer",
    }
    .into()
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};

    use super::*;
    use crate::flow::{Access, Audience};
    use crate::proto::DeviceRecord;

    const DB: DatabaseId = [1; 32];

    fn rights(writes: &[u64]) -> Rights {
        let access = Access {
            database: DB,
            spaces: Some(BTreeSet::from([1])),
            read: BTreeSet::from(["notes".to_owned()]),
            write: BTreeSet::new(),
        };
        let writes = Access {
            spaces: Some(writes.iter().copied().collect()),
            read: BTreeSet::new(),
            write: BTreeSet::from(["tasks".to_owned()]),
            ..access.clone()
        };
        let own = Audience {
            people: BTreeSet::from([PersonKey([9; 32])]),
            is_cut_off: false,
        };
        Rights {
            apps: BTreeMap::from([(5, vec![access, writes])]),
            spaces: BTreeMap::from([1, 2, 3].map(|space| ((DB, space), own.clone()))),
            is_complete: true,
        }
    }

    /// Nobody else is in a space yet, so there is no way now. It appears with the first one who joins.
    #[test]
    fn whoever_invites_hears_what_the_others_will_see() {
        let names = Names::default();
        let rights = rights(&[2]);
        assert_eq!(Flows::of(&rights).ways().count(), 0);
        let grown = |space| grown(&rights, &names, (DB, space));
        let [path] = &grown(2).paths[..] else {
            panic!("{:?}", grown(2).paths);
        };
        assert_eq!((path.from.id, path.to.id), (1, 2));
        assert_eq!(
            (path.seen_by.len(), path.more),
            (0, 0),
            "nobody is called 0000"
        );
        // No app brings anything into the third one.
        assert!(grown(3).paths.is_empty() && !grown(3).may_miss_paths);
        let unknown = Rights {
            is_complete: false,
            ..rights.clone()
        };
        assert!(super::grown(&unknown, &names, (DB, 3)).may_miss_paths);
    }

    #[test]
    fn a_refused_change_waits_for_nobody_and_is_shown_once() {
        let other = DeviceRecord {
            device: [2; 32],
            connection: None,
            connected: false,
            last_contact_ms: None,
        };
        let mut state = SpaceStateRecord {
            name: None,
            own_last: 10,
            confirmed_through: 6,
            arrived_through: 6,
            blocked: vec![],
            refused: vec![3, 8],
            stopped: Some("the disk is full".into()),
            server: None,
            home: [1; 32],
            removed_by: None,
            joining: vec![],
            devices: vec![other],
        };
        let status = |refused, stopped| SpaceStatus::of(&state, Seen { refused, stopped }, None);
        let new = status(0, false);
        // 7, 9 and 10 are still on their way.
        assert_eq!((new.waiting, new.refused), (3, 2));
        assert!(new.stopped.is_some());
        let read = status(3, true);
        assert_eq!((read.refused, read.stopped), (1, None));
        assert_eq!(status(8, true).refused, 0);
        // On the home, everything has its place at once, but nobody else has it yet.
        (state.confirmed_through, state.refused) = (10, vec![]);
        let status = |state: &_| SpaceStatus::of(state, Seen::default(), None);
        assert_eq!(
            (status(&state).waiting, status(&state).is_alone),
            (4, false)
        );
        state.devices.clear();
        assert_eq!((status(&state).waiting, status(&state).is_alone), (0, true));
    }
}
