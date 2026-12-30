//! Everything that runs without a user, and so without limits.
//!
//! Only this file may use a session without a user or a transaction of its own, so that it can be
//! reviewed in one go. A test searches the others for it.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{
    Arc, Mutex, MutexGuard, OnceLock, RwLock, RwLockReadGuard, RwLockWriteGuard, TryLockError, Weak,
};

use fdb::{
    Action, CancelToken, DataType, Database, DbConfig, InMemoryViewOptions, RightsStatement,
    SqlResult, SqlSession, StatementKind, VacuumStep, ViewReader, ViewRows,
};
use frt_sync::apply::Refusal;
use frt_sync::contact::Contact;
use frt_sync::crypto::{
    CryptoError, DeviceKey, DeviceSecret, EpochKey, PersonKey, PersonSecret, SpaceTag,
};
use frt_sync::errors::{Error as SyncError, Result as SyncResult};
use frt_sync::governance::DeviceRecord;
pub use frt_sync::governance::Role;
use frt_sync::identity::DeviceCert;
use frt_sync::join::{preview_space, purge_space};
use frt_sync::message::{JoinResponse, RemovedNotice, SnapshotRequest};
use frt_sync::ordered::{Computed, Member};
use frt_sync::outside::Outside;
use frt_sync::schema::{IndexNo, TableNo};
use frt_sync::snapshot::{
    Answer as CopyAnswer, SnapshotDonor, SnapshotReceiver, forget_join, unfinished_joins,
};
use frt_sync::tx::{
    EpochRecord, Hash, InviteRecord, Limit, LogEntry, Meta, OutboxEntry, Records, RowChange, Tx,
};
use frt_sync::tx_fdb::{FdbStore, FdbTx, LocalTable, LocalWrite, Point, open_local, to_fdb};
use frt_sync::value::{Key, Row, Value};

use crate::answer::is_outdated;
use crate::errors::{Error, Result};
use crate::grant::{AppId, Grant, Rights};
use crate::inbox::Wake;
use crate::index::{Index, Parts, is_ours};
use crate::schema::StoreSchema;
use crate::writer::Writer;

const APPS: &str = "frt_apps";
const ANSWERS: &str = "frt_answers";
const USAGE: &str = "frt_usage";
const INDEXES: &str = "frt_indexes";

/// The store remembers the batches of so many sessions of an app. If another one saves something,
/// the session that has saved nothing for the longest time is forgotten.
const MAX_SESSIONS: usize = 32;

/// No query needs longer, and it could not be open longer either.
const MAX_QUERY_MS: u64 = 30_000;
/// A day.
const MAX_UNREAD_MS: u64 = 86_400_000;

/// Who uses this database.
///
/// Each database is a device of its own. The store has the secret key of this device, but never
/// that of the person, who has only signed that the device is theirs.
#[derive(Debug, Clone)]
pub struct Identity {
    secret: DeviceSecret,
    cert: DeviceCert,
}

impl Identity {
    /// The seed is chosen at random once for each database, and never used for a second one. Two
    /// devices with the same key would destroy the history of their spaces.
    ///
    /// Refuses a certificate that is not valid or belongs to another device.
    pub fn new(seed: [u8; 32], cert: DeviceCert) -> std::result::Result<Self, CryptoError> {
        let secret = DeviceSecret::from_seed(seed);
        cert.verify()?;
        if cert.device != secret.public() || cert.x25519 != secret.x25519_public() {
            return Err(CryptoError::InvalidKey);
        }
        Ok(Self { secret, cert })
    }

    /// Real keys that everybody knows, another person and device for each number. Only for tests,
    /// measurements and the demo.
    pub fn for_tests(number: u8) -> Self {
        let person = PersonSecret::from_seed([number; 32]);
        let secret = DeviceSecret::from_seed([number; 32]);
        let cert = DeviceCert::for_device(&person, &secret);
        Self { secret, cert }
    }

    pub fn device(&self) -> DeviceKey {
        self.cert.device
    }

    /// Whose roles count for the changes of all apps.
    pub fn person(&self) -> PersonKey {
        self.cert.person
    }

    pub fn secret(&self) -> &DeviceSecret {
        &self.secret
    }

    pub fn cert(&self) -> &DeviceCert {
        &self.cert
    }
}

/// The row of an app in `frt_apps`.
///
/// Changing the rights is a transaction of fdb of its own. So the row says beforehand what is
/// about to happen, and opening the store finishes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Installed {
    /// The user has exactly these rights.
    Ready(Grant),
    /// It has either the old rights or the new ones. There are no old ones for a new app.
    Changing { old: Option<Grant>, new: Grant },
    /// The user may be gone already.
    Removing(Grant),
}

const READY: i32 = 0;
const CHANGING: i32 = 1;
const REMOVING: i32 = 2;

/// Moments at which a crash leaves something different. For tests.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Moment {
    Begin,
    Announced,
    RightsChanged,
    End,
    /// An app wants other indexes than before.
    IndexesNoted,
    IndexCreated,
    IndexDropped,
    #[cfg(test)]
    SourceRead,
}

#[cfg(test)]
type Hook = Box<dyn FnMut(Moment) + Send>;

/// Calls at which tests can substitute a database failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mutation {
    App,
    Rights,
    Delete(&'static str),
    /// Members, keys, contacts and changes of others.
    Message,
    RequestIndex,
    ForgetIndex,
    Space,
    Begin,
    Apply,
    Rollback,
    CreateIndex,
    DropIndex,
    Checkpoint,
    Vacuum,
}

#[cfg(test)]
pub(crate) type MutationHook = Arc<dyn Fn(Mutation) -> fdb::Result<()> + Send + Sync>;

/// Called at every [`Point`] of a transaction that saves a change. Only for tests, which can let
/// it fail or copy the files as they are then.
pub type WriteHook = Arc<dyn Fn(Point) -> SyncResult<()> + Send + Sync>;

/// Something with the whole database, see
/// [`Store::run_unlimited`](crate::store::Store::run_unlimited).
pub type UnlimitedJob<T> = Box<dyn FnOnce(&Arc<Database>) -> T + Send>;

/// The rights of all apps, as fdb has them.
pub(crate) type AllRights = BTreeMap<AppId, Arc<Rights>>;

/// Which batches of a session were saved, and as which own changes of their spaces.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Saved {
    /// The largest number of a batch that was saved.
    last: u64,
    /// Bit `n` says whether `last - n` was saved.
    before: u64,
    /// The numbers of the changes, for each bit that is set. The first one belongs to `last`.
    changes: VecDeque<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Known {
    /// As the own change with this number.
    Saved(u64),
    /// Refused before, or never seen.
    NotSaved,
    /// Too old to know.
    Forgotten,
}

impl Saved {
    pub(crate) fn knows(&self, number: u64) -> Known {
        match self.last.checked_sub(number) {
            None => Known::NotSaved,
            Some(age) if age >= u64::from(u64::BITS) => Known::Forgotten,
            Some(age) if self.before >> age & 1 == 1 => Known::Saved(self.changes[self.place(age)]),
            Some(_) => Known::NotSaved,
        }
    }

    /// Where the change of the batch `last - age` is.
    fn place(&self, age: u64) -> usize {
        (self.before & ((1 << age) - 1)).count_ones() as usize
    }

    /// The batch `number` was saved as `change`. Only for one that is [`Known::NotSaved`].
    fn and(mut self, number: u64, change: u64) -> Self {
        match number.checked_sub(self.last) {
            Some(more) => {
                let before = u32::try_from(more).ok();
                let before = before.and_then(|more| self.before.checked_shl(more));
                self.last = number;
                self.before = before.unwrap_or(0) | 1;
                self.changes.push_front(change);
            }
            None => {
                let age = self.last - number;
                self.changes.insert(self.place(age), change);
                self.before |= 1 << age;
            }
        }
        self.changes.truncate(self.before.count_ones() as usize);
        self
    }

    /// Each change as the distance from the one before it. An app mostly changes one space, so this
    /// is about one byte for each.
    fn encode_changes(&self) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(self.changes.len() + 8);
        let mut before = 0u64;
        for &change in &self.changes {
            let distance = change.wrapping_sub(before) as i64;
            let mut left = ((distance << 1) ^ (distance >> 63)) as u64;
            while left > 0x7f {
                bytes.push(left as u8 | 0x80);
                left >>= 7;
            }
            bytes.push(left as u8);
            before = change;
        }
        bytes
    }

    fn decode(last: u64, before: u64, bytes: &[u8]) -> Option<Self> {
        let mut changes = VecDeque::new();
        let (mut previous, mut value, mut shift) = (0u64, 0u64, 0);
        for byte in bytes {
            value |= u64::from(byte & 0x7f).checked_shl(shift)?;
            shift += 7;
            if byte & 0x80 == 0 {
                let distance = (value >> 1) as i64 ^ -((value & 1) as i64);
                previous = previous.wrapping_add(distance as u64);
                changes.push_back(previous);
                (value, shift) = (0, 0);
            }
        }
        let complete = shift == 0 && changes.len() == before.count_ones() as usize;
        complete.then_some(Self {
            last,
            before,
            changes,
        })
    }
}

/// The tables of this crate that are written together with changes.
struct OwnTables {
    /// `(app, session, last, before, used, changes)`. `used` is the version when it was written.
    answers: LocalTable,
    /// `(app, bytes)`
    usage: LocalTable,
}

/// Rows that nobody can see anymore, since somebody has asked last. Only `VACUUM` removes them.
#[derive(Default)]
struct Dead {
    rows: BTreeMap<TableNo, u64>,
    /// Each leaves about one such row in every table of the store.
    commits: u64,
}

/// After so many new rows in a table, statements are prepared again, and then each time their number
/// has doubled. With fewer rows, it does not matter how they are found.
const GROWN_ROWS: u64 = 64;

/// New rows in each table since [`Own::renew_plans`], and at which number the plans are renewed next.
#[derive(Default)]
struct Grown(BTreeMap<TableNo, (u64, u64)>);

impl Grown {
    /// Whether a table has now grown so much that other plans can be better.
    fn count(&mut self, changes: &[RowChange]) -> bool {
        let mut much = false;
        for change in changes {
            if change.old.is_none() && change.new.is_some() {
                let (rows, due) = self.0.entry(change.table).or_insert((0, GROWN_ROWS));
                *rows += 1;
                if rows >= due {
                    *due *= 2;
                    much = true;
                }
            }
        }
        much
    }
}

/// Held while rights change.
struct Alone<'a> {
    /// Only `None` while this is dropped.
    rights: Option<RwLockWriteGuard<'a, AllRights>>,
    follower: Option<&'a Arc<Wake>>,
}

impl Drop for Alone<'_> {
    fn drop(&mut self) {
        // First, or the thread could find it locked again.
        self.rights = None;
        if let Some(follower) = self.follower {
            follower.wake();
        }
    }
}

/// The beginning of a space that several devices already have. Only for tests: usually, everybody
/// but the first device joins.
#[doc(hidden)]
#[derive(Debug, Clone)]
pub struct TestSpace {
    pub home: DeviceKey,
    pub members: BTreeMap<PersonKey, Role>,
    pub devices: Vec<DeviceCert>,
    pub key: EpochKey,
}

impl TestSpace {
    /// Both devices are in it. Only the person of `home` has a role yet.
    pub fn at(home: &Identity, other: &Identity) -> Self {
        Self {
            home: home.device(),
            members: BTreeMap::from([(home.person(), Role::Owner)]),
            devices: vec![home.cert().clone(), other.cert().clone()],
            key: EpochKey::from_bytes([7; 32]),
        }
    }
}

/// The database without limits.
pub(crate) struct Own {
    store: FdbStore,
    folder: PathBuf,
    tables: OwnTables,
    schema: StoreSchema,
    identity: Identity,
    /// Only one thread at a time changes apps.
    host: Mutex<SqlSession>,
    /// Held for writing while rights change, see [`Own::keep_rights`].
    rights: RwLock<AllRights>,
    /// The thread that follows changes. It does not wait while the rights change.
    follower: OnceLock<Arc<Wake>>,
    /// Set only around write_with, so the writer knows where a panic happened.
    doubtful: AtomicBool,
    /// First cause wins for the lifetime of the open database.
    must_reopen: OnceLock<String>,
    writer: OnceLock<Weak<Writer>>,
    dead: Mutex<Dead>,
    grown: Mutex<Grown>,
    /// See [`Own::plans`].
    plans: AtomicU64,
    /// The number of the last view for a live query.
    views: AtomicU64,
    write_hook: Mutex<Option<WriteHook>>,
    #[cfg(test)]
    pub(crate) hook: Mutex<Option<Hook>>,
    #[cfg(test)]
    pub(crate) before_reader: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    #[cfg(test)]
    pub(crate) mutation_hook: Mutex<Option<MutationHook>>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|err| err.into_inner())
}

/// A view belongs to the app that reads it. So if it is refused or gone, the rights have changed
/// since it was created, and fdb drops it. That says nothing about the query, which can perhaps have
/// another view.
fn view_is_outdated(err: fdb::Error, view: &str) -> fdb::Error {
    match err {
        fdb::Error::TableNotFound(name) if name == view => fdb::Error::RightsChanged(name),
        // Not dropped yet.
        fdb::Error::AccessDenied {
            relation: Some(name),
            ..
        } if name == view => fdb::Error::RightsChanged(name),
        err => err,
    }
}

fn damaged(table: &str) -> Error {
    Error::Database(unreadable(table))
}

fn unreadable(table: &str) -> SyncError {
    SyncError::Device(format!("a row of '{table}' is damaged"))
}

pub(crate) fn validate_grant(
    schema: &StoreSchema,
    grant: &Grant,
    memory_limit: usize,
) -> Result<()> {
    grant.specs(schema).map_err(Error::Grant)?;
    let limit = u64::try_from(memory_limit).unwrap_or(u64::MAX);
    if grant.limits.query_memory_bytes == 0 || grant.limits.query_memory_bytes > limit {
        return Err(Error::Grant(format!(
            "a query can have between 1 and {limit} bytes of memory"
        )));
    }
    if grant.limits.query_ms == 0 || grant.limits.query_ms > MAX_QUERY_MS {
        return Err(Error::Grant(format!(
            "a query can have between 1 and {MAX_QUERY_MS} ms"
        )));
    }
    if grant.limits.unread_ms == 0 || grant.limits.unread_ms > MAX_UNREAD_MS {
        return Err(Error::Grant(format!(
            "changes can stay unread for between 1 and {MAX_UNREAD_MS} ms"
        )));
    }
    Ok(())
}

pub(crate) fn validate_indexes(
    schema: &StoreSchema,
    grant: &Grant,
    indexes: &[Index],
) -> Result<BTreeSet<String>> {
    let rights = grant.rights(schema).map_err(Error::Grant)?;
    let mut wanted = BTreeSet::new();
    for (number, index) in indexes.iter().enumerate() {
        let parts = index.parts(schema.tables(), &rights);
        let parts = parts.map_err(|reason| Error::Index { number, reason })?;
        wanted.insert(parts.name());
        if wanted.len() > grant.limits.indexes as usize {
            let reason = format!("there can be only {}", grant.limits.indexes);
            return Err(Error::Index { number, reason });
        }
    }
    Ok(wanted)
}

impl Own {
    pub(crate) fn open(
        path: &Path,
        config: DbConfig,
        schema: StoreSchema,
        identity: Identity,
        #[cfg(test)] mutation_hook: Option<MutationHook>,
    ) -> Result<Self> {
        let db = Arc::new(Database::open(path, config)?);
        // Before any app has rights, because all tables share one namespace.
        // An empty grant means that there is none.
        let apps = [
            ("app", DataType::UInt64),
            ("state", DataType::Int32),
            ("grant_now", DataType::VarBytes),
            ("grant_next", DataType::VarBytes),
        ];
        open_local(&db, APPS, &apps, 1)?;
        let indexes = [("name", DataType::VarChar), ("app", DataType::UInt64)];
        open_local(&db, INDEXES, &indexes, 2)?;
        let answers = [
            ("app", DataType::UInt64),
            ("session", DataType::UInt64),
            ("last", DataType::UInt64),
            ("before", DataType::UInt64),
            ("used", DataType::UInt64),
            ("changes", DataType::VarBytes),
        ];
        let usage = [("app", DataType::UInt64), ("bytes", DataType::UInt64)];
        let tables = OwnTables {
            answers: open_local(&db, ANSWERS, &answers, 2)?,
            usage: open_local(&db, USAGE, &usage, 1)?,
        };
        let store = FdbStore::open_with_defaults(
            Arc::clone(&db),
            schema.tables().clone(),
            schema.defaults(),
        )?;
        let own = Self {
            store,
            folder: path.to_owned(),
            tables,
            schema,
            identity,
            host: Mutex::new(SqlSession::new(db)),
            rights: RwLock::default(),
            follower: OnceLock::new(),
            doubtful: AtomicBool::new(false),
            must_reopen: OnceLock::new(),
            writer: OnceLock::new(),
            dead: Mutex::default(),
            grown: Mutex::default(),
            plans: AtomicU64::new(0),
            views: AtomicU64::new(0),
            write_hook: Mutex::new(None),
            #[cfg(test)]
            hook: Mutex::new(None),
            #[cfg(test)]
            before_reader: Mutex::new(None),
            #[cfg(test)]
            mutation_hook: Mutex::new(mutation_hook),
        };
        own.check_cdc();
        own.writable()?;
        own.finish_all()?;
        own.writable()?;
        Ok(own)
    }

    pub(crate) fn schema(&self) -> &StoreSchema {
        &self.schema
    }

    pub(crate) fn run_unlimited<T>(&self, job: UnlimitedJob<T>) -> T {
        let result = job(self.store.db());
        self.check_cdc();
        result
    }

    /// The most memory that a query can be allowed.
    pub(crate) fn max_query_memory(&self) -> usize {
        self.store.db().config().exec.memory_limit_bytes
    }

    /// What the queries of all apps use now.
    #[cfg(test)]
    pub(crate) fn query_memory(&self) -> usize {
        self.store.db().memory_manager().used_bytes()
    }

    pub(crate) fn at(&self, _moment: Moment) {
        #[cfg(test)]
        if let Some(hook) = lock(&self.hook).as_mut() {
            hook(_moment);
        }
    }

    /// A session that can only do what the app may do.
    pub(crate) fn session(&self, app: AppId, kinds: &[StatementKind]) -> fdb::Result<SqlSession> {
        let mut session = SqlSession::new(Arc::clone(self.store.db()));
        // One app must not occupy all cores.
        session.set_setting("worker_threads", fdb::Value::Int64(1))?;
        session.set_allowed(kinds);
        session.set_user(Some(&app.user()))?;
        Ok(session)
    }

    /// Begin a transaction in a session of an app, so that all rows come from one version.
    /// Returns this version.
    pub(crate) fn start_reading(&self, session: &mut SqlSession) -> fdb::Result<u64> {
        transaction(session, "BEGIN", &[StatementKind::Query])?;
        let version = session.read_ts();
        self.started_reading(session, version)
    }

    pub(crate) fn started_reading(
        &self,
        session: &mut SqlSession,
        version: Option<u64>,
    ) -> fdb::Result<u64> {
        if let Some(version) = version {
            return Ok(version);
        }
        let _ = self.end_reading(session);
        Err(fdb::Error::TxnNotActive(fdb::TxnId::NONE))
    }

    /// Give the version free. Works also if there is no transaction.
    pub(crate) fn end_reading(&self, session: &mut SqlSession) -> fdb::Result<()> {
        if session.in_transaction() {
            transaction(session, "ROLLBACK", &[StatementKind::Query])?;
        }
        Ok(())
    }

    /// Create a view in the session of an app, with its rights. Returns the name, which nobody has
    /// had before.
    pub(crate) fn create_view(
        &self,
        session: &mut SqlSession,
        sql: &str,
        params: &[Value],
        contents: bool,
    ) -> fdb::Result<String> {
        let name = format!(
            "frt_live_{}",
            self.views.fetch_add(1, Ordering::Relaxed) + 1
        );
        let values: Vec<_> = params.iter().map(to_fdb).collect();
        let options = InMemoryViewOptions {
            contents,
            ..InMemoryViewOptions::default()
        };
        session.set_allowed(&[StatementKind::Schema]);
        let result = session.create_in_memory_view_params(&name, sql, &values, options);
        session.set_allowed(&[StatementKind::Query]);
        result.map(|_| name)
    }

    /// The rows of a view and all changes after them, with the rights of the app.
    pub(crate) fn follow_view(
        &self,
        session: &SqlSession,
        name: &str,
    ) -> fdb::Result<(ViewReader, ViewRows)> {
        self.before_reader();
        let opened = session.open_view_cdc_reader_with_snapshot(name);
        opened.map_err(|err| view_is_outdated(err, name))
    }

    /// All changes of a view from now on. A transaction that begins later finds what was before.
    pub(crate) fn follow_changes(
        &self,
        session: &SqlSession,
        name: &str,
    ) -> fdb::Result<ViewReader> {
        self.before_reader();
        let opened = session.open_view_cdc_reader(name);
        opened.map_err(|err| view_is_outdated(err, name))
    }

    fn before_reader(&self) {
        #[cfg(test)]
        {
            let hook = lock(&self.before_reader).take();
            if let Some(hook) = hook {
                hook();
            }
        }
    }

    /// Works also if fdb has given it up, or has dropped it itself.
    pub(crate) fn drop_view(&self, name: &str) -> fdb::Result<()> {
        self.store.db().drop_view(name).map(|_| ())
    }

    /// Why fdb has given up a view, with what its user must not know.
    pub(crate) fn why_given_up(&self, name: &str) -> Option<String> {
        self.store.db().get_view(name)?.last_error()
    }

    /// All views, including any created by the host.
    #[cfg(test)]
    pub(crate) fn views(&self) -> Vec<String> {
        self.store.db().list_views()
    }

    /// Begin a transaction in the session of an app that writes, to see what a change would do.
    ///
    /// Until [`Own::end_trying`], nobody else can write the rows that are changed in it.
    pub(crate) fn start_trying(&self, session: &mut SqlSession) -> fdb::Result<()> {
        self.trying(session, Mutation::Begin, |session| {
            transaction(session, "BEGIN", &TRYING)
        })
    }

    pub(crate) fn apply(
        &self,
        session: &mut SqlSession,
        delta: &[fdb::IngestRowsDelta<'_>],
    ) -> fdb::Result<()> {
        self.trying(session, Mutation::Apply, |session| {
            session.apply_zset_rows(delta).map(|_| ())
        })
    }

    pub(crate) fn end_trying(&self, session: &mut SqlSession) -> fdb::Result<()> {
        self.trying(session, Mutation::Rollback, |session| {
            transaction(session, "ROLLBACK", &TRYING)
        })
    }

    fn trying(
        &self,
        session: &mut SqlSession,
        point: Mutation,
        call: impl FnOnce(&mut SqlSession) -> fdb::Result<()>,
    ) -> fdb::Result<()> {
        // Even a failed apply that stopped the writer still needs its rollback.
        if point != Mutation::Rollback && self.must_reopen() {
            return Err(fdb::Error::Cancelled);
        }
        #[cfg(test)]
        if let Err(err) = self.attempt(point) {
            // Simulate the pair returned by a user session, including private errors.
            return match err {
                fdb::Error::RecoveryRequired(_) | fdb::Error::Io(_) => {
                    self.tried(Err(fdb::Error::Withheld), || Some(Arc::new(err)))
                }
                _ => self.tried(Err(err), || None),
            };
        }
        self.tried(call(session), || session.last_original_error())
    }

    fn tried(
        &self,
        result: fdb::Result<()>,
        original: impl FnOnce() -> Option<Arc<fdb::Error>>,
    ) -> fdb::Result<()> {
        // The next user call, including rollback, clears the private cause.
        if let Err(err) = &result {
            self.observe_fdb_error(original().as_deref().unwrap_or(err));
        }
        result
    }

    /// The rights of all apps stay as they are while the guard exists.
    ///
    /// When a change of rights keeps invalidating a statement, hold this guard for the last
    /// attempt to prepare and run it.
    ///
    /// A thread must not ask for a second guard: it would wait for ever if somebody wants to change
    /// the rights in between.
    pub(crate) fn keep_rights(&self) -> RwLockReadGuard<'_, AllRights> {
        self.rights.read().unwrap_or_else(|err| err.into_inner())
    }

    /// The same without waiting. If it is `None`, the thread that follows changes is woken as soon as
    /// it is worth trying again.
    pub(crate) fn try_keep_rights(&self) -> Option<RwLockReadGuard<'_, AllRights>> {
        match self.rights.try_read() {
            Ok(rights) => Some(rights),
            Err(TryLockError::Poisoned(err)) => Some(err.into_inner()),
            Err(TryLockError::WouldBlock) => None,
        }
    }

    pub(crate) fn attach_follower(&self, wake: &Arc<Wake>) {
        let _ = self.follower.set(Arc::clone(wake));
    }

    /// Nobody keeps the rights as they are while this exists.
    fn change_alone(&self) -> Alone<'_> {
        let rights = self.rights.write().unwrap_or_else(|err| err.into_inner());
        self.alone(rights)
    }

    fn alone<'a>(&'a self, rights: RwLockWriteGuard<'a, AllRights>) -> Alone<'a> {
        Alone {
            rights: Some(rights),
            follower: self.follower.get(),
        }
    }

    /// `new` are the rights of the app afterwards, and `change` gives them to its user.
    fn change_rights(
        &self,
        app: AppId,
        new: Option<Rights>,
        change: impl FnOnce(&Database) -> fdb::Result<()>,
    ) -> Result<()> {
        let mut alone = self.change_alone();
        self.written(Mutation::Rights, || change(self.store.db()))?;
        if let Some(rights) = &mut alone.rights {
            match new {
                Some(new) => rights.insert(app, Arc::new(new)),
                None => rights.remove(&app),
            };
        }
        Ok(())
    }

    fn read_app(&self, host: &mut SqlSession, app: AppId) -> Result<Option<Installed>> {
        let sql = "SELECT app, state, grant_now, grant_next FROM frt_apps WHERE app = $1";
        let rows = rows(host.execute_params(sql, &[fdb::Value::UInt64(app.0)])?);
        let row = rows.into_iter().next();
        row.map(|row| decode_app(&row).map(|(_, app)| app))
            .transpose()
    }

    fn write_app(&self, host: &mut SqlSession, app: AppId, installed: &Installed) -> Result<()> {
        let bytes = |grant: Option<&Grant>| {
            fdb::Value::VarBytes(grant.map(Grant::encode).unwrap_or_default())
        };
        let (state, now, next) = match installed {
            Installed::Ready(grant) => (READY, Some(grant), None),
            Installed::Changing { old, new } => (CHANGING, old.as_ref(), Some(new)),
            Installed::Removing(grant) => (REMOVING, Some(grant), None),
        };
        let row = [
            fdb::Value::UInt64(app.0),
            fdb::Value::Int32(state),
            bytes(now),
            bytes(next),
        ];
        self.written(Mutation::App, || {
            host.execute_params(
                "INSERT INTO frt_apps (app, state, grant_now, grant_next) VALUES ($1, $2, $3, $4)
                 ON CONFLICT (app) DO UPDATE SET state = excluded.state,
                     grant_now = excluded.grant_now, grant_next = excluded.grant_next",
                &row,
            )
        })
    }

    /// The user must be gone already, so that no batch of the app can still be saved. The row in
    /// `frt_apps` goes last. Until then, a crash only means that all of this happens again.
    fn delete_app(&self, host: &mut SqlSession, app: AppId) -> Result<()> {
        for table in [ANSWERS, USAGE, INDEXES, APPS] {
            let sql = format!("DELETE FROM {table} WHERE app = $1");
            self.written(Mutation::Delete(table), || {
                host.execute_params(&sql, &[fdb::Value::UInt64(app.0)])
            })?;
        }
        Ok(())
    }

    /// Finish what the row of an app says. Returns its grant afterwards, and why fdb has refused
    /// the new one, if it has.
    fn finish(
        &self,
        host: &mut SqlSession,
        app: AppId,
        installed: Installed,
    ) -> Result<(Option<Grant>, Option<String>)> {
        match installed {
            Installed::Ready(grant) => Ok((Some(grant), None)),
            Installed::Changing { old, new } => {
                let mut refused = None;
                let specs = new.specs(&self.schema);
                match specs.and_then(|specs| Ok((specs, new.rights(&self.schema)?))) {
                    Err(reason) => refused = Some(reason),
                    Ok((specs, rights)) => {
                        // Creates the user if there is none. The right to create views is for live
                        // queries. The store allows it only while it creates a view itself.
                        let change = |db: &Database| {
                            db.set_user_grants(&app.user(), &[Action::CreateView], &specs)
                        };
                        match self.change_rights(app, Some(rights), change) {
                            Ok(()) => {}
                            // It depends only on the grant, so trying again would not help. fdb
                            // has changed nothing then.
                            Err(Error::Database(SyncError::Bug(reason))) => refused = Some(reason),
                            Err(err) => return Err(err),
                        }
                    }
                }
                self.at(Moment::RightsChanged);
                let now = if refused.is_some() { old } else { Some(new) };
                match &now {
                    Some(grant) => {
                        self.fit_indexes(host, app, grant)?;
                        self.write_app(host, app, &Installed::Ready(grant.clone()))?;
                    }
                    None => self.delete_app(host, app)?,
                }
                Ok((now, refused))
            }
            Installed::Removing(_) => {
                self.change_rights(app, None, |db| {
                    match db.apply_rights(&[RightsStatement::DropUser(app.user())]) {
                        // This was done before a crash.
                        Err(fdb::Error::UserNotFound(_)) => Ok(()),
                        result => result,
                    }
                })?;
                self.at(Moment::RightsChanged);
                self.delete_app(host, app)?;
                Ok((None, None))
            }
        }
    }

    /// Read persisted grants, including apps that have no open handles.
    pub(crate) fn installed_apps(&self) -> Result<Vec<(AppId, Grant)>> {
        let mut host = lock(&self.host);
        let sql = "SELECT app, state, grant_now, grant_next FROM frt_apps ORDER BY app";
        let mut apps = Vec::new();
        for row in rows(host.execute(sql)?) {
            let (app, installed) = decode_app(&row)?;
            if let (Some(grant), _) = self.finish(&mut host, app, installed)? {
                apps.push((app, grant));
            }
        }
        Ok(apps)
    }

    /// After a crash.
    fn finish_all(&self) -> Result<()> {
        for (app, grant) in self.installed_apps()? {
            let rights = grant.rights(&self.schema).map_err(Error::Grant)?;
            let mut all = self.rights.write().unwrap_or_else(|err| err.into_inner());
            all.insert(app, Arc::new(rights));
        }
        Ok(())
    }

    /// The grant of an installed app. Finishes first what an earlier error has interrupted.
    fn current(&self, host: &mut SqlSession, app: AppId) -> Result<Option<Grant>> {
        match self.read_app(host, app)? {
            None => Ok(None),
            Some(installed) => Ok(self.finish(host, app, installed)?.0),
        }
    }

    pub(crate) fn grant_of(&self, app: AppId) -> Result<Option<Grant>> {
        self.current(&mut lock(&self.host), app)
    }

    fn set_grant(&self, host: &mut SqlSession, app: AppId, next: Installed) -> Result<()> {
        self.at(Moment::Begin);
        self.write_app(host, app, &next)?;
        self.at(Moment::Announced);
        let (_, refused) = self.finish(host, app, next)?;
        self.at(Moment::End);
        refused.map_or(Ok(()), |reason| Err(Error::Grant(reason)))
    }

    /// Refuse what cannot work before anything is written. What fdb says about a condition is only
    /// known when the rights change.
    fn check_grant(&self, grant: &Grant) -> Result<()> {
        validate_grant(&self.schema, grant, self.max_query_memory())
    }

    pub(crate) fn install(&self, app: AppId, grant: &Grant) -> Result<()> {
        self.check_grant(grant)?;
        let mut host = lock(&self.host);
        if self.current(&mut host, app)?.is_some() {
            return Err(Error::Installed(app));
        }
        let new = grant.clone();
        self.set_grant(&mut host, app, Installed::Changing { old: None, new })
    }

    pub(crate) fn change_grant(&self, app: AppId, grant: &Grant) -> Result<()> {
        self.check_grant(grant)?;
        let mut host = lock(&self.host);
        let old = self.current(&mut host, app)?;
        if old.is_none() {
            return Err(Error::NotInstalled(app));
        }
        let new = grant.clone();
        self.set_grant(&mut host, app, Installed::Changing { old, new })
    }

    pub(crate) fn remove(&self, app: AppId) -> Result<()> {
        let mut host = lock(&self.host);
        let grant = self.current(&mut host, app)?;
        let grant = grant.ok_or(Error::NotInstalled(app))?;
        self.set_grant(&mut host, app, Installed::Removing(grant))
    }

    /// `None` for somebody who is not a member.
    pub(crate) fn role(&self, space: u64, person: PersonKey) -> Result<Option<Role>> {
        Ok(self.store.space(space).member_role(person)?)
    }
}

/// The indexes of apps, and keeping the files small. Only the thread for
/// [`housekeeping`](crate::housekeeping) calls most of this.
impl Own {
    /// Replace the indexes that an app wants.
    pub(crate) fn request_indexes(&self, app: AppId, indexes: &[Index]) -> Result<()> {
        let mut host = lock(&self.host);
        // Until the end, the rights cannot change.
        let grant = self.current(&mut host, app)?;
        let grant = grant.ok_or(Error::NotInstalled(app))?;
        let wanted = validate_indexes(&self.schema, &grant, indexes)?;
        let before = self.indexes_of(&mut host, app)?;
        // If only a part of this is written, it is written when the app is opened again.
        for name in wanted.difference(&before) {
            let sql = "INSERT INTO frt_indexes (name, app) VALUES ($1, $2)";
            self.written(Mutation::RequestIndex, || {
                host.execute_params(sql, &index_row(name, app))
            })?;
        }
        self.forget_indexes(&mut host, app, before.difference(&wanted))?;
        if wanted != before {
            self.at(Moment::IndexesNoted);
        }
        Ok(())
    }

    fn indexes_of(&self, host: &mut SqlSession, app: AppId) -> Result<BTreeSet<String>> {
        let sql = "SELECT name FROM frt_indexes WHERE app = $1";
        let rows = rows(host.execute_params(sql, &[fdb::Value::UInt64(app.0)])?);
        rows.iter().map(|row| index_name(row)).collect()
    }

    fn forget_indexes<'a>(
        &self,
        host: &mut SqlSession,
        app: AppId,
        names: impl Iterator<Item = &'a String>,
    ) -> Result<()> {
        for name in names {
            let sql = "DELETE FROM frt_indexes WHERE name = $1 AND app = $2";
            self.written(Mutation::ForgetIndex, || {
                host.execute_params(sql, &index_row(name, app))
            })?;
        }
        Ok(())
    }

    /// Forget the indexes that an app can no longer have.
    fn fit_indexes(&self, host: &mut SqlSession, app: AppId, grant: &Grant) -> Result<()> {
        let rights = grant.rights(&self.schema).map_err(Error::Grant)?;
        let mut left = grant.limits.indexes;
        let mut names = self.indexes_of(host, app)?;
        names.retain(|name| {
            let parts = Parts::from_name(name, self.schema.tables());
            let fits = left > 0 && parts.is_some_and(|parts| parts.is_allowed(&rights));
            left -= u32::from(fits);
            !fits
        });
        self.forget_indexes(host, app, names.iter())
    }

    /// The indexes that some app wants.
    pub(crate) fn wanted_indexes(&self) -> Result<BTreeSet<String>> {
        let rows = rows(lock(&self.host).execute("SELECT DISTINCT name FROM frt_indexes")?);
        let names = rows.iter().map(|row| index_name(row));
        let mut names = names.collect::<Result<BTreeSet<_>>>()?;
        names.retain(|name| Parts::from_name(name, self.schema.tables()).is_some());
        Ok(names)
    }

    /// The finished indexes that were created for apps.
    pub(crate) fn app_indexes(&self) -> BTreeSet<String> {
        let all = self.store.db().all_indexes().into_iter();
        all.map(|index| index.name)
            .filter(|name| is_ours(name))
            .collect()
    }

    /// Others can write meanwhile. For a large table, this takes minutes.
    pub(crate) fn create_index(&self, name: &str, token: &CancelToken) -> fdb::Result<()> {
        let Some(parts) = Parts::from_name(name, self.schema.tables()) else {
            return Ok(());
        };
        // The columns in fdb have the order of the schema, or the store would not have opened.
        let positions = (parts.columns.iter()).map(|no| usize::from(no.0)).collect();
        let db = self.store.db();
        self.maintain(Mutation::CreateIndex, || {
            let table = db.table_id(&parts.table.name)?;
            db.create_index_with_cancel(name, table, positions, false, token)
        })?;
        self.renew_plans();
        self.at(Moment::IndexCreated);
        Ok(())
    }

    /// Returns whether it is gone. It has to stay as long as somebody writes to its table. Queries
    /// that are open can go on with it, and fdb frees its pages at a checkpoint after them.
    pub(crate) fn drop_index(&self, name: &str) -> fdb::Result<bool> {
        // Whoever keeps the rights has prepared something that must stay usable. Waiting for them
        // would hold up everybody who comes after.
        let Ok(rights) = self.rights.try_write() else {
            return Ok(false);
        };
        let _alone = self.alone(rights);
        match self.maintain(Mutation::DropIndex, || self.store.db().drop_index(name)) {
            Ok(()) | Err(fdb::Error::IndexNotFound(_)) => {}
            Err(fdb::Error::TransactionsActive(_)) => return Ok(false),
            Err(err) => return Err(err),
        }
        self.at(Moment::IndexDropped);
        Ok(true)
    }

    /// Changes when a statement that was prepared before could be computed faster now, because fdb
    /// chooses indexes only while preparing it. An app is installed while its tables are empty, and
    /// then fdb can choose an index that finds all rows of a space for a single key.
    pub(crate) fn plans(&self) -> u64 {
        self.plans.load(Ordering::Acquire)
    }

    pub(crate) fn renew_plans(&self) {
        *lock(&self.grown) = Grown::default();
        self.plans.fetch_add(1, Ordering::AcqRel);
    }

    /// Rows were changed in a transaction, whether it was committed or not.
    pub(crate) fn count_dead(&self, changes: &[RowChange]) {
        let mut dead = lock(&self.dead);
        for change in changes {
            *dead.rows.entry(change.table).or_default() += 1;
        }
    }

    /// All tables, with the number of rows since the last call that `VACUUM` could remove.
    pub(crate) fn take_dead(&self) -> Vec<(String, u64)> {
        let dead = std::mem::take(&mut *lock(&self.dead));
        let tables = self.store.db().list_tables().into_iter();
        let counted = tables.map(|name| {
            let mut shared = self.schema.tables().tables();
            let rows = match shared.find(|(_, table)| table.name == name) {
                Some((no, _)) => dead.rows.get(&no).copied().unwrap_or(0),
                None => dead.commits,
            };
            (name, rows)
        });
        counted.collect()
    }

    /// Clean about so many pages of a table. The next call goes on from there.
    pub(crate) fn vacuum_step(&self, table: &str, pages: usize) -> fdb::Result<VacuumStep> {
        let db = self.store.db();
        self.maintain(Mutation::Vacuum, || {
            db.vacuum_step(db.table_id(table)?, pages)
        })
    }

    /// Returns whether the log begins again. It cannot while anybody has written something in a
    /// transaction that is still open.
    pub(crate) fn checkpoint(&self) -> fdb::Result<bool> {
        self.maintain(Mutation::Checkpoint, || {
            Ok(self.store.db().checkpoint_with_outcome()?.wal_truncated)
        })
    }

    /// The bytes written to the log since the database was opened.
    pub(crate) fn log_written(&self) -> u64 {
        self.store.db().wal_stats().bytes_written
    }

    /// The size of the log. Looks at the files.
    pub(crate) fn log_bytes(&self) -> u64 {
        self.store.db().stats().size.wal_bytes
    }
}

fn index_row(name: &str, app: AppId) -> [fdb::Value; 2] {
    [fdb::Value::VarChar(name.into()), fdb::Value::UInt64(app.0)]
}

fn index_name(row: &[fdb::Value]) -> Result<String> {
    match row {
        [fdb::Value::VarChar(name)] => Ok(name.clone()),
        _ => Err(damaged(INDEXES)),
    }
}

/// Saving changes. Only the thread of the [`Writer`](crate::writer::Writer) does this.
impl Own {
    fn member(&self, space: u64) -> Member<'_> {
        Member {
            schema: self.schema.tables(),
            space,
            device: self.identity.device(),
        }
    }

    /// Begin a space with this device as its home and this person as its only owner.
    pub(crate) fn create_space(&self, space: u64) -> Result<()> {
        let key = EpochKey::generate()
            .map_err(|err| SyncError::Device(format!("no key for the new space: {err}")))?;
        let new = TestSpace {
            home: self.identity.device(),
            members: BTreeMap::from([(self.identity.person(), Role::Owner)]),
            devices: vec![self.identity.cert().clone()],
            key,
        };
        self.create_space_with(space, new)
    }

    pub(crate) fn create_space_with(&self, space: u64, new: TestSpace) -> Result<()> {
        self.writable()?;
        let devices = new.devices.into_iter().map(DeviceRecord::from_cert);
        let result = self
            .attempt(Mutation::Space)
            .map_err(SyncError::from)
            .and_then(|()| {
                self.member(space).create_with_roster(
                    &mut self.guarded_tx(space),
                    new.home,
                    new.members,
                    devices.collect(),
                    new.key,
                )
            });
        Ok(self.observe_write(result)?)
    }

    /// Give a role to somebody without a decision in the log.
    pub(crate) fn pretend_role(
        &self,
        space: u64,
        person: PersonKey,
        role: Option<Role>,
    ) -> Result<()> {
        let records = Records {
            members: BTreeMap::from([(person, role)]),
            ..Records::default()
        };
        Ok(self.exchange(space).write(&[], &records)?)
    }

    /// Transactions for everything except batches of apps.
    pub(crate) fn exchange(&self, space: u64) -> ExchangeTx<'_> {
        ExchangeTx {
            own: self,
            tx: self.guarded_tx(space),
        }
    }

    pub(crate) fn identity(&self) -> &Identity {
        &self.identity
    }

    pub(crate) fn spaces(&self) -> SyncResult<Vec<u64>> {
        self.store.spaces()
    }

    /// Delete what an interrupted copy has left. Copies are files next to those of the database.
    pub(crate) fn open_donor(&self) -> SyncResult<SnapshotDonor> {
        self.writable()?;
        self.observe_write(SnapshotDonor::open(&self.store, &self.folder))
    }

    /// The first request of a device takes as long as reading the space, so this does not belong
    /// into the thread that writes.
    pub(crate) fn give_copy(
        &self,
        donor: &mut SnapshotDonor,
        space: u64,
        device: DeviceKey,
        request: &SnapshotRequest,
        now_ms: u64,
    ) -> SyncResult<CopyAnswer> {
        self.writable()?;
        let answer = donor.answer(&self.store, space, device, request, now_ms);
        self.observe_write(answer)
    }

    /// Clean up after joins that were interrupted. Returns those that can continue.
    pub(crate) fn unfinished_joins(&self) -> SyncResult<Vec<JoinResponse>> {
        self.writable()?;
        self.observe_write(unfinished_joins(&self.store, &self.folder))
    }

    /// How many rows a space has. Reads all of them.
    pub(crate) fn count_rows(&self, space: u64) -> SyncResult<u64> {
        Ok(preview_space(&self.store, space, "")?.approx_rows)
    }

    // Spaces that are not here. Only their own thread calls these, except `leave_space`.

    pub(crate) fn outside(&self) -> SyncResult<BTreeMap<u64, Outside>> {
        self.store.outside()
    }

    pub(crate) fn set_outside(&self, space: u64, record: Option<&Outside>) -> SyncResult<()> {
        self.writable()?;
        self.observe_write(self.store.set_outside(space, record))
    }

    /// From now on, the space is not here anymore. Only the thread that writes calls this.
    pub(crate) fn leave_space(&self, space: u64, record: &Outside) -> SyncResult<()> {
        self.save(&[], || self.store.leave(space, record))
    }

    /// Delete everything of a space that is not here anymore, unless `stop` is set.
    pub(crate) fn delete_space(&self, space: u64, stop: &AtomicBool) -> SyncResult<()> {
        self.writable()?;
        let deleted = purge_space(&self.store, space, &mut |table, rows| {
            *lock(&self.dead).rows.entry(table).or_default() += rows as u64;
            self.go_on_unless(stop)
        });
        self.observe_write(deleted.map(drop))
    }

    /// Begin to receive the copy of a space, or continue.
    pub(crate) fn receive_copy(&self, response: JoinResponse) -> SyncResult<SnapshotReceiver> {
        self.writable()?;
        let secret = self.identity.secret();
        let opened = SnapshotReceiver::open(&self.store, &self.folder, secret, response);
        self.observe_write(opened)
    }

    /// Turn a complete copy into the space, unless `stop` is set.
    pub(crate) fn finish_copy(
        &self,
        receiver: SnapshotReceiver,
        stop: &AtomicBool,
    ) -> SyncResult<()> {
        self.writable()?;
        let mut on_portion = |_, _| self.go_on_unless(stop);
        let finished = receiver.finish(&self.store, Some(&mut on_portion));
        self.observe_write(finished.map(drop))?;
        // All its rows are new, and [`Own::save`] has not counted them.
        self.renew_plans();
        Ok(())
    }

    pub(crate) fn give_up_join(
        &self,
        space: u64,
        receiver: Option<SnapshotReceiver>,
    ) -> SyncResult<()> {
        self.writable()?;
        self.observe_write(match receiver {
            Some(receiver) => receiver.give_up(&self.store),
            None => forget_join(&self.store, &self.folder, space),
        })
    }

    fn go_on_unless(&self, stop: &AtomicBool) -> SyncResult<()> {
        if stop.load(Ordering::Acquire) {
            return Err(SyncError::Stopped);
        }
        self.writable()
    }

    /// Saving a batch or creating a space takes several calls into fdb. Stop
    /// between them, but never turn a completed commit into a failure.
    fn guarded_tx(&self, space: u64) -> FdbTx<'_> {
        let mut tx = self.store.space(space);
        let hook = lock(&self.write_hook).clone();
        tx.set_hook(Some(Box::new(move |point| {
            if matches!(point, Point::Write | Point::Commit) {
                self.writable()?;
            }
            hook.as_ref().map_or(Ok(()), |hook| hook(point))
        })));
        tx
    }

    pub(crate) fn begin(&self, space: u64) -> OwnTx<'_> {
        OwnTx {
            member: self.member(space),
            own: self,
            tx: self.guarded_tx(space),
        }
    }

    pub(crate) fn set_write_hook(&self, hook: Option<WriteHook>) {
        *lock(&self.write_hook) = hook;
    }

    /// The last commit. All readers of views have its changes by then.
    pub(crate) fn version(&self) -> u64 {
        self.store.db().latest_commit_ts()
    }

    /// Only the writer can tell a panic during a save from a save still in progress.
    pub(crate) fn is_doubtful(&self) -> bool {
        self.doubtful.load(Ordering::Acquire)
    }

    pub(crate) fn attach_writer(&self, writer: &Arc<Writer>) {
        self.writer
            .set(Arc::downgrade(writer))
            .expect("one writer per store");
    }

    /// `None` before the store is open, and while it closes.
    pub(crate) fn writer(&self) -> Option<Arc<Writer>> {
        self.writer.get().and_then(Weak::upgrade)
    }

    /// Stop the queue without waiting for the writer. It can be this very thread.
    pub(crate) fn request_reopen(&self, reason: String) {
        if self.must_reopen.set(reason).is_ok()
            && let Some(writer) = self.writer()
        {
            writer.stop();
        }
    }

    pub(crate) fn must_reopen(&self) -> bool {
        self.must_reopen.get().is_some()
    }

    pub(crate) fn reopen_reason(&self) -> Option<&str> {
        self.check_cdc();
        self.must_reopen.get().map(String::as_str)
    }

    fn writable(&self) -> SyncResult<()> {
        match self.must_reopen.get() {
            Some(reason) => Err(SyncError::RecoveryRequired(reason.clone())),
            None => Ok(()),
        }
    }

    /// Sync returns the actual commit version even if the change log failed.
    fn check_cdc(&self) {
        if !self.must_reopen()
            && let Some(failure) = self.store.db().cdc_degradation()
        {
            self.request_reopen(format!(
                "CDC at commit {}: {}",
                failure.at_commit_ts, failure.reason
            ));
        }
    }

    /// Also used when preparing a batch fails before it reaches the final save.
    pub(crate) fn write_failed(&self, err: &SyncError) -> bool {
        let closed = matches!(err, SyncError::Unknown(_) | SyncError::RecoveryRequired(_));
        if closed && !self.must_reopen() {
            self.request_reopen(err.to_string());
        }
        closed
    }

    pub(crate) fn observe_write<T>(&self, result: SyncResult<T>) -> SyncResult<T> {
        if let Err(err) = &result {
            self.write_failed(err);
        }
        self.check_cdc();
        result
    }

    fn save<T>(
        &self,
        difference: &[RowChange],
        write: impl FnOnce() -> SyncResult<T>,
    ) -> SyncResult<T> {
        self.writable()?;
        // A panic leaves it set for whoever handles the panic.
        self.doubtful.store(true, Ordering::Release);
        let result = self.observe_write(write());
        self.doubtful.store(false, Ordering::Release);
        self.count_dead(difference);
        lock(&self.dead).commits += 1;
        if result.is_ok() && lock(&self.grown).count(difference) {
            self.plans.fetch_add(1, Ordering::AcqRel);
        }
        result
    }

    fn attempt(&self, _point: Mutation) -> fdb::Result<()> {
        #[cfg(test)]
        {
            let hook = lock(&self.mutation_hook).clone();
            if let Some(hook) = hook {
                return hook(_point);
            }
        }
        Ok(())
    }

    fn observe_fdb_error(&self, err: &fdb::Error) {
        if matches!(
            err,
            fdb::Error::RecoveryRequired(_)
                | fdb::Error::CommitOutcomeUnknown { .. }
                | fdb::Error::CommittedWithDegradedCdc { .. }
        ) {
            self.request_reopen(err.to_string());
        }
    }

    /// Keep the typed error for housekeeping. In particular, a job on the writer
    /// must stop it here, before sending the result back to the housekeeping thread.
    fn maintain<T>(
        &self,
        point: Mutation,
        write: impl FnOnce() -> fdb::Result<T>,
    ) -> fdb::Result<T> {
        if self.must_reopen() {
            return Err(fdb::Error::Cancelled);
        }
        let result = self.attempt(point).and_then(|()| write());
        if let Err(err) = &result {
            self.observe_fdb_error(err);
            if matches!(err, fdb::Error::Io(_)) && self.store.db().needs_recovery() {
                self.request_reopen(err.to_string());
            }
        }
        self.check_cdc();
        result
    }

    /// Host statements have no return value. A degraded commit still succeeded.
    fn written<T>(&self, point: Mutation, write: impl FnOnce() -> fdb::Result<T>) -> Result<()> {
        self.writable()?;
        let result = match self.attempt(point).and_then(|()| write()) {
            Ok(_) => Ok(()),
            Err(err @ fdb::Error::CommittedWithDegradedCdc { .. }) => {
                self.request_reopen(err.to_string());
                Ok(())
            }
            Err(err) => Err(err.into()),
        };
        Ok(self.observe_write(result)?)
    }

    /// The bytes in use, and how many can be before fdb refuses ordinary writes. Looks at the files,
    /// so it is not for every change.
    pub(crate) fn size(&self) -> (u64, Option<u64>) {
        let size = self.store.db().stats().size;
        // Free pages are used again, while the file never becomes smaller.
        let used = size.total_bytes().saturating_sub(size.free_data_bytes);
        (used, size.writable_bytes)
    }
}

/// What saving a batch needs, all in one version of the database.
pub(crate) struct OwnTx<'a> {
    pub(crate) member: Member<'a>,
    own: &'a Own,
    tx: FdbTx<'a>,
}

impl OwnTx<'_> {
    /// All rows, also those that are hidden from the app.
    pub(crate) fn all(&self) -> &impl Tx {
        &self.tx
    }

    /// What the person using this device may do in the space.
    pub(crate) fn role(&self) -> SyncResult<Option<Role>> {
        self.tx.member_role(self.own.identity.person())
    }

    /// Prepare a change for others, if this device decides the order. Must be the last thing before
    /// saving it.
    pub(crate) fn sign(&self, computed: &mut Computed) -> SyncResult<()> {
        let secret = self.own.identity.secret();
        self.member.sign(&self.tx, secret, computed)
    }

    pub(crate) fn saved(&self, app: AppId, session: u64) -> SyncResult<Option<Saved>> {
        let row = (self.tx).local_row(self.own.tables.answers, &[app.0, session])?;
        row.map(|row| {
            let saved = match (&numbers(&row)[..], row.last()) {
                (&[_, _, last, before, _], Some(fdb::Value::VarBytes(changes))) => {
                    Saved::decode(last, before, changes)
                }
                _ => None,
            };
            saved.ok_or_else(|| unreadable(ANSWERS))
        })
        .transpose()
    }

    pub(crate) fn used_bytes(&self, app: AppId) -> SyncResult<u64> {
        let row = self.tx.local_row(self.own.tables.usage, &[app.0])?;
        row.map_or(Ok(0), |row| match numbers(&row)[..] {
            [_, bytes] => Ok(bytes),
            _ => Err(unreadable(USAGE)),
        })
    }

    /// Save a change together with the number of its batch and the bytes that the app uses then.
    /// Returns the version of the database with all of it. The token can stop it until the commit.
    pub(crate) fn save(
        mut self,
        computed: &Computed,
        app: AppId,
        (session, number): (u64, u64),
        used_bytes: u64,
        token: &CancelToken,
    ) -> SyncResult<u64> {
        let tables = &self.own.tables;
        let mut local = vec![LocalWrite {
            table: tables.usage,
            key: vec![app.0],
            others: Some(vec![fdb::Value::UInt64(used_bytes)]),
        }];
        let saved = self.saved(app, session)?;
        if saved.is_none()
            && let Some(oldest) = self.oldest_session(app)?
        {
            local.push(LocalWrite {
                table: tables.answers,
                key: vec![app.0, oldest],
                others: None,
            });
        }
        let saved = saved.unwrap_or_default().and(number, computed.number());
        let others = [saved.last, saved.before, self.own.version()];
        let mut others = others.map(fdb::Value::UInt64).to_vec();
        others.push(fdb::Value::VarBytes(saved.encode_changes()));
        local.push(LocalWrite {
            table: tables.answers,
            key: vec![app.0, session],
            others: Some(others),
        });
        self.tx.set_stop(Some(token.clone()));
        let write = || (self.tx).write_with(&computed.effect, &computed.records, &local);
        self.own.save(&computed.effect, write)
    }

    /// The session that must go to make room for another one.
    fn oldest_session(&self, app: AppId) -> SyncResult<Option<u64>> {
        let rows = self.tx.local_rows(self.own.tables.answers, app.0)?;
        if rows.len() < MAX_SESSIONS {
            return Ok(None);
        }
        let sessions = rows.iter().map(|row| match numbers(row)[..] {
            [_, session, _, _, used] => Ok((used, session)),
            _ => Err(unreadable(ANSWERS)),
        });
        let sessions = sessions.collect::<SyncResult<Vec<_>>>()?;
        Ok(sessions.into_iter().min().map(|(_, session)| session))
    }
}

/// Transactions of the thread that writes for everything that is not a batch of an app.
pub(crate) struct ExchangeTx<'a> {
    own: &'a Own,
    tx: FdbTx<'a>,
}

impl ExchangeTx<'_> {
    pub(crate) fn refused(&self) -> SyncResult<BTreeMap<u64, Option<Refusal>>> {
        self.tx.refused()
    }
}

impl Tx for ExchangeTx<'_> {
    fn get(&self, table: TableNo, key: &Key) -> SyncResult<Option<Row>> {
        self.tx.get(table, key)
    }

    fn unique_owner(&self, index: IndexNo, values: &[Value]) -> SyncResult<Option<Key>> {
        self.tx.unique_owner(index, values)
    }

    fn meta(&self) -> SyncResult<Option<Meta>> {
        self.tx.meta()
    }

    fn outbox(&self) -> SyncResult<Vec<OutboxEntry>> {
        self.tx.outbox()
    }

    fn log(&self, from: u64, limit: Limit) -> SyncResult<Vec<LogEntry>> {
        self.tx.log(from, limit)
    }

    fn seen(&self) -> SyncResult<BTreeMap<DeviceKey, u64>> {
        self.tx.seen()
    }

    fn members(&self) -> SyncResult<BTreeMap<PersonKey, Role>> {
        self.tx.members()
    }

    fn devices(&self) -> SyncResult<BTreeMap<DeviceKey, DeviceRecord>> {
        self.tx.devices()
    }

    fn epochs(&self) -> SyncResult<BTreeMap<u64, EpochRecord>> {
        self.tx.epochs()
    }

    fn invites(&self) -> SyncResult<BTreeMap<Hash, InviteRecord>> {
        self.tx.invites()
    }

    fn new_keys(&self) -> SyncResult<BTreeMap<SpaceTag, EpochKey>> {
        self.tx.new_keys()
    }

    fn removals(&self) -> SyncResult<BTreeMap<DeviceKey, RemovedNotice>> {
        self.tx.removals()
    }

    fn contacts(&self) -> SyncResult<BTreeMap<DeviceKey, Contact>> {
        self.tx.contacts()
    }

    fn write(&mut self, difference: &[RowChange], records: &Records) -> SyncResult<()> {
        self.own.save(difference, || {
            self.own.attempt(Mutation::Message)?;
            self.tx.write(difference, records)
        })
    }
}

fn numbers(row: &[fdb::Value]) -> Vec<u64> {
    (row.iter())
        .filter_map(|value| match value {
            fdb::Value::UInt64(number) => Some(*number),
            _ => None,
        })
        .collect()
}

#[cfg(test)]
impl Own {
    /// Any statement.
    pub(crate) fn run(&self, sql: &str) -> Vec<Vec<fdb::Value>> {
        self.try_run(sql).unwrap()
    }

    pub(crate) fn try_run(&self, sql: &str) -> fdb::Result<Vec<Vec<fdb::Value>>> {
        lock(&self.host).execute(sql).map(rows)
    }

    /// Insert rows in an independent transaction and return its commit timestamp.
    pub(crate) fn insert_rows(&self, table: &str, rows: Vec<Vec<fdb::Value>>) -> fdb::Result<u64> {
        let db = self.store.db();
        let table_id = db.table_id(table)?;
        let mut txn = db.begin_txn();
        for row in rows {
            txn.insert(table_id, row)?;
        }
        txn.commit()
    }

    pub(crate) fn stop_space(&self, space: u64) -> SyncResult<()> {
        let stop = frt_sync::errors::Stop::RowsDiffer { number: 0 };
        (self.member(space)).stop(&mut self.store.space(space), stop)
    }

    /// Take memory away from all queries until the result is dropped.
    pub(crate) fn hold_query_memory(&self, bytes: usize) -> impl Drop {
        let mut held = self.store.db().memory_manager().reserve("test", None);
        held.try_grow(bytes).unwrap();
        held
    }

    pub(crate) fn peak_query_memory(&self) -> usize {
        self.store.db().memory_manager().peak_bytes()
    }
}

/// What the thread that writes does as an app.
pub(crate) const TRYING: [StatementKind; 2] = [StatementKind::Query, StatementKind::Write];

/// Begin or end a transaction in a session that only allows these `kinds`.
fn transaction(session: &mut SqlSession, sql: &str, kinds: &[StatementKind]) -> fdb::Result<()> {
    session.set_allowed(&[StatementKind::Transaction]);
    let result = loop {
        // Even a transaction command can race a change of this user's rights.
        match session.execute(sql) {
            Err(err) if is_outdated(&err) => {}
            result => break result,
        }
    };
    session.set_allowed(kinds);
    result.map(|_| ())
}

fn rows(result: SqlResult) -> Vec<Vec<fdb::Value>> {
    match result {
        SqlResult::Query { rows, .. } => rows,
        SqlResult::Mutation { .. } | SqlResult::CommandOk { .. } => vec![],
    }
}

fn decode_app(row: &[fdb::Value]) -> Result<(AppId, Installed)> {
    let error = || damaged(APPS);
    let [
        fdb::Value::UInt64(app),
        fdb::Value::Int32(state),
        fdb::Value::VarBytes(now),
        fdb::Value::VarBytes(next),
    ] = row
    else {
        return Err(error());
    };
    let decode = |bytes: &[u8]| Grant::decode(bytes).map_err(|_| error());
    let old = || -> Result<_> { (!now.is_empty()).then(|| decode(now)).transpose() };
    let installed = match *state {
        READY => Installed::Ready(decode(now)?),
        CHANGING => Installed::Changing {
            old: old()?,
            new: decode(next)?,
        },
        REMOVING => Installed::Removing(decode(now)?),
        _ => return Err(error()),
    };
    Ok((AppId(*app), installed))
}
