//! What the rules need from a database.

use std::collections::BTreeMap;

use crate::change::Change;
use crate::errors::{Result, Stop};
use crate::schema::{IndexNo, TableNo};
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

/// The random number of a device.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct DeviceId(pub u64);

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Hash(pub [u8; 32]);

/// The state of a space on this device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Meta {
    /// The device that decides the order.
    pub home: DeviceId,
    /// The number of the next own change. It must never be derived from the outbox, which is empty
    /// once everything is confirmed.
    pub next_number: u64,
    /// The number of the last entry in the log.
    pub log_number: u64,
    /// Hash over the log up to there.
    pub log_hash: Hash,
    /// Hash of all confirmed rows.
    pub row_hash: Hash,
    /// Why the space takes no more changes until it is repaired.
    pub stopped: Option<Stop>,
}

/// An own change without a place in the log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutboxEntry {
    pub number: u64,
    pub change: Change,
    pub state: OutboxState,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OutboxState {
    /// The rows that are different because of the change, so that it can be undone.
    Applied(Vec<RowChange>),
    /// It does not apply at the moment. It stays in the outbox, because only the log decides.
    Blocked,
}

/// A change at its place in the common order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogEntry {
    pub number: u64,
    pub device: DeviceId,
    /// The number that the device gave the change.
    pub device_number: u64,
    pub change: Change,
    /// Whether it applied. All devices agree on that.
    pub applied: bool,
    /// Hash over the log up to this entry.
    pub hash: Hash,
}

/// How much to read or send at once. The first element always counts as fitting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limit {
    pub count: usize,
    /// For all encoded changes together.
    pub bytes: usize,
}

impl Limit {
    pub const NONE: Limit = Limit::count(usize::MAX);

    pub const fn count(count: usize) -> Self {
        let bytes = usize::MAX;
        Self { count, bytes }
    }

    /// Whether another change of `len` bytes fits behind `count` others with `bytes`.
    pub fn fits(self, count: usize, bytes: usize, len: usize) -> bool {
        count < self.count && (count == 0 || bytes.saturating_add(len) <= self.bytes)
    }
}

/// What is written together with the rows. Whatever is not in it stays as it is.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Records {
    pub meta: Option<Meta>,
    /// At most one for each number.
    pub outbox: BTreeMap<u64, OutboxWrite>,
    /// New entries.
    pub log: Vec<LogEntry>,
    /// The number of the last change that was taken from a device.
    pub seen: BTreeMap<DeviceId, u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OutboxWrite {
    Add(Change, OutboxState),
    /// The change itself never becomes another one.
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

    /// All own changes without a place in the log, by number.
    fn outbox(&self) -> Result<Vec<OutboxEntry>>;

    /// Entries of the log, beginning with the number `from`.
    fn log(&self, from: u64, limit: Limit) -> Result<Vec<LogEntry>>;

    /// The number of the last change that was taken from each device.
    fn seen(&self) -> Result<BTreeMap<DeviceId, u64>>;

    /// Write and commit everything or nothing.
    ///
    /// Each row is written at most once. A row that is not as `old` says is a mistake in our code,
    /// and so is a record that does not fit those that are there.
    fn write(&mut self, difference: &[RowChange], records: &Records) -> Result<()>;
}
