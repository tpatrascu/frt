//! What the rules need from a database.

use std::collections::BTreeMap;

use crate::apply::Refusal;
use crate::contact::Contact;
use crate::crypto::{ConnectionKey, DeviceKey, EpochKey, PersonKey, SpaceTag};
use crate::envelope::{Envelope, HomeCheckpoint};
use crate::errors::{Result, Stop};
use crate::governance::{DeviceRecord, LogPayload, Role};
use crate::hash::LtHash16;
use crate::message::RemovedNotice;
use crate::names::{Name, PersonCard};
use crate::schema::{IndexNo, TableNo};
use crate::server::Server;
use crate::value::{Key, Row, Value};

/// One row before and after something. It was inserted if `old` is missing, and deleted if `new`
/// is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RowChange {
    pub table: TableNo,
    pub key: Key,
    pub old: Option<Row>,
    pub new: Option<Row>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Hash(pub [u8; 32]);

/// Stored key material for one epoch of a space (`frt_epochs`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EpochRecord {
    pub epoch: u64,
    pub key: EpochKey,
    pub space_tag: SpaceTag,
}

/// Stored one-time invitation (`frt_invites`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InviteRecord {
    pub secret_hash: Hash,
    /// `None` if it is only for another device of whoever has made it. That brings no new member, so
    /// every member can make one.
    pub role: Option<Role>,
    /// From this second on (Unix time), nobody can use it anymore.
    pub expires: u64,
    /// The device that has used it. Only this one may ask again, because the answer can get lost.
    pub used_by: Option<DeviceKey>,
}

impl InviteRecord {
    pub fn is_open(&self, now_secs: u64) -> bool {
        self.used_by.is_none() && now_secs < self.expires
    }
}

/// The state of a space on this device (`frt_space`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Meta {
    /// The device that decides the order.
    pub home: DeviceKey,
    /// Home term (starts at 1; moving the home in Y4 increments it).
    pub term: u64,
    /// What the owners call the space. `None` until one of them has said it.
    pub name: Option<Name>,
    /// The server that an owner has entered.
    pub server: Option<Server>,
    /// Current encryption epoch (starts at 1; incremented on member/device removal).
    pub epoch: u64,
    /// The tag of its key. This device may not have the key yet, and takes no other one.
    pub epoch_tag: SpaceTag,
    /// The number of the next own change. It must never be derived from the outbox, which is empty
    /// once everything is confirmed.
    pub next_number: u64,
    /// The number of the last entry in the log.
    pub log_number: u64,
    /// Hash over the log up to there.
    pub log_hash: Hash,
    /// Last home-signed checkpoint verified on this device (`checkpoint.log_number <= log_number`).
    pub checkpoint: Option<HomeCheckpoint>,
    /// Tamper-resistant incremental hash of all confirmed rows.
    pub row_lthash: LtHash16,
    /// Why the space takes no more changes until it is repaired.
    pub stopped: Option<Stop>,
    /// Only on the home: entries that it gave out and does not have anymore.
    pub lost: Option<LostEntries>,
    /// Only on the home: another device has said that it has its own changes up to this number. Giving
    /// them a place in the log does not mean that anybody else has them.
    pub arrived: u64,
}

/// Who has shown with a checkpoint of the home that its log was longer before. It is stored, so that
/// a home that is restarted meanwhile does not give out the same numbers again.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LostEntries {
    /// When the home has first heard of it, by its own clock.
    pub since_ms: u64,
    /// What each device has said last, if it is more than the home has.
    pub claims: BTreeMap<DeviceKey, Claim>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Claim {
    /// [`Have::said_ms`](crate::message::Have::said_ms) of the message that said it.
    pub said_ms: u64,
    /// The last number that the home has signed there.
    pub end: u64,
}

impl Meta {
    /// Compact 32-byte digest of all confirmed rows (`LtHash16::digest()`).
    pub fn row_hash(&self) -> Hash {
        self.row_lthash.digest()
    }
}

/// An own payload (data change or governance op) without a place in the log (`frt_outbox`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutboxEntry {
    pub number: u64,
    pub payload: LogPayload,
    pub state: OutboxState,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OutboxState {
    /// The rows that are different because of the change, so that it can be undone.
    Applied(Vec<RowChange>),
    /// It does not apply at the moment. It stays in the outbox, because only the log decides.
    Blocked,
}

/// A payload at its place in the common order (`frt_log`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogEntry {
    pub number: u64,
    pub term: u64,
    pub epoch: u64,
    pub device: DeviceKey,
    /// The number that the device gave the payload.
    pub device_number: u64,
    pub payload: LogPayload,
    /// Whether it applied. All devices agree on that.
    pub applied: bool,
    /// Hash over the log up to this entry.
    pub hash: Hash,
    /// Optional home-signed batch/order proof bytes stored with the entry for peer relaying.
    pub order_sig: Option<Vec<u8>>,
}

/// How much to read or send at once. The first element always counts as fitting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limit {
    pub count: usize,
    /// For everything together that is encoded.
    pub bytes: usize,
}

impl Limit {
    pub const NONE: Limit = Limit::count(usize::MAX);

    pub const fn count(count: usize) -> Self {
        let bytes = usize::MAX;
        Self { count, bytes }
    }

    /// Whether another payload of `len` bytes fits behind `count` others with `bytes`.
    pub fn fits(self, count: usize, bytes: usize, len: usize) -> bool {
        count < self.count && (count == 0 || bytes.saturating_add(len) <= self.bytes)
    }
}

/// What is known of an envelope in `frt_carried` without reading it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Carried {
    /// The number of its last change. That of the first one is in the key.
    pub last: u64,
    pub bytes: u64,
}

/// What this device knows about a mailbox (`frt_mail`). It never leaves the device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MailRecord {
    /// What the rest is about. Once it is not the server of the space anymore, this device still has
    /// to tell the others through it, see [`crate::mail`].
    pub server: Server,
    /// When the server was removed from the space: the last number of the log then, and the Unix time
    /// in seconds.
    pub left: Option<(u64, u64)>,
    /// Until then, this device leaves it to others to tell the server about the space first, because it
    /// does not know all its names: a Unix time in seconds. 0 if it has just joined and nobody has asked
    /// yet.
    pub waits_until: Option<u64>,
    /// What the mailbox has to remember. Only the sync service reads it.
    pub memory: Vec<u8>,
}

/// Whose changes a transaction writes. This never decides what is written, only how much time live
/// views may take for it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Origin {
    /// A change that was made on this device.
    #[default]
    Own,
    /// Changes that this device takes from others.
    Others,
}

/// What is written together with the rows. Whatever is not in it stays as it is.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Records {
    pub origin: Origin,
    pub meta: Option<Meta>,
    /// At most one for each number.
    pub outbox: BTreeMap<u64, OutboxWrite>,
    /// New entries.
    pub log: Vec<LogEntry>,
    /// The number of the last change that was taken from a device.
    pub seen: BTreeMap<DeviceKey, u64>,
    /// Membership updates (`Some(role)` upserts, `None` deletes).
    pub members: BTreeMap<PersonKey, Option<Role>>,
    /// Device updates (upserts).
    pub devices: BTreeMap<DeviceKey, DeviceRecord>,
    /// Epoch key updates (upserts).
    pub epochs: BTreeMap<u64, EpochRecord>,
    /// Invitation updates (upserts).
    pub invites: BTreeMap<Hash, InviteRecord>,
    /// Keys of epochs that will begin (`None` deletes).
    pub new_keys: BTreeMap<SpaceTag, Option<EpochKey>>,
    /// Notices for removed devices (upserts).
    pub removals: BTreeMap<DeviceKey, RemovedNotice>,
    /// The connection keys of removed devices whose contact is deleted (upserts).
    pub removed_keys: BTreeMap<DeviceKey, ConnectionKey>,
    /// Contacts of devices (`None` deletes).
    pub contacts: BTreeMap<DeviceKey, Option<Contact>>,
    /// The names that people have chosen (`None` deletes).
    pub cards: BTreeMap<PersonKey, Option<PersonCard>>,
    /// Changes of others that are not in the log yet, by author and first number (`None` deletes).
    pub carried: BTreeMap<(DeviceKey, u64), Option<Envelope>>,
    /// The own changes that have got their place in the log and did not apply, and why. A decision
    /// about members has no reason.
    pub refused: BTreeMap<u64, Option<Refusal>>,
    /// What is known about the mailbox (`Some(None)` deletes).
    pub mail: Option<Option<MailRecord>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OutboxWrite {
    Add(LogPayload, OutboxState),
    /// The payload itself never becomes another one.
    SetState(OutboxState),
    Remove,
}

/// Transactions on one space, one after the other.
///
/// Reading begins a transaction, and [`Tx::write`] ends it. So everything that was read since the
/// last write belongs to the same moment.
pub trait Tx {
    fn get(&self, table: TableNo, key: &Key) -> Result<Option<Row>>;

    /// The key of the visible row that has these values in a unique index. None of them is `NULL`.
    fn unique_owner(&self, index: IndexNo, values: &[Value]) -> Result<Option<Key>>;

    /// `None` if this device does not have the space.
    fn meta(&self) -> Result<Option<Meta>>;

    /// All own payloads without a place in the log, by number.
    fn outbox(&self) -> Result<Vec<OutboxEntry>>;

    /// Entries of the log, beginning with the number `from`. Their proofs count for the bytes of the
    /// limit too, because one can be much larger than what it proves.
    fn log(&self, from: u64, limit: Limit) -> Result<Vec<LogEntry>>;

    /// The number of the last change that was taken from each device.
    fn seen(&self) -> Result<BTreeMap<DeviceKey, u64>>;

    /// Active members and their roles (`frt_members`).
    fn members(&self) -> Result<BTreeMap<PersonKey, Role>>;

    /// Certified devices known to this space (`frt_devices`).
    fn devices(&self) -> Result<BTreeMap<DeviceKey, DeviceRecord>>;

    /// Epoch keys retained by this space (`frt_epochs`).
    fn epochs(&self) -> Result<BTreeMap<u64, EpochRecord>>;

    /// Owner's one-time invitations (`frt_invites`).
    fn invites(&self) -> Result<BTreeMap<Hash, InviteRecord>>;

    /// The keys that belong to removals which are not in the log yet (`frt_new_keys`): own ones, and
    /// those that a mailbox has brought before the removal. They have no epoch before that.
    fn new_keys(&self) -> Result<BTreeMap<SpaceTag, EpochKey>>;

    /// What removed devices will be told (`frt_removals`). A notice is here before the removal is
    /// in the log, so it counts only once the device is no longer active.
    fn removals(&self) -> Result<BTreeMap<DeviceKey, RemovedNotice>>;

    /// Who is at the other end when a removed device comes for its notice (`frt_removed_keys`).
    /// Its contact is deleted, and with it where it was.
    fn removed_keys(&self) -> Result<BTreeMap<DeviceKey, ConnectionKey>>;

    /// Where the devices can be reached (`frt_contacts`), also this one.
    fn contacts(&self) -> Result<BTreeMap<DeviceKey, Contact>>;

    /// The names that people have chosen (`frt_cards`), also the one of this device's person.
    fn cards(&self) -> Result<BTreeMap<PersonKey, PersonCard>>;

    /// Changes of others that are not in the log yet (`frt_carried`), by author and first number.
    /// See [`crate::carry`].
    fn carried(&self) -> Result<BTreeMap<(DeviceKey, u64), Carried>>;

    /// One of them, as its author has signed it.
    fn carried_envelope(&self, author: DeviceKey, number: u64) -> Result<Option<Envelope>>;

    /// What is known about the mailbox of this space (`frt_mail`).
    fn mail(&self) -> Result<Option<MailRecord>>;

    /// Write and commit everything or nothing.
    ///
    /// Each row is written at most once. A row that is not as `old` says is a mistake in our code,
    /// and so is a record that does not fit those that are there.
    fn write(&mut self, difference: &[RowChange], records: &Records) -> Result<()>;
}
