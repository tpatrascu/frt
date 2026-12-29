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
//! If it is missing or damaged, every database counts as shared until its store has opened once.
//! Nothing is lost then, because the stores know everything themselves.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, Weak};
use std::time::{Duration, Instant};

use frt_ipc::{Decoder, Encoder, HandleCursor, HandleSet};
use frt_store::own::Role;
use frt_store::sync::Member;
use frt_sync::crypto::{DeviceKey, PersonKey};

use crate::grants::DatabaseId;
use crate::proto::{MemberRecord, SpaceList, SpaceRecord};
use crate::state::BROKER_FILE_MODE;

const MAGIC: &[u8; 8] = b"FRTSPAC\0";
const FORMAT: u16 = 1;
const NAME: &str = "spaces";
/// Enough for a million devices.
const MAX_FILE_BYTES: u64 = 64 << 20;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Space {
    pub members: Vec<Member>,
    pub invited_until: Option<u64>,
    /// Then the members are the ones from before.
    pub removed: bool,
}

#[derive(Debug, Default)]
struct Database {
    /// The own device. `None` if the broker does not have this database.
    own: Option<DeviceKey>,
    spaces: BTreeMap<u64, Space>,
    /// Nothing is known until the store has opened.
    is_unknown: bool,
}

/// See the top of this file. No clock.
#[derive(Debug, Default)]
pub(crate) struct Spaces {
    databases: BTreeMap<DatabaseId, Database>,
}

impl Space {
    /// Whether somebody else can have something for it. Not if this computer is no longer in it.
    fn is_shared(&self, own: Option<DeviceKey>, now_secs: u64) -> bool {
        let mut devices = self.members.iter().flat_map(|member| &member.devices);
        let is_member = devices.clone().any(|&device| Some(device) == own);
        let has_others = devices.any(|&device| Some(device) != own);
        let is_invited = self.invited_until.is_some_and(|until| until > now_secs);
        !self.removed && is_member && (has_others || is_invited)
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

    /// Returns whether something is different now. A removal stays, because the store remembers it
    /// only until it closes.
    pub fn set(&mut self, id: DatabaseId, space: u64, mut now: Space) -> bool {
        let database = self.databases.entry(id).or_default();
        now.removed |= database
            .spaces
            .get(&space)
            .is_some_and(|space| space.removed);
        let before = database.spaces.insert(space, now);
        before.as_ref() != database.spaces.get(&space)
    }

    /// An invitation counts before the store tells about it.
    pub fn invited(&mut self, id: DatabaseId, space: u64, until: u64) {
        let database = self.databases.entry(id).or_default();
        if let Some(space) = database.spaces.get_mut(&space) {
            space.invited_until = space.invited_until.max(Some(until));
        }
    }

    pub fn members(&self, id: DatabaseId, space: u64) -> Option<&[Member]> {
        let space = self.databases.get(&id)?.spaces.get(&space)?;
        Some(&space.members)
    }

    pub fn was_removed(&self, id: DatabaseId, space: u64) -> bool {
        let space = self.databases.get(&id).and_then(|db| db.spaces.get(&space));
        space.is_some_and(|space| space.removed)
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
                    || spaces.any(|space| space.is_shared(database.own, now_secs)))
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
        let mut list = SpaceList { spaces: vec![] };
        for (&database, known) in &self.databases {
            for (&number, space) in &known.spaces {
                list.spaces.push(SpaceRecord {
                    database,
                    space: number,
                    members: space.members.iter().map(record).collect(),
                    invited_until: space.invited_until,
                    removed: space.removed,
                });
            }
        }
        list
    }

    fn add_list(&mut self, list: SpaceList) {
        for record in list.spaces {
            let space = Space {
                members: record.members.iter().filter_map(member).collect(),
                invited_until: record.invited_until,
                removed: record.removed,
            };
            // Not for databases that are gone.
            if let Some(database) = self.databases.get_mut(&record.database) {
                database.spaces.insert(record.space, space);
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
        devices: member.devices.iter().map(|device| device.0).collect(),
    }
}

/// `None` if there is no such role.
pub(crate) fn member(record: &MemberRecord) -> Option<Member> {
    Some(Member {
        person: PersonKey(record.person),
        role: Role::from_u16(record.role.into())?,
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

    const DB: DatabaseId = [7; 32];
    const OWN: DeviceKey = DeviceKey([1; 32]);
    const OTHER: DeviceKey = DeviceKey([2; 32]);

    fn space(devices: &[DeviceKey], invited_until: Option<u64>) -> Space {
        Space {
            members: vec![Member {
                person: PersonKey([9; 32]),
                role: Role::Owner,
                devices: devices.to_vec(),
            }],
            invited_until,
            removed: false,
        }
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

    #[test]
    fn an_invitation_ends() {
        let mut spaces = Spaces::default();
        spaces.add_database(DB, OWN);
        spaces.set(DB, 1, space(&[OWN], Some(50)));
        spaces.set(DB, 2, space(&[OWN], None));
        assert_eq!(spaces.next_end(100), None);
        spaces.invited(DB, 1, 200);
        spaces.invited(DB, 2, 150);
        // An older one changes nothing.
        spaces.invited(DB, 1, 120);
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
