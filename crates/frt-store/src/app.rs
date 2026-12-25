//! One app: its registered queries, and sessions that can do only what it may do.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use fdb::exec::batch::rows_to_record_batch;
use fdb::{ExecBatch, IngestDelta, IngestTarget, PreparedStatement, SqlSession, StatementKind};
use frt_sync::schema::TableNo;
use frt_sync::tx::RowChange;
use frt_sync::tx_fdb::to_fdb;
use frt_sync::value::Value;

use crate::answer::{Answer, answer, answer_to_preparing_again, is_outdated};
use crate::errors::{Error, Result};
use crate::grant::{AppId, Limits};
use crate::own::Own;
use crate::store::Log;

/// How often a call is repeated because the rights of some app have changed meanwhile.
const REPEATS: usize = 3;
/// After that, the rights are kept as they are, so that nobody loses this race for ever. The first
/// attempt can still find something that was prepared before, and the second one cannot.
const LAST_REPEAT: usize = REPEATS + 1;

/// What all sessions of an app share, also those of several [`App`]s for the same one.
pub(crate) struct Shared {
    query_memory_bytes: AtomicU64,
}

impl Shared {
    pub(crate) fn new(limits: &Limits) -> Self {
        Self {
            query_memory_bytes: AtomicU64::new(limits.query_memory_bytes),
        }
    }

    pub(crate) fn set_limits(&self, limits: &Limits) {
        self.query_memory_bytes
            .store(limits.query_memory_bytes, Ordering::Relaxed);
    }
}

struct Query {
    sql: String,
    /// `None` if a change of rights has made it unusable. All sessions of the app can use it.
    prepared: Mutex<Option<Arc<PreparedStatement>>>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|err| err.into_inner())
}

/// An installed app.
pub struct App {
    inner: Arc<Inner>,
}

struct Inner {
    own: Arc<Own>,
    id: AppId,
    shared: Arc<Shared>,
    queries: Vec<Query>,
    log: Log,
}

/// What a session is for. It is allowed nothing else.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Purpose {
    Reading,
    /// Reading rows and checking a change. A session never writes.
    Checking,
}

impl App {
    /// Prepare all queries of the app. Fails if one does not work with its rights.
    pub(crate) fn open(
        own: Arc<Own>,
        id: AppId,
        shared: Arc<Shared>,
        queries: &[&str],
        log: Log,
    ) -> Result<Self> {
        let queries = (queries.iter())
            .map(|sql| Query {
                sql: (*sql).into(),
                prepared: Mutex::new(None),
            })
            .collect();
        let app = Self {
            inner: Arc::new(Inner {
                own,
                id,
                shared,
                queries,
                log,
            }),
        };
        let mut session = app.session(Purpose::Reading)?;
        for number in 0..app.inner.queries.len() {
            session.prepare(number)?;
        }
        Ok(app)
    }

    pub fn id(&self) -> AppId {
        self.inner.id
    }

    /// One for each thread that works for the app.
    pub fn session(&self, purpose: Purpose) -> Result<AppSession> {
        let kinds: &[_] = match purpose {
            Purpose::Reading => &[StatementKind::Query],
            Purpose::Checking => &[StatementKind::Query, StatementKind::Write],
        };
        let inner = Arc::clone(&self.inner);
        let session = inner.own.session(inner.id, kinds)?;
        Ok(AppSession {
            inner,
            session,
            query_memory_bytes: 0,
            targets: BTreeMap::new(),
        })
    }
}

/// Why a call did not succeed.
enum Failure {
    /// The query could not be prepared again.
    Preparing(fdb::Error),
    Running(fdb::Error),
    /// The call itself is wrong. fdb has not seen it.
    Call(Answer),
}

impl From<fdb::Error> for Failure {
    fn from(err: fdb::Error) -> Self {
        Failure::Running(err)
    }
}

/// A session of fdb with the user of the app.
pub struct AppSession {
    inner: Arc<Inner>,
    session: SqlSession,
    /// The limit that was set last.
    query_memory_bytes: u64,
    /// The tables as the app sees them, for as long as the rights do not change.
    targets: BTreeMap<TableNo, IngestTarget>,
}

impl AppSession {
    /// The rows of a registered query.
    pub fn query(
        &mut self,
        number: usize,
        params: &[Value],
    ) -> std::result::Result<Vec<ExecBatch>, Answer> {
        let params: Vec<_> = params.iter().map(to_fdb).collect();
        self.repeat(|this| {
            let query = this.inner.queries.get(number);
            let query = query.ok_or(Failure::Call(Answer::NotFound))?;
            let statement = this.prepared(query).map_err(Failure::Preparing)?;
            let stream = this.session.execute_prepared_stream(&statement, &params);
            // Collecting the batches repeats the whole query, so no batch comes twice.
            let result = stream.and_then(Iterator::collect::<fdb::Result<Vec<_>>>);
            if result.as_ref().is_err_and(is_outdated) {
                let mut kept = lock(&query.prepared);
                // Another session may have prepared it again already.
                if kept
                    .as_ref()
                    .is_some_and(|kept| Arc::ptr_eq(kept, &statement))
                {
                    *kept = None;
                }
            }
            Ok(result?)
        })
    }

    /// Ask fdb whether the app may make this change, and whether it fits to the rows that the app
    /// sees. Writes nothing.
    ///
    /// The rows are complete. fdb only gets the columns that the app reads.
    pub fn check(&mut self, changes: &[RowChange]) -> std::result::Result<(), Answer> {
        self.repeat(|this| {
            let delta = this.delta(changes)?;
            let result = this.session.check_zset(&delta);
            if result.as_ref().is_err_and(is_outdated) {
                this.targets.clear();
            }
            Ok(result.map(|_| ())?)
        })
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
                    let target = self.session.ingest_target(&table.name)?;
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

    fn prepared(&self, query: &Query) -> fdb::Result<Arc<PreparedStatement>> {
        let mut prepared = lock(&query.prepared);
        if let Some(prepared) = &*prepared {
            return Ok(Arc::clone(prepared));
        }
        let new = Arc::new(self.session.prepare(&query.sql)?);
        *prepared = Some(Arc::clone(&new));
        Ok(new)
    }

    /// Prepare a query for the first time.
    fn prepare(&mut self, number: usize) -> Result<()> {
        let inner = Arc::clone(&self.inner);
        let _unchanged = inner.own.keep_rights();
        self.set_limits()?;
        let prepared = self.prepared(&inner.queries[number]);
        prepared.map(|_| ()).map_err(|err| {
            self.write_log(&err);
            Error::Query {
                number,
                reason: err.to_string(),
            }
        })
    }

    fn set_limits(&mut self) -> fdb::Result<()> {
        let limit = self.inner.shared.query_memory_bytes.load(Ordering::Relaxed);
        if limit != self.query_memory_bytes {
            let name = "statement_memory_limit_bytes";
            self.session.set_setting(name, fdb::Value::UInt64(limit))?;
            self.query_memory_bytes = limit;
        }
        Ok(())
    }

    /// Repeat a call that failed only because the rights of some app have changed.
    fn repeat<T>(
        &mut self,
        mut call: impl FnMut(&mut Self) -> std::result::Result<T, Failure>,
    ) -> std::result::Result<T, Answer> {
        let inner = Arc::clone(&self.inner);
        let mut _unchanged = None;
        for attempt in 0..=LAST_REPEAT {
            if attempt == REPEATS {
                _unchanged = Some(inner.own.keep_rights());
            }
            let result = self.set_limits().map_err(Failure::from);
            let failure = match result.and_then(|()| call(self)) {
                Ok(result) => return Ok(result),
                Err(failure) => failure,
            };
            let (err, answer) = match failure {
                Failure::Preparing(err) | Failure::Running(err)
                    if attempt < LAST_REPEAT && is_outdated(&err) =>
                {
                    continue;
                }
                Failure::Preparing(err) => {
                    let answer = answer_to_preparing_again(&err);
                    (err, answer)
                }
                Failure::Running(err) => {
                    let answer = answer(&err);
                    (err, answer)
                }
                Failure::Call(answer) => return Err(answer),
            };
            self.write_log(&err);
            return Err(answer);
        }
        unreachable!("the last attempt returns")
    }

    /// What fdb tells an app can leave out the reason, but the log has it.
    fn write_log(&self, err: &fdb::Error) {
        let text = match self.session.last_original_error() {
            Some(original) => original.to_string(),
            None => err.to_string(),
        };
        (self.inner.log)(self.inner.id, &text);
    }
}
