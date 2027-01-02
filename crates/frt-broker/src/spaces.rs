//! Who is in which space: the last word of each store, kept so that nobody has to start it for this.
//!
//! From this the broker knows whether anybody else can have something for a database. Only then the
//! sync service runs. The list is in a file of its own, `<home>/broker/spaces`, because each change
//! of the state makes the offers of new packages outdated:
//!
//! ```text
//! 0    8   "FRTSPAC\0"
//! 8    n   SpaceList of broker.frt
//! 8+n  32  BLAKE3 of everything before
//! ```
//!
//! The invitations of the user are there too, because the broker signs nothing for anybody without
//! one. If the file is missing or damaged, they are no longer valid, and every database counts as
//! shared until its store has opened once. Nothing else is lost then, because the stores know
//! everything themselves.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, Weak};
use std::time::{Duration, Instant};

use frt_ipc::{Decoder, Encoder, HandleCursor, HandleSet};
use frt_store::outside::Stage;
use frt_store::own::Role;
use frt_store::sync::Member;
use frt_sync::crypto::{ConnectionKey, DeviceKey, PersonKey};
use frt_sync::identity::{INVITATION_SECS, JoinRequest};
use frt_sync::names::Name;
use frt_sync::tx::Hash;

use crate::flow::{Audience, SpaceKey};
use crate::grants::DatabaseId;
use crate::names::SpaceNames;
use crate::proto::{
    AwayKind, AwayRecord, InvitedRecord, MemberRecord, OfferedRecord, SeenRecord, SpaceList,
    SpaceRecord,
};
use crate::state::BROKER_FILE_MODE;

const MAGIC: &[u8; 8] = b"FRTSPAC\0";
const FORMAT: u16 = 1;
const NAME: &str = "spaces";
/// Enough for a million devices.
const MAX_FILE_BYTES: u64 = 64 << 20;
/// So many members and devices of a database are kept, all its spaces together. The store names them,
/// and one that was taken over could name new ones without an end.
pub(crate) const MAX_LISTED: usize = 1 << 18;
/// So many spaces that are not here, or not anymore, are kept of a database.
const MAX_AWAY: usize = 10_000;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Space {
    /// What its owners call it.
    pub name: Option<Name>,
    pub members: Vec<Member>,
    pub invited_until: Option<u64>,
    pub has_server: bool,
    /// Then the members are the ones from before, and the store deletes its copy.
    pub removed: bool,
}

impl Space {
    /// How much of [`MAX_LISTED`] it takes.
    fn size(&self) -> usize {
        let members = self.members.iter();
        1 + members.map(|it| 1 + it.devices.len()).sum::<usize>()
    }
}

/// Why a space that is not here is in the list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Why {
    /// Only until the store ends.
    Look,
    Join,
    /// After its end, too: the same device can never come back.
    Leave,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Away {
    pub why: Why,
    pub stage: Stage,
}

/// An invitation that the user has made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Invited {
    pub space: u64,
    pub secret_hash: Hash,
    /// `None` if it is only for another device of the user.
    pub role: Option<Role>,
    pub expires: u64,
    pub used_by: Option<DeviceKey>,
    /// The computer of the user that it is for.
    pub computer: Option<ConnectionKey>,
    /// This computer was removed since then. What is known about it stays, in case the home of the
    /// space has to hear of it again.
    pub is_withdrawn: bool,
}

/// What the user has seen already.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Seen {
    /// The own change with the highest number that was refused.
    pub refused: u64,
    pub stopped: bool,
}

#[derive(Debug, Default)]
struct Database {
    /// The own device. `None` if the broker does not have this database.
    own: Option<DeviceKey>,
    /// Changed only by [`Database::put`] and [`Database::take`].
    spaces: BTreeMap<u64, Space>,
    /// The size of all `spaces`.
    listed: usize,
    away: BTreeMap<u64, Away>,
    invited: Vec<Invited>,
    /// What the user has seen of what went wrong in a space.
    seen: BTreeMap<u64, Seen>,
    /// What the sync service has said about the servers of spaces since it has started.
    servers: BTreeMap<u64, Contacted>,
    /// Nothing is known until the store has opened.
    is_unknown: bool,
}

impl Database {
    /// Returns the last state of the space. An error if too much is listed then, and nothing changes.
    fn put(&mut self, number: u64, space: Space) -> Result<Option<Space>, ()> {
        let before = self.spaces.get(&number).map_or(0, Space::size);
        let listed = self.listed - before + space.size();
        if listed > MAX_LISTED {
            return Err(());
        }
        self.listed = listed;
        Ok(self.spaces.insert(number, space))
    }

    fn take(&mut self, number: u64) -> Option<Space> {
        let space = self.spaces.remove(&number)?;
        self.listed -= space.size();
        Some(space)
    }
}

/// What is known of the server of a space.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Contacted {
    pub reachable: bool,
    /// The server knows the space.
    pub known: bool,
    pub last_contact_ms: Option<u64>,
    pub used_bytes: Option<u64>,
}

/// See the top of this file. No clock.
#[derive(Debug, Default)]
pub(crate) struct Spaces {
    databases: BTreeMap<DatabaseId, Database>,
    /// Invitations from the other device of the user that wait for their app.
    offered: Vec<String>,
}

impl Space {
    /// Whether somebody else can have something for it. Not if this computer is no longer in it.
    fn is_shared(&self, own: Option<DeviceKey>, now_secs: u64) -> bool {
        let mut devices = self.members.iter().flat_map(|member| &member.devices);
        let is_member = devices.clone().any(|&device| Some(device) == own);
        let has_others = devices.any(|&device| Some(device) != own);
        let is_invited = self.invited_until.is_some_and(|until| until > now_secs);
        !self.removed && is_member && (has_others || is_invited || self.has_server)
    }
}

impl Away {
    /// Whether somebody else has to do something for it, or the store alone.
    fn goes_on(&self) -> bool {
        match self.stage {
            Stage::Asking
            | Stage::WaitingForHome
            | Stage::Copying { .. }
            | Stage::Leaving { .. }
            | Stage::Deleting => true,
            Stage::Preview { .. } | Stage::Joined | Stage::Refused | Stage::Gone => false,
        }
    }

    /// Whether the store would lose something, or do it again, if it ended now.
    fn is_busy(&self) -> bool {
        match self.stage {
            Stage::Asking => self.why == Why::Look,
            Stage::Copying { done, total } => done == total && total > 0,
            Stage::Leaving { is_deleted } => !is_deleted,
            Stage::Deleting => true,
            _ => false,
        }
    }
}

impl Spaces {
    pub fn add_database(&mut self, id: DatabaseId, own: DeviceKey) {
        self.databases.entry(id).or_default().own = Some(own);
    }

    pub fn has_database(&self, id: DatabaseId) -> bool {
        (self.databases.get(&id)).is_some_and(|database| database.own.is_some())
    }

    /// It was not installed after all.
    pub fn forget_database(&mut self, id: DatabaseId) {
        self.databases.remove(&id);
    }

    /// The store has opened, so it says everything that it has.
    pub fn opened(&mut self, id: DatabaseId) {
        if let Some(database) = self.databases.get_mut(&id) {
            database.is_unknown = false;
        }
    }

    /// Returns whether something is different now. A removal stays, because the store forgets it with
    /// the space.
    pub fn set(&mut self, id: DatabaseId, space: u64, mut now: Space) -> bool {
        let database = self.databases.entry(id).or_default();
        now.removed |= database
            .spaces
            .get(&space)
            .is_some_and(|space| space.removed);
        let Ok(before) = database.put(space, now) else {
            return false;
        };
        before.as_ref() != database.spaces.get(&space)
    }

    /// An invitation counts before the store tells about it.
    pub fn invited(&mut self, id: DatabaseId, new: Invited, now_secs: u64) {
        let database = self.databases.entry(id).or_default();
        if let Some(space) = database.spaces.get_mut(&new.space) {
            space.invited_until = space.invited_until.max(Some(new.expires));
        }
        // Whoever has come in time can ask again for a while, because answers get lost.
        let ends = |one: &Invited| {
            let more = one.used_by.map_or(0, |_| INVITATION_SECS);
            one.expires.saturating_add(more)
        };
        database.invited.retain(|one| ends(one) > now_secs);
        database.invited.push(new);
    }

    /// The role that the user, who is `me`, has offered to this device. Without a role in it, it is
    /// another device of the user. From then on, nobody else can come with the same invitation, so save
    /// the list before anything is signed.
    pub fn admit(
        &mut self,
        id: DatabaseId,
        request: &JoinRequest,
        me: PersonKey,
        now_secs: u64,
    ) -> Option<Option<Role>> {
        let device = request.cert.device;
        let invited = &mut self.databases.get_mut(&id)?.invited;
        let one = invited.iter_mut().find(|one| {
            let is_open = match one.used_by {
                _ if one.is_withdrawn => false,
                Some(by) => by == device,
                None => one.expires > now_secs,
            };
            let is_own = one.role.is_some() || request.cert.person == me;
            let is_meant = one.space == request.space && !request.is_look && is_own;
            is_open && is_meant && request.verify(&one.secret_hash).is_ok()
        })?;
        one.used_by = Some(device);
        Some(one.role)
    }

    /// Whether somebody has come with this invitation, so that nobody else can.
    pub fn is_used(&self, secret_hash: &Hash) -> bool {
        let mut invited = self.databases.values().flat_map(|one| &one.invited);
        invited.any(|one| one.secret_hash == *secret_hash && one.used_by.is_some())
    }

    /// Nobody can come anymore with an invitation for another device of the user, except those who have
    /// used it already. `lost` cannot do that either: its device may still wait for the home of a space,
    /// and would get the key as soon as that has confirmed it.
    pub fn withdraw_own_invitations(&mut self, lost: ConnectionKey) {
        for database in self.databases.values_mut() {
            let invited = &mut database.invited;
            invited.retain(|one| one.role.is_some() || one.used_by.is_some());
            for one in invited.iter_mut() {
                one.is_withdrawn |= one.computer == Some(lost);
            }
        }
    }

    /// On which computer of the user a device is, if it has come with an invitation for that one.
    /// Otherwise, only the device itself says it, after it has joined.
    pub fn computers(&self, id: DatabaseId, space: u64) -> BTreeMap<DeviceKey, ConnectionKey> {
        let invited = self.databases.get(&id).map(|database| &database.invited);
        let invited = invited.into_iter().flatten();
        let known = invited.filter(|one| one.space == space);
        known
            .filter_map(|one| Some((one.used_by?, one.computer?)))
            .collect()
    }

    /// The spaces that this computer is about to join.
    pub fn joining(&self) -> Vec<SpaceKey> {
        let all = self.databases.iter().flat_map(|(&id, database)| {
            let away = database.away.iter().filter(|(space, away)| {
                away.why == Why::Join && away.goes_on() && !database.spaces.contains_key(space)
            });
            away.map(move |(&space, _)| (id, space))
        });
        all.collect()
    }

    pub fn seen(&self, id: DatabaseId, space: u64) -> Seen {
        let database = self.databases.get(&id);
        let seen = database.and_then(|database| database.seen.get(&space));
        seen.copied().unwrap_or_default()
    }

    pub fn set_seen(&mut self, id: DatabaseId, space: u64, seen: Seen) {
        if let Some(database) = self.databases.get_mut(&id) {
            database.seen.insert(space, seen);
        }
    }

    pub fn offered(&self) -> &[String] {
        &self.offered
    }

    pub fn set_offered(&mut self, offered: Vec<String>) {
        self.offered = offered;
    }

    /// Whether this computer is in any space, or on the way into one or out of it. Nobody knows that
    /// while a store has not said what it has.
    pub fn has_any(&self) -> bool {
        self.databases.values().any(|database| {
            let mut away = database.away.values();
            database.is_unknown
                || !database.spaces.is_empty()
                || away.any(|away| away.why != Why::Look)
        })
    }

    /// The spaces that this person is in, and this computer too.
    pub fn spaces_with(&self, person: PersonKey) -> Vec<SpaceKey> {
        let all = self.databases.iter().flat_map(|(&id, database)| {
            let spaces = database.spaces.iter().filter(|(_, space)| {
                let mut members = space.members.iter();
                !space.removed && members.any(|member| member.person == person)
            });
            spaces.map(move |(&space, _)| (id, space))
        });
        all.collect()
    }

    /// The store has been asked for this space, but has not said anything yet.
    pub fn begin(&mut self, id: DatabaseId, space: u64, why: Why) {
        let stage = Stage::Asking;
        let database = self.databases.entry(id).or_default();
        database.away.insert(space, Away { why, stage });
    }

    /// Returns whether something is different now.
    pub fn set_stage(&mut self, id: DatabaseId, space: u64, stage: Stage) -> bool {
        let database = self.databases.entry(id).or_default();
        let before = database.away.get(&space).copied();
        if before.is_none() && database.away.len() >= MAX_AWAY {
            return false;
        }
        let why = match stage {
            Stage::Leaving { .. } | Stage::Deleting => {
                if stage != Stage::Deleting {
                    database.take(space);
                } else if let Some(known) = database.spaces.get_mut(&space) {
                    // Somebody else has removed this device. It stays in the list until the user has
                    // seen that.
                    (known.removed, known.invited_until) = (true, None);
                }
                database.invited.retain(|one| one.space != space);
                Why::Leave
            }
            Stage::Preview { .. } => Why::Look,
            _ => before.map_or(Why::Join, |before| before.why),
        };
        if stage == Stage::Gone && why != Why::Leave {
            return database.away.remove(&space).is_some();
        }
        let now = Away { why, stage };
        database.away.insert(space, now);
        before != Some(now)
    }

    pub fn away(&self, id: DatabaseId, space: u64) -> Option<Away> {
        self.databases.get(&id)?.away.get(&space).copied()
    }

    pub fn all_away(&self, id: DatabaseId) -> Vec<(u64, Away)> {
        let database = self.databases.get(&id);
        database.map_or(vec![], |db| db.away.iter().map(|(&n, &a)| (n, a)).collect())
    }

    /// The store must not end now only because nobody uses it.
    pub fn is_busy(&self, id: DatabaseId) -> bool {
        let database = self.databases.get(&id);
        database.is_some_and(|database| database.away.values().any(Away::is_busy))
    }

    /// The store has ended, and with it everything that was only a question.
    pub fn forget_looks(&mut self, id: DatabaseId) -> Vec<u64> {
        let Some(database) = self.databases.get_mut(&id) else {
            return vec![];
        };
        let is_open = |away: &Away| away.why == Why::Look && away.goes_on();
        let gone = database.away.extract_if(.., |_, away| is_open(away));
        gone.map(|(space, _)| space).collect()
    }

    pub fn members(&self, id: DatabaseId, space: u64) -> Option<&[Member]> {
        let space = self.databases.get(&id)?.spaces.get(&space)?;
        Some(&space.members)
    }

    /// What each space and its members are called by themselves.
    pub fn names(&self) -> BTreeMap<SpaceKey, SpaceNames> {
        let spaces = self.databases.iter().flat_map(|(&id, database)| {
            let spaces = database.spaces.iter();
            spaces.map(move |(&number, space)| ((id, number), space))
        });
        let names = |space: &Space| SpaceNames {
            name: space.name.clone(),
            people: (space.members.iter())
                .map(|member| (member.person, member.name.clone()))
                .collect(),
        };
        spaces.map(|(key, space)| (key, names(space))).collect()
    }

    /// Who sees each space, for the map of data flows. Returns whether that is everything: while a store
    /// has not said yet what it has, nobody knows its spaces.
    pub fn audiences(&self) -> (BTreeMap<SpaceKey, Audience>, bool) {
        let own = self.databases.iter().filter(|(_, db)| db.own.is_some());
        let audience = |space: &Space| Audience {
            people: space.members.iter().map(|member| member.person).collect(),
            is_cut_off: space.removed,
        };
        let spaces = own.clone().flat_map(|(&id, database)| {
            let spaces = database.spaces.iter();
            spaces.map(move |(&number, space)| ((id, number), audience(space)))
        });
        let is_complete = !own.clone().any(|(_, database)| database.is_unknown);
        (spaces.collect(), is_complete)
    }

    /// Returns whether something is different now.
    pub fn set_server(&mut self, id: DatabaseId, space: u64, now: Contacted) -> bool {
        // A service that was taken over could make up spaces.
        let database = (self.databases.get_mut(&id)).filter(|it| it.spaces.contains_key(&space));
        database.is_some_and(|database| database.servers.insert(space, now) != Some(now))
    }

    pub fn server(&self, id: DatabaseId, space: u64) -> Contacted {
        let servers = self.databases.get(&id).map(|database| &database.servers);
        servers
            .and_then(|it| it.get(&space))
            .copied()
            .unwrap_or_default()
    }

    /// The service has ended, and with it all connections. Returns for which spaces that is news.
    pub fn servers_lost(&mut self) -> Vec<SpaceKey> {
        let mut lost = Vec::new();
        for (&id, database) in &mut self.databases {
            for (&space, server) in &mut database.servers {
                if std::mem::take(&mut server.reachable) {
                    lost.push((id, space));
                }
            }
        }
        lost
    }

    pub fn was_removed(&self, id: DatabaseId, space: u64) -> bool {
        let space = self.databases.get(&id).and_then(|db| db.spaces.get(&space));
        space.is_some_and(|space| space.removed)
    }

    /// The user has seen that this device was removed, so the space goes from the list. Returns `false` if
    /// the store still has to hear that. `store_knows` if it has just said that the space is not here.
    pub fn put_away(&mut self, id: DatabaseId, space: u64, store_knows: bool) -> bool {
        let Some(database) = self.databases.get_mut(&id) else {
            return false;
        };
        let is_removed = (database.spaces.get(&space)).is_some_and(|space| space.removed);
        let away = database.away.get(&space);
        let is_going = store_knows || away.is_some_and(|away| away.why == Why::Leave);
        if !is_removed || !is_going {
            return false;
        }
        database.take(space);
        true
    }

    pub fn spaces_of(&self, id: DatabaseId) -> Vec<u64> {
        let database = self.databases.get(&id);
        database.map_or(vec![], |database| database.spaces.keys().copied().collect())
    }

    pub fn is_shared(&self, id: DatabaseId, now_secs: u64) -> bool {
        self.databases.get(&id).is_some_and(|database| {
            let mut spaces = database.spaces.values();
            database.own.is_some()
                && (database.is_unknown
                    || spaces.any(|space| space.is_shared(database.own, now_secs))
                    || database.away.values().any(Away::goes_on))
        })
    }

    pub fn shared(&self, now_secs: u64) -> BTreeSet<DatabaseId> {
        let ids = self.databases.keys().copied();
        ids.filter(|&id| self.is_shared(id, now_secs)).collect()
    }

    /// When the next invitation ends, in Unix seconds.
    pub fn next_end(&self, now_secs: u64) -> Option<u64> {
        let spaces = self.databases.values().flat_map(|db| db.spaces.values());
        let ends = spaces.filter_map(|space| space.invited_until);
        ends.filter(|&until| until > now_secs).min()
    }

    fn to_list(&self) -> SpaceList {
        let mut list = SpaceList {
            spaces: vec![],
            away: vec![],
            invited: vec![],
            seen: vec![],
            offered: vec![],
        };
        let offered = self.offered.iter().cloned();
        list.offered
            .extend(offered.map(|invitation| OfferedRecord { invitation }));
        for (&database, known) in &self.databases {
            for (&number, space) in &known.spaces {
                list.spaces.push(SpaceRecord {
                    database,
                    space: number,
                    name: space.name.as_ref().map(Name::to_string),
                    members: space.members.iter().map(record).collect(),
                    invited_until: space.invited_until,
                    server: space.has_server,
                    removed: space.removed,
                });
            }
            for (&space, away) in &known.away {
                let kind = match away.why {
                    Why::Join if away.goes_on() => AwayKind::Joining,
                    Why::Leave if away.goes_on() => AwayKind::Leaving,
                    Why::Leave => AwayKind::Left,
                    Why::Join | Why::Look => continue,
                };
                list.away.push(AwayRecord {
                    database,
                    space,
                    kind,
                });
            }
            for (&space, seen) in &known.seen {
                list.seen.push(SeenRecord {
                    database,
                    space,
                    refused: seen.refused,
                    stopped: seen.stopped,
                });
            }
            for one in &known.invited {
                list.invited.push(InvitedRecord {
                    database,
                    space: one.space,
                    secret_hash: one.secret_hash.0,
                    role: one.role.map(|role| role.as_u16() as u8),
                    expires: one.expires,
                    used_by: one.used_by.map(|device| device.0),
                    computer: one.computer.map(|computer| computer.0),
                    withdrawn: one.is_withdrawn,
                });
            }
        }
        list
    }

    fn add_list(&mut self, list: SpaceList) {
        for record in list.spaces {
            let space = Space {
                name: name(record.name.as_deref()),
                members: record.members.iter().filter_map(member).collect(),
                invited_until: record.invited_until,
                has_server: record.server,
                removed: record.removed,
            };
            // Not for databases that are gone.
            if let Some(database) = self.databases.get_mut(&record.database) {
                let _ = database.put(record.space, space);
            }
        }
        for record in list.away {
            // The store says more when it opens.
            let (why, stage) = match record.kind {
                AwayKind::Joining => (Why::Join, Stage::Asking),
                AwayKind::Leaving => (Why::Leave, Stage::Leaving { is_deleted: true }),
                AwayKind::Left => (Why::Leave, Stage::Gone),
            };
            if let Some(database) = self.databases.get_mut(&record.database) {
                database.away.insert(record.space, Away { why, stage });
            }
        }
        self.offered = (list.offered.into_iter())
            .map(|offered| offered.invitation)
            .collect();
        for record in list.seen {
            let (refused, stopped) = (record.refused, record.stopped);
            let seen = Seen { refused, stopped };
            self.set_seen(record.database, record.space, seen);
        }
        for record in list.invited {
            let role = record.role.map(|role| Role::from_u16(role.into()));
            // Not one with a role that does not exist.
            let role = role.map_or(Some(None), |role| role.map(Some));
            if let Some(database) = self.databases.get_mut(&record.database)
                && let Some(role) = role
            {
                database.invited.push(Invited {
                    space: record.space,
                    secret_hash: Hash(record.secret_hash),
                    role,
                    expires: record.expires,
                    used_by: record.used_by.map(DeviceKey),
                    computer: record.computer.map(ConnectionKey),
                    is_withdrawn: record.withdrawn,
                });
            }
        }
    }

    /// Read what was saved about these databases.
    pub fn load(dir: &Path, own: &[(DatabaseId, DeviceKey)]) -> Self {
        let mut spaces = Self::default();
        for &(id, own) in own {
            spaces.add_database(id, own);
        }
        match read(dir) {
            Ok(list) => spaces.add_list(list),
            Err(err) => {
                if !own.is_empty() {
                    eprintln!("frt-broker: the members of spaces: {err}");
                }
                for database in spaces.databases.values_mut() {
                    database.is_unknown = true;
                }
            }
        }
        spaces
    }

    /// `None` as long as something is unknown, because the file has no words for that.
    fn to_bytes(&self) -> Option<Vec<u8>> {
        if self.databases.values().any(|database| database.is_unknown) {
            return None;
        }
        let mut bytes = MAGIC.to_vec();
        let mut list = Encoder::with_max_bytes(MAX_FILE_BYTES as usize);
        self.to_list().encode_for(FORMAT, &mut list).ok()?;
        bytes.extend(list.into_parts().0);
        bytes.extend_from_slice(blake3::hash(&bytes).as_bytes());
        Some(bytes)
    }
}

pub(crate) fn record(member: &Member) -> MemberRecord {
    MemberRecord {
        person: member.person.0,
        role: member.role.as_u16() as u8,
        name: member.name.as_ref().map(Name::to_string),
        devices: member.devices.iter().map(|device| device.0).collect(),
    }
}

/// A store that was taken over could send something else.
pub(crate) fn name(text: Option<&str>) -> Option<Name> {
    Name::new(text?).ok()
}

/// `None` if there is no such role.
pub(crate) fn member(record: &MemberRecord) -> Option<Member> {
    Some(Member {
        person: PersonKey(record.person),
        role: Role::from_u16(record.role.into())?,
        name: name(record.name.as_deref()),
        devices: record.devices.iter().copied().map(DeviceKey).collect(),
    })
}

fn read(dir: &Path) -> io::Result<SpaceList> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(dir.join(NAME))?;
    let mut bytes = Vec::new();
    file.take(MAX_FILE_BYTES).read_to_end(&mut bytes)?;
    let end = bytes.len().saturating_sub(32);
    let (content, hash) = bytes.split_at(end);
    let list = (blake3::hash(content).as_bytes() == hash)
        .then(|| content.strip_prefix(MAGIC))
        .flatten()
        .and_then(|list| {
            let mut no_handles = HandleCursor::new(HandleSet::new());
            let mut list = Decoder::new(list, &mut no_handles);
            let spaces = SpaceList::decode_for(FORMAT, &mut list).ok()?;
            list.finish().ok().map(|()| spaces)
        });
    list.ok_or_else(|| io::Error::other("the file is damaged"))
}

/// After a crash, there is either the old list or the new one.
fn write(dir: &Path, bytes: &[u8]) -> io::Result<()> {
    let new = dir.join("spaces.new");
    match fs::remove_file(&new) {
        Err(err) if err.kind() != io::ErrorKind::NotFound => return Err(err),
        _ => {}
    }
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(BROKER_FILE_MODE)
        .open(&new)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    fs::rename(&new, dir.join(NAME))?;
    File::open(dir)?.sync_all()
}

/// Shared by the loop, which hears the stores, the worker, which saves the list, and whoever asks.
#[derive(Default)]
pub(crate) struct Directory {
    spaces: Mutex<Spaces>,
    /// What is in the file.
    saved: Mutex<Option<Vec<u8>>>,
    log: Arc<SpaceLog>,
}

impl Directory {
    pub fn new(spaces: Spaces) -> Arc<Self> {
        Arc::new(Self {
            spaces: Mutex::new(spaces),
            ..Self::default()
        })
    }

    pub fn lock(&self) -> MutexGuard<'_, Spaces> {
        self.spaces.lock().unwrap_or_else(|err| err.into_inner())
    }

    pub fn log(&self) -> &Arc<SpaceLog> {
        &self.log
    }

    /// Write the list if it is different from the one in the file. Only the worker does this.
    pub fn save(&self, dir: &Path) -> io::Result<()> {
        let bytes = self.lock().to_bytes();
        let mut saved = self.saved.lock().unwrap_or_else(|err| err.into_inner());
        if bytes.is_some() && *saved != bytes {
            write(dir, bytes.as_deref().unwrap_or_default())?;
            *saved = bytes;
        }
        Ok(())
    }
}

/// Something about a space is different.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum SpaceEvent {
    /// See [`Broker::members`](crate::Broker::members).
    MembersChanged { database: DatabaseId, space: u64 },
    /// See [`Broker::space_state`](crate::Broker::space_state). Comes again only after somebody has
    /// asked for the state.
    StateChanged { database: DatabaseId, space: u64 },
    /// See [`Broker::away`](crate::Broker::away).
    StageChanged { database: DatabaseId, space: u64 },
    /// What the user calls somebody or something, or how far another device of the user is, see
    /// [`Broker::pairing`](crate::Broker::pairing).
    PairingChanged,
}

#[derive(Default)]
struct Waiting {
    events: BTreeSet<SpaceEvent>,
    is_closed: bool,
}

#[derive(Default)]
struct Reader {
    waiting: Mutex<Waiting>,
    ready: Condvar,
}

impl Reader {
    fn lock(&self) -> MutexGuard<'_, Waiting> {
        self.waiting.lock().unwrap_or_else(|err| err.into_inner())
    }
}

#[derive(Default)]
pub(crate) struct SpaceLog(Mutex<Vec<Weak<Reader>>>);

impl SpaceLog {
    pub fn subscribe(&self) -> SpaceEvents {
        let reader = Arc::new(Reader::default());
        let mut readers = self.0.lock().unwrap_or_else(|err| err.into_inner());
        readers.push(Arc::downgrade(&reader));
        SpaceEvents(reader)
    }

    fn each(&self, change: impl Fn(&mut Waiting)) {
        let mut readers = self.0.lock().unwrap_or_else(|err| err.into_inner());
        readers.retain(|reader| {
            let Some(reader) = reader.upgrade() else {
                return false;
            };
            change(&mut reader.lock());
            reader.ready.notify_all();
            true
        });
    }

    pub fn tell(&self, event: SpaceEvent) {
        self.each(|waiting| {
            waiting.events.insert(event);
        });
    }

    pub fn close(&self) {
        self.each(|waiting| waiting.is_closed = true);
    }
}

/// Changes since [`Broker::space_events`](crate::Broker::space_events). The same change comes only
/// once if nobody has read it in between, so nothing is ever lost.
pub struct SpaceEvents(Arc<Reader>);

impl SpaceEvents {
    /// The broker has ended, and nothing comes anymore.
    pub(crate) fn is_closed(&self) -> bool {
        self.0.lock().is_closed
    }

    /// `None` after this time, or at once if the broker has ended.
    pub fn next(&self, timeout: Duration) -> Option<SpaceEvent> {
        let end = Instant::now() + timeout;
        let mut waiting = self.0.lock();
        loop {
            if let Some(event) = waiting.events.pop_first() {
                return Some(event);
            }
            let left = end.saturating_duration_since(Instant::now());
            if waiting.is_closed || left.is_zero() {
                return None;
            }
            let woken = self.0.ready.wait_timeout(waiting, left);
            waiting = woken.unwrap_or_else(|err| err.into_inner()).0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use frt_sync::crypto::{ConnectionKey, DeviceSecret, InviteSecret, PersonSecret};
    use frt_sync::identity::{DeviceCert, Invitation, SpaceDatabase, invite_secret_hash};

    const DB: DatabaseId = [7; 32];
    const OWN: DeviceKey = DeviceKey([1; 32]);
    const ME: PersonKey = PersonKey([9; 32]);
    const OTHER: DeviceKey = DeviceKey([2; 32]);

    fn space(devices: &[DeviceKey], invited_until: Option<u64>) -> Space {
        Space {
            name: Name::new("Kitchen").ok(),
            members: vec![Member {
                person: PersonKey([9; 32]),
                role: Role::Owner,
                name: Name::new("Ana").ok(),
                devices: devices.to_vec(),
            }],
            invited_until,
            has_server: false,
            removed: false,
        }
    }

    #[test]
    fn a_store_cannot_fill_the_memory_with_invented_spaces() {
        let mut spaces = Spaces::default();
        spaces.add_database(DB, OWN);
        let many = vec![OWN; 1_000];
        for number in 0..1_000 {
            spaces.set(DB, number, space(&many, None));
            spaces.set_stage(DB, 1_000_000 + number, Stage::Asking);
        }
        let kept = spaces.databases[&DB].spaces.len();
        assert_eq!(kept, MAX_LISTED / 1_002);
        // What is known can still change, and another space can take the place of one that is gone.
        assert!(!spaces.set(DB, 5_000, space(&many, None)));
        assert!(spaces.set(DB, 0, space(&many[1..], None)));
        assert!(!spaces.set(DB, 5_000, space(&many, None)));
        spaces.set_stage(DB, 1, Stage::Leaving { is_deleted: false });
        assert!(spaces.set(DB, 5_000, space(&many, None)));
        let database = &spaces.databases[&DB];
        let sizes = database.spaces.values().map(Space::size);
        assert_eq!(database.listed, sizes.sum::<usize>());

        for number in 0..2 * MAX_AWAY as u64 {
            spaces.set_stage(DB, 2_000_000 + number, Stage::Asking);
        }
        assert_eq!(spaces.databases[&DB].away.len(), MAX_AWAY);
        assert!(spaces.set_stage(DB, 1_000_000, Stage::WaitingForHome));
    }

    #[test]
    fn a_database_is_shared_while_somebody_else_can_have_something_for_it() {
        for (devices, invited, expected) in [
            (&[OWN][..], None, false),
            (&[OWN, OTHER], None, true),
            (&[OWN], Some(101), true),
            (&[OWN], Some(100), false),
            // Removed.
            (&[OTHER], Some(101), false),
            (&[], None, false),
        ] {
            let mut spaces = Spaces::default();
            spaces.add_database(DB, OWN);
            assert!(!spaces.is_shared(DB, 100));
            spaces.set(DB, 1, space(&[OWN], None));
            spaces.set(DB, 2, space(devices, invited));
            assert_eq!(spaces.is_shared(DB, 100), expected, "{devices:?}");
            assert_eq!(spaces.shared(100).contains(&DB), expected);
        }
    }

    #[test]
    fn a_removal_stays_when_the_store_opens_again() {
        let mut spaces = Spaces::default();
        spaces.add_database(DB, OWN);
        let before = space(&[OWN, OTHER], None);
        let removed = Space {
            removed: true,
            ..before.clone()
        };
        assert!(spaces.set(DB, 1, before.clone()));
        assert!(spaces.is_shared(DB, 0));
        assert!(spaces.set(DB, 1, removed));
        assert!(!spaces.set(DB, 1, before));
        assert!(spaces.was_removed(DB, 1) && !spaces.is_shared(DB, 0));
    }

    /// The store deletes its copy by itself. The user still sees what has happened, until they put it away.
    #[test]
    fn a_space_that_was_taken_away_stays_in_the_list_until_the_user_has_seen_it() {
        let mut spaces = Spaces::default();
        spaces.add_database(DB, OWN);
        spaces.set(DB, 1, space(&[OWN, OTHER], Some(100)));
        assert!(!spaces.put_away(DB, 1, true), "nobody has removed it");
        // Also if the store had no time to say why.
        assert!(spaces.set_stage(DB, 1, Stage::Deleting));
        assert!(spaces.was_removed(DB, 1) && spaces.is_busy(DB));
        assert!(spaces.set_stage(DB, 1, Stage::Gone));
        assert!(spaces.was_removed(DB, 1) && !spaces.is_busy(DB) && !spaces.is_shared(DB, 0));
        let mut again = Spaces::default();
        again.add_database(DB, OWN);
        again.add_list(spaces.to_list());
        for spaces in [&mut spaces, &mut again] {
            assert_eq!(
                (spaces.was_removed(DB, 1), spaces.spaces_of(DB)),
                (true, vec![1])
            );
            assert!(spaces.put_away(DB, 1, false));
            assert!(spaces.spaces_of(DB).is_empty() && !spaces.put_away(DB, 1, false));
        }

        // The store has told that it was removed, but not yet that its copy goes.
        let removed = Space {
            removed: true,
            ..space(&[OWN, OTHER], None)
        };
        spaces.set(DB, 2, removed);
        assert!(!spaces.put_away(DB, 2, false));
        assert!(spaces.put_away(DB, 2, true));
        assert!(spaces.spaces_of(DB).is_empty());
    }

    fn invited(space: u64, expires: u64) -> Invited {
        Invited {
            space,
            secret_hash: Hash([space as u8; 32]),
            role: Some(Role::Writer),
            expires,
            used_by: None,
            computer: None,
            is_withdrawn: false,
        }
    }

    fn request(space: u64, device: u8, is_look: bool) -> JoinRequest {
        let device = DeviceSecret::from_seed([device; 32]);
        let cert = DeviceCert::for_device(&PersonSecret::from_seed([4; 32]), &device);
        let secret = InviteSecret::from_bytes([5; 32]);
        let invitation = Invitation {
            space,
            space_name: String::new(),
            owner_person: PersonKey([9; 32]),
            owner_device: OWN,
            connection: ConnectionKey([0; 32]),
            addresses: vec![],
            server: None,
            database: SpaceDatabase {
                publisher: [0; 32],
                app: String::new(),
                version: 1,
                database: String::new(),
                schema_hash: [0; 32],
            },
            expires: 0,
            secret,
        };
        let sign = if is_look {
            JoinRequest::look
        } else {
            JoinRequest::create
        };
        sign(&invitation, &device, cert).unwrap()
    }

    #[test]
    fn an_invitation_of_the_user_admits_one_device() {
        let mut spaces = Spaces::default();
        spaces.add_database(DB, OWN);
        let secret = InviteSecret::from_bytes([5; 32]);
        let new = Invited {
            secret_hash: invite_secret_hash(&secret),
            ..invited(1, 200)
        };
        spaces.invited(DB, new, 100);
        // A look uses up nothing, and another space or a time after the end is none of it.
        assert_eq!(spaces.admit(DB, &request(1, 7, true), ME, 100), None);
        assert_eq!(spaces.admit(DB, &request(2, 7, false), ME, 100), None);
        assert_eq!(spaces.admit(DB, &request(1, 7, false), ME, 200), None);
        let mut changed = request(1, 7, false);
        changed.invite_mac[0] ^= 1;
        assert_eq!(spaces.admit(DB, &changed, ME, 100), None);
        assert_eq!(
            spaces.admit(DB, &request(1, 7, false), ME, 100),
            Some(Some(Role::Writer))
        );
        assert_eq!(spaces.admit(DB, &request(1, 8, false), ME, 100), None);
        // The same one can ask again, also after the end and after a restart.
        let list = spaces.to_list();
        let mut again = Spaces::default();
        again.add_database(DB, OWN);
        again.add_list(list);
        for spaces in [&mut spaces, &mut again] {
            assert_eq!(
                spaces.admit(DB, &request(1, 7, false), ME, 300),
                Some(Some(Role::Writer))
            );
            assert_eq!(spaces.admit(DB, &request(1, 8, false), ME, 100), None);
        }
    }

    #[test]
    fn a_lost_computer_cannot_use_its_invitation_again() {
        let (lost, other) = (ConnectionKey([20; 32]), ConnectionKey([21; 32]));
        let mut spaces = Spaces::default();
        spaces.add_database(DB, OWN);
        let secret = InviteSecret::from_bytes([5; 32]);
        for (space, computer) in [(1, lost), (2, other), (3, lost)] {
            let new = Invited {
                secret_hash: invite_secret_hash(&secret),
                role: None,
                computer: Some(computer),
                ..invited(space, 200)
            };
            spaces.invited(DB, new, 100);
        }
        let person = PersonSecret::from_seed([4; 32]).public();
        let come = |spaces: &mut Spaces, space: u8| {
            let request = request(space.into(), 6 + space, false);
            spaces.admit(DB, &request, person, 100)
        };
        assert_eq!(
            [1, 2].map(|space| come(&mut spaces, space)),
            [Some(None); 2]
        );
        spaces.withdraw_own_invitations(lost);
        // Also after a restart, and it is still known which device was let in.
        let list = spaces.to_list();
        let mut again = Spaces::default();
        again.add_database(DB, OWN);
        again.add_list(list);
        for spaces in [&mut spaces, &mut again] {
            let all = [1, 2, 3].map(|space| come(spaces, space));
            assert_eq!(all, [None, Some(None), None]);
            let device = |number| DeviceSecret::from_seed([number; 32]).public();
            assert_eq!(spaces.computers(DB, 1), BTreeMap::from([(device(7), lost)]));
            assert_eq!(
                spaces.computers(DB, 2),
                BTreeMap::from([(device(8), other)])
            );
            assert!(spaces.computers(DB, 3).is_empty());
        }
    }

    #[test]
    fn a_space_that_is_not_here_counts_while_something_is_left_to_do() {
        let mut spaces = Spaces::default();
        spaces.add_database(DB, OWN);
        let look = |spaces: &mut Spaces, stage, shared, busy| {
            assert!(spaces.set_stage(DB, 1, stage), "{stage:?}");
            assert!(!spaces.set_stage(DB, 1, stage));
            assert_eq!(
                (spaces.is_shared(DB, 0), spaces.is_busy(DB)),
                (shared, busy),
                "{stage:?}"
            );
        };
        spaces.begin(DB, 1, Why::Look);
        assert!(spaces.is_shared(DB, 0) && spaces.is_busy(DB));
        let preview = Stage::Preview {
            members: 1,
            rows: 2,
        };
        look(&mut spaces, preview, false, false);
        spaces.begin(DB, 1, Why::Look);
        assert_eq!(spaces.forget_looks(DB), [1]);
        assert!(spaces.away(DB, 1).is_none());

        spaces.begin(DB, 1, Why::Join);
        assert!(spaces.is_shared(DB, 0) && !spaces.is_busy(DB));
        assert_eq!(spaces.forget_looks(DB), []);
        look(&mut spaces, Stage::WaitingForHome, true, false);
        look(
            &mut spaces,
            Stage::Copying { done: 1, total: 2 },
            true,
            false,
        );
        // It is only moving in.
        look(
            &mut spaces,
            Stage::Copying { done: 2, total: 2 },
            true,
            true,
        );
        spaces.set(DB, 1, space(&[OWN], None));
        look(&mut spaces, Stage::Joined, false, false);

        look(
            &mut spaces,
            Stage::Leaving { is_deleted: false },
            true,
            true,
        );
        assert_eq!(spaces.spaces_of(DB), []);
        look(
            &mut spaces,
            Stage::Leaving { is_deleted: true },
            true,
            false,
        );
        look(&mut spaces, Stage::Gone, false, false);
        // That is never forgotten.
        let mut again = Spaces::default();
        again.add_database(DB, OWN);
        again.add_list(spaces.to_list());
        let left = Away {
            why: Why::Leave,
            stage: Stage::Gone,
        };
        assert_eq!(again.away(DB, 1), Some(left));
    }

    #[test]
    fn an_audience_consists_of_people_and_not_of_devices() {
        let mut spaces = Spaces::default();
        spaces.add_database(DB, OWN);
        spaces.set(DB, 1, space(&[OWN, OTHER], None));
        let removed = Space {
            removed: true,
            ..space(&[OTHER], None)
        };
        spaces.set(DB, 2, removed);
        // A database that is not installed.
        spaces.set([8; 32], 1, space(&[OWN], None));
        let audience = |is_cut_off| Audience {
            people: BTreeSet::from([PersonKey([9; 32])]),
            is_cut_off,
        };
        let expected = BTreeMap::from([((DB, 1), audience(false)), ((DB, 2), audience(true))]);
        assert_eq!(spaces.audiences(), (expected, true));
        let unknown = Spaces::load(Path::new("/nowhere"), &[(DB, OWN)]);
        assert_eq!(unknown.audiences(), (BTreeMap::new(), false));
    }

    #[test]
    fn an_invitation_ends() {
        let mut spaces = Spaces::default();
        spaces.add_database(DB, OWN);
        spaces.set(DB, 1, space(&[OWN], Some(50)));
        spaces.set(DB, 2, space(&[OWN], None));
        assert_eq!(spaces.next_end(100), None);
        for (space, expires) in [(1, 200), (2, 150), (1, 120)] {
            // The last one is an older one, which changes nothing.
            spaces.invited(DB, invited(space, expires), 100);
        }
        assert_eq!(spaces.next_end(100), Some(150));
        assert_eq!(spaces.next_end(150), Some(200));
        assert!(!spaces.is_shared(DB, 200));
    }

    struct Dir(std::path::PathBuf);

    impl Dir {
        fn new() -> Self {
            let name = format!("frt-spaces-{}", std::process::id());
            let path = std::env::temp_dir().join(name);
            fs::create_dir(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn without_the_file_every_database_is_shared_until_its_store_has_opened() {
        let dir = Dir::new();
        let own = [(DB, OWN), ([8; 32], OWN)];
        let load = || Directory::new(Spaces::load(&dir.0, &own));
        let first = load();
        assert_eq!(first.lock().shared(0).len(), 2);
        first.lock().opened(DB);
        first.lock().set(DB, 3, space(&[OWN, OTHER], Some(5)));
        // The other one is still unknown.
        first.save(&dir.0).unwrap();
        assert!(!dir.0.join(NAME).exists());
        first.lock().opened([8; 32]);
        first.save(&dir.0).unwrap();
        assert_eq!(first.lock().shared(0), BTreeSet::from([DB]));

        let again = load();
        let expected = space(&[OWN, OTHER], Some(5));
        assert_eq!(again.lock().databases[&DB].spaces[&3], expected);
        assert_eq!(again.lock().shared(0), BTreeSet::from([DB]));
        // One that is gone does not come back.
        let left = Spaces::load(&dir.0, &own[1..]);
        assert_eq!(left.spaces_of(DB), []);

        let good = fs::read(dir.0.join(NAME)).unwrap();
        for bytes in [
            &good[..good.len() - 1],
            &good[1..],
            &[],
            &[&good[..], &[0]].concat(),
        ] {
            fs::write(dir.0.join(NAME), bytes).unwrap();
            assert_eq!(load().lock().shared(0).len(), 2);
        }
    }

    #[test]
    fn a_reader_hears_the_same_change_once() {
        let log = SpaceLog::default();
        let events = log.subscribe();
        let changed = |space| SpaceEvent::MembersChanged {
            database: DB,
            space,
        };
        for space in [1, 2, 1] {
            log.tell(changed(space));
        }
        drop(log.subscribe());
        log.close();
        assert_eq!(events.next(Duration::MAX / 4), Some(changed(1)));
        assert_eq!(events.next(Duration::ZERO), Some(changed(2)));
        assert_eq!(events.next(Duration::from_secs(60)), None);
    }
}
