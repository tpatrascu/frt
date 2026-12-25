//! One app: its registered queries, and sessions that can do only what it may do.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use fdb::exec::batch::rows_to_record_batch;
use fdb::{
    CancelToken, ExecBatch, IngestDelta, IngestTarget, PreparedStatement, SqlSession, StatementKind,
};
use frt_sync::schema::{ColumnType, TableNo};
use frt_sync::tx::RowChange;
use frt_sync::tx_fdb::to_fdb;
use frt_sync::value::Value;
use sqlparser::dialect::PostgreSqlDialect;
use sqlparser::tokenizer::{Token, Tokenizer};

use crate::answer::{Answer, answer, is_outdated};
use crate::errors::{Error, Result};
use crate::grant::{AppId, Limits};
use crate::own::Own;
use crate::reader::{QueryRows, Reader};
use crate::store::Log;

/// How often a call is repeated because the rights of some app have changed meanwhile.
pub(crate) const REPEATS: usize = 3;
/// After that, the rights are kept as they are, so that nobody loses this race for ever. The first
/// attempt can still find something that was prepared before, and the second one cannot.
pub(crate) const LAST_REPEAT: usize = REPEATS + 1;

/// What all sessions of an app share, also those of several [`App`]s for the same one.
pub(crate) struct Shared {
    query_ms: AtomicU64,
    query_memory_bytes: AtomicU64,
    /// Another app can have the same number afterwards.
    removed: AtomicBool,
}

impl Shared {
    pub(crate) fn new(limits: &Limits) -> Self {
        Self {
            query_ms: AtomicU64::new(limits.query_ms),
            query_memory_bytes: AtomicU64::new(limits.query_memory_bytes),
            removed: AtomicBool::new(false),
        }
    }

    pub(crate) fn set_limits(&self, limits: &Limits) {
        self.query_ms.store(limits.query_ms, Ordering::Relaxed);
        self.query_memory_bytes
            .store(limits.query_memory_bytes, Ordering::Relaxed);
    }

    pub(crate) fn remove(&self) {
        self.removed.store(true, Ordering::Release);
    }

    pub(crate) fn is_removed(&self) -> bool {
        self.removed.load(Ordering::Acquire)
    }

    pub(crate) fn query_memory(&self) -> usize {
        let bytes = self.query_memory_bytes.load(Ordering::Relaxed);
        usize::try_from(bytes).unwrap_or(usize::MAX)
    }

    pub(crate) fn query_time(&self) -> Duration {
        Duration::from_millis(self.query_ms.load(Ordering::Relaxed))
    }
}

/// A query from the package of an app. The app calls it by its position in the list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Query {
    pub sql: String,
    /// The types of `$1`, `$2` and so on. Every value can also be `NULL`.
    pub params: Vec<ColumnType>,
}

impl Query {
    pub fn new(sql: &str, params: &[ColumnType]) -> Self {
        Self {
            sql: sql.into(),
            params: params.to_vec(),
        }
    }

    /// Whether the text uses exactly the parameters that have a type.
    fn check(&self) -> std::result::Result<(), String> {
        let tokens = Tokenizer::new(&PostgreSqlDialect {}, &self.sql).tokenize();
        let used: BTreeSet<_> = (tokens.map_err(|err| err.to_string())?.into_iter())
            .filter_map(|token| match token {
                Token::Placeholder(name) => Some(name),
                _ => None,
            })
            .collect();
        let known: BTreeSet<_> = (1..=self.params.len()).map(|no| format!("${no}")).collect();
        match used.symmetric_difference(&known).next() {
            None => Ok(()),
            Some(name) if known.contains(name) => Err(format!("the parameter {name} is not used")),
            Some(name) => Err(format!("the parameter {name} has no type")),
        }
    }

    pub(crate) fn accepts(&self, params: &[Value]) -> bool {
        self.params.len() == params.len()
            && (self.params.iter().zip(params)).all(|(ty, value)| match (ty, value) {
                (_, Value::Null)
                | (ColumnType::Bool, Value::Bool(_))
                | (ColumnType::Int32, Value::Int32(_))
                | (ColumnType::Int64, Value::Int64(_))
                | (ColumnType::UInt64, Value::UInt64(_))
                | (ColumnType::Float32, Value::Float32(_))
                | (ColumnType::Float64, Value::Float64(_))
                | (ColumnType::Timestamp, Value::Timestamp(_)) => true,
                (ColumnType::Text { max_bytes }, Value::Text(text)) => {
                    text.len() <= *max_bytes as usize
                }
                (ColumnType::Bytes { max_bytes }, Value::Bytes(bytes)) => {
                    bytes.len() <= *max_bytes as usize
                }
                _ => false,
            })
    }
}

/// `None` if a change of rights has made it unusable. All sessions of the app can use it.
type Prepared = Mutex<Option<Arc<PreparedStatement>>>;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|err| err.into_inner())
}

/// An installed app.
pub struct App {
    inner: Arc<Inner>,
}

pub(crate) struct Inner {
    pub(crate) own: Arc<Own>,
    pub(crate) id: AppId,
    pub(crate) shared: Arc<Shared>,
    queries: Vec<(Query, Prepared)>,
    reader: Arc<Reader>,
    /// Sessions for queries that nobody uses at the moment.
    idle: Mutex<Vec<UserSession>>,
    log: Log,
}

impl App {
    /// Prepare all queries of the app. Fails if one does not work with its rights.
    pub(crate) fn open(
        own: Arc<Own>,
        id: AppId,
        shared: Arc<Shared>,
        queries: &[Query],
        reader: Arc<Reader>,
        log: Log,
    ) -> Result<Self> {
        let inner = Arc::new(Inner {
            own,
            id,
            shared,
            queries: (queries.iter())
                .map(|query| (query.clone(), Mutex::new(None)))
                .collect(),
            reader,
            idle: Mutex::new(Vec::new()),
            log,
        });
        let mut session = inner.session(&[StatementKind::Query])?;
        for number in 0..queries.len() {
            inner.prepare_first(&mut session, number)?;
        }
        inner.put_back(session);
        Ok(Self { inner })
    }

    pub fn id(&self) -> AppId {
        self.inner.id
    }

    /// Start a registered query. The app gets batches until they have used up `bytes`, and at
    /// least one. [`QueryRows::allow`] lets the query go on.
    ///
    /// `Busy` if the app has too many queries already.
    pub fn query(
        &self,
        number: usize,
        params: &[Value],
        bytes: u64,
    ) -> std::result::Result<QueryRows, Answer> {
        let query = self.inner.query(number).ok_or(Answer::NotFound)?;
        if !query.accepts(params) {
            return Err(Answer::Invalid);
        }
        let params = params.iter().map(to_fdb).collect();
        Reader::start(&self.inner.reader, &self.inner, number, params, bytes)
    }

    /// For the thread that writes: reads rows and checks changes, but never writes itself.
    pub fn checker(&self) -> Result<Checker> {
        let kinds = [StatementKind::Query, StatementKind::Write];
        Ok(Checker {
            session: self.inner.session(&kinds)?,
            inner: Arc::clone(&self.inner),
            targets: BTreeMap::new(),
        })
    }

    #[cfg(test)]
    pub(crate) fn idle_sessions(&self) -> usize {
        lock(&self.inner.idle).len()
    }
}

/// A session of fdb with the user of an app.
pub(crate) struct UserSession {
    pub(crate) fdb: SqlSession,
    /// The limit that was set last.
    query_memory_bytes: u64,
}

impl UserSession {
    pub(crate) fn set_limits(&mut self, shared: &Shared) -> fdb::Result<()> {
        let limit = shared.query_memory_bytes.load(Ordering::Relaxed);
        if limit != self.query_memory_bytes {
            let name = "statement_memory_limit_bytes";
            self.fdb.set_setting(name, fdb::Value::UInt64(limit))?;
            self.query_memory_bytes = limit;
        }
        Ok(())
    }
}

impl Inner {
    fn session(&self, kinds: &[StatementKind]) -> fdb::Result<UserSession> {
        if self.shared.is_removed() {
            return Err(fdb::Error::UserNotFound(self.id.to_string()));
        }
        Ok(UserSession {
            fdb: self.own.session(self.id, kinds)?,
            query_memory_bytes: 0,
        })
    }

    pub(crate) fn query(&self, number: usize) -> Option<&Query> {
        self.queries.get(number).map(|(query, _)| query)
    }

    /// A session for one query. [`Self::put_back`] keeps it for the next one.
    pub(crate) fn reading_session(&self) -> fdb::Result<UserSession> {
        let idle = lock(&self.idle).pop();
        idle.map_or_else(|| self.session(&[StatementKind::Query]), Ok)
    }

    pub(crate) fn put_back(&self, session: UserSession) {
        lock(&self.idle).push(session);
    }

    pub(crate) fn prepared(
        &self,
        session: &UserSession,
        number: usize,
    ) -> fdb::Result<Arc<PreparedStatement>> {
        let (query, prepared) = &self.queries[number];
        if let Some(prepared) = &*lock(prepared) {
            return Ok(Arc::clone(prepared));
        }
        // Not while holding the lock: another query with more time must not wait for this one.
        let new = Arc::new(session.fdb.prepare(&query.sql)?);
        *lock(prepared) = Some(Arc::clone(&new));
        Ok(new)
    }

    /// A statement can no longer be used.
    pub(crate) fn forget(&self, number: usize, old: &Arc<PreparedStatement>) {
        let mut prepared = lock(&self.queries[number].1);
        // Another session may have prepared it again already.
        if (prepared.as_ref()).is_some_and(|prepared| Arc::ptr_eq(prepared, old)) {
            *prepared = None;
        }
    }

    fn prepare_first(&self, session: &mut UserSession, number: usize) -> Result<()> {
        let error = |reason| Error::Query { number, reason };
        self.queries[number].0.check().map_err(error)?;
        let _unchanged = self.own.keep_rights();
        session.set_limits(&self.shared)?;
        let token = CancelToken::new();
        session.fdb.set_cancel_token(Some(token.clone()));
        let end = Instant::now() + self.shared.query_time();
        let deadline = self.reader.deadlines().at(end, move || token.cancel());
        let prepared = self.prepared(session, number);
        drop(deadline);
        session.fdb.set_cancel_token(None);
        prepared.map(|_| ()).map_err(|err| {
            self.write_log(session, &err);
            error(err.to_string())
        })
    }

    /// What fdb tells an app can leave out the reason, but the log has it.
    pub(crate) fn write_log(&self, session: &UserSession, err: &fdb::Error) {
        let text = match session.fdb.last_original_error() {
            Some(original) => original.to_string(),
            None => err.to_string(),
        };
        self.write_text(&text);
    }

    pub(crate) fn write_text(&self, text: &str) {
        (self.log)(self.id, text);
    }
}

/// Why a check did not succeed.
enum Failure {
    Fdb(fdb::Error),
    /// The call itself is wrong. fdb has not seen it.
    Call(Answer),
}

impl From<fdb::Error> for Failure {
    fn from(err: fdb::Error) -> Self {
        Failure::Fdb(err)
    }
}

/// Asks fdb what the app may change.
pub struct Checker {
    inner: Arc<Inner>,
    session: UserSession,
    /// The tables as the app sees them, for as long as the rights do not change.
    targets: BTreeMap<TableNo, IngestTarget>,
}

impl Checker {
    /// Ask fdb whether the app may make this change, and whether it fits to the rows that the app
    /// sees. Writes nothing.
    ///
    /// The rows are complete. fdb only gets the columns that the app reads.
    pub fn check(&mut self, changes: &[RowChange]) -> std::result::Result<(), Answer> {
        let inner = Arc::clone(&self.inner);
        let mut _unchanged = None;
        for attempt in 0..=LAST_REPEAT {
            if attempt == REPEATS {
                _unchanged = Some(inner.own.keep_rights());
            }
            match self.check_once(changes) {
                Ok(()) => return Ok(()),
                // It failed only because the rights of some app have changed.
                Err(Failure::Fdb(err)) if attempt < LAST_REPEAT && is_outdated(&err) => {
                    self.targets.clear();
                }
                Err(Failure::Fdb(err)) => {
                    inner.write_log(&self.session, &err);
                    return Err(answer(&err));
                }
                Err(Failure::Call(answer)) => return Err(answer),
            }
        }
        unreachable!("the last attempt returns")
    }

    fn check_once(&mut self, changes: &[RowChange]) -> std::result::Result<(), Failure> {
        self.session.set_limits(&self.inner.shared)?;
        let delta = self.delta(changes)?;
        self.session.fdb.check_zset(&delta)?;
        Ok(())
    }

    /// The changed rows in the columns that the app reads.
    fn delta(&mut self, changes: &[RowChange]) -> std::result::Result<Vec<IngestDelta>, Failure> {
        let mut tables: BTreeMap<TableNo, Vec<&RowChange>> = BTreeMap::new();
        for change in changes {
            tables.entry(change.table).or_default().push(change);
        }
        let inner = Arc::clone(&self.inner);
        let mut delta = Vec::new();
        for (no, changes) in tables {
            let table = inner.own.schema().tables().table(no);
            let table = table.ok_or(Failure::Call(Answer::NotFound))?;
            let target = match self.targets.get(&no) {
                Some(target) => target.clone(),
                None => {
                    let target = self.session.fdb.ingest_target(&table.name)?;
                    self.targets.insert(no, target.clone());
                    target
                }
            };
            let positions: Vec<_> = (target.schema().fields().iter())
                .filter_map(|field| {
                    (table.columns.iter()).position(|column| column.name == *field.name())
                })
                .collect();
            let (mut rows, mut weights) = (Vec::new(), Vec::new());
            for change in changes {
                for (row, weight) in [(&change.old, -1), (&change.new, 1)] {
                    if let Some(row) = row {
                        let visible = positions.iter().map(|&position| to_fdb(&row[position]));
                        rows.push(visible.collect::<Vec<_>>());
                        weights.push(weight);
                    }
                }
            }
            let batch = rows_to_record_batch(target.schema(), &rows)?;
            let rows = ExecBatch::with_weights(batch, weights.into())?;
            delta.push(IngestDelta { target, rows });
        }
        Ok(delta)
    }
}
