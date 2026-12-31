//! What the rows of live queries come from, and the work of the threads for queries with it.
//!
//! A source is a view of fdb in the memory of the app. Live queries with the same key share one, and
//! so do [lists](crate::lists) that differ only in what the store compares itself. The view of a list
//! has no contents, so its rows come from an ordinary query.

use std::collections::VecDeque;
use std::sync::Arc;

use arrow_schema::SchemaRef;
use fdb::{CancelToken, ExecBatch, ViewReader, ViewRows};
use frt_sync::tx_fdb::to_fdb;

use crate::answer::{Answer, answer, answer_to_preparing_again, is_outdated};
use crate::app::{Inner, REPEATS, UserSession};
use crate::inbox::Reply;
use crate::live::LiveKey;
use crate::reader::{Job, Pause};
use crate::regions::{Collector, NoRoom, Place, Stored, bytes_of};
use crate::waiting::{Weighted, rows_of};

/// The most rows of a live query.
const MAX_SNAPSHOT_BYTES: usize = 16 << 20;

/// All rows of a live query.
#[derive(Clone)]
pub(crate) struct Snapshot {
    /// The commit after which they were like this.
    pub(crate) at: u64,
    pub(crate) schema: SchemaRef,
    pub(crate) rows: Vec<Stored>,
    pub(crate) bytes: usize,
}

/// A view that exists until [`drop_view`].
pub(crate) struct Opened {
    pub(crate) name: String,
    pub(crate) changes: Changes,
}

/// What a job has to say.
pub(crate) enum Done {
    /// The snapshot is from the moment at which `changes` begins. Lists have none.
    Opened(Box<Opened>, Option<Snapshot>),
    Loaded(Snapshot),
    Dropped,
}

/// Why a job has failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Failed {
    /// The rights have changed while it read the rows. It can begin again.
    Outdated,
    With(Answer),
}

/// The changes of a source, commit by commit.
pub(crate) struct Changes {
    reader: ViewReader,
    /// Read, but too new. Almost never more than one.
    ahead: VecDeque<(u64, Weighted)>,
}

impl Changes {
    fn new(reader: ViewReader) -> Self {
        Self {
            reader,
            ahead: VecDeque::new(),
        }
    }

    /// The next commit that has changed the source, if it is not after `goal`. If that commit is
    /// already known, `None` means that there is nothing more up to it. The rows are left out if
    /// nobody has `use` for them.
    ///
    /// Always asks fdb, so that a change of rights is noticed even if something is ahead.
    pub(crate) fn next(
        &mut self,
        goal: u64,
        has_use: bool,
    ) -> fdb::Result<Option<(u64, Weighted)>> {
        if let Some(mut change) = self.reader.next_batch()? {
            let mut rows = Weighted::new();
            while has_use && let Some(batch) = change.rows.next_batch()? {
                rows.extend(rows_of(&batch).map_err(fdb::Error::SqlExec)?);
            }
            self.ahead.push_back((change.commit_ts, rows));
        }
        let is_due = (self.ahead.front()).is_some_and(|(commit, _)| *commit <= goal);
        Ok(is_due.then(|| self.ahead.pop_front()).flatten())
    }
}

/// Drops the view, unless somebody else will do it.
struct Created<'a> {
    app: &'a Inner,
    name: Option<String>,
}

impl Drop for Created<'_> {
    fn drop(&mut self) {
        if let Some(name) = self.name.take() {
            remove(self.app, &name);
        }
    }
}

fn remove(app: &Inner, name: &str) {
    for _ in 0..REPEATS {
        match app.own.drop_view(name) {
            Ok(()) => return,
            Err(err) => app.write_text(&format!("the view {name} cannot be dropped: {err}")),
        }
    }
}

/// Create a view for a registered query, and read its rows.
pub(crate) fn open_view(app: Arc<Inner>, key: Arc<LiveKey>, place: Place, reply: Reply) -> Job {
    Box::new(move |token| {
        Box::pin(async move {
            let result = open(&app, &key, &place, &token).await;
            reply.send(result)
        })
    })
}

async fn open(
    app: &Inner,
    key: &LiveKey,
    place: &Place,
    token: &CancelToken,
) -> Result<Done, Failed> {
    let mut created = Created { app, name: None };
    let sql = app.source_sql(key);
    let (reader, rows) = in_session(app, token, Some(sql), |session| {
        // From an earlier attempt.
        if let Some(name) = created.name.take() {
            remove(app, &name);
        }
        let name = app.own.create_view(
            &mut session.fdb,
            sql,
            &key.source_params,
            key.list.is_none(),
        )?;
        let name = created.name.insert(name);
        if key.list.is_some() {
            let reader = app.own.follow_changes(&session.fdb, name)?;
            return Ok((reader, None));
        }
        let (reader, rows) = app.own.follow_view(&session.fdb, name)?;
        Ok((reader, Some(rows)))
    })?;
    let snapshot = match rows {
        Some(rows) => Some(read_view(app, place, token, reader.position(), rows).await?),
        None => None,
    };
    let opened = Box::new(Opened {
        // The guard ends here. Whoever gets the name drops the view.
        name: created.name.take().unwrap_or_default(),
        changes: Changes::new(reader),
    });
    Ok(Done::Opened(opened, snapshot))
}

/// Read the rows of a view that exists already.
pub(crate) fn load_view(app: Arc<Inner>, name: String, place: Place, reply: Reply) -> Job {
    Box::new(move |token| {
        Box::pin(async move {
            let result = load(&app, &name, &place, &token).await;
            reply.send(result)
        })
    })
}

async fn load(app: &Inner, name: &str, place: &Place, token: &CancelToken) -> Result<Done, Failed> {
    let (reader, rows) = in_session(app, token, None, |session| {
        app.own.follow_view(&session.fdb, name)
    })?;
    let at = reader.position();
    drop(reader);
    (read_view(app, place, token, at, rows).await).map(Done::Loaded)
}

/// Read the rows of a list from its table. Its source must be there already, so that no change is
/// missing in between.
pub(crate) fn load_list(app: Arc<Inner>, key: Arc<LiveKey>, place: Place, reply: Reply) -> Job {
    Box::new(move |token| {
        Box::pin(async move {
            let result = query(&app, &key, &place, &token).await;
            reply.send(result.map(Done::Loaded))
        })
    })
}

/// Why rows could not be read, and what the log should say.
struct Broken {
    failed: Failed,
    err: Option<fdb::Error>,
}

impl Broken {
    fn new(err: fdb::Error, answer: impl Fn(&fdb::Error) -> Answer) -> Self {
        let failed = match is_outdated(&err) {
            true => Failed::Outdated,
            false => Failed::With(answer(&err)),
        };
        let err = Some(err);
        Self { failed, err }
    }

    fn with(answer: Answer) -> Self {
        Self {
            failed: Failed::With(answer),
            err: None,
        }
    }
}

impl From<NoRoom> for Broken {
    fn from(why: NoRoom) -> Self {
        match why {
            NoRoom::Full | NoRoom::TooLarge => Self::with(Answer::TooLarge),
            NoRoom::Outdated => Self {
                failed: Failed::Outdated,
                err: None,
            },
            NoRoom::Failed(reason) => Self {
                failed: Failed::With(Answer::Internal),
                err: Some(fdb::Error::SqlExec(reason)),
            },
        }
    }
}

async fn query(
    app: &Inner,
    key: &LiveKey,
    place: &Place,
    token: &CancelToken,
) -> Result<Snapshot, Failed> {
    let mut session = app.reading_session().map_err(|err| {
        app.write_text(&err.to_string());
        Failed::With(answer(&err))
    })?;
    session.fdb.set_cancel_token(Some(token.clone()));
    let mut attempt = 0;
    let result = loop {
        let last = attempt == REPEATS;
        match query_once(app, &mut session, key, place, token, last).await {
            Ok(snapshot) => break Ok(snapshot),
            Err(Broken { failed, err })
                if !last
                    && !token.is_cancelled()
                    && (failed == Failed::Outdated
                        || err.as_ref().is_some_and(|err| session.is_outdated(err))) =>
            {
                attempt += 1;
            }
            Err(Broken { failed, err }) => {
                // Somebody who has cancelled it does not need a line in the log.
                if let Some(err) = err.filter(|_| !token.is_cancelled()) {
                    app.write_log(&session, &err);
                }
                break Err(failed);
            }
        }
    };
    session.fdb.set_cancel_token(None);
    // Without the session, fdb ends the transaction itself.
    if app.own.end_reading(&mut session.fdb).is_ok() {
        app.put_back(session);
    }
    result
}

async fn query_once(
    app: &Inner,
    session: &mut UserSession,
    key: &LiveKey,
    place: &Place,
    token: &CancelToken,
    last: bool,
) -> Result<Snapshot, Broken> {
    let failed = |err| Broken::new(err, answer);
    let (at, mut stream) = {
        let _unchanged = last.then(|| app.own.keep_rights());
        session.set_limits(&app.shared).map_err(failed)?;
        app.own.end_reading(&mut session.fdb).map_err(failed)?;
        // It could be prepared when the app was installed.
        let statement = session.fdb.prepare(app.live_sql(key));
        let statement = statement.map_err(|err| Broken::new(err, answer_to_preparing_again))?;
        let params: Vec<_> = key.params.iter().map(to_fdb).collect();
        let at = app.own.start_reading(&mut session.fdb).map_err(failed)?;
        let stream = session.fdb.execute_prepared_stream(&statement, &params);
        (at, stream.map_err(failed)?)
    };
    let schema = stream.schema();
    let rows = Collector::new(app, place);
    read_all(rows, token, at, schema, || stream.next_batch().transpose()).await
}

/// This can wait for others that change something in the database, so only a thread for queries may
/// do it.
pub(crate) fn drop_view(app: Arc<Inner>, name: String, reply: Reply) -> Job {
    Box::new(move |_| {
        Box::pin(async move {
            remove(&app, &name);
            reply.send(Ok(Done::Dropped))
        })
    })
}

/// Do something in a session of the app, again if its rights have changed in between. The last time,
/// they stay as they are.
///
/// If it fails and `sql` cannot even be prepared anymore, the app has lost a right. Without `sql`, it
/// reads a view that was there before. If that is outdated, only another one helps.
fn in_session<T>(
    app: &Inner,
    token: &CancelToken,
    sql: Option<&str>,
    mut call: impl FnMut(&mut UserSession) -> fdb::Result<T>,
) -> Result<T, Failed> {
    let mut session = app.reading_session().map_err(|err| {
        app.write_text(&err.to_string());
        Failed::With(answer(&err))
    })?;
    session.fdb.set_cancel_token(Some(token.clone()));
    let mut result = Err(Failed::With(Answer::Revoked));
    for attempt in 0..=REPEATS {
        let last = attempt == REPEATS;
        let _unchanged = last.then(|| app.own.keep_rights());
        let done = (session.set_limits(&app.shared)).and_then(|()| call(&mut session));
        match done {
            Ok(done) => {
                result = Ok(done);
                break;
            }
            Err(err) if !last && session.is_outdated(&err) && !token.is_cancelled() => {}
            Err(err) if sql.is_none() && is_outdated(&err) => {
                result = Err(Failed::Outdated);
                break;
            }
            Err(err) => {
                // Somebody who has cancelled it does not need a line in the log.
                if !token.is_cancelled() {
                    app.write_log(&session, &err);
                }
                result = Err(Failed::With(match (answer(&err), sql) {
                    // It could be prepared when the app was installed.
                    (Answer::Denied | Answer::NotFound, _) => Answer::Revoked,
                    (Answer::Invalid, Some(sql)) => match session.fdb.prepare(sql) {
                        Err(err) if answer_to_preparing_again(&err) == Answer::Revoked => {
                            Answer::Revoked
                        }
                        _ => Answer::Invalid,
                    },
                    (other, _) => other,
                }));
                break;
            }
        }
    }
    session.fdb.set_cancel_token(None);
    app.put_back(session);
    result
}

async fn read_view(
    app: &Inner,
    place: &Place,
    token: &CancelToken,
    at: u64,
    mut rows: ViewRows,
) -> Result<Snapshot, Failed> {
    let schema = Arc::clone(rows.schema());
    let collected = Collector::new(app, place);
    let result = read_all(collected, token, at, schema, || rows.next_batch()).await;
    result.map_err(|Broken { failed, err }| {
        if let Some(err) = err.filter(|_| failed != Failed::Outdated) {
            app.write_text(&err.to_string());
        }
        failed
    })
}

async fn read_all(
    mut rows: Collector<'_>,
    token: &CancelToken,
    at: u64,
    schema: SchemaRef,
    mut next: impl FnMut() -> fdb::Result<Option<ExecBatch>>,
) -> Result<Snapshot, Broken> {
    let mut bytes = 0;
    loop {
        let next = next().map_err(|err| Broken::new(err, answer))?;
        if token.is_cancelled() {
            return Err(Broken::with(Answer::Timeout));
        }
        let Some(batch) = next else {
            break;
        };
        let size = bytes_of(&batch);
        bytes += size;
        if bytes > MAX_SNAPSHOT_BYTES {
            return Err(Broken::with(Answer::TooLarge));
        }
        rows.add(batch, size)?;
        Pause::new().await;
    }
    Ok(Snapshot {
        at,
        schema,
        rows: rows.finish()?,
        bytes,
    })
}
