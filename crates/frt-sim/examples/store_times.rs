//! How long the store takes for the batches of apps, with real databases on a disk.
//!
//! ```text
//! cargo run --release -p frt-sim --example store_times -- load|change|queries|index|clean|move|rights|large|long|hostile|log|live|bulk [ROWS [CHANGES [THREADS]]]
//! ```
//!
//! The first run with a number of rows fills a table and keeps its files in `TMPDIR`, as
//! `frt_loaded_ROWS`. The others copy them. The numbers say something only on an idle computer, and
//! `TMPDIR` must not be in memory.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use frt_store::app::{App, Package, Query};
use frt_store::batch::{BatchStep, ChangeBatch, MAX_ROWS, Pending, RowStep, Submitted};
use frt_store::bundle::Change as Shown;
use frt_store::grant::{AppId, Grant, Limits, TableGrant};
use frt_store::index::Index;
use frt_store::limits::Rate;
use frt_store::live::Group;
use frt_store::own::{Identity, Role};
use frt_store::schema::StoreSchema;
use frt_store::store::{Settings, Store};
use frt_sync::apply::Outcome;
use frt_sync::change::{Change, Op, Step};
use frt_sync::crypto::DeviceKey;
use frt_sync::ordered::Member;
use frt_sync::schema::{ColumnNo, ColumnType, Schema};
use frt_sync::tx::{Origin, Records, RowChange, Tx};
use frt_sync::tx_fdb::{Defaults, FdbStore, Point};
use frt_sync::value::{Key, Value};

use fdb::exec::batch::rows_to_record_batch;
use fdb::{
    Database, ExecBatch, InMemoryViewOptions, IngestDelta, IngestRowsDelta, SqlResult, SqlSession,
    StatementKind,
};

#[path = "../src/crash_copy.rs"]
mod crash_copy;
mod measure;
#[path = "../src/tables.rs"]
#[allow(dead_code)]
mod tables;

use measure::{Result, TempDir, part, size, sync_disk};

static ME: LazyLock<Identity> = LazyLock::new(|| Identity::for_tests(1));
/// Half of the rows each. Changes to the first one are confirmed at once, because this device is
/// its home. Those to the second one stay in the outbox.
const HOME: u64 = 1;
const AWAY: u64 = 2;
/// Has only a few rows.
const SMALL: u64 = 3;
/// The app whose changes are measured, and the one that disturbs it. More of those follow.
const APP: AppId = AppId(1);
const OTHER: AppId = AppId(2);
/// So many rows are in the live view, spread evenly over both spaces.
const LIVE: u64 = 200;
const MODEST_PAUSE: Duration = Duration::from_millis(20);

struct Setup {
    rows: u64,
    schema: StoreSchema,
}

fn title(id: u64) -> String {
    format!("Buy something for the garden {id}, 0")
}

fn number(value: u64) -> Value {
    Value::UInt64(value)
}

/// Without queries.
fn statements(sql: &[(&str, usize)]) -> Vec<Query> {
    let query = |&(sql, params): &(&str, usize)| Query::new(sql, &vec![ColumnType::UInt64; params]);
    sql.iter().map(query).collect()
}

impl Setup {
    fn new(rows: u64) -> Result<Self> {
        let schema = tables::schema();
        let mut tables: Vec<_> = schema.tables().map(|(_, table)| table.clone()).collect();
        for column in tables.iter_mut().flat_map(|table| &mut table.columns) {
            if column.name == "note" {
                // So that a batch can reach the largest size with the most rows.
                column.ty = ColumnType::Text { max_bytes: 10_000 };
            }
        }
        let unique = schema.unique().map(|(_, index)| index.clone()).collect();
        let schema = Schema::new(tables, unique)?;
        let schema = StoreSchema::new(schema, Defaults::new())?;
        Ok(Self { rows, schema })
    }

    /// The space of a row. Rows are in the order of their keys.
    fn space(&self, id: u64) -> u64 {
        if id < self.rows / 2 { HOME } else { AWAY }
    }

    /// A row of the live view, in this space.
    fn live(&self, space: u64, n: u64) -> u64 {
        let half = if space == HOME { 0 } else { LIVE / 2 };
        (half + n * 37 % (LIVE / 2)) * (self.rows / LIVE) + 7
    }

    /// Any row of the space. Neighbours are far apart.
    fn any(&self, space: u64, n: u64) -> u64 {
        let half = self.rows / 2;
        n * 7_919_317 % half + if space == HOME { 0 } else { half }
    }

    fn row(&self, id: u64) -> Vec<fdb::Value> {
        use fdb::Value::{Bool, Int64, Null, UInt64, VarChar};
        vec![
            UInt64(self.space(id)),
            UInt64(id),
            UInt64(id % (self.rows / LIVE)),
            VarChar(title(id)),
            Bool(false),
            Int64(0),
            Null,
        ]
    }

    fn loaded(&self) -> Result<PathBuf> {
        let dir = std::env::temp_dir().join(format!("frt_loaded_{}", self.rows));
        if !dir.exists() {
            let part = dir.with_extension("part");
            let _ = std::fs::remove_dir_all(&part);
            std::fs::create_dir_all(&part)?;
            measure::load(&part, self.schema.tables(), self.rows, |id| self.row(id))?;
            std::fs::rename(&part, &dir)?;
        }
        Ok(dir)
    }

    fn copy(&self, name: &str) -> Result<TempDir> {
        let loaded = self.loaded()?;
        let dir = TempDir::new(name)?;
        crash_copy::crash_copy(&loaded, &dir.0);
        sync_disk()?;
        Ok(dir)
    }

    fn open(&self, dir: &Path, sync: bool, settings: Settings) -> Result<Store> {
        let open = if sync {
            Store::open
        } else {
            Store::open_unsynced
        };
        let store = open(dir, self.schema.clone(), ME.clone(), settings)?;
        let other = DeviceKey::from_u64_id(9);
        for (space, home) in [(HOME, ME.device()), (AWAY, other), (SMALL, ME.device())] {
            if store.role(space, ME.person())?.is_none() {
                store.create_space(space, home)?;
                store.set_role(space, ME.person(), Some(Role::Writer))?;
            }
        }
        Ok(store)
    }
}

/// As usual, but without a limit for the changes per second.
fn settings() -> Settings {
    Settings {
        batch_rate: Rate {
            per_second: 1_000_000,
            burst: 1_000_000,
        },
        app_bytes: u64::MAX,
        log: Arc::new(|_, _| ()),
        ..Settings::default()
    }
}

/// Everything in `tasks`. `limited` hides a column and needs a condition for each row.
fn grant(limited: bool) -> Grant {
    let all = ["space", "id", "list", "title", "done", "votes", "note"];
    let names = |names: &[&str]| names.iter().map(ToString::to_string).collect::<Vec<_>>();
    let seen = if limited { &all[..6] } else { &all[..] };
    Grant {
        spaces: None,
        tables: vec![TableGrant {
            table: "tasks".into(),
            read: names(seen),
            insert: names(seen),
            update: names(&seen[2..]),
            delete: true,
            condition: limited.then(|| "list IS NOT NULL".into()),
        }],
        limits: Limits::default(),
    }
}

fn step(space: u64, id: u64) -> RowStep {
    RowStep {
        table: "tasks".into(),
        op: Op::Update,
        key: vec![number(space), number(id)],
        set: vec![],
        add: vec![],
        expect: vec![],
    }
}

fn vote(space: u64, id: u64) -> BatchStep {
    BatchStep::Row(RowStep {
        add: vec![("votes".into(), 1)],
        ..step(space, id)
    })
}

const VOTE_SQL: &str = "UPDATE tasks SET votes = votes + 1 WHERE space = $1 AND id = $2";

fn vote_by_sql(space: u64, id: u64) -> BatchStep {
    BatchStep::Sql {
        statement: 0,
        params: vec![number(space), number(id)],
    }
}

/// Counts the batches of an app.
struct Sender<'a> {
    app: &'a App,
    session: u64,
    last: AtomicU64,
}

impl<'a> Sender<'a> {
    fn new(app: &'a App) -> Self {
        // An app that is opened again must not repeat its numbers.
        static SESSIONS: AtomicU64 = AtomicU64::new(1);
        Self {
            app,
            session: SESSIONS.fetch_add(1, Ordering::Relaxed),
            last: AtomicU64::new(0),
        }
    }

    fn send(&self, steps: Vec<BatchStep>) -> Result<Submitted> {
        let number = self.last.fetch_add(1, Ordering::Relaxed) + 1;
        let answer = (self.app).submit(self.session, number, ChangeBatch { steps });
        answer
            .and_then(Pending::wait)
            .map_err(|answer| format!("{answer:?}").into())
    }

    /// Returns the version.
    fn save(&self, steps: Vec<BatchStep>) -> Result<u64> {
        match self.send(steps)? {
            Submitted::Committed { version } => Ok(version),
            other => Err(format!("{other:?}").into()),
        }
    }
}

fn show(mut times: Vec<Duration>) -> String {
    if times.is_empty() {
        return "none".into();
    }
    times.sort();
    let [p50, p95, p99, longest] = [50, 95, 99, 100].map(|percent| part(&times, percent));
    let count = times.len();
    format!("{p50:.2?}, 95 %: {p95:.2?}, 99 %: {p99:.2?}, longest: {longest:.2?} ({count})")
}

/// The database itself, to do what the store cannot do yet.
fn database(store: &Store) -> Result<Arc<Database>> {
    let db = store.run_unlimited(Box::new(Arc::clone));
    db.ok_or_else(|| "the store is closed".into())
}

/// A live view as the app, until there are live queries. Returns the time of every change in it.
fn follow(store: &Store) -> Result<Receiver<(u64, Instant)>> {
    let db = database(store)?;
    let user = format!("app_{}", APP.0);
    let right = format!("GRANT CREATE VIEW ON DATABASE TO {user}");
    db.change_rights(&[right.as_str()])?;
    let mut session = SqlSession::new(db);
    session.set_user(Some(&user))?;
    session.execute(
        "CREATE MATERIALIZED VIEW live REFRESH SYNC IN MEMORY AS \
         SELECT space, id, title, votes FROM tasks WHERE list = 7",
    )?;
    let (mut reader, mut rows) = session.open_view_cdc_reader_with_snapshot("live")?;
    let mut count = 0;
    while let Some(batch) = rows.next_batch()? {
        count += batch.num_rows() as u64;
    }
    if count != LIVE {
        return Err(format!("{count} rows in the view").into());
    }
    let (sender, receiver) = channel();
    std::thread::spawn(move || {
        // Ends with an error once the view is gone, or when nobody listens anymore.
        while let Ok(change) = reader.next_batch_blocking(Some(Duration::from_secs(1))) {
            let Some(mut change) = change else {
                if sender.send((0, Instant::now())).is_err() {
                    break;
                }
                continue;
            };
            while let Ok(Some(_)) = change.rows.next_batch() {}
            if sender.send((change.commit_ts, Instant::now())).is_err() {
                break;
            }
        }
    });
    Ok(receiver)
}

/// Calls something again and again until it is dropped.
struct Always {
    stop: Arc<AtomicBool>,
    threads: Vec<std::thread::JoinHandle<()>>,
}

impl Always {
    fn start(count: usize, work: impl Fn(usize) + Send + Sync + 'static) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let work = Arc::new(work);
        let start = |no| {
            let (stop, work) = (Arc::clone(&stop), Arc::clone(&work));
            std::thread::spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    work(no);
                }
            })
        };
        let threads = (0..count).map(start).collect();
        Self { stop, threads }
    }
}

impl Drop for Always {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        for thread in self.threads.drain(..) {
            let _ = thread.join();
        }
    }
}

/// Read a query to its end.
fn run_query(app: &App, no: usize, params: &[Value]) -> String {
    let mut rows = match app.query(no, params, u64::MAX) {
        Ok(rows) => rows,
        Err(answer) => return format!("{answer:?}"),
    };
    while let Some(batch) = rows.next_batch() {
        if let Err(answer) = batch {
            return format!("{answer:?}");
        }
    }
    "complete".into()
}

/// What the disk takes without a database. It can be slow for minutes for reasons outside of this
/// computer, and then a measurement has to be repeated.
struct Disk(std::fs::File);

impl Disk {
    fn new(dir: &TempDir) -> Result<Self> {
        Ok(Self(std::fs::File::create(dir.0.join("probe"))?))
    }

    fn sync(&mut self) -> Result<Duration> {
        self.sync_bytes(4_096)
    }

    fn sync_bytes(&mut self, count: usize) -> Result<Duration> {
        let bytes = vec![1; count];
        let begin = Instant::now();
        self.0.write_all(&bytes)?;
        self.0.sync_data()?;
        Ok(begin.elapsed())
    }

    fn check(dir: &TempDir) -> Result<()> {
        let mut disk = Self::new(dir)?;
        let times = (0..200).map(|_| disk.sync()).collect::<Result<_>>()?;
        println!("disk alone: {}", show(times));
        Ok(())
    }
}

/// From the call until the app has the change in its live view.
///
/// The cases take turns, so that a disturbance hits all of them.
fn change(setup: &Setup, queries: bool, count: u64, threads: usize) -> Result<()> {
    let dir = setup.copy("change")?;
    let mut disk = Disk::new(&dir)?;

    let settings = Settings {
        query_threads: threads,
        ..settings()
    };
    let store = setup.open(&dir.0, true, settings)?;
    let sql = statements(&[(VOTE_SQL, 2)]);
    let package = Package {
        statements: &sql,
        ..Package::default()
    };
    let app = store.install(APP, &grant(true), package)?;
    let expensive = statements(&[
        (
            "SELECT count(*) FROM generate_series(1, 100000000000) AS s (n)",
            0,
        ),
        (
            "SELECT count(*) FROM tasks a, tasks b WHERE a.title || b.title LIKE '%x%y%'",
            0,
        ),
    ]);
    let other = store.install(OTHER, &grant(true), &expensive)?;
    let changes = follow(&store)?;
    let phases = Phases::watch(&store);
    let sender = Sender::new(&app);
    for n in 0..100 {
        sender.save(vec![vote(AWAY, setup.live(AWAY, n))])?;
    }
    while changes.try_recv().is_ok() {}
    sync_disk()?;
    let answers = Arc::new(Mutex::new(BTreeMap::<String, u64>::new()));
    let disturbing = queries.then(|| {
        let answers = Arc::clone(&answers);
        let always = Always::start(4, move |no| {
            let answer = run_query(&other, no % 2, &[]);
            *answers.lock().unwrap().entry(answer).or_default() += 1;
        });
        std::thread::sleep(Duration::from_millis(500));
        always
    });
    type Make = fn(u64, u64) -> BatchStep;
    let cases: [(&str, u64, bool, Make); 5] = [
        ("by key, nothing in the outbox", HOME, true, vote),
        ("by SQL, nothing in the outbox", HOME, true, vote_by_sql),
        ("by key, 100 and more in the outbox", AWAY, true, vote),
        (
            "by SQL, 100 and more in the outbox",
            AWAY,
            true,
            vote_by_sql,
        ),
        ("by key, any row, only the answer", HOME, false, vote),
    ];
    let mut times = vec![Vec::new(); cases.len()];
    let (mut answered, mut disk_alone) = (Vec::new(), Vec::new());
    // Until the commit, the commit, and from there until the change is in the view.
    let mut parts = [Vec::new(), Vec::new(), Vec::new()];
    let start = Instant::now();
    for n in 0..count {
        // As often as an app may.
        let next = start + MODEST_PAUSE * n as u32;
        std::thread::sleep(next.saturating_duration_since(Instant::now()));
        let no = n as usize % cases.len();
        let (_, space, live, make) = cases[no];
        let row = if live {
            setup.live(space, n)
        } else {
            setup.any(space, n)
        };
        phases.begin();
        let begin = Instant::now();
        let version = sender.save(vec![make(space, row)])?;
        let took = begin.elapsed();
        disk_alone.push(disk.sync()?);
        if !live {
            times[no].push(took);
            continue;
        }
        answered.push(took);
        loop {
            let (commit, at) = changes.recv()?;
            if commit == version {
                let all = at.saturating_duration_since(begin);
                times[no].push(all);
                let reached = phases.reached.lock().unwrap();
                let (commits, committed) = (reached["commits"], reached["committed"]);
                parts[0].push(commits);
                parts[1].push(committed - commits);
                // The view can have it before the commit returns.
                parts[2].push(all.saturating_sub(committed));
                break;
            }
            if begin.elapsed() > Duration::from_secs(10) {
                return Err("the view does not change anymore".into());
            }
        }
    }
    println!("50 changes per second, expensive queries: {queries}, {threads} threads for them");
    for ((name, ..), times) in cases.iter().zip(&times) {
        println!("  {name}: {}", show(times.clone()));
    }
    println!("  all that are in the view: {}", show(times[..4].concat()));
    for (name, part) in ["until the commit", "the commit", "to the view"]
        .iter()
        .zip(parts)
    {
        println!("    {name}: {}", show(part));
    }
    println!("  the answers to these: {}", show(answered));
    println!("  the disk alone, in between: {}", show(disk_alone));
    drop(disturbing);
    if queries {
        println!("  the expensive queries: {:?}", answers.lock().unwrap());
    } else {
        let begin = Instant::now();
        for n in 0..2_000 {
            sender.save(vec![vote(HOME, setup.any(HOME, 10_000 + n))])?;
        }
        let each = begin.elapsed() / 2_000;
        println!("without a pause: {each:.2?} each");
    }
    let evicted = database(&store)?.view_memory_stats("live")?.evicted_at;
    match evicted {
        None => Ok(()),
        Some(at) => Err(format!("the view was given up: {at:?}").into()),
    }
}

/// The largest sizes of the log and of all files, until it is dropped.
struct Files {
    largest: Arc<[AtomicU64; 2]>,
    _always: Always,
}

impl Files {
    fn watch(dir: &Path) -> Self {
        let largest = Arc::new([AtomicU64::new(0), AtomicU64::new(0)]);
        let (dir, to) = (dir.to_owned(), Arc::clone(&largest));
        let always = Always::start(1, move |_| {
            let log = std::fs::metadata(dir.join("wal.log")).map_or(0, |data| data.len());
            to[0].fetch_max(log, Ordering::Relaxed);
            to[1].fetch_max(size(&dir).unwrap_or(0), Ordering::Relaxed);
            std::thread::sleep(Duration::from_millis(50));
        });
        Self {
            largest,
            _always: always,
        }
    }

    fn show(&self) -> String {
        let [log, all] = [0, 1].map(|no| self.largest[no].load(Ordering::Relaxed) / 1_000_000);
        format!("at most {log} MB in the log, {all} MB in all files")
    }
}

/// Longer batches are printed with the parts of their time.
const SLOW: Duration = Duration::from_millis(250);

/// Change a row with these pauses until something is done. Returns the time of each batch, and
/// prints the answers of those that were refused, and slow ones.
fn write_until(
    store: &Store,
    sender: &Sender<'_>,
    pause: Duration,
    make: impl Fn(u64) -> Vec<BatchStep>,
    mut done: impl FnMut() -> bool,
) -> Result<Vec<Duration>> {
    let mut times = Vec::new();
    let phases = Phases::watch(store);
    let start = Instant::now();
    for n in 0.. {
        if done() {
            break;
        }
        let steps = make(n);
        phases.begin();
        let begin = Instant::now();
        let answer = sender.send(steps)?;
        times.push(begin.elapsed());
        if begin.elapsed() > SLOW {
            // `Instant` shows the clock that other tools use too, such as `strace`.
            println!(
                "  slow at {:.1?}, {begin:?}: {:.1?}, {:.1?}",
                begin - start,
                times[times.len() - 1],
                phases.reached.lock().unwrap()
            );
        }
        if !matches!(answer, Submitted::Committed { .. }) {
            let (at, took) = (start.elapsed(), begin.elapsed());
            println!("  refused at {at:.1?}, after {took:.1?}: {answer:?}");
        }
        std::thread::sleep(pause.saturating_sub(begin.elapsed()));
    }
    Ok(times)
}

/// The longest wait for the checkpoint after an index.
const LONG: Duration = Duration::from_secs(60);

/// Create and drop an index of an app while another one writes.
fn index(setup: &Setup) -> Result<()> {
    let dir = setup.copy("index")?;
    Disk::check(&dir)?;
    let store = setup.open(&dir.0, true, settings())?;
    let app = store.install(APP, &grant(true), &[])?;
    let sender = Sender::new(&app);
    let votes = |n| vec![vote(HOME, setup.any(HOME, n))];
    let some_time = || {
        let end = Instant::now() + LONG / 3;
        move || Instant::now() > end
    };
    let times = write_until(&store, &sender, MODEST_PAUSE, votes, some_time())?;
    println!("before, writes: {}", show(times));
    let before = size(&dir.0)? / 1_000_000;
    let files = Files::watch(&dir.0);
    let begin = Instant::now();
    let indexes = [Index::new("tasks", &["list", "votes"])];
    let package = Package {
        indexes: &indexes,
        ..Package::default()
    };
    store.install(OTHER, &grant(true), package)?;
    let times = write_until(&store, &sender, MODEST_PAUSE, votes, || {
        store.housekeeping().indexes_created == 1
    })?;
    let took = begin.elapsed();
    println!("create an index: {took:.1?}, writes: {}", show(times));
    // The first checkpoint afterwards has the most to do, so its writes are counted apart.
    let begin = Instant::now();
    let checkpoints = store.housekeeping().checkpoints;
    let times = write_until(&store, &sender, MODEST_PAUSE, votes, || {
        store.housekeeping().checkpoints > checkpoints || begin.elapsed() > LONG
    })?;
    let done = store.housekeeping().checkpoints - checkpoints;
    let took = begin.elapsed();
    println!(
        "until the next checkpoint ({done}): {took:.1?}, writes: {}",
        show(times)
    );
    let times = write_until(&store, &sender, MODEST_PAUSE, votes, some_time())?;
    println!("afterwards, writes: {}", show(times));
    println!("  {before} MB before, {}", files.show());
    let begin = Instant::now();
    store.open_app(OTHER, Package::default())?;
    let times = write_until(&store, &sender, MODEST_PAUSE, votes, || {
        store.housekeeping().indexes_dropped == 1
    })?;
    println!("drop it: {:.1?}, writes: {}", begin.elapsed(), show(times));
    let done = store.housekeeping();
    println!("  {done:?}");
    Ok(())
}

/// The first round of housekeeping after opening, which reads every table completely.
fn clean(setup: &Setup) -> Result<()> {
    let dir = setup.copy("clean")?;
    Disk::check(&dir)?;
    let pause = Duration::from_millis(100);
    let settings = || Settings {
        housekeeping_pause: pause,
        ..settings()
    };
    let store = setup.open(&dir.0, true, settings())?;
    let app = store.install(APP, &grant(true), &[])?;
    let begin = Instant::now();
    while !store.is_quiet() {
        std::thread::sleep(Duration::from_millis(1));
    }
    let alone = begin.elapsed().saturating_sub(pause);
    println!("clean everything, alone: {alone:.1?}");
    drop((app, store));

    let store = setup.open(&dir.0, true, settings())?;
    let app = store.open_app(APP, &[])?;
    let sender = Sender::new(&app);
    // It begins again after each batch, and goes on where it was.
    let begin = Instant::now();
    let tables = store.housekeeping().vacuums;
    let votes = |n| vec![vote(HOME, setup.any(HOME, n))];
    let times = write_until(&store, &sender, pause * 3, votes, || {
        begin.elapsed() > Duration::from_secs(30)
    })?;
    let tables = store.housekeeping().vacuums - tables;
    println!(
        "while others write: {tables} tables in 30 s, writes: {}",
        show(times)
    );
    Ok(())
}

/// Copy the table into the one of the next schema version, while others write to another space.
fn move_rows(setup: &Setup) -> Result<()> {
    for portion in [50_000, 5_000] {
        let dir = setup.copy("move")?;
        Disk::check(&dir)?;
        let store = setup.open(&dir.0, true, settings())?;
        let app = store.install(APP, &grant(true), &[])?;
        let sender = Sender::new(&app);
        let rows = (0..100).map(|n| {
            let set = [
                ("list", number(1)),
                ("title", Value::Text(format!("t{n}"))),
                ("done", Value::Bool(false)),
                ("votes", Value::Int64(0)),
            ];
            BatchStep::Row(RowStep {
                op: Op::Insert,
                set: set.map(|(name, value)| (name.into(), value)).to_vec(),
                ..step(SMALL, n)
            })
        });
        sender.save(rows.collect())?;
        for sql in [
            "CREATE TABLE tasks_v2 (space BIGINT UNSIGNED NOT NULL, id BIGINT UNSIGNED NOT NULL, \
             list BIGINT UNSIGNED, title VARCHAR, done BOOLEAN NOT NULL, votes BIGINT NOT NULL, \
             note VARCHAR, PRIMARY KEY (space, id))",
            "CREATE UNIQUE INDEX tasks_v2_title ON tasks_v2 (space, title)",
        ] {
            let done = store.run_unlimited(Box::new(move |db| {
                (SqlSession::new(Arc::clone(db)).execute(sql))
                    .map(|_| ())
                    .map_err(|err| err.to_string())
            }));
            done.ok_or("closed")??;
        }
        // A part is enough to compare the smaller portions.
        let until = if portion == 50_000 {
            setup.rows
        } else {
            setup.rows.min(1_000_000)
        };
        let before = size(&dir.0)? / 1_000_000;
        let files = Files::watch(&dir.0);
        let begin = Instant::now();
        let (portions, times) = std::thread::scope(|scope| -> Result<_> {
            let store = &store;
            let mover = scope.spawn(move || -> std::result::Result<Vec<Duration>, String> {
                let mut times = Vec::new();
                for from in (0..until).step_by(portion as usize) {
                    // A portion can have rows of two spaces only if the number of rows is odd.
                    let space = setup.space(from);
                    let to = from + portion;
                    let job = move |db: &Arc<Database>| {
                        let begin = Instant::now();
                        let sql = "INSERT INTO tasks_v2 \
                                   SELECT space, id, list, title, done, votes, note FROM tasks \
                                   WHERE space = $1 AND id >= $2 AND id < $3";
                        let params = [space, from, to].map(fdb::Value::UInt64);
                        let mut session = SqlSession::new(Arc::clone(db));
                        let done = session.execute_params(sql, &params);
                        match done.map_err(|err| err.to_string())? {
                            SqlResult::Mutation { .. } => Ok(begin.elapsed()),
                            _ => Err("nothing was moved".to_string()),
                        }
                    };
                    let done = store.run_unlimited(Box::new(job));
                    times.push(done.ok_or("closed")??);
                }
                Ok(times)
            });
            let votes = |n| vec![vote(SMALL, n % 100)];
            let writes = write_until(store, &sender, MODEST_PAUSE, votes, || mover.is_finished());
            let portions = mover.join().map_err(|_| "panic")??;
            Ok((portions, writes?))
        })?;
        println!(
            "move {until} rows, {portion} at a time: {:.1?}",
            begin.elapsed()
        );
        println!("  each portion: {}", show(portions));
        println!("  writes: {}", show(times));
        println!("  {before} MB before, {}", files.show());
        println!("  {:?}", store.housekeeping());
    }
    Ok(())
}

/// The same change on every way through the store, without waiting for the disk.
/// The time that all threads of this process have worked.
fn worked() -> Result<Duration> {
    let mut nanos = 0;
    for thread in std::fs::read_dir("/proc/self/task")? {
        // A thread can end meanwhile.
        if let Ok(text) = std::fs::read_to_string(thread?.path().join("schedstat")) {
            nanos += text.split(' ').next().unwrap_or("0").parse::<u64>()?;
        }
    }
    Ok(Duration::from_nanos(nanos))
}

/// What one change by key costs, with different rights, and what its parts cost in fdb alone.
fn rights(setup: &Setup) -> Result<()> {
    const COUNT: u64 = 5_000;
    let measure = |name: &str, call: &mut dyn FnMut(u64) -> Result<()>| -> Result<()> {
        let mut times = Vec::new();
        let mut before = Duration::ZERO;
        for n in 0..COUNT + 200 {
            // The first ones prepare something.
            if n == 200 {
                before = worked()?;
            }
            let begin = Instant::now();
            call(n)?;
            if n >= 200 {
                times.push(begin.elapsed());
            }
        }
        let cpu = (worked()? - before) / COUNT as u32;
        println!("{name}: CPU {cpu:.1?}, time {}", show(times));
        Ok(())
    };
    let dir = setup.copy("rights")?;
    let by_key = "SELECT id, title, votes FROM tasks WHERE space = $1 AND id = $2";
    {
        let store = setup.open(&dir.0, false, settings())?;
        let sql = statements(&[(VOTE_SQL, 2)]);
        let queries = statements(&[(by_key, 2)]);
        let package = Package {
            queries: &queries,
            statements: &sql,
            ..Package::default()
        };
        let apps = [
            (
                "app that sees everything",
                store.install(APP, &grant(false), package)?,
            ),
            (
                "app with a condition",
                store.install(OTHER, &grant(true), package)?,
            ),
        ];
        for (name, app) in &apps {
            let sender = Sender::new(app);
            measure(&format!("{name}, by key"), &mut |n| {
                sender
                    .save(vec![vote(HOME, setup.any(HOME, n))])
                    .map(|_| ())
            })?;
            measure(&format!("{name}, by SQL"), &mut |n| {
                (sender.save(vec![vote_by_sql(HOME, setup.any(HOME, n))])).map(|_| ())
            })?;
            measure(&format!("{name}, query"), &mut |n| {
                let params = [number(HOME), number(setup.any(HOME, n))];
                match run_query(app, 0, &params).as_str() {
                    "complete" => Ok(()),
                    other => Err(other.into()),
                }
            })?;
        }
        let db = database(&store)?;
        for user in [None, Some("app_2")] {
            let mut session = SqlSession::new(Arc::clone(&db));
            session.set_user(user)?;
            session.set_allowed(&[StatementKind::Query, StatementKind::Write]);
            for (what, sql) in [("UPDATE", VOTE_SQL), ("query", by_key)] {
                let prepared = session.prepare(sql)?;
                measure(&format!("fdb alone, {user:?}, {what}"), &mut |n| {
                    let params = [HOME, setup.any(HOME, n)].map(fdb::Value::UInt64);
                    session.execute_prepared(&prepared, &params)?;
                    Ok(())
                })?;
            }
            parts(setup, &mut session, user, &measure)?;
        }
        let tasks = db.table_id("tasks")?;
        measure("fdb alone, list the indexes", &mut |_| {
            db.list_indexes(tasks)?;
            Ok(())
        })?;
    }
    let db = measure::open(&dir.0, 16, false)?;
    let schema = setup.schema.tables();
    let store = FdbStore::open_unsynced(db, schema.clone())?;
    let member = Member {
        schema,
        space: HOME,
        device: ME.device(),
    };
    measure("frt-sync alone, without an app", &mut |n| {
        let key = Key(vec![number(HOME), number(setup.any(HOME, n))]);
        let step = Step {
            table: tables::TASKS,
            key,
            op: Op::Update,
            set: vec![],
            add: vec![(ColumnNo(5), 1)],
            expect: vec![],
        };
        let change = Change::new(schema, vec![step])?;
        match member.local(&mut store.space(HOME), &change)? {
            Outcome::Applied(_) => Ok(()),
            Outcome::DoesNotApply(reason) => Err(format!("{reason:?}").into()),
        }
    })
}

/// Measure a call with this name.
type Measure<'a> = dyn Fn(&str, &mut dyn FnMut(u64) -> Result<()>) -> Result<()> + 'a;

/// The parts of a change by key: finding the row, resolving the table, and checking the change in
/// both forms.
fn parts(
    setup: &Setup,
    session: &mut SqlSession,
    user: Option<&str>,
    measure: &Measure<'_>,
) -> Result<()> {
    let key = |n| [HOME, setup.any(HOME, n)].map(fdb::Value::UInt64);
    let name = |what: &str| format!("fdb alone, {user:?}, {what}");
    measure(&name("get_by_key"), &mut |n| {
        let row = session.get_by_key("tasks", &key(n))?;
        row.map(|_| ()).ok_or_else(|| "no row".into())
    })?;
    measure(&name("resolve the target"), &mut |_| {
        session.ingest_target("tasks")?;
        Ok(())
    })?;
    let target = session.ingest_target("tasks")?;
    measure(
        &name("is the target valid"),
        &mut |_| match session.is_ingest_target_valid(&target) {
            true => Ok(()),
            false => Err("it is not".into()),
        },
    )?;
    let mut changes = Vec::new();
    for n in 0..1_000 {
        let old = session.get_by_key("tasks", &key(n))?.ok_or("no row")?;
        let mut new = old.clone();
        let votes = new.iter_mut().find_map(|value| match value {
            fdb::Value::Int64(votes) => Some(votes),
            _ => None,
        });
        *votes.ok_or("no votes")? += 1;
        changes.push((old, new));
    }
    let change = |n: u64| changes[(n % 1_000) as usize].clone();
    let batch = |n| -> Result<ExecBatch> {
        let (old, new) = change(n);
        let batch = rows_to_record_batch(target.schema(), &[old, new])?;
        Ok(ExecBatch::with_weights(batch, vec![-1, 1].into())?)
    };
    measure(&name("convert to a batch"), &mut |n| batch(n).map(|_| ()))?;
    measure(&name("convert and check"), &mut |n| {
        let (target, rows) = (target.clone(), batch(n)?);
        session.check_zset(&[IngestDelta { target, rows }])?;
        Ok(())
    })?;
    measure(&name("check rows"), &mut |n| {
        let (old, new) = change(n);
        let (target, rows) = (&target, &[(old, -1), (new, 1)][..]);
        session.check_zset_rows(&[IngestRowsDelta { target, rows }])?;
        Ok(())
    })
}

/// Batches up to the largest allowed one, and how late those end that take too long.
fn large(setup: &Setup) -> Result<()> {
    let dir = setup.copy("large")?;
    let mut disk = Disk::new(&dir)?;
    let store = setup.open(&dir.0, true, settings())?;
    let sql = statements(&[
        (
            "UPDATE tasks SET votes = votes + 1 WHERE space = $1 AND id >= $2 AND id < $3",
            3,
        ),
        (
            "DELETE FROM tasks WHERE space = $1 AND votes = \
             (SELECT count(*) FROM generate_series(1, 100000000000) AS s (n))",
            1,
        ),
    ]);
    let package = Package {
        statements: &sql,
        ..Package::default()
    };
    let app = store.install(APP, &grant(false), package)?;
    let sender = Sender::new(&app);
    let note = |id, bytes| {
        BatchStep::Row(RowStep {
            set: vec![("note".into(), Value::Text("x".repeat(bytes)))],
            ..step(HOME, id)
        })
    };
    type Make<'a> = Box<dyn Fn(u64) -> Vec<BatchStep> + 'a>;
    let mut cases: Vec<(String, Make<'_>)> = Vec::new();
    for count in [500, 1_000, MAX_ROWS as u64] {
        let near = move |n: u64| n * count % (setup.rows / 2 - count);
        cases.push((
            format!("{count} neighbours by key"),
            Box::new(move |n| {
                (near(n)..near(n) + count)
                    .map(|id| vote(HOME, id))
                    .collect()
            }),
        ));
        cases.push((
            format!("{count} neighbours by SQL"),
            Box::new(move |n| {
                let params = [HOME, near(n), near(n) + count].map(number).to_vec();
                vec![BatchStep::Sql {
                    statement: 0,
                    params,
                }]
            }),
        ));
        cases.push((
            format!("{count} rows anywhere by key"),
            Box::new(move |n| {
                let any = |m| vote(HOME, setup.any(HOME, n * count + m));
                (0..count).map(any).collect()
            }),
        ));
    }
    cases.push((
        "1,900 long texts by key".into(),
        Box::new(move |n| {
            (n * 1_900..(n + 1) * 1_900)
                .map(|id| note(id, 2_000))
                .collect()
        }),
    ));
    // As many bytes as a batch can touch, before and after. The first case makes the rows long.
    cases.push((
        "500 rows of 7.5 KB, new texts".into(),
        Box::new(move |n| {
            (20_000 + n * 500..20_500 + n * 500)
                .map(|id| note(id, 7_500))
                .collect()
        }),
    ));
    for count in [50, 100, 200] {
        cases.push((
            format!("{count} rows of 7.5 KB, other texts"),
            Box::new(move |n| {
                (20_000 + n * count..20_000 + (n + 1) * count)
                    .map(|id| note(id, 7_500))
                    .collect()
            }),
        ));
    }
    for count in [200, 500, 1_000, 2_000] {
        cases.push((
            format!("{count} rows of 7.5 KB, only a vote"),
            Box::new(move |n| {
                let from = 20_000 + n * count % 4_000;
                (from..from + count).map(|id| vote(HOME, id)).collect()
            }),
        ));
    }
    cases.push((
        "endless statement".into(),
        Box::new(|_| {
            vec![BatchStep::Sql {
                statement: 1,
                params: vec![number(HOME)],
            }]
        }),
    ));
    for (name, make) in cases {
        let mut disk_alone = Vec::new();
        let mut answers: BTreeMap<String, Vec<Duration>> = BTreeMap::new();
        for n in 0..10 {
            // As much at once as the largest change.
            disk_alone.push(disk.sync_bytes(4_000_000)?);
            let steps = make(n);
            let begin = Instant::now();
            let answer = match sender.send(steps)? {
                Submitted::Committed { .. } => "saved".into(),
                other => format!("{other:?}"),
            };
            answers.entry(answer).or_default().push(begin.elapsed());
        }
        for (answer, times) in answers {
            println!("{name}: {answer}: {}", show(times));
        }
        println!("  4 MB on the disk alone: {}", show(disk_alone));
    }
    println!("{:?}", store.housekeeping());
    Ok(())
}

/// The parts of the time of a batch: until it begins to write, until the commit, and until that is done.
struct Phases {
    begin: Mutex<Instant>,
    /// When a [`Point`] was reached for the first time.
    reached: Mutex<BTreeMap<&'static str, Duration>>,
}

impl Phases {
    fn watch(store: &Store) -> Arc<Self> {
        let phases = Arc::new(Self {
            begin: Mutex::new(Instant::now()),
            reached: Mutex::default(),
        });
        let watched = Arc::clone(&phases);
        store.set_write_hook(Some(Arc::new(move |point| {
            let name = match point {
                Point::Read => return Ok(()),
                Point::Write => "writes",
                Point::Commit => "commits",
                Point::Committed => "committed",
            };
            let begin = *watched.begin.lock().unwrap();
            let mut reached = watched.reached.lock().unwrap();
            reached.entry(name).or_insert_with(|| begin.elapsed());
            Ok(())
        })));
        phases
    }

    fn begin(&self) {
        self.reached.lock().unwrap().clear();
        *self.begin.lock().unwrap() = Instant::now();
    }
}

/// Votes for rows with a long text, by an app that sees the text and by one that does not.
fn long(setup: &Setup) -> Result<()> {
    let dir = setup.copy("long")?;
    Disk::check(&dir)?;
    let store = setup.open(&dir.0, true, settings())?;
    let seeing = store.install(APP, &grant(false), &[])?;
    let other = store.install(OTHER, &grant(true), &[])?;
    let (seeing, other) = (Sender::new(&seeing), Sender::new(&other));
    // The rows of a change to `AWAY` also go to the outbox.
    let places = [
        ("home", HOME, 20_000),
        ("away", AWAY, setup.rows / 2 + 20_000),
    ];
    for (_, space, first) in places {
        for from in (first..first + 4_000).step_by(100) {
            let long = |id| {
                BatchStep::Row(RowStep {
                    set: vec![("note".into(), Value::Text("x".repeat(7_500)))],
                    ..step(space, id)
                })
            };
            seeing.save((from..from + 100).map(long).collect())?;
        }
    }
    let phases = Phases::watch(&store);
    let cases = [
        ("sees the text", &seeing, places[0]),
        ("does not", &other, places[0]),
        ("does not", &other, places[1]),
    ];
    for (name, sender, (place, space, first)) in cases {
        for count in [250, 500, 1_000, 2_000] {
            let mut answers: BTreeMap<String, Vec<Duration>> = BTreeMap::new();
            let mut longest = (Duration::ZERO, String::new());
            for n in 0..10 {
                let from = first + n * count % 4_000;
                let steps = (from..from + count).map(|id| vote(space, id)).collect();
                phases.begin();
                let begin = Instant::now();
                let answer = match sender.send(steps)? {
                    Submitted::Committed { .. } => "saved".into(),
                    other => format!("{other:?}"),
                };
                let took = begin.elapsed();
                answers.entry(answer).or_default().push(took);
                if took > longest.0 {
                    longest = (took, format!("{:.2?}", phases.reached.lock().unwrap()));
                }
            }
            for (answer, times) in answers {
                println!("{place}, {count} rows, {name}: {answer}: {}", show(times));
            }
            println!("  the longest: {}", longest.1);
        }
    }
    store.set_write_hook(None);
    Ok(())
}

/// Several apps that use the thread for writing as much as they can.
fn hostile(setup: &Setup) -> Result<()> {
    let dir = setup.copy("hostile")?;
    Disk::check(&dir)?;
    let store = setup.open(&dir.0, true, settings())?;
    let sql = statements(&[(
        "DELETE FROM tasks WHERE space = $1 AND votes = \
         (SELECT count(*) FROM generate_series(1, 100000000000) AS s (n))",
        1,
    )]);
    let app = store.install(APP, &grant(true), &[])?;
    let sender = Sender::new(&app);
    for count in 0..=3 {
        let mut attacks = Vec::new();
        for no in 0..count {
            let package = Package {
                statements: &sql,
                ..Package::default()
            };
            let id = AppId(10 + no);
            let hostile = match store.grant_of(id)? {
                None => store.install(id, &grant(true), package)?,
                Some(_) => store.open_app(id, package)?,
            };
            let number = AtomicU64::new(0);
            attacks.push(Always::start(2, move |_| {
                let steps = vec![BatchStep::Sql {
                    statement: 0,
                    params: vec![Value::UInt64(HOME)],
                }];
                let number = number.fetch_add(1, Ordering::Relaxed) + 1;
                let sent = hostile.submit(count, number, ChangeBatch { steps });
                let _ = sent.and_then(Pending::wait);
            }));
        }
        // At first, the store does not know that they are hostile.
        for part in ["first 3 s", "then"] {
            let begin = Instant::now();
            let votes = |n| vec![vote(HOME, setup.any(HOME, n))];
            let time = Duration::from_secs(if part == "then" { 12 } else { 3 });
            let times = write_until(&store, &sender, Duration::from_millis(100), votes, || {
                begin.elapsed() > time
            })?;
            println!(
                "{count} hostile apps, {part}, writes of another one: {}",
                show(times)
            );
        }
    }
    Ok(())
}

/// How far the log grows while queries overlap all the time.
fn log(setup: &Setup) -> Result<()> {
    for overlap in [false, true] {
        let dir = setup.copy("log")?;
        Disk::check(&dir)?;
        let store = setup.open(&dir.0, true, settings())?;
        let app = store.install(APP, &grant(true), &[])?;
        let endless = statements(&[(
            "SELECT count(*) FROM generate_series(1, 100000000000) AS s (n)",
            0,
        )]);
        let other = store.install(OTHER, &grant(true), &endless)?;
        let sender = Sender::new(&app);
        // Three queries of 2 s each, not at the same time.
        let _queries = overlap.then(|| {
            let always = Always::start(3, move |_| {
                run_query(&other, 0, &[]);
            });
            std::thread::sleep(Duration::from_millis(500));
            always
        });
        let begin = Instant::now();
        let mut sizes = Vec::new();
        let votes = |n| {
            let any = |m| vote(HOME, setup.any(HOME, n * 500 + m));
            (0..500).map(any).collect()
        };
        write_until(&store, &sender, Duration::from_millis(50), votes, || {
            if begin.elapsed() > Duration::from_secs(5) * (sizes.len() as u32 + 1) {
                let log = std::fs::metadata(dir.0.join("wal.log")).map_or(0, |data| data.len());
                sizes.push(log / 1_000_000);
            }
            sizes.len() == 6
        })?;
        println!("overlapping queries: {overlap}, MB in the log every 5 s: {sizes:?}");
        println!("  {:?}", store.housekeeping());
    }
    Ok(())
}

/// Live queries of a restricted app with the parameters space and list. Each list has 100 rows in a
/// space. The last one is a plain list.
const LIVE_QUERIES: [(&str, &str); 6] = [
    (
        "total",
        "SELECT COUNT(*) AS n, SUM(votes) AS votes FROM tasks WHERE space = $1 AND list = $2",
    ),
    (
        "join",
        "SELECT t.id, t.votes, l.name FROM tasks t JOIN lists l ON l.space = t.space AND l.id = t.list \
         WHERE t.space = $1 AND t.list = $2",
    ),
    (
        "DISTINCT",
        "SELECT DISTINCT done, votes FROM tasks WHERE space = $1 AND list = $2",
    ),
    (
        "LIMIT",
        "SELECT id, title, votes FROM tasks WHERE space = $1 AND list = $2 ORDER BY id LIMIT 20",
    ),
    (
        "join that names the list twice",
        "SELECT t.id, t.votes, l.name FROM tasks t JOIN lists l ON l.space = t.space AND l.id = t.list \
         WHERE t.space = $1 AND t.list = $2 AND l.space = $1 AND l.id = $2",
    ),
    (
        "list",
        "SELECT id, title, votes FROM tasks WHERE space = $1 AND list = $2",
    ),
];

/// Compares each changed row with so many lists of the space.
const HOSTILE_QUERY: &str = "SELECT t.id FROM tasks t JOIN lists l ON l.space = t.space AND t.votes > l.id + 1000000000 AND l.id < $3 \
                             WHERE t.space = $1 AND t.list = $2";

/// Live queries on a large table with an index: opening them and their memory, or commits with many
/// rows.
///
/// Without a disk sync, the times of opening say what the database itself needs.
fn live(setup: &Setup, sync: bool, only_bulk: bool) -> Result<()> {
    let dir = setup.copy("live")?;
    Disk::check(&dir)?;
    let store = setup.open(&dir.0, sync, settings())?;
    let db = database(&store)?;
    let lists = setup.rows / LIVE;
    for space in [HOME, AWAY] {
        SqlSession::new(Arc::clone(&db)).execute(&format!(
            "INSERT INTO lists (space, id, name) \
             SELECT {space}, n - 1, 'List ' || CAST(n AS VARCHAR) FROM generate_series(1, {lists}) AS s (n)"
        ))?;
    }
    let mut queries = LIVE_QUERIES.map(|(_, sql)| (sql, 2)).to_vec();
    queries.push((HOSTILE_QUERY, 3));
    let queries = statements(&queries);
    let indexes = [Index::new("tasks", &["space", "list"])];
    let package = Package {
        live: &queries,
        indexes: &indexes,
        ..Package::default()
    };
    let app = store.install(APP, &live_grant(), package)?;
    while store.housekeeping().indexes_created == 0 || !store.is_quiet() {
        std::thread::sleep(Duration::from_millis(10));
    }
    // For new plans.
    db.checkpoint()?;
    sync_disk()?;
    if only_bulk {
        drop(app);
        return bulk(setup, &store, &db, &queries);
    }
    open_live(setup, &app, &db)?;
    drop(app);
    view_memory(&store, &db, &queries)
}

fn live_grant() -> Grant {
    let mut grant = grant(true);
    grant.tables.push(TableGrant {
        table: "lists".into(),
        read: ["space", "id", "name"].map(String::from).to_vec(),
        ..TableGrant::default()
    });
    grant
}

/// How often each row is there.
#[derive(Debug, Default, PartialEq)]
struct Rows(BTreeMap<String, i64>);

impl Rows {
    fn add(&mut self, batch: &ExecBatch) -> Result<()> {
        let mut rows = Vec::new();
        batch.append_rows(&mut rows)?;
        for (at, row) in rows.iter().enumerate() {
            let weight = batch
                .weights
                .as_ref()
                .map_or(1, |weights| weights.value(at));
            let count = self.0.entry(format!("{row:?}")).or_default();
            *count += weight;
        }
        self.0.retain(|_, count| *count != 0);
        Ok(())
    }

    fn of(session: &SqlSession, sql: &str, params: &[fdb::Value]) -> Result<Self> {
        let mut found = Self::default();
        let prepared = session.prepare(sql)?;
        let mut stream = session.execute_prepared_stream(&prepared, params)?;
        while let Some(batch) = stream.next_batch() {
            found.add(&batch?)?;
        }
        Ok(found)
    }
}

/// Open each kind of query with 500 different lists, as the store does it and through the store.
fn open_live(setup: &Setup, app: &App, db: &Arc<Database>) -> Result<()> {
    const COUNT: u64 = 500;
    let lists = setup.rows / LIVE;
    let list = |n: u64| n * 7_919 % lists;
    let sender = Sender::new(app);
    let mut session = SqlSession::new(Arc::clone(db));
    session.set_user(Some(&format!("app_{}", APP.0)))?;
    for (name, sql) in &LIVE_QUERIES[..5] {
        let (mut created, mut read) = (Vec::new(), Vec::new());
        for n in 0..COUNT {
            let params = [HOME, list(n)].map(fdb::Value::UInt64);
            let options = InMemoryViewOptions::default();
            let begin = Instant::now();
            session.create_in_memory_view_params("opened", sql, &params, options)?;
            created.push(begin.elapsed());
            let begin = Instant::now();
            let (mut reader, mut rows) = session.open_view_cdc_reader_with_snapshot("opened")?;
            let mut batches = Vec::new();
            while let Some(batch) = rows.next_batch()? {
                batches.push(batch);
            }
            read.push(begin.elapsed());
            if n % 25 == 0 {
                let mut seen = Rows::default();
                batches.iter().try_for_each(|batch| seen.add(batch))?;
                // The index cannot be used for this one, so it reads all rows of the space.
                let scan = sql.replace("list = $2", "list + 0 = $2");
                let check = |seen: &Rows, sql| -> Result<()> {
                    match *seen == Rows::of(&session, sql, &params)? {
                        true => Ok(()),
                        false => Err(format!("{name}, list {}: other rows", list(n)).into()),
                    }
                };
                check(&seen, if n < 50 { &scan } else { sql })?;
                // The first rows of the list, which `LIMIT` shows too.
                for row in 0..3 {
                    sender.save(vec![vote(HOME, list(n) + row * lists)])?;
                }
                while let Some(mut change) = reader.next_batch()? {
                    while let Some(batch) = change.rows.next_batch()? {
                        seen.add(&batch)?;
                    }
                }
                check(&seen, if n < 50 { &scan } else { sql })?;
            }
            drop((reader, rows));
            db.drop_view("opened")?;
        }
        println!("open a {name}: create {}", show(created));
        println!("  read its rows: {}", show(read));
    }
    let live = Live::open(app)?;
    for (no, (name, _)) in LIVE_QUERIES.iter().enumerate() {
        let mut times = Vec::new();
        for n in 0..COUNT {
            let begin = Instant::now();
            let id = live.group.add(no, &[number(HOME), number(list(n + COUNT))]);
            let id = id.map_err(|answer| format!("{answer:?}"))?;
            live.until_open(1)?;
            times.push(begin.elapsed());
            live.group.remove(id);
        }
        println!("open a {name} through the store: {}", show(times));
    }
    Ok(())
}

/// A group of live queries, and a message whenever there is something to take.
struct Live {
    group: Group,
    changed: Receiver<()>,
}

impl Live {
    fn open(app: &App) -> Result<Self> {
        let (sender, changed) = channel();
        let group = app.open_group(move || {
            let _ = sender.send(());
        });
        let group = group.map_err(|answer| format!("{answer:?}"))?;
        Ok(Self { group, changed })
    }

    /// Take until so many snapshots have come.
    fn until_open(&self, mut count: usize) -> Result<()> {
        while count > 0 {
            self.changed.recv_timeout(Duration::from_secs(10))?;
            let (snapshots, ended) = self.take()?;
            if let Some(answer) = ended.first() {
                return Err(format!("the query has ended: {answer}").into());
            }
            count = count.saturating_sub(snapshots);
        }
        Ok(())
    }

    /// Returns the number of snapshots, and why queries have ended.
    fn take(&self) -> Result<(usize, Vec<String>)> {
        let bundle = self.group.take().map_err(|answer| format!("{answer:?}"))?;
        let (mut snapshots, mut ended) = (0, Vec::new());
        for part in bundle.parts {
            match part.change {
                Shown::Snapshot(_) => snapshots += 1,
                Shown::Delta(_) => {}
                Shown::Ended(answer) => ended.push(format!("{answer:?}")),
            }
        }
        Ok((snapshots, ended))
    }
}

/// Those that every usual app has. The first join keeps all lists of the space.
const USUAL: [usize; 5] = [0, 2, 3, 4, 5];

/// An app with 20 live queries, four of each kind.
fn twenty(store: &Store, id: u64, queries: &[Query], kinds: &[usize]) -> Result<(App, Live)> {
    let id = AppId(id);
    let package = Package {
        live: queries,
        ..Package::default()
    };
    let app = match store.grant_of(id)? {
        None => store.install(id, &live_grant(), package)?,
        Some(_) => store.open_app(id, package)?,
    };
    let live = Live::open(&app)?;
    for n in 0..20 {
        let added = (live.group).add(kinds[n % kinds.len()], &[number(HOME), number(n as u64)]);
        added.map_err(|answer| format!("{answer:?}"))?;
        live.until_open(1)?;
    }
    Ok((app, live))
}

/// The memory for views of apps with 20 live queries each, during 500 changes that all of them see.
/// Hidden apps do not take these.
fn view_memory(store: &Store, db: &Arc<Database>, queries: &[Query]) -> Result<()> {
    let resident = || -> Result<u64> {
        let text = std::fs::read_to_string("/proc/self/statm")?;
        let pages: u64 = text.split(' ').nth(1).ok_or("no size")?.parse()?;
        Ok(pages * 4_096 / 1_000_000)
    };
    for (count, visible) in [(1, true), (1, false), (16, true), (16, false), (32, false)] {
        let evictions = db.stats().in_memory_views.evictions;
        let before = resident()?;
        let apps = (0..count).map(|no| twenty(store, 100 + no, queries, &USUAL));
        let apps: Vec<_> = apps.collect::<Result<_>>()?;
        let sender = Sender::new(&apps[0].0);
        let mut largest = db.stats().in_memory_views;
        for n in 0..500 {
            sender.save(vec![vote(HOME, n % 20)])?;
            for (_, live) in apps.iter().filter(|_| visible) {
                let (_, ended) = live.take()?;
                if !ended.is_empty() {
                    return Err(format!("queries have ended: {ended:?}").into());
                }
            }
            let now = db.stats().in_memory_views;
            if now.claimed_bytes > largest.claimed_bytes {
                largest = now;
            }
        }
        println!(
            "{count} apps, visible: {visible}: {} views, all {:.1} MB, the largest app {:.1} MB, \
             {} given up. The process has {before} and then {} MB",
            largest.views,
            largest.claimed_bytes as f64 / 1e6,
            largest.fullest_user_pool_bytes as f64 / 1e6,
            largest.evictions - evictions,
            resident()?,
        );
        drop(apps);
        wait_for_views(db, 0)?;
    }
    // Only joins that keep all lists, until there is no memory for more.
    let mut apps = Vec::new();
    let refused = loop {
        match twenty(store, 100 + apps.len() as u64, queries, &[1]) {
            Ok(app) if apps.len() < 32 => apps.push(app),
            Ok(_) => break "nothing".into(),
            Err(err) => break err.to_string(),
        }
    };
    let now = db.stats().in_memory_views;
    println!(
        "20 joins with all lists each: {} apps, all {:.1} MB, the largest app {:.1} MB, then: {refused}",
        apps.len(),
        now.claimed_bytes as f64 / 1e6,
        now.fullest_user_pool_bytes as f64 / 1e6,
    );
    drop(apps);
    wait_for_views(db, 0)
}

fn wait_for_views(db: &Database, count: usize) -> Result<()> {
    let end = Instant::now() + Duration::from_secs(10);
    while db.stats().in_memory_views.views != count {
        if Instant::now() > end {
            return Err("there are other views".into());
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    Ok(())
}

/// An app writes 50 rows per second while changes of others are committed, without and with an app
/// whose views need too much time. A third app has 20 usual live queries, which must stay.
fn bulk(setup: &Setup, store: &Store, db: &Arc<Database>, queries: &[Query]) -> Result<()> {
    const ROWS: u64 = 5_000;
    let writing = store.install(OTHER, &grant(true), &[])?;
    let sender = Sender::new(&writing);
    let shared = Arc::new(FdbStore::open_unsynced(
        Arc::clone(db),
        setup.schema.tables().clone(),
    )?);
    // The rows of the first 50 lists, which the queries show.
    let lists = setup.rows / LIVE;
    let mut rows = Vec::new();
    for n in 0..ROWS {
        let key = Key(vec![number(HOME), number(n % 50 + n / 50 * lists)]);
        let row = shared.space(HOME).get(tables::TASKS, &key)?;
        rows.push((key, row.ok_or("no such row")?));
    }
    let mut usual = None;
    let cases = [
        (false, false, 1),
        (false, false, 5_000),
        (true, false, 1),
        (true, false, 5_000),
        (true, true, 1),
        (true, true, 5_000),
    ];
    for (live, hostile, count) in cases {
        if live && usual.is_none() {
            usual = Some(twenty(store, 100, queries, &USUAL)?);
        }
        let attack = hostile
            .then(|| -> Result<_> {
                let package = Package {
                    live: queries,
                    ..Package::default()
                };
                let id = AppId(200);
                let app = match store.grant_of(id)? {
                    None => store.install(id, &live_grant(), package)?,
                    Some(_) => store.open_app(id, package)?,
                };
                let live = Live::open(&app)?;
                // The most that can still be opened.
                let (mut open, mut lists) = (0, 50_000);
                while open < 20 && lists > 10 {
                    let params = [HOME, open, lists].map(number);
                    let id = live.group.add(LIVE_QUERIES.len(), &params);
                    let id = id.map_err(|answer| format!("{answer:?}"))?;
                    if live.until_open(1).is_ok() {
                        open += 1;
                    } else {
                        live.group.remove(id);
                        lists = lists * 3 / 4;
                    }
                }
                println!("{open} hostile queries with {lists} lists or more");
                Ok((app, live))
            })
            .transpose()?;
        let evictions = db.stats().in_memory_views.evictions;
        let commits = Mutex::new(Vec::new());
        let stop = AtomicBool::new(false);
        let times = std::thread::scope(|scope| -> Result<_> {
            let (commits, stop, shared, rows) = (&commits, &stop, &shared, &mut rows);
            let others = scope.spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    let mut difference = Vec::new();
                    for (key, row) in rows.iter_mut().take(count) {
                        let old = row.clone();
                        if let Value::Int64(votes) = &mut row[5] {
                            *votes += 1;
                        }
                        difference.push(RowChange {
                            table: tables::TASKS,
                            key: key.clone(),
                            old: Some(old),
                            new: Some(row.clone()),
                        });
                    }
                    let records = Records {
                        origin: Origin::Others,
                        ..Records::default()
                    };
                    // On the thread that also writes for apps.
                    let shared = Arc::clone(shared);
                    let took = store.run_unlimited(Box::new(move |_| {
                        let begin = Instant::now();
                        let written = shared.space(HOME).write(&difference, &records);
                        written.map(|()| begin.elapsed())
                    }));
                    match took {
                        Some(Ok(took)) => commits.lock().unwrap().push(took),
                        other => panic!("{other:?}"),
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
            });
            let end = Instant::now() + Duration::from_secs(10);
            let votes = |n| vec![vote(AWAY, setup.any(AWAY, n))];
            let times = write_until(store, &sender, MODEST_PAUSE, votes, || Instant::now() > end);
            stop.store(true, Ordering::Relaxed);
            others.join().map_err(|_| "a commit of others has failed")?;
            times
        })?;
        println!(
            "commits of others with {count} rows, usual live queries: {live}, hostile app: {hostile}"
        );
        println!("  writes of an app: {}", show(times));
        let commits = commits.into_inner()?;
        println!(
            "  first ones of others: {:.1?}",
            &commits[..commits.len().min(3)]
        );
        println!("  all of others: {}", show(commits));
        let ended = match &usual {
            Some((_, live)) => live.take()?.1,
            None => Vec::new(),
        };
        let evicted = db.stats().in_memory_views.evictions - evictions;
        println!("  {evicted} views given up, queries of the usual app that ended: {ended:?}");
        if !ended.is_empty() {
            return Err("usual queries have ended".into());
        }
        if let Some((_, live)) = &attack {
            println!(
                "  queries of the hostile app that ended: {:?}",
                live.take()?.1
            );
        }
    }
    Ok(())
}

fn main() -> Result<()> {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let rows = arguments.get(1).map_or(Ok(100_000), |text| text.parse())?;
    let number = |at: usize, default| arguments.get(at).map_or(Ok(default), |text| text.parse());
    // Only for `change` and `queries`. With 0 changes, `live` does without a disk sync.
    let (count, threads) = (
        number(2, 3_000)?,
        number(3, Settings::default().query_threads as u64)?,
    );
    let threads = threads as usize;
    let setup = &Setup::new(rows)?;
    match arguments.first().map(String::as_str) {
        Some("load") => setup.loaded().map(|_| ()),
        Some("change") => change(setup, false, count, threads),
        Some("queries") => change(setup, true, count, threads),
        Some("index") => index(setup),
        Some("clean") => clean(setup),
        Some("move") => move_rows(setup),
        Some("rights") => rights(setup),
        Some("large") => large(setup),
        Some("long") => long(setup),
        Some("hostile") => hostile(setup),
        Some("log") => log(setup),
        Some("live") => live(setup, count != 0, false),
        Some("bulk") => live(setup, true, true),
        _ => Err(
            "which one? load, change, queries, index, clean, move, rights, large, long, \
             hostile, log, live or bulk"
                .into(),
        ),
    }
}
