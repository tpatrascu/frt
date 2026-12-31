//! One app: its registered queries and statements, and sessions that can do only what it may do.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use fdb::{
    CancelToken, IngestRowsDelta, IngestTarget, PreparedStatement, SqlSession, StatementKind,
};
use frt_ipc::DEDICATED_THRESHOLD_BYTES;
use frt_sync::schema::{ColumnType, Table, TableNo};
use frt_sync::tx::RowChange;
use frt_sync::tx_fdb::{row_from_fdb, to_fdb};
use frt_sync::value::{Key, Row, Value, row_bytes};
use sqlparser::dialect::PostgreSqlDialect;
use sqlparser::tokenizer::{Token, Tokenizer};

use crate::answer::{Answer, is_index_gone, is_outdated};
use crate::batch::{
    BatchStep, ChangeBatch, MAX_ROW_BYTES, MAX_ROWS, Pending, Previewed, RowStep, Submitted, Tell,
};
use crate::errors::{Error, Result};
use crate::follow::Follower;
use crate::grant::{AppId, Limits, Rights};
use crate::index::Index;
use crate::limits::{Allowance, Deadlines, GivenUp, Rate};
use crate::lists::List;
use crate::live::{Group, LiveKey};
use crate::own::{Own, TRYING};
use crate::reader::{QueryRows, Reader, Sink, StreamHandle};
use crate::regions::Place;
use crate::shape::{Shape, readable};
use crate::statement::Statement;
use crate::store::Log;
use crate::writer::Writer;

/// How often a call is repeated because its statement became outdated. The last time,
/// the rights are kept as they are and everything is prepared again, so that nobody loses this race
/// for ever.
pub(crate) const REPEATS: usize = 3;

/// The most memory for the query of a statement. Everybody who wants to write waits for it, and a
/// sort in fdb does not notice that its time is over. With less memory, it sorts smaller parts.
const STATEMENT_MEMORY_BYTES: u64 = 8 << 20;

/// What all sessions of an app share, also those of several [`App`]s for the same one.
pub(crate) struct Shared {
    query_ms: AtomicU64,
    query_memory_bytes: AtomicU64,
    unread_ms: AtomicU64,
    /// Another app can have the same number afterwards.
    removed: AtomicBool,
    changes: Mutex<Allowance>,
    /// Whether the app has a group of live queries.
    has_group: AtomicBool,
    given_up: Mutex<GivenUp>,
    /// The most bytes that ever waited for its live queries, and of rows that it had not taken.
    #[cfg(test)]
    pub(crate) peaks: [std::sync::atomic::AtomicUsize; 2],
}

impl Shared {
    pub(crate) fn new(limits: &Limits) -> Self {
        Self {
            query_ms: AtomicU64::new(limits.query_ms),
            query_memory_bytes: AtomicU64::new(limits.query_memory_bytes),
            unread_ms: AtomicU64::new(limits.unread_ms),
            removed: AtomicBool::new(false),
            changes: Mutex::default(),
            has_group: AtomicBool::new(false),
            given_up: Mutex::default(),
            #[cfg(test)]
            peaks: Default::default(),
        }
    }

    /// Whether the app can make another change now. If so, it counts.
    pub(crate) fn takes_change(&self, rate: Rate) -> bool {
        lock(&self.changes).take(rate, Instant::now())
    }

    pub(crate) fn set_limits(&self, limits: &Limits) {
        self.query_ms.store(limits.query_ms, Ordering::Relaxed);
        self.query_memory_bytes
            .store(limits.query_memory_bytes, Ordering::Relaxed);
        self.unread_ms.store(limits.unread_ms, Ordering::Relaxed);
    }

    /// Returns whether the app had none. It must be [closed](Self::close_group) then.
    pub(crate) fn open_group(&self) -> bool {
        !self.has_group.swap(true, Ordering::AcqRel)
    }

    pub(crate) fn close_group(&self) {
        self.has_group.store(false, Ordering::Release);
    }

    /// The live queries of the app whose views were given up.
    pub(crate) fn given_up(&self) -> MutexGuard<'_, GivenUp> {
        lock(&self.given_up)
    }

    pub(crate) fn remove(&self) {
        self.removed.store(true, Ordering::Release);
    }

    pub(crate) fn is_removed(&self) -> bool {
        self.removed.load(Ordering::Acquire)
    }

    pub(crate) fn query_time(&self) -> Duration {
        Duration::from_millis(self.query_ms.load(Ordering::Relaxed))
    }

    /// How long changes can stay unread before the app loses its views.
    pub(crate) fn unread_time(&self) -> Duration {
        Duration::from_millis(self.unread_ms.load(Ordering::Relaxed))
    }
}

/// What an app brings along. It calls each of them by its position in the list.
#[derive(Debug, Clone, Copy, Default)]
pub struct Package<'a> {
    pub queries: &'a [Query],
    /// Queries whose changes the app can follow, see [`App::open_group`]. fdb must be able to keep
    /// them up to date, so time, random values and `ORDER BY` without `LIMIT` are refused.
    pub live: &'a [Query],
    /// Each is one `INSERT`, `UPDATE` or `DELETE`, for the batches of the app.
    pub statements: &'a [Query],
    /// Ordinary indexes that make the queries faster. The store creates them later, and drops those
    /// that the app has asked for earlier.
    pub indexes: &'a [Index],
}

/// An app that only reads, or changes rows by key.
impl<'a, Q: AsRef<[Query]> + ?Sized> From<&'a Q> for Package<'a> {
    fn from(queries: &'a Q) -> Self {
        Package {
            queries: queries.as_ref(),
            ..Package::default()
        }
    }
}

/// SQL from the package of an app.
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
    pub(crate) fn check(&self) -> std::result::Result<(), String> {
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

/// `None` if a change of rights has made it unusable. All sessions of the app can use it, as long as
/// [`Own::plans`] returns this number.
type Prepared = Mutex<Option<(u64, Arc<PreparedStatement>)>>;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|err| err.into_inner())
}

/// An installed app.
pub struct App {
    inner: Arc<Inner>,
    unchecked: Vec<usize>,
    slow_lists: Vec<usize>,
}

pub(crate) struct Inner {
    pub(crate) own: Arc<Own>,
    pub(crate) id: AppId,
    pub(crate) shared: Arc<Shared>,
    queries: Vec<(Query, Prepared)>,
    live: Vec<Shape>,
    statements: Vec<Query>,
    reader: Arc<Reader>,
    writer: Arc<Writer>,
    follower: Arc<Follower>,
    /// Only for the thread that writes. Not there before the first batch and after a panic.
    pub(crate) checker: Mutex<Option<Checker>>,
    /// Sessions for queries that nobody uses at the moment.
    idle: Mutex<Vec<UserSession>>,
    log: Log,
}

impl App {
    /// Prepare everything that the app brings along. Fails if something does not work with its
    /// rights.
    pub(crate) fn open(
        own: Arc<Own>,
        id: AppId,
        shared: Arc<Shared>,
        package: Package<'_>,
        (reader, writer, follower): (Arc<Reader>, Arc<Writer>, Arc<Follower>),
        lists_as_views: bool,
        log: Log,
    ) -> Result<Self> {
        let live = {
            let all_rights = own.keep_rights();
            let rights = all_rights.get(&id).ok_or(Error::NotInstalled(id))?;
            let tables = readable(own.schema(), rights);
            let live = (package.live.iter().enumerate()).map(|(number, query)| {
                let shape = Shape::new(query, &tables);
                let mut shape = shape.map_err(|reason| Error::Live { number, reason })?;
                if lists_as_views {
                    shape.list = None;
                }
                Ok(shape)
            });
            live.collect::<Result<Vec<_>>>()?
        };
        let inner = Arc::new(Inner {
            own,
            id,
            shared,
            queries: (package.queries.iter())
                .map(|query| (query.clone(), Mutex::new(None)))
                .collect(),
            live,
            statements: package.statements.to_vec(),
            reader,
            writer,
            follower,
            checker: Mutex::new(None),
            idle: Mutex::new(Vec::new()),
            log,
        });
        let mut session = inner.session(&[StatementKind::Query])?;
        for number in 0..package.queries.len() {
            inner.prepare_first(&mut session, number)?;
        }
        for number in 0..package.live.len() {
            inner.check_live(&mut session, number)?;
        }
        let mut unchecked = Vec::new();
        for number in 0..package.statements.len() {
            if inner.check_statement(&mut session, number)? {
                unchecked.push(number);
            }
        }
        inner.put_back(session);
        Ok(Self {
            slow_lists: slow_lists(&inner, package.indexes),
            inner,
            unchecked,
        })
    }

    /// The statements whose result depends on other rows than those that they change.
    ///
    /// The developer of the app should know them. This device computes the result once, and no other
    /// one checks whether it would be the same there.
    pub fn unchecked_statements(&self) -> &[usize] {
        &self.unchecked
    }

    /// The live lists that read more rows than they show, because neither the key of the table nor an
    /// index of the package begins with the columns that they compare.
    ///
    /// The developer of the app should know them. They work, but open slowly in a large table.
    pub fn lists_without_index(&self) -> &[usize] {
        &self.slow_lists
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
        let params = self.params(number, params)?;
        Reader::start(&self.inner.reader, &self.inner, number, params, bytes)
    }

    /// The same for a `sink`, which gets rows in parts of a size that suits regions.
    pub(crate) fn stream(
        &self,
        number: usize,
        params: &[Value],
        allowed: i64,
        sink: Box<dyn Sink>,
    ) -> std::result::Result<StreamHandle, Answer> {
        let params = self.params(number, params)?;
        let sink = (sink, DEDICATED_THRESHOLD_BYTES);
        let reader = &self.inner.reader;
        Reader::start_stream(reader, &self.inner, number, params, allowed, sink)
    }

    fn params(
        &self,
        number: usize,
        params: &[Value],
    ) -> std::result::Result<Vec<fdb::Value>, Answer> {
        let query = self.inner.query(number).ok_or(Answer::NotFound)?;
        if !query.accepts(params) {
            return Err(Answer::Invalid);
        }
        Ok(params.iter().map(to_fdb).collect())
    }

    pub(crate) fn inner(&self) -> &Arc<Inner> {
        &self.inner
    }

    /// Follow registered live queries together. `Busy` if the app has a group already.
    ///
    /// `on_changed` is called when there is something to [take](Group::take), and then not again
    /// before that. It runs on the thread that all apps share, so it must only signal somebody else.
    pub fn open_group(
        &self,
        on_changed: impl Fn() + Send + 'static,
    ) -> std::result::Result<Group, Answer> {
        self.open_group_in(Place::Memory, Box::new(on_changed))
    }

    pub(crate) fn open_group_in(
        &self,
        place: Place,
        on_changed: Box<dyn Fn() + Send>,
    ) -> std::result::Result<Group, Answer> {
        Group::open(&self.inner, &self.inner.follower, place, on_changed)
    }

    /// Save a batch, or nothing of it.
    ///
    /// The app chooses `session` at random when it starts, and counts its batches there from 1. If
    /// it does not get an answer, it sends the batch again with the same number. The store saves it
    /// only once, even if it was opened again in between. It remembers the last 64 numbers.
    ///
    /// `Busy` if the app makes changes too fast, or has too many waiting ones.
    pub fn submit(
        &self,
        session: u64,
        number: u64,
        batch: ChangeBatch,
    ) -> std::result::Result<Pending, Answer> {
        let (pending, tell) = Pending::new();
        self.submit_with(session, number, batch, tell)?;
        Ok(pending)
    }

    /// The same without waiting. `tell` is called on the thread that writes, so it must only pass on
    /// what it gets. It is not called if this fails.
    pub(crate) fn submit_with(
        &self,
        session: u64,
        number: u64,
        batch: ChangeBatch,
        tell: Tell<Submitted>,
    ) -> std::result::Result<(), Answer> {
        let order = (session, number);
        Writer::submit(&self.inner.writer, &self.inner, order, batch, tell)
    }

    /// What a batch would do if it were submitted now. Looks at it after all waiting batches.
    ///
    /// Counts for the rate of the app, because everybody who wants to write waits for it.
    pub fn preview(&self, batch: ChangeBatch) -> std::result::Result<Pending<Previewed>, Answer> {
        let (pending, tell) = Pending::new();
        self.preview_with(batch, tell)?;
        Ok(pending)
    }

    pub(crate) fn preview_with(
        &self,
        batch: ChangeBatch,
        tell: Tell<Previewed>,
    ) -> std::result::Result<(), Answer> {
        Writer::preview(&self.inner.writer, &self.inner, batch, tell)
    }

    #[cfg(test)]
    pub(crate) fn checker(&self) -> Result<TestChecker> {
        Ok(TestChecker {
            checker: {
                let all = self.inner.own.keep_rights();
                let rights = all
                    .get(&self.inner.id)
                    .filter(|_| !self.inner.shared.is_removed());
                let gone = || fdb::Error::UserNotFound(self.inner.id.to_string());
                Checker::new(&self.inner, rights.ok_or_else(gone)?)?
            },
            app: Arc::clone(&self.inner),
        })
    }

    /// What [`Own::plans`] returned when the thread that writes last prepared something.
    #[cfg(test)]
    pub(crate) fn plans_of_writer(&self) -> Option<u64> {
        lock(&self.inner.checker)
            .as_ref()
            .map(|checker| checker.plans)
    }

    /// Where the statement of a query is kept.
    #[cfg(test)]
    pub(crate) fn kept_statement(&self, number: usize) -> &Prepared {
        &self.inner.queries[number].1
    }

    #[cfg(test)]
    pub(crate) fn peaks(&self) -> [usize; 2] {
        let peaks = &self.inner.shared.peaks;
        [0, 1].map(|no| peaks[no].load(Ordering::Relaxed))
    }

    #[cfg(test)]
    pub(crate) fn idle_sessions(&self) -> usize {
        lock(&self.inner.idle).len()
    }
}

fn slow_lists(app: &Inner, indexes: &[Index]) -> Vec<usize> {
    let is_slow = |list: &List| {
        let mut tables = app.own.schema().tables().tables();
        let key = (tables.find(|(_, table)| table.name == list.table)).map(|(_, table)| {
            let names = (table.key.iter()).filter_map(|no| table.column(*no));
            names.map(|column| column.name.as_str()).collect()
        });
        let others = (indexes.iter()).filter(|index| index.table == list.table);
        let others = others.map(|index| index.columns.iter().map(String::as_str).collect());
        !list.has_index(key.into_iter().chain(others))
    };
    (app.live.iter().enumerate())
        .filter(|(_, shape)| shape.list.as_ref().is_some_and(is_slow))
        .map(|(number, _)| number)
        .collect()
}

/// A session of fdb with the user of an app.
pub(crate) struct UserSession {
    pub(crate) fdb: SqlSession,
    /// The limit that was set last.
    query_memory_bytes: u64,
}

impl UserSession {
    pub(crate) fn set_limits(&mut self, shared: &Shared) -> fdb::Result<()> {
        self.set_memory(shared.query_memory_bytes.load(Ordering::Relaxed))
    }

    fn set_memory(&mut self, limit: u64) -> fdb::Result<()> {
        if limit != self.query_memory_bytes {
            let name = "statement_memory_limit_bytes";
            self.fdb.set_setting(name, fdb::Value::UInt64(limit))?;
            self.query_memory_bytes = limit;
        }
        Ok(())
    }

    /// Whether what this session has just failed with goes away if everything is prepared again. Must
    /// come before the next call, which forgets the original error.
    pub(crate) fn is_outdated(&self, err: &fdb::Error) -> bool {
        is_outdated(err) || self.has_lost_index(err)
    }

    /// The same, but only for an index.
    pub(crate) fn has_lost_index(&self, err: &fdb::Error) -> bool {
        let original = || self.fdb.last_original_error();
        is_index_gone(err)
            || (matches!(err, fdb::Error::Withheld)
                && original().is_some_and(|err| is_index_gone(&err)))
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

    /// A live query with these values.
    pub(crate) fn live_key(
        &self,
        number: usize,
        params: &[Value],
    ) -> std::result::Result<Arc<LiveKey>, Answer> {
        let shape = self.live.get(number).ok_or(Answer::NotFound)?;
        if !shape.query.accepts(params) {
            return Err(Answer::Invalid);
        }
        let list = shape.list.as_ref();
        Ok(Arc::new(LiveKey {
            number,
            params: params.to_vec(),
            list: list.map(|list| list.filter(params)),
            source_params: list.map_or_else(|| params.to_vec(), |list| list.source_params(params)),
        }))
    }

    /// Keys are checked against this immutable registration list before entering the group.
    pub(crate) fn live_sql(&self, key: &LiveKey) -> &str {
        &self.live[key.number].query.sql
    }

    /// The query whose changes its source delivers.
    pub(crate) fn source_sql(&self, key: &LiveKey) -> &str {
        let shape = &self.live[key.number];
        (shape.list.as_ref()).map_or(&shape.query.sql, |list| &list.followed.sql)
    }

    /// A session for one query. [`Self::put_back`] keeps it for the next one.
    pub(crate) fn reading_session(&self) -> fdb::Result<UserSession> {
        let idle = lock(&self.idle).pop();
        idle.map_or_else(|| self.session(&[StatementKind::Query]), Ok)
    }

    pub(crate) fn put_back(&self, session: UserSession) {
        lock(&self.idle).push(session);
    }

    /// `again` does not use what is there already. A thread that was slow can put a statement there
    /// that is outdated, at any time.
    pub(crate) fn prepared(
        &self,
        session: &UserSession,
        number: usize,
        again: bool,
    ) -> fdb::Result<Arc<PreparedStatement>> {
        let (query, prepared) = &self.queries[number];
        let plans = self.own.plans();
        if !again
            && let Some((made_for, prepared)) = &*lock(prepared)
            && *made_for == plans
        {
            return Ok(Arc::clone(prepared));
        }
        // Not while holding the lock: another query with more time must not wait for this one.
        let new = Arc::new(session.fdb.prepare(&query.sql)?);
        *lock(prepared) = Some((plans, Arc::clone(&new)));
        Ok(new)
    }

    pub(crate) fn deadlines(&self) -> &Deadlines {
        self.reader.deadlines()
    }

    /// A statement can no longer be used.
    pub(crate) fn forget(&self, number: usize, old: &Arc<PreparedStatement>) {
        let mut prepared = lock(&self.queries[number].1);
        // Another session may have prepared it again already.
        if (prepared.as_ref()).is_some_and(|(_, prepared)| Arc::ptr_eq(prepared, old)) {
            *prepared = None;
        }
    }

    /// Do something in a session that must not take longer than a query.
    fn in_time<T>(
        &self,
        session: &mut UserSession,
        call: impl FnOnce(&UserSession) -> fdb::Result<T>,
    ) -> fdb::Result<T> {
        session.set_limits(&self.shared)?;
        let token = CancelToken::new();
        session.fdb.set_cancel_token(Some(token.clone()));
        let end = Instant::now() + self.shared.query_time();
        let deadline = self.reader.deadlines().at(end, move || token.cancel());
        let result = call(session).inspect_err(|err| self.write_log(session, err));
        drop(deadline);
        session.fdb.set_cancel_token(None);
        result
    }

    fn prepare_first(&self, session: &mut UserSession, number: usize) -> Result<()> {
        let error = |reason| Error::Query { number, reason };
        self.queries[number].0.check().map_err(error)?;
        let _unchanged = self.own.keep_rights();
        let prepared = self.in_time(session, |session| self.prepared(session, number, false));
        prepared.map(|_| ()).map_err(|err| error(err.to_string()))
    }

    /// Whether a live query also works in the database, and not only on its own.
    fn check_live(&self, session: &mut UserSession, number: usize) -> Result<()> {
        let _unchanged = self.own.keep_rights();
        let shape = &self.live[number];
        let source = shape.list.as_ref().map(|list| &list.followed.sql);
        let prepared = self.in_time(session, |session| {
            session.fdb.prepare(&shape.query.sql)?;
            source.map_or(Ok(()), |sql| session.fdb.prepare(sql).map(|_| ()))
        });
        let error = |err: fdb::Error| Error::Live {
            number,
            reason: err.to_string(),
        };
        prepared.map_err(error)
    }

    /// Whether a statement works with the rights of the app. Returns whether it depends on other
    /// rows. The thread that writes prepares it again for itself.
    fn check_statement(&self, session: &mut UserSession, number: usize) -> Result<bool> {
        let error = |reason| Error::Statement { number, reason };
        let all_rights = self.own.keep_rights();
        let rights = all_rights
            .get(&self.id)
            .ok_or(Error::NotInstalled(self.id))?;
        let from = &self.statements[number];
        let statement = Statement::new(from, self.own.schema(), rights).map_err(error)?;
        let prepared = self.in_time(session, |session| session.fdb.prepare(&statement.query));
        prepared.map_err(|err| error(err.to_string()))?;
        if let Some(query) = &statement.counts_columns {
            let prepared = self.in_time(session, |session| session.fdb.prepare(query));
            prepared.map_err(|_| error("its query has too many columns".into()))?;
        }
        Ok(statement.reads_others)
    }

    /// Whether all statements of a batch exist and get what they need.
    pub(crate) fn check_params(&self, batch: &ChangeBatch) -> std::result::Result<(), Answer> {
        for step in &batch.steps {
            if let BatchStep::Sql { statement, params } = step {
                let from = self.statements.get(*statement).ok_or(Answer::NotFound)?;
                if !from.accepts(params) {
                    return Err(Answer::Invalid);
                }
            }
        }
        Ok(())
    }

    /// What fdb tells an app can leave out the reason, but the log has it.
    pub(crate) fn write_log(&self, session: &UserSession, err: &fdb::Error) {
        self.log_error(err, session.fdb.last_original_error().as_deref());
    }

    pub(crate) fn log_error(&self, err: &fdb::Error, original: Option<&fdb::Error>) {
        let mut text = err.to_string();
        if let Some(original) = original {
            let original = original.to_string();
            if original != text {
                text = format!("{text}. Original error: {original}");
            }
        }
        self.write_text(&text);
    }

    pub(crate) fn write_text(&self, text: &str) {
        (self.log)(self.id, text);
    }
}

/// Reads rows and checks changes with the rights of an app, for the thread that writes. It never
/// writes itself.
///
/// The caller must hold [`Own::keep_rights`] during each call. What was prepared before can still
/// be outdated then, or an index is finished just now, so each call tries more than once.
pub(crate) struct Checker {
    pub(crate) session: UserSession,
    /// The rights of the app for which the tables are known.
    rights: Arc<Rights>,
    /// What [`Own::plans`] has returned then.
    plans: u64,
    /// The tables as the app sees them with these rights.
    known: BTreeMap<TableNo, IngestTarget>,
    /// The same for the statements that were used.
    statements: BTreeMap<usize, (Statement, PreparedStatement)>,
}

/// Why a statement has no result.
pub(crate) enum Failure {
    /// The app has lost a right since it was opened.
    Revoked(String),
    Preparing(fdb::Error),
    Running(fdb::Error),
    /// A rollback or session replacement would lose the host diagnostic.
    Private(fdb::Error, Arc<fdb::Error>),
    TooLarge,
}

impl Failure {
    fn before_cleanup(self, session: &SqlSession) -> Self {
        match (self, session.last_original_error()) {
            (Self::Running(err), Some(original)) => Self::Private(err, original),
            (failure, _) => failure,
        }
    }
}

/// The columns of each changed row that the app reads, and whether it comes (1) or goes (-1).
type Visible = BTreeMap<TableNo, Vec<(Vec<fdb::Value>, i64)>>;

/// The changes in the form that fdb needs. All of the tables must be known.
fn delta<'a>(
    known: &'a BTreeMap<TableNo, IngestTarget>,
    changes: &'a Visible,
) -> Vec<IngestRowsDelta<'a>> {
    let delta = changes.iter().map(|(no, rows)| IngestRowsDelta {
        target: &known[no],
        rows,
    });
    delta.collect()
}

impl Checker {
    pub(crate) fn new(app: &Inner, rights: &Arc<Rights>) -> fdb::Result<Self> {
        Ok(Self {
            rights: Arc::clone(rights),
            plans: app.own.plans(),
            session: app.session(&TRYING)?,
            known: BTreeMap::new(),
            statements: BTreeMap::new(),
        })
    }

    fn forget(&mut self) {
        self.known.clear();
        self.statements.clear();
    }

    /// Must come before the other calls. fdb only notices that a table is outdated once it gets rows,
    /// and by then these would have other columns.
    pub(crate) fn set_rights(&mut self, own: &Own, rights: &Arc<Rights>) {
        let plans = own.plans();
        if !Arc::ptr_eq(&self.rights, rights) || self.plans != plans {
            self.rights = Arc::clone(rights);
            self.plans = plans;
            self.forget();
        }
    }

    fn repeat<T>(&mut self, mut call: impl FnMut(&mut Self) -> fdb::Result<T>) -> fdb::Result<T> {
        for _ in 0..REPEATS {
            match call(self) {
                Err(err) if is_outdated(&err) => self.forget(),
                result => return result,
            }
        }
        call(self)
    }

    fn know(&mut self, app: &Inner, no: TableNo) -> fdb::Result<()> {
        if self.known.contains_key(&no) {
            return Ok(());
        }
        let target = self.session.fdb.ingest_target(&self.table(app, no)?.name)?;
        self.known.insert(no, target);
        Ok(())
    }

    /// A table of which the app may read something.
    fn table<'a>(&self, app: &'a Inner, no: TableNo) -> fdb::Result<&'a Table> {
        let table = app.own.schema().tables().table(no);
        table
            .filter(|_| self.rights.table(no).is_some())
            .ok_or_else(|| fdb::Error::TableNotFound(String::new()))
    }

    /// The columns of a row that the app may read, or `None` if there is no such row for it.
    pub(crate) fn read(&mut self, app: &Inner, no: TableNo, key: &Key) -> fdb::Result<Option<Row>> {
        let values: Vec<_> = key.0.iter().map(to_fdb).collect();
        let table = self.table(app, no)?;
        let row = self.repeat(|checker| checker.session.fdb.get_by_key(&table.name, &values))?;
        let (Some(row), Some(allowed)) = (row, self.rights.table(no)) else {
            return Ok(None);
        };
        // These are the columns in `allowed.read`, in the order of the table.
        let row = row_from_fdb(row).map_err(|err| fdb::Error::SqlExec(err.to_string()))?;
        // For fdb, `-0.0` and `0.0` are the same key.
        let same = (table.key.iter().zip(&key.0)).all(|(no, value)| {
            let position = allowed.read.binary_search(no);
            position.is_ok_and(|position| row[position] == *value)
        });
        Ok(same.then_some(row))
    }

    /// The steps by key that a statement stands for, if these changes were already made. They must
    /// have passed [`Self::check`].
    pub(crate) fn compute(
        &mut self,
        app: &Inner,
        number: usize,
        params: &[Value],
        before: &[RowChange],
        token: &CancelToken,
    ) -> std::result::Result<Vec<RowStep>, Failure> {
        let params: Vec<_> = params.iter().map(to_fdb).collect();
        let memory = app.shared.query_memory_bytes.load(Ordering::Relaxed);
        let limited = self.session.set_memory(memory.min(STATEMENT_MEMORY_BYTES));
        limited.map_err(Failure::Running)?;
        let mut result = self.compute_once(app, number, &params, before, token);
        for _ in 0..REPEATS {
            if app.own.must_reopen() {
                break;
            }
            match &result {
                Err(Failure::Preparing(err) | Failure::Running(err) | Failure::Private(err, _))
                    if is_outdated(err) => {}
                _ => break,
            }
            self.forget();
            result = self.compute_once(app, number, &params, before, token);
        }
        self.session
            .set_limits(&app.shared)
            .map_err(Failure::Running)?;
        result
    }

    fn compute_once(
        &mut self,
        app: &Inner,
        number: usize,
        params: &[fdb::Value],
        before: &[RowChange],
        token: &CancelToken,
    ) -> std::result::Result<Vec<RowStep>, Failure> {
        // Everything is prepared before the transaction begins.
        if !self.statements.contains_key(&number) {
            let statement = Statement::new(&app.statements[number], app.own.schema(), &self.rights)
                .map_err(Failure::Revoked)?;
            let prepared = self.session.fdb.prepare(&statement.query);
            let prepared = prepared.map_err(Failure::Preparing)?;
            self.statements.insert(number, (statement, prepared));
        }
        let changes = self.visible(before);
        self.know_all(app, &changes).map_err(Failure::Running)?;
        let delta = delta(&self.known, &changes);
        let (statement, prepared) = &self.statements[&number];
        let session = &mut self.session.fdb;
        if delta.is_empty() {
            return steps(statement, session, prepared, params);
        }
        app.own.start_trying(session).map_err(Failure::Running)?;
        app.own.count_dead(before);
        let result = match app.own.apply(session, &delta) {
            Ok(_) => steps(statement, session, prepared, params),
            Err(err) => Err(Failure::Running(err)),
        };
        let result = result.map_err(|failure| failure.before_cleanup(session));
        // Whatever has happened, nothing of it may stay. After the time is over, fdb would refuse
        // this too.
        session.set_cancel_token(None);
        let ended = app.own.end_trying(session);
        session.set_cancel_token(Some(token.clone()));
        if let Err(err) = ended {
            // The transaction ends together with its session.
            let failure = Failure::Running(err).before_cleanup(session);
            self.session = app.session(&TRYING).map_err(Failure::Running)?;
            return Err(failure);
        }
        result
    }

    /// The rows are complete, and fdb only gets the columns that the app reads.
    fn visible(&self, changes: &[RowChange]) -> Visible {
        let mut tables = Visible::new();
        for change in changes {
            let rows = tables.entry(change.table).or_default();
            for (row, weight) in [(&change.old, -1), (&change.new, 1)] {
                if let Some(row) = row {
                    let visible = self.rights.visible(change.table, row);
                    rows.push((visible.iter().map(to_fdb).collect(), weight));
                }
            }
        }
        tables
    }

    fn know_all(&mut self, app: &Inner, changes: &Visible) -> fdb::Result<()> {
        (changes.keys()).try_for_each(|&no| self.know(app, no))
    }

    /// Ask fdb whether the app may make this change, and whether it fits to all rows, also to
    /// those that are hidden.
    pub(crate) fn check(&mut self, app: &Inner, changes: &[RowChange]) -> fdb::Result<()> {
        let changes = self.visible(changes);
        self.repeat(|checker| {
            checker.know_all(app, &changes)?;
            let delta = delta(&checker.known, &changes);
            if !delta.is_empty() {
                checker.session.fdb.check_zset_rows(&delta)?;
            }
            Ok(())
        })
    }
}

/// Run the query of a statement.
///
/// The caller has to look at the token afterwards. What a cancelled query has returned means
/// nothing.
fn steps(
    statement: &Statement,
    session: &SqlSession,
    prepared: &PreparedStatement,
    params: &[fdb::Value],
) -> std::result::Result<Vec<RowStep>, Failure> {
    let stream = session.execute_prepared_stream(prepared, params);
    let mut stream = stream.map_err(Failure::Running)?;
    let (mut steps, mut rows, mut bytes) = (Vec::new(), 0, 0);
    while let Some(batch) = stream.next_batch() {
        let batch = batch.map_err(Failure::Running)?;
        rows += batch.num_rows();
        if rows > MAX_ROWS {
            return Err(Failure::TooLarge);
        }
        let mut values = Vec::new();
        batch.append_rows(&mut values).map_err(Failure::Running)?;
        for row in values {
            let row = row_from_fdb(row)
                .map_err(|err| Failure::Running(fdb::Error::SqlExec(err.to_string())))?;
            bytes += row_bytes(&row);
            // As with changes, one row is always allowed.
            if rows > 1 && bytes > MAX_ROW_BYTES {
                return Err(Failure::TooLarge);
            }
            steps.extend(statement.step(row));
        }
    }
    Ok(steps)
}

/// Checks changes without saving anything.
#[cfg(test)]
pub(crate) struct TestChecker {
    app: Arc<Inner>,
    checker: Checker,
}

#[cfg(test)]
impl TestChecker {
    pub(crate) fn read(&mut self, table: TableNo, key: &Key) -> fdb::Result<Option<Row>> {
        let all = self.app.own.keep_rights();
        let rights = all.get(&self.app.id).expect("is installed");
        self.checker.set_rights(&self.app.own, rights);
        self.checker.read(&self.app, table, key)
    }

    pub(crate) fn check(&mut self, changes: &[RowChange]) -> std::result::Result<(), Answer> {
        let all = self.app.own.keep_rights();
        let rights = all.get(&self.app.id).ok_or(Answer::Revoked)?;
        self.checker.set_rights(&self.app.own, rights);
        let result = self.checker.check(&self.app, changes);
        result.map_err(|err| {
            self.app.write_log(&self.checker.session, &err);
            crate::answer::answer(&err)
        })
    }
}
