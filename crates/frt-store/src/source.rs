//! What the rows of live queries come from, and the work of the threads for queries with it.
//!
//! A source is a view of fdb in the memory of the app. Live queries with the same key share one.

use std::collections::VecDeque;
use std::sync::Arc;

use arrow_schema::SchemaRef;
use fdb::{CancelToken, ExecBatch, ViewReader, ViewRows};

use crate::answer::{Answer, answer, answer_to_preparing_again, is_outdated};
use crate::app::{Inner, REPEATS, UserSession};
use crate::inbox::Reply;
use crate::live::LiveKey;
use crate::reader::{Job, Pause};
use crate::waiting::{Weighted, rows_of};

/// The most rows of a live query.
const MAX_SNAPSHOT_BYTES: usize = 16 << 20;

/// All rows of a live query.
#[derive(Clone)]
pub(crate) struct Snapshot {
    /// The commit after which they were like this.
    pub(crate) at: u64,
    pub(crate) schema: SchemaRef,
    pub(crate) rows: Vec<ExecBatch>,
    pub(crate) bytes: usize,
}

/// A view that exists until [`drop_view`].
pub(crate) struct Opened {
    pub(crate) name: String,
    pub(crate) changes: Changes,
}

/// What a job has to say.
pub(crate) enum Done {
    /// The snapshot is from the moment at which `changes` begins.
    Opened(Box<Opened>, Snapshot),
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
pub(crate) fn open_view(app: Arc<Inner>, key: Arc<LiveKey>, reply: Reply) -> Job {
    Box::new(move |token| {
        Box::pin(async move {
            let result = open(&app, &key, &token).await;
            reply.send(result)
        })
    })
}

async fn open(app: &Inner, key: &LiveKey, token: &CancelToken) -> Result<Done, Failed> {
    let mut created = Created { app, name: None };
    let (reader, rows) = in_session(app, token, Some(app.live_sql(key)), |session| {
        // From an earlier attempt.
        if let Some(name) = created.name.take() {
            remove(app, &name);
        }
        let name = app
            .own
            .create_view(&mut session.fdb, app.live_sql(key), &key.params)?;
        let name = created.name.insert(name);
        app.own.follow_view(&session.fdb, name)
    })?;
    let snapshot = read_all(app, token, reader.position(), rows).await?;
    let opened = Box::new(Opened {
        // The guard ends here. Whoever gets the name drops the view.
        name: created.name.take().unwrap_or_default(),
        changes: Changes::new(reader),
    });
    Ok(Done::Opened(opened, snapshot))
}

/// Read the rows of a view that exists already.
pub(crate) fn load_view(app: Arc<Inner>, name: String, reply: Reply) -> Job {
    Box::new(move |token| {
        Box::pin(async move {
            let result = load(&app, &name, &token).await;
            reply.send(result)
        })
    })
}

async fn load(app: &Inner, name: &str, token: &CancelToken) -> Result<Done, Failed> {
    let (reader, rows) = in_session(app, token, None, |session| {
        app.own.follow_view(&session.fdb, name)
    })?;
    let at = reader.position();
    drop(reader);
    read_all(app, token, at, rows).await.map(Done::Loaded)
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
/// If it fails and `sql` cannot even be prepared anymore, the app has lost a right.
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
    let mut result = Err(Answer::Revoked);
    for attempt in 0..=REPEATS {
        let last = attempt == REPEATS;
        let _unchanged = last.then(|| app.own.keep_rights());
        let done = (session.set_limits(&app.shared)).and_then(|()| call(&mut session));
        match done {
            Ok(done) => {
                result = Ok(done);
                break;
            }
            Err(err) if !last && is_outdated(&err) && !token.is_cancelled() => {}
            Err(err) => {
                // Somebody who has cancelled it does not need a line in the log.
                if !token.is_cancelled() {
                    app.write_log(&session, &err);
                }
                result = Err(match (answer(&err), sql) {
                    // It could be prepared when the app was installed.
                    (Answer::Denied | Answer::NotFound, _) => Answer::Revoked,
                    (Answer::Invalid, Some(sql)) => match session.fdb.prepare(sql) {
                        Err(err) if answer_to_preparing_again(&err) == Answer::Revoked => {
                            Answer::Revoked
                        }
                        _ => Answer::Invalid,
                    },
                    (other, _) => other,
                });
                break;
            }
        }
    }
    session.fdb.set_cancel_token(None);
    app.put_back(session);
    result.map_err(Failed::With)
}

/// What the values of a batch need, without memory that was only reserved.
fn bytes_of(batch: &ExecBatch) -> usize {
    let columns = batch.batch.columns().iter();
    let bytes = columns.map(|column| {
        let size = column.to_data().get_slice_memory_size();
        size.unwrap_or_else(|_| column.get_array_memory_size())
    });
    bytes.sum()
}

async fn read_all(
    app: &Inner,
    token: &CancelToken,
    at: u64,
    mut rows: ViewRows,
) -> Result<Snapshot, Failed> {
    let schema = Arc::clone(rows.schema());
    let mut batches = Vec::new();
    let mut bytes = 0;
    loop {
        let next = rows.next_batch().map_err(|err| {
            if is_outdated(&err) {
                return Failed::Outdated;
            }
            app.write_text(&err.to_string());
            Failed::With(answer(&err))
        })?;
        if token.is_cancelled() {
            return Err(Failed::With(Answer::Timeout));
        }
        let Some(batch) = next else {
            break;
        };
        bytes += bytes_of(&batch);
        if bytes > MAX_SNAPSHOT_BYTES {
            return Err(Failed::With(Answer::TooLarge));
        }
        batches.push(batch);
        Pause::new().await;
    }
    Ok(Snapshot {
        at,
        schema,
        rows: batches,
        bytes,
    })
}
