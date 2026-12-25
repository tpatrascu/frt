//! Everything that runs without a user, and so without limits.
//!
//! Only this file may use a session without a user or a transaction of its own, so that it can be
//! reviewed in one go. A test searches the others for it.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, RwLock, RwLockReadGuard};

use fdb::{DataType, Database, DbConfig, SqlResult, SqlSession, StatementKind};
use frt_sync::errors::{Error as SyncError, Result as SyncResult};
use frt_sync::ordered::{Computed, Member};
use frt_sync::tx::{DeviceId, Tx};
use frt_sync::tx_fdb::{FdbStore, FdbTx, LocalTable, LocalWrite, Point, open_local};

use crate::answer::is_outdated;
use crate::errors::{Error, Result};
use crate::grant::{AppId, Grant, Rights};
use crate::schema::StoreSchema;

const MEMBERS: &str = "frt_members";
const APPS: &str = "frt_apps";
const ANSWERS: &str = "frt_answers";
const USAGE: &str = "frt_usage";

/// fdb keeps a tenth of its limit for making room, and at least this.
const FDB_RESERVE_PAGES: u64 = 128;

/// The store remembers the batches of so many sessions of an app. If another one saves something,
/// the session that has saved nothing for the longest time is forgotten.
const MAX_SESSIONS: usize = 32;

/// No query needs longer, and it could not be open longer either.
const MAX_QUERY_MS: u64 = 30_000;

/// A person, the same on all devices.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Person(pub u64);

/// Who uses this database.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Identity {
    /// Chosen at random once for each database, and never used for a second one. Two devices with
    /// the same number would destroy the history of their spaces.
    pub device: DeviceId,
    /// Whose roles count for the changes of all apps.
    pub person: Person,
}

/// What a person may do in a space.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Role {
    Reader,
    Writer,
    Owner,
}

impl Role {
    fn number(self) -> i32 {
        match self {
            Role::Reader => 0,
            Role::Writer => 1,
            Role::Owner => 2,
        }
    }

    fn from_number(number: i32) -> Option<Self> {
        [Role::Reader, Role::Writer, Role::Owner]
            .into_iter()
            .find(|role| role.number() == number)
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
}

#[cfg(test)]
type Hook = Box<dyn FnMut(Moment) + Send>;

/// Called at every [`Point`] of a transaction that saves a change. Only for tests, which can let
/// it fail or copy the files as they are then.
pub type WriteHook = Arc<dyn Fn(Point) -> SyncResult<()> + Send + Sync>;

/// The rights of all apps, as fdb has them.
pub(crate) type AllRights = BTreeMap<AppId, Arc<Rights>>;

/// Which batches of a session were saved.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Saved {
    /// The largest number that was saved.
    last: u64,
    /// Bit `n` says whether `last - n` was saved.
    before: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Known {
    Saved,
    /// Refused before, or never seen.
    NotSaved,
    /// Too old to know.
    Forgotten,
}

impl Saved {
    pub(crate) fn knows(self, number: u64) -> Known {
        match self.last.checked_sub(number) {
            None => Known::NotSaved,
            Some(age) if age >= u64::from(u64::BITS) => Known::Forgotten,
            Some(age) if self.before >> age & 1 == 1 => Known::Saved,
            Some(_) => Known::NotSaved,
        }
    }

    /// Only for a number that is [`Known::NotSaved`].
    fn and(self, number: u64) -> Self {
        match number.checked_sub(self.last) {
            Some(more) => Self {
                last: number,
                before: u32::try_from(more)
                    .ok()
                    .and_then(|more| self.before.checked_shl(more))
                    .unwrap_or(0)
                    | 1,
            },
            None => Self {
                before: self.before | 1 << (self.last - number),
                ..self
            },
        }
    }
}

/// The tables of this crate that are written together with changes.
struct OwnTables {
    /// `(space, person, role)`
    members: LocalTable,
    /// `(app, session, last, before, used)`. `used` is the version when it was written.
    answers: LocalTable,
    /// `(app, bytes)`
    usage: LocalTable,
}

/// The database without limits.
pub(crate) struct Own {
    store: FdbStore,
    tables: OwnTables,
    schema: StoreSchema,
    identity: Identity,
    /// Only one thread at a time changes apps and members.
    host: Mutex<SqlSession>,
    /// Held for writing while rights or roles change, see [`Own::keep_rights`].
    rights: RwLock<AllRights>,
    /// Nobody knows whether the last change was saved, see [`Own::is_doubtful`].
    doubtful: AtomicBool,
    write_hook: Mutex<Option<WriteHook>>,
    #[cfg(test)]
    pub(crate) hook: Mutex<Option<Hook>>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|err| err.into_inner())
}

/// The result of a statement that has written something.
fn written(result: fdb::Result<SqlResult>) -> Result<()> {
    match result {
        // It counts as written, only readers of changes notice.
        Ok(_) | Err(fdb::Error::CommittedWithDegradedCdc { .. }) => Ok(()),
        Err(err) => Err(err.into()),
    }
}

fn damaged(table: &str) -> Error {
    Error::Database(unreadable(table))
}

fn unreadable(table: &str) -> SyncError {
    SyncError::Device(format!("a row of '{table}' is damaged"))
}

impl Own {
    pub(crate) fn open(
        path: &Path,
        config: DbConfig,
        schema: StoreSchema,
        identity: Identity,
    ) -> Result<Self> {
        let db = Arc::new(Database::open(path, config)?);
        // Before any app has rights, because all tables share one namespace.
        let members = [
            ("space", DataType::UInt64),
            ("person", DataType::UInt64),
            ("role", DataType::Int32),
        ];
        let members = open_local(&db, MEMBERS, &members, 2)?;
        // An empty grant means that there is none.
        let apps = [
            ("app", DataType::UInt64),
            ("state", DataType::Int32),
            ("grant_now", DataType::VarBytes),
            ("grant_next", DataType::VarBytes),
        ];
        open_local(&db, APPS, &apps, 1)?;
        let answers = [
            ("app", DataType::UInt64),
            ("session", DataType::UInt64),
            ("last", DataType::UInt64),
            ("before", DataType::UInt64),
            ("used", DataType::UInt64),
        ];
        let usage = [("app", DataType::UInt64), ("bytes", DataType::UInt64)];
        let tables = OwnTables {
            members,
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
            tables,
            schema,
            identity,
            host: Mutex::new(SqlSession::new(db)),
            rights: RwLock::default(),
            doubtful: AtomicBool::new(false),
            write_hook: Mutex::new(None),
            #[cfg(test)]
            hook: Mutex::new(None),
        };
        own.finish_all()?;
        Ok(own)
    }

    pub(crate) fn schema(&self) -> &StoreSchema {
        &self.schema
    }

    /// The most memory that a query can be allowed.
    pub(crate) fn max_query_memory(&self) -> usize {
        self.store.db().config().exec.memory_limit_bytes
    }

    /// What the queries of all apps use now.
    pub(crate) fn query_memory(&self) -> usize {
        self.store.db().memory_manager().used_bytes()
    }

    fn at(&self, _moment: Moment) {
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
        let db = self.store.db();
        loop {
            // fdb does not tell the version of a session. It lies between these two, so it is
            // known if nothing was committed in between. Beginning takes far less time than a
            // commit, so this hardly ever repeats.
            let before = db.latest_commit_ts();
            transaction(session, "BEGIN", &[StatementKind::Query])?;
            if db.latest_commit_ts() == before {
                return Ok(before);
            }
            self.end_reading(session)?;
        }
    }

    /// Give the version free. Works also if there is no transaction.
    pub(crate) fn end_reading(&self, session: &mut SqlSession) -> fdb::Result<()> {
        if session.in_transaction() {
            transaction(session, "ROLLBACK", &[StatementKind::Query])?;
        }
        Ok(())
    }

    /// Begin a transaction in the session of an app that writes, to see what a change would do.
    ///
    /// Until [`Own::end_trying`], nobody else can write the rows that are changed in it.
    pub(crate) fn start_trying(&self, session: &mut SqlSession) -> fdb::Result<()> {
        transaction(session, "BEGIN", &TRYING)
    }

    pub(crate) fn end_trying(&self, session: &mut SqlSession) -> fdb::Result<()> {
        transaction(session, "ROLLBACK", &TRYING)
    }

    /// The rights of all apps and the roles stay as they are while the guard exists.
    ///
    /// Every change of rights makes the prepared statements of all apps unusable. An app that
    /// loses this race again and again uses this once, and then it must succeed.
    ///
    /// A thread must not ask for a second guard: it would wait for ever if somebody wants to change
    /// the rights in between.
    pub(crate) fn keep_rights(&self) -> RwLockReadGuard<'_, AllRights> {
        self.rights.read().unwrap_or_else(|err| err.into_inner())
    }

    /// `new` are the rights of the app afterwards.
    fn change_rights(&self, statements: &[String], app: AppId, new: Option<Rights>) -> Result<()> {
        let statements: Vec<_> = statements.iter().map(String::as_str).collect();
        let mut rights = self.rights.write().unwrap_or_else(|err| err.into_inner());
        self.store.db().change_rights(&statements)?;
        match new {
            Some(new) => rights.insert(app, Arc::new(new)),
            None => rights.remove(&app),
        };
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
        written(host.execute_params(
            "INSERT INTO frt_apps (app, state, grant_now, grant_next) VALUES ($1, $2, $3, $4)
             ON CONFLICT (app) DO UPDATE SET state = excluded.state,
                 grant_now = excluded.grant_now, grant_next = excluded.grant_next",
            &row,
        ))
    }

    /// The user must be gone already, so that no batch of the app can still be saved. The row in
    /// `frt_apps` goes last. Until then, a crash only means that all of this happens again.
    fn delete_app(&self, host: &mut SqlSession, app: AppId) -> Result<()> {
        for table in [ANSWERS, USAGE, APPS] {
            let sql = format!("DELETE FROM {table} WHERE app = $1");
            written(host.execute_params(&sql, &[fdb::Value::UInt64(app.0)]))?;
        }
        Ok(())
    }

    fn has_user(&self, host: &mut SqlSession, app: AppId) -> Result<bool> {
        let name = fdb::Value::VarChar(app.user());
        let users = rows(host.execute("SHOW USERS")?);
        Ok(users.iter().any(|user| user.first() == Some(&name)))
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
                let statements = new.statements(&self.schema, &app.user());
                match statements.and_then(|sql| Ok((sql, new.rights(&self.schema)?))) {
                    Err(reason) => refused = Some(reason),
                    Ok((mut sql, rights)) => {
                        if !self.has_user(host, app)? {
                            sql.insert(0, format!("CREATE USER {}", app.user()));
                        }
                        match self.change_rights(&sql, app, Some(rights)) {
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
                        self.write_app(host, app, &Installed::Ready(grant.clone()))?;
                    }
                    None => self.delete_app(host, app)?,
                }
                Ok((now, refused))
            }
            Installed::Removing(_) => {
                if self.has_user(host, app)? {
                    self.change_rights(&[format!("DROP USER {}", app.user())], app, None)?;
                }
                self.at(Moment::RightsChanged);
                self.delete_app(host, app)?;
                Ok((None, None))
            }
        }
    }

    /// After a crash.
    fn finish_all(&self) -> Result<()> {
        let mut host = lock(&self.host);
        let sql = "SELECT app, state, grant_now, grant_next FROM frt_apps ORDER BY app";
        for row in rows(host.execute(sql)?) {
            let (app, installed) = decode_app(&row)?;
            if let (Some(grant), _) = self.finish(&mut host, app, installed)? {
                let rights = grant.rights(&self.schema).map_err(Error::Grant)?;
                let mut all = self.rights.write().unwrap_or_else(|err| err.into_inner());
                all.insert(app, Arc::new(rights));
            }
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
    fn check_grant(&self, app: AppId, grant: &Grant) -> Result<()> {
        let statements = grant.statements(&self.schema, &app.user());
        statements.map_err(Error::Grant)?;
        let limit = u64::try_from(self.max_query_memory()).unwrap_or(u64::MAX);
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
        Ok(())
    }

    pub(crate) fn install(&self, app: AppId, grant: &Grant) -> Result<()> {
        self.check_grant(app, grant)?;
        let mut host = lock(&self.host);
        if self.current(&mut host, app)?.is_some() {
            return Err(Error::Installed(app));
        }
        let new = grant.clone();
        self.set_grant(&mut host, app, Installed::Changing { old: None, new })
    }

    pub(crate) fn change_grant(&self, app: AppId, grant: &Grant) -> Result<()> {
        self.check_grant(app, grant)?;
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

    pub(crate) fn set_role(&self, space: u64, person: Person, role: Option<Role>) -> Result<()> {
        let mut host = lock(&self.host);
        let key = [space, person.0].map(fdb::Value::UInt64);
        // A change that was allowed by the old role is saved before this returns, or never.
        let _alone = self.rights.write().unwrap_or_else(|err| err.into_inner());
        written(match role {
            Some(role) => {
                let row = [&key[..], &[fdb::Value::Int32(role.number())]].concat();
                host.execute_params(
                    "INSERT INTO frt_members (space, person, role) VALUES ($1, $2, $3)
                     ON CONFLICT (space, person) DO UPDATE SET role = excluded.role",
                    &row,
                )
            }
            None => {
                let sql = "DELETE FROM frt_members WHERE space = $1 AND person = $2";
                host.execute_params(sql, &key)
            }
        })
    }

    /// `None` for somebody who is not a member.
    pub(crate) fn role(&self, space: u64, person: Person) -> Result<Option<Role>> {
        let key = [space, person.0].map(fdb::Value::UInt64);
        let sql = "SELECT role FROM frt_members WHERE space = $1 AND person = $2";
        let rows = rows(lock(&self.host).execute_params(sql, &key)?);
        match rows.first().map(Vec::as_slice) {
            None => Ok(None),
            Some([fdb::Value::Int32(role)]) => {
                let role = Role::from_number(*role);
                role.map(Some).ok_or_else(|| damaged(MEMBERS))
            }
            Some(_) => Err(damaged(MEMBERS)),
        }
    }
}

/// Saving changes. Only the thread of the [`Writer`](crate::writer::Writer) does this.
impl Own {
    fn member(&self, space: u64) -> Member<'_> {
        Member {
            schema: self.schema.tables(),
            space,
            device: self.identity.device,
        }
    }

    pub(crate) fn create_space(&self, space: u64, home: DeviceId) -> Result<()> {
        Ok((self.member(space)).create(&mut self.store.space(space), home)?)
    }

    pub(crate) fn begin(&self, space: u64) -> OwnTx<'_> {
        let mut tx = self.store.space(space);
        if let Some(hook) = lock(&self.write_hook).clone() {
            tx.set_hook(Some(Box::new(move |point| hook(point))));
        }
        OwnTx {
            member: self.member(space),
            own: self,
            tx,
        }
    }

    pub(crate) fn set_write_hook(&self, hook: Option<WriteHook>) {
        *lock(&self.write_hook) = hook;
    }

    /// The last commit.
    pub(crate) fn version(&self) -> u64 {
        self.store.db().latest_commit_ts()
    }

    /// Nobody knows whether the last change was saved. Saving another one could save it twice, so
    /// the database has to be opened again.
    pub(crate) fn is_doubtful(&self) -> bool {
        self.doubtful.load(Ordering::Acquire)
    }

    pub(crate) fn needs_reopening(&self) -> bool {
        self.is_doubtful() || self.store.db().cdc_degradation().is_some()
    }

    /// The bytes in use, and how many can be before fdb refuses ordinary writes. Looks at the files,
    /// so it is not for every change.
    pub(crate) fn size(&self) -> (u64, Option<u64>) {
        let size = self.store.db().stats().size;
        // Free pages are used again, while the file never becomes smaller.
        let used = size.total_bytes().saturating_sub(size.free_data_bytes);
        let least = FDB_RESERVE_PAGES * self.store.db().config().page_size as u64;
        let limit = size.limit_bytes;
        let writable = limit.map(|limit| limit.saturating_sub(least.max(limit / 10)));
        (used, writable)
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
        let key = [self.member.space, self.own.identity.person.0];
        let row = self.tx.local_row(self.own.tables.members, &key)?;
        row.map(|row| match row[..] {
            [_, _, fdb::Value::Int32(role)] => Role::from_number(role),
            _ => None,
        })
        .map(|role| role.ok_or_else(|| unreadable(MEMBERS)))
        .transpose()
    }

    pub(crate) fn saved(&self, app: AppId, session: u64) -> SyncResult<Option<Saved>> {
        let row = (self.tx).local_row(self.own.tables.answers, &[app.0, session])?;
        row.map(|row| match numbers(&row)[..] {
            [_, _, last, before, _] => Ok(Saved { last, before }),
            _ => Err(unreadable(ANSWERS)),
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

    /// Save a change together with its number and the bytes that the app uses then. Returns the
    /// version of the database with all of it.
    pub(crate) fn save(
        mut self,
        computed: &Computed,
        app: AppId,
        (session, number): (u64, u64),
        used_bytes: u64,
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
        let saved = saved.unwrap_or_default().and(number);
        let others = [saved.last, saved.before, self.own.version()];
        local.push(LocalWrite {
            table: tables.answers,
            key: vec![app.0, session],
            others: Some(others.map(fdb::Value::UInt64).to_vec()),
        });
        // Also a panic leaves it like this.
        self.own.doubtful.store(true, Ordering::Release);
        let result = (self.tx).write_with(&computed.effect, &computed.records, &local);
        let doubtful = matches!(result, Err(SyncError::Unknown(_)));
        self.own.doubtful.store(doubtful, Ordering::Release);
        result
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
        // Also this fails if the rights of any app change meanwhile, although it needs none.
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
