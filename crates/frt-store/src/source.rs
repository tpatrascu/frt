//! What the rows of live queries come from, and the work of the threads for queries with it.
//!
//! A source is a view of fdb in the memory of the app. Live queries with the same text share one.

use std::sync::Arc;

use arrow_schema::SchemaRef;
use fdb::{CancelToken, ExecBatch, ViewReader, ViewRows};

use crate::answer::{Answer, answer, is_outdated};
use crate::app::{Inner, REPEATS, UserSession};
use crate::inbox::Reply;
use crate::reader::{Job, Pause, is_shortage};
use crate::waiting::{Weighted, rows_of};

/// All rows of a live query.
#[derive(Clone)]
pub(crate) struct Snapshot {
    /// The commit after which they were like this.
    pub(crate) at: u64,
    pub(crate) schema: SchemaRef,
    pub(crate) rows: Vec<ExecBatch>,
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

/// The changes of a source, commit by commit.
pub(crate) struct Changes {
    reader: ViewReader,
    /// Read, but too new.
    ahead: Option<(u64, Weighted)>,
}

impl Changes {
    fn new(reader: ViewReader) -> Self {
        Self {
            reader,
            ahead: None,
        }
    }

    /// The next commit that has changed the source, if it is not after `goal`. If that commit is
    /// already known, `None` means that there is nothing more up to it.
    pub(crate) fn next(&mut self, goal: u64) -> fdb::Result<Option<(u64, Weighted)>> {
        if self.ahead.is_none()
            && let Some(mut change) = self.reader.next_batch()?
        {
            let mut rows = Weighted::new();
            while let Some(batch) = change.rows.next_batch()? {
                rows.extend(rows_of(&batch).map_err(fdb::Error::SqlExec)?);
            }
            self.ahead = Some((change.commit_ts, rows));
        }
        Ok(self.ahead.take_if(|(commit, _)| *commit <= goal))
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

/// Create a view for a text from [`Shape::text`](crate::shape::Shape::text), and read its rows.
pub(crate) fn open_view(app: Arc<Inner>, text: Arc<str>, reply: Reply) -> Job {
    Box::new(move |token| {
        Box::pin(async move {
            let result = open(&app, &text, &token).await;
            reply.send(result)
        })
    })
}

async fn open(app: &Inner, text: &str, token: &CancelToken) -> Result<Done, Answer> {
    let mut created = Created { app, name: None };
    let (reader, rows) = in_session(app, token, |session| {
        // From an earlier attempt.
        if let Some(name) = created.name.take() {
            remove(app, &name);
        }
        let name = app.own.create_view(&mut session.fdb, text)?;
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

async fn load(app: &Inner, name: &str, token: &CancelToken) -> Result<Done, Answer> {
    let (reader, rows) = in_session(app, token, |session| {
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

/// Do something in a session of the app, again if its rights have changed in between.
fn in_session<T>(
    app: &Inner,
    token: &CancelToken,
    mut call: impl FnMut(&mut UserSession) -> fdb::Result<T>,
) -> Result<T, Answer> {
    let failed = |err: &fdb::Error| {
        if is_shortage(app, err) {
            Answer::Busy
        } else {
            answer(err)
        }
    };
    let mut session = app.reading_session().map_err(|err| {
        app.write_text(&err.to_string());
        failed(&err)
    })?;
    session.fdb.set_cancel_token(Some(token.clone()));
    let mut result = session.set_limits(&app.shared);
    let mut value = None;
    for _ in 0..=REPEATS {
        if result.is_err() {
            break;
        }
        match call(&mut session) {
            Ok(done) => {
                value = Some(done);
                break;
            }
            Err(err) if is_outdated(&err) && !token.is_cancelled() => continue,
            Err(err) => result = Err(err),
        }
    }
    session.fdb.set_cancel_token(None);
    let result = match (result, value) {
        (Ok(()), Some(value)) => Ok(value),
        (Ok(()), None) => Err(Answer::Revoked),
        (Err(err), _) => {
            // Somebody who has cancelled it does not need a line in the log.
            if !token.is_cancelled() {
                app.write_log(&session, &err);
            }
            Err(failed(&err))
        }
    };
    app.put_back(session);
    result
}

async fn read_all(
    app: &Inner,
    token: &CancelToken,
    at: u64,
    mut rows: ViewRows,
) -> Result<Snapshot, Answer> {
    let schema = Arc::clone(rows.schema());
    let mut batches = Vec::new();
    loop {
        let next = rows.next_batch().map_err(|err| {
            app.write_text(&err.to_string());
            answer(&err)
        })?;
        if token.is_cancelled() {
            return Err(Answer::Timeout);
        }
        let Some(batch) = next else {
            break;
        };
        batches.push(batch);
        Pause::new().await;
    }
    Ok(Snapshot {
        at,
        schema,
        rows: batches,
    })
}
