//! Everything that runs without a user, and so without limits.
//!
//! Only this file may use a session without a user or a transaction of its own, so that it can be
//! reviewed in one go. A test searches the others for it.

use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, RwLock, RwLockReadGuard};

use fdb::{DataType, Database, DbConfig, SqlResult, SqlSession, StatementKind};
use frt_sync::errors::Error as SyncError;
use frt_sync::tx_fdb::{FdbStore, open_local};

use crate::answer::is_outdated;
use crate::errors::{Error, Result};
use crate::grant::{AppId, Grant};
use crate::schema::StoreSchema;

const MEMBERS: &str = "frt_members";
const APPS: &str = "frt_apps";

/// No query needs longer, and it could not be open longer either.
const MAX_QUERY_MS: u64 = 30_000;

/// A person, the same on all devices.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Person(pub u64);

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

/// The database without limits.
pub(crate) struct Own {
    store: FdbStore,
    schema: StoreSchema,
    /// Only one thread at a time changes apps and members.
    host: Mutex<SqlSession>,
    /// Held for writing while rights change, see [`Own::keep_rights`].
    rights: RwLock<()>,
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
    Error::Database(SyncError::Device(format!("a row of '{table}' is damaged")))
}

impl Own {
    pub(crate) fn open(path: &Path, config: DbConfig, schema: StoreSchema) -> Result<Self> {
        let db = Arc::new(Database::open(path, config)?);
        // Before any app has rights, because all tables share one namespace.
        let members = [
            ("space", DataType::UInt64),
            ("person", DataType::UInt64),
            ("role", DataType::Int32),
        ];
        open_local(&db, MEMBERS, &members, 2)?;
        // An empty grant means that there is none.
        let apps = [
            ("app", DataType::UInt64),
            ("state", DataType::Int32),
            ("grant_now", DataType::VarBytes),
            ("grant_next", DataType::VarBytes),
        ];
        open_local(&db, APPS, &apps, 1)?;
        let store = FdbStore::open_with_defaults(
            Arc::clone(&db),
            schema.tables().clone(),
            schema.defaults(),
        )?;
        let own = Self {
            store,
            schema,
            host: Mutex::new(SqlSession::new(db)),
            rights: RwLock::new(()),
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
            transaction(session, "BEGIN")?;
            if db.latest_commit_ts() == before {
                return Ok(before);
            }
            self.end_reading(session)?;
        }
    }

    /// Give the version free. Works also if there is no transaction.
    pub(crate) fn end_reading(&self, session: &mut SqlSession) -> fdb::Result<()> {
        if session.in_transaction() {
            transaction(session, "ROLLBACK")?;
        }
        Ok(())
    }

    /// The rights of all apps stay as they are while the guard exists.
    ///
    /// Every change of rights makes the prepared statements of all apps unusable. An app that
    /// loses this race again and again uses this once, and then it must succeed.
    pub(crate) fn keep_rights(&self) -> RwLockReadGuard<'_, ()> {
        self.rights.read().unwrap_or_else(|err| err.into_inner())
    }

    fn change_rights(&self, statements: &[String]) -> Result<()> {
        let statements: Vec<_> = statements.iter().map(String::as_str).collect();
        let _alone = self.rights.write().unwrap_or_else(|err| err.into_inner());
        Ok(self.store.db().change_rights(&statements)?)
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

    fn delete_app(&self, host: &mut SqlSession, app: AppId) -> Result<()> {
        let sql = "DELETE FROM frt_apps WHERE app = $1";
        written(host.execute_params(sql, &[fdb::Value::UInt64(app.0)]))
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
                match new.statements(&self.schema, &app.user()) {
                    Err(reason) => refused = Some(reason),
                    Ok(mut sql) => {
                        if !self.has_user(host, app)? {
                            sql.insert(0, format!("CREATE USER {}", app.user()));
                        }
                        match self.change_rights(&sql) {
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
                    self.change_rights(&[format!("DROP USER {}", app.user())])?;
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
            self.finish(&mut host, app, installed)?;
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

#[cfg(test)]
impl Own {
    /// Any statement.
    pub(crate) fn run(&self, sql: &str) -> Vec<Vec<fdb::Value>> {
        self.try_run(sql).unwrap()
    }

    pub(crate) fn try_run(&self, sql: &str) -> fdb::Result<Vec<Vec<fdb::Value>>> {
        lock(&self.host).execute(sql).map(rows)
    }

    pub(crate) fn version(&self) -> u64 {
        self.store.db().latest_commit_ts()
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

/// Begin or end a transaction in a session that only allows queries.
fn transaction(session: &mut SqlSession, sql: &str) -> fdb::Result<()> {
    session.set_allowed(&[StatementKind::Transaction]);
    let result = loop {
        // Also this fails if the rights of any app change meanwhile, although it needs none.
        match session.execute(sql) {
            Err(err) if is_outdated(&err) => {}
            result => break result,
        }
    };
    session.set_allowed(&[StatementKind::Query]);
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
