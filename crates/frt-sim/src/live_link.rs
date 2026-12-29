//! How the random live runs reach the store: in this process, or in another one over the channels of
//! an app. A run cannot tell the difference.

use std::collections::BTreeMap;
use std::io::stdin;
use std::os::fd::AsFd;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use fdb::{Database, ExecBatch, SqlSession};
use frt_ipc::{
    AppChannel, AppLoop, BatchId, ChannelFd, ChannelId, ChannelMode, ChannelPair, Decoder, Encoder,
    Handle, HandleCursor, HandleSet, IncomingCall, ServiceConfig, ServiceContext, ServiceHandler,
    ServiceLoop, Socket,
};
use frt_store::answer::Answer;
use frt_store::app::{App, Package, Query};
use frt_store::batch::{BatchStep, ChangeBatch, RowStep, Submitted};
use frt_store::bundle::{Bundle, Change, LiveId};
use frt_store::client::{Connection, Host, LiveGroup, Received, connect};
use frt_store::errors::Error;
use frt_store::grant::AppId;
use frt_store::live::Group;
use frt_store::own::{Role, TestSpace};
use frt_store::proto;
use frt_store::schema::StoreSchema;
use frt_store::store::{Settings, Store};
use frt_sync::change::Op;
use frt_sync::schema::{ColumnType, Schema};
use frt_sync::tx_fdb::{row_from_fdb, to_fdb};
use frt_sync::value::{Row, Value};

use crate::apps::{ME, OTHER, RIGHTS, defaults};
use crate::ipc_fixtures::control as messages;
use crate::ipc_fixtures::control::{ControlCloseReply, ControlOpenReply, ControlSubmitReply};
use crate::ipc_fixtures::control::{ControlViewsReply, ControlWriteReply, control};
use crate::rng::Rng;
use crate::store::TempDir;

/// The argument for a process that is only the store of a run.
pub const SERVE: &str = "--serve-live-run";
const VERSION: u16 = 1;

pub type Result<T = ()> = std::result::Result<T, String>;

/// Rows with the number of times that they are there.
pub type Rows = BTreeMap<Row, i64>;

const APP: AppId = AppId(1);
/// Nothing in a run takes nearly as long.
pub const PATIENCE: Duration = Duration::from_secs(10);

const TEXT: ColumnType = ColumnType::Text { max_bytes: 200 };
const INT: ColumnType = ColumnType::Int64;
const DOUBLE: ColumnType = ColumnType::Float64;
const ID: ColumnType = ColumnType::UInt64;

/// Kind, text and types. Sums of `DOUBLE` are left out, because they depend on the order, and so do
/// the rows of `LIMIT` if the order does not decide.
pub const QUERIES: [(&str, &str, &[ColumnType]); 18] = [
    (
        "lists",
        "SELECT space, id, title, votes FROM tasks WHERE votes >= $1",
        &[INT],
    ),
    (
        "lists",
        "SELECT id, title FROM tasks WHERE space = $1 AND title = $2",
        &[ID, TEXT],
    ),
    ("lists", "SELECT title FROM tasks", &[]),
    (
        "lists",
        "SELECT id, done FROM tasks WHERE votes BETWEEN $1 AND $2",
        &[INT, INT],
    ),
    (
        "lists",
        "SELECT code, small, text FROM samples WHERE small = $1",
        &[ColumnType::Int32],
    ),
    (
        "lists",
        "SELECT double, single, bytes FROM samples WHERE double >= $1",
        &[DOUBLE],
    ),
    (
        "lists",
        "SELECT double, time FROM samples WHERE double = $1 OR time < $2",
        &[DOUBLE, ColumnType::Timestamp],
    ),
    (
        "lists",
        "SELECT single FROM samples WHERE NOT flag OR flag IS NOT DISTINCT FROM $1",
        &[ColumnType::Bool],
    ),
    (
        "totals",
        "SELECT count(*) AS n, sum(votes) AS votes FROM tasks WHERE votes <> $1",
        &[INT],
    ),
    (
        "totals",
        "SELECT title, count(*) AS n, max(votes) AS votes FROM tasks GROUP BY title",
        &[],
    ),
    (
        "totals",
        "SELECT flag, count(small) AS n, sum(small) AS s FROM samples GROUP BY flag",
        &[],
    ),
    (
        "joins",
        "SELECT l.name, t.title FROM lists l JOIN tasks t ON t.space = l.space AND t.list = l.id WHERE t.votes > $1",
        &[INT],
    ),
    (
        "joins",
        "SELECT a.id AS a, b.id AS b FROM tasks a LEFT JOIN tasks b ON a.space = b.space AND a.title = b.title AND b.votes > $1",
        &[INT],
    ),
    (
        "joins",
        "SELECT id FROM tasks t WHERE EXISTS (SELECT 1 FROM tasks o WHERE o.title = t.title AND o.id <> t.id)",
        &[],
    ),
    ("DISTINCT", "SELECT DISTINCT title FROM tasks", &[]),
    (
        "DISTINCT",
        "SELECT DISTINCT votes, title FROM tasks WHERE votes < $1",
        &[INT],
    ),
    (
        "LIMIT",
        "SELECT space, id, title FROM tasks ORDER BY title DESC, space, id LIMIT $1",
        &[INT],
    ),
    (
        "LIMIT",
        "SELECT space, code, small FROM samples ORDER BY small, space, code LIMIT 3",
        &[],
    ),
];

/// SQL with its parameters.
pub type Write = (String, Vec<Value>);

/// What is different from run to run.
pub struct Setup {
    pub query_threads: usize,
    pub housekeeping_pause: Duration,
    pub lists_as_views: bool,
    /// The position in [`RIGHTS`].
    pub rights: usize,
}

/// A store, and one app that has a group of live queries.
pub trait Link {
    fn add(&mut self, number: usize, values: &[Value]) -> std::result::Result<LiveId, Answer>;
    fn change(&mut self, live: LiveId, values: &[Value]) -> std::result::Result<(), Answer>;
    fn remove(&mut self, live: LiveId);
    fn take(&mut self) -> Result<Bundle>;
    /// How often the app was told that there is something to take.
    fn told(&self) -> usize;
    /// The rows of a new query.
    fn ask(&self, number: usize, values: &[Value]) -> Result<Rows>;
    /// As the host, in one transaction.
    fn write(&self, writes: Vec<Write>) -> Result;
    /// From another app.
    fn submit(&self, number: u64) -> Result;
    fn views(&self) -> Result<usize>;
    /// Nothing may be left of the app then. Returns the races of the writer, and what it did again.
    fn close(self: Box<Self>) -> Result<(u64, u64)>;
}

fn failed(what: &str) -> impl Fn(Answer) -> String {
    move |answer| format!("{what}: {answer:?}")
}

/// All of it in one transaction, which must never fail.
fn commit(db: &Arc<Database>, writes: &[Write]) -> Result {
    let mut session = SqlSession::new(Arc::clone(db));
    let failed = |err: fdb::Error| format!("a transaction of the host failed: {err}");
    session.execute("BEGIN").map_err(failed)?;
    for (sql, values) in writes {
        let values: Vec<_> = values.iter().map(to_fdb).collect();
        session
            .execute_params(sql, &values)
            .map_err(|err| format!("{sql}: {err}"))?;
    }
    session.execute("COMMIT").map_err(failed)?;
    Ok(())
}

pub fn add(rows: &mut Rows, batch: &ExecBatch) -> Result {
    let mut values = Vec::new();
    batch
        .append_rows(&mut values)
        .map_err(|err| err.to_string())?;
    let weights = batch.weights_slice();
    for (no, row) in values.into_iter().enumerate() {
        let row = row_from_fdb(row).map_err(|err| err.to_string())?;
        let weight = weights.map_or(1, |weights| weights[no]);
        if weight == 0 {
            return Err(format!("the row {row:?} has changed by nothing"));
        }
        let count = rows.entry(row.clone()).or_default();
        *count += weight;
        if *count == 0 {
            rows.remove(&row);
        }
    }
    Ok(())
}

/// Views go with their last query, but only soon after it.
pub fn wait_for_views(link: &dyn Link, count: usize) -> Result {
    let begin = Instant::now();
    loop {
        let views = link.views()?;
        if views == count {
            return Ok(());
        }
        if begin.elapsed() > PATIENCE {
            return Err(format!("there should be {count} views: {views}"));
        }
        std::thread::sleep(Duration::from_micros(200));
    }
}

/// The store with its apps.
struct Open {
    app: Arc<App>,
    writer: App,
    store: Store,
    _dir: TempDir,
}

impl Open {
    /// Returns the positions in [`QUERIES`] that the app can have, too.
    fn new(schema: &Schema, setup: &Setup) -> Result<(Self, Vec<usize>)> {
        fn text(err: impl ToString) -> String {
            err.to_string()
        }
        let dir = TempDir::new();
        // The changes here are random and know nothing of unique indexes.
        let tables = schema.tables().map(|(_, table)| table.clone()).collect();
        let tables = Schema::new(tables, vec![]).map_err(text)?;
        let settings = Settings {
            query_threads: setup.query_threads,
            housekeeping_pause: setup.housekeeping_pause,
            lists_as_views: setup.lists_as_views,
            log: Arc::new(|_, text| eprintln!("log: {text}")),
            ..Settings::default()
        };
        let store = StoreSchema::new(tables.clone(), defaults())
            .and_then(|schema| Store::open_unsynced(dir.path(), schema, ME.clone(), settings))
            .map_err(text)?;
        store
            .create_test_space(1, TestSpace::at(&OTHER, &ME))
            .map_err(text)?;
        (store.pretend_role(1, ME.person(), Some(Role::Writer))).map_err(text)?;
        let writer = store.install(AppId(2), &RIGHTS[0].grant(&tables), &[]);
        let writer = writer.map_err(text)?;
        let rights = RIGHTS.get(setup.rights).ok_or("unknown rights")?;
        let grant = rights.grant(&tables);
        let mut known: Vec<_> = (0..QUERIES.len()).collect();
        let app = loop {
            let queries: Vec<_> = (known.iter())
                .map(|no| Query::new(QUERIES[*no].1, QUERIES[*no].2))
                .collect();
            let package = Package {
                queries: &queries,
                live: &queries,
                ..Package::default()
            };
            match store.install(APP, &grant, package) {
                // It needs something that the app may not read.
                Err(Error::Live { number, .. } | Error::Query { number, .. }) => {
                    known.remove(number);
                }
                other => break other.map_err(text)?,
            }
        };
        let open = Self {
            app: Arc::new(app),
            writer,
            store,
            _dir: dir,
        };
        Ok((open, known))
    }

    fn write(&self, writes: Vec<Write>) -> Result {
        let done = (self.store).run_unlimited(Box::new(move |db| commit(db, &writes)));
        done.unwrap_or_else(|| Err("the store writes nothing anymore".into()))
    }

    fn views(&self) -> Result<usize> {
        let views = (self.store).run_unlimited(Box::new(|db| db.list_views().len()));
        views.ok_or_else(|| "the store writes nothing anymore".into())
    }

    /// Submit while the new view opens. Host SQL uses only keys 0 through 5.
    fn submit(&self, number: u64) -> Result {
        let row = RowStep {
            table: "tasks".into(),
            op: Op::Insert,
            key: vec![Value::UInt64(1), Value::UInt64(100 + number)],
            set: vec![("title".into(), Value::Text("submitted".into()))],
            add: vec![],
            expect: vec![],
        };
        let batch = ChangeBatch {
            steps: vec![BatchStep::Row(row)],
        };
        let result = self
            .writer
            .submit(1, number, batch)
            .and_then(|pending| pending.wait());
        match result {
            Ok(Submitted::Committed { .. }) => Ok(()),
            other => Err(format!("writer submission {number}: {other:?}")),
        }
    }
}

/// The store is in this process.
pub struct Here {
    group: Group,
    told: Arc<AtomicUsize>,
    open: Open,
}

impl Here {
    pub fn open(schema: &Schema, setup: &Setup) -> Result<(Self, Vec<usize>)> {
        let (open, known) = Open::new(schema, setup)?;
        let told = Arc::new(AtomicUsize::new(0));
        let telling = Arc::clone(&told);
        let group = open.app.open_group(move || {
            telling.fetch_add(1, Ordering::SeqCst);
        });
        let group = group.map_err(failed("no group"))?;
        Ok((Self { group, told, open }, known))
    }
}

impl Link for Here {
    fn add(&mut self, number: usize, values: &[Value]) -> std::result::Result<LiveId, Answer> {
        self.group.add(number, values)
    }

    fn change(&mut self, live: LiveId, values: &[Value]) -> std::result::Result<(), Answer> {
        self.group.change(live, values)
    }

    fn remove(&mut self, live: LiveId) {
        self.group.remove(live);
    }

    fn take(&mut self) -> Result<Bundle> {
        self.group.take().map_err(failed("no bundle"))
    }

    fn told(&self) -> usize {
        self.told.load(Ordering::SeqCst)
    }

    fn ask(&self, number: usize, values: &[Value]) -> Result<Rows> {
        let failed = failed("a new query fails");
        let mut found = (self.open.app.query(number, values, u64::MAX)).map_err(&failed)?;
        let mut rows = Rows::new();
        while let Some(batch) = found.next_batch() {
            add(&mut rows, &batch.map_err(&failed)?)?;
        }
        Ok(rows)
    }

    fn write(&self, writes: Vec<Write>) -> Result {
        self.open.write(writes)
    }

    fn submit(&self, number: u64) -> Result {
        self.open.submit(number)
    }

    fn views(&self) -> Result<usize> {
        self.open.views()
    }

    fn close(self: Box<Self>) -> Result<(u64, u64)> {
        let Self { group, open, .. } = *self;
        drop(group);
        wait_until_empty(&open)?;
        Ok(open.store.writer_races())
    }
}

/// Views go with their last query, but only soon after it.
fn wait_until_empty(open: &Open) -> Result {
    let begin = Instant::now();
    while open.views()? != 0 {
        if begin.elapsed() > PATIENCE {
            return Err("a view is left".into());
        }
        std::thread::sleep(Duration::from_micros(200));
    }
    Ok(())
}

/// The store is in another process, and the app here.
pub struct There {
    database: Connection,
    group: LiveGroup,
    control: control::Client<AppChannel>,
    /// The same channel. Its end is the end of the process.
    control_channel: AppChannel,
    /// What the app has not released, with the rows that were there at first.
    held: Vec<(Received, String)>,
    rng: Rng,
    _driver: AppLoop,
    process: Process,
}

/// Ends with this, also after a failure.
struct Process(Child);

impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn answered<T>(reply: std::result::Result<T, frt_ipc::CallError>) -> Result<T> {
    reply.map_err(|err| format!("the process of the store does not answer: {err:?}"))
}

fn content(rows: &Received) -> Result<String> {
    let mut values = Vec::new();
    (rows.batch.append_rows(&mut values)).map_err(|err| err.to_string())?;
    Ok(format!("{values:?} {:?}", rows.batch.weights_slice()))
}

impl There {
    pub fn open(setup: &Setup, seed: u64) -> Result<(Self, Vec<usize>)> {
        let text = |err: std::io::Error| format!("no process for the store: {err}");
        let (theirs, ours) = ChannelPair::service_to_app().map_err(text)?;
        let process = Command::new(std::env::current_exe().map_err(text)?)
            .arg(SERVE)
            .stdin(Stdio::from(theirs.into_owned_fd()))
            .spawn();
        let process = Process(process.map_err(text)?);
        let driver = AppLoop::spawn(|| ()).map_err(text)?;
        let control = driver.add_channel(ours, VERSION, ChannelMode::AppToService);
        let control_channel = control.clone();
        let control = control::Client::new(control);
        let opened = control.open(
            setup.query_threads as u32,
            setup.housekeeping_pause.as_millis() as u64,
            setup.lists_as_views,
            setup.rights as u32,
        );
        let (database, group, known) = match answered(opened)? {
            ControlOpenReply::Opened {
                database,
                group,
                known,
            } => (database, group, known),
            ControlOpenReply::Failed(why) => return Err(why),
        };
        let socket = |channel| Socket::from_channel_fd(channel, false).map_err(text);
        let (database, group) = connect(&driver, [socket(database)?, socket(group)?]);
        let link = Self {
            database,
            group,
            control,
            control_channel,
            held: Vec::new(),
            rng: Rng::new(seed ^ 0x4a7e),
            _driver: driver,
            process,
        };
        Ok((link, known.into_iter().map(|no| no as usize).collect()))
    }

    /// Some of the batches that the app holds. They must still have the same rows.
    fn release_some(&mut self) -> Result<Vec<BatchId>> {
        let all = std::mem::take(&mut self.held);
        let mut released = Vec::new();
        for (rows, before) in all {
            if self.rng.percent(60) {
                self.held.push((rows, before));
                continue;
            }
            let now = content(&rows)?;
            if now != before {
                return Err(format!("a batch has changed from {before} to {now}"));
            }
            released.push(rows.id);
        }
        Ok(released)
    }
}

impl Link for There {
    fn add(&mut self, number: usize, values: &[Value]) -> std::result::Result<LiveId, Answer> {
        self.group.add(number, values)
    }

    fn change(&mut self, live: LiveId, values: &[Value]) -> std::result::Result<(), Answer> {
        self.group.change(live, values)
    }

    fn remove(&mut self, live: LiveId) {
        // Without an answer, the next call fails too.
        let _ = self.group.remove(live);
    }

    fn take(&mut self) -> Result<Bundle> {
        let released = self.release_some()?;
        let bundle = (self.group.take(&released)).map_err(failed("no bundle"))?;
        for part in &bundle.parts {
            let rows = match &part.change {
                Change::Snapshot(rows) => &rows[..],
                Change::Delta(rows) => std::slice::from_ref(rows),
                Change::Ended(_) => &[],
            };
            for rows in rows {
                self.held.push((rows.clone(), content(rows)?));
            }
        }
        Ok(bundle.map(|_, rows| rows.batch))
    }

    fn told(&self) -> usize {
        self.group.told()
    }

    fn ask(&self, number: usize, values: &[Value]) -> Result<Rows> {
        let failed = failed("a new query fails");
        let mut found = self.database.query(number, values).map_err(&failed)?;
        let mut rows = Rows::new();
        while let Some(found) = found.next_batch().map_err(&failed)? {
            add(&mut rows, &found.batch)?;
            self.database.release(&[found.id]).map_err(&failed)?;
        }
        Ok(rows)
    }

    fn write(&self, writes: Vec<Write>) -> Result {
        let writes = writes.into_iter().map(|(sql, values)| {
            let mut encoder = Encoder::new();
            for value in values {
                let encoded = proto::Value::from(value).encode_for(VERSION, &mut encoder);
                encoded.map_err(|err| format!("{err:?}"))?;
            }
            let values = encoder.bytes().to_vec();
            Ok(messages::Write { sql, values })
        });
        match answered(self.control.write(writes.collect::<Result<_>>()?))? {
            ControlWriteReply::Ok => Ok(()),
            ControlWriteReply::Failed(why) => Err(why),
        }
    }

    fn submit(&self, number: u64) -> Result {
        match answered(self.control.submit(number))? {
            ControlSubmitReply::Ok => Ok(()),
            ControlSubmitReply::Failed(why) => Err(why),
        }
    }

    fn views(&self) -> Result<usize> {
        match answered(self.control.views())? {
            ControlViewsReply::Views { count } => Ok(count as usize),
            ControlViewsReply::Failed(why) => Err(why),
        }
    }

    fn close(mut self: Box<Self>) -> Result<(u64, u64)> {
        // Whatever the app does not release goes with its channel.
        self.database.close();
        let closed = match answered(self.control.close())? {
            ControlCloseReply::Closed { races, retries } => (races, retries),
            ControlCloseReply::Failed(why) => return Err(why),
        };
        self.control_channel.close();
        // Rows that the app still has stay as they are, even without a store.
        let status = self.process.0.wait().map_err(|err| err.to_string())?;
        if !status.success() {
            return Err(format!("the process of the store has failed: {status}"));
        }
        for (rows, before) in &self.held {
            if content(rows)? != *before {
                return Err("a batch has changed after the store has closed".into());
            }
        }
        Ok(closed)
    }
}

/// The process of the store. Its standard input is the channel that controls it.
pub fn serve(schema: Schema) -> Result {
    let text = |err: std::io::Error| err.to_string();
    let control = stdin().as_fd().try_clone_to_owned().map_err(text)?;
    let control = Socket::from_owned_fd(control, true).map_err(text)?;
    let (over, wait) = channel();
    let serving = Serving {
        schema,
        host: Host::start().map_err(text)?,
        open: None,
        over: Mutex::new(over),
    };
    let service = ServiceLoop::spawn(ServiceConfig::new(VERSION), serving).map_err(text)?;
    service.add_channel(control, ChannelMode::ServiceToApp);
    // Until the other process closes the channel, or ends.
    let result = wait.recv().map_err(|err| err.to_string())?;
    service.shutdown();
    result
}

struct Serving {
    schema: Schema,
    host: Host,
    open: Option<Open>,
    over: Mutex<Sender<Result>>,
}

impl Serving {
    fn open(&mut self, setup: &Setup) -> Result<ControlOpenReply> {
        let (open, known) = Open::new(&self.schema, setup)?;
        let sockets = self
            .host
            .sockets(&open.app)
            .map_err(|err| err.to_string())?;
        self.open = Some(open);
        let [database, group] =
            sockets.map(|socket| ChannelFd::from_received(socket.into_owned_fd()));
        Ok(ControlOpenReply::Opened {
            database: database.map_err(|err| format!("{err:?}"))?,
            group: group.map_err(|err| format!("{err:?}"))?,
            known: known.into_iter().map(|no| no as u32).collect(),
        })
    }

    fn opened(&self) -> Result<&Open> {
        self.open.as_ref().ok_or_else(|| "there is no store".into())
    }

    fn write(&self, writes: Vec<messages::Write>) -> Result {
        let writes = writes.into_iter().map(|messages::Write { sql, values }| {
            let mut handles = HandleCursor::new(HandleSet::new());
            let mut decoder = Decoder::new(&values, &mut handles);
            let mut values = Vec::new();
            while decoder.remaining() > 0 {
                let value = proto::Value::decode_for(VERSION, &mut decoder);
                values.push(value.map_err(|err| format!("{err:?}"))?.into());
            }
            Ok((sql, values))
        });
        self.opened()?.write(writes.collect::<Result<_>>()?)
    }

    fn close(&mut self) -> Result<(u64, u64)> {
        let open = self.open.take().ok_or("there is no store")?;
        let begin = Instant::now();
        while self.host.count() != 0 {
            if begin.elapsed() > PATIENCE {
                return Err("a channel is left".into());
            }
            std::thread::sleep(Duration::from_micros(200));
        }
        wait_until_empty(&open)?;
        Ok(open.store.writer_races())
    }
}

impl ServiceHandler for Serving {
    fn on_call(&mut self, channel: ChannelId, call: IncomingCall, ctx: &mut ServiceContext<'_>) {
        let decoded = control::Call::decode(VERSION, call.method, &call.payload, call.handles);
        let reply = match decoded.expect("both processes are the same program") {
            control::Call::Open {
                threads,
                pause_ms,
                lists_as_views,
                rights,
            } => {
                let setup = Setup {
                    query_threads: threads as usize,
                    housekeeping_pause: Duration::from_millis(pause_ms),
                    lists_as_views,
                    rights: rights as usize,
                };
                let opened = self.open(&setup);
                control::Reply::Open(opened.unwrap_or_else(ControlOpenReply::Failed))
            }
            control::Call::Write { writes } => control::Reply::Write(match self.write(writes) {
                Ok(()) => ControlWriteReply::Ok,
                Err(why) => ControlWriteReply::Failed(why),
            }),
            control::Call::Submit { number } => {
                let done = self.opened().and_then(|open| open.submit(number));
                control::Reply::Submit(match done {
                    Ok(()) => ControlSubmitReply::Ok,
                    Err(why) => ControlSubmitReply::Failed(why),
                })
            }
            control::Call::Views => {
                let views = self.opened().and_then(Open::views);
                control::Reply::Views(match views {
                    Ok(count) => ControlViewsReply::Views {
                        count: count as u32,
                    },
                    Err(why) => ControlViewsReply::Failed(why),
                })
            }
            control::Call::Close => control::Reply::Close(match self.close() {
                Ok((races, retries)) => ControlCloseReply::Closed { races, retries },
                Err(why) => ControlCloseReply::Failed(why),
            }),
        };
        let (_, payload, handles) = reply.encode(VERSION).expect("replies are small");
        let _ = ctx.reply_final(channel, call.call_id, &payload, handles);
    }

    fn on_closed(&mut self, _: ChannelId, _: &mut ServiceContext<'_>) {
        // Without `Close`, the other process has given up.
        let _ = self.over.lock().map(|over| over.send(Ok(())));
    }
}
