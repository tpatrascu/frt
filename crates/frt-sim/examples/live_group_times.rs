//! Live queries across a process boundary, including the time waiting for the disk.
//!
//! TMPDIR=/var/tmp cargo run --locked --release -p frt-sim --example live_group_times -- MODE ROWS [SAMPLES]
//! MODE is open, change, writer, memory, rest, totals or burst. Use an otherwise idle machine.
//! With rest, the apps take nothing until the store has dropped their views.
//! The queries choose their page with a range of IDs. With `-by-list` after the mode, they choose the
//! same rows with `list = $2`, so that fdb can skip the views that a commit does not concern.
//! The parent owns the store. A child receives the real channels for every app. No control
//! messages are exchanged during a timed operation.

use std::collections::BTreeMap;
use std::io::{BufRead, Write};
use std::os::fd::{AsFd, AsRawFd};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use fdb::SqlSession;
use frt_ipc::{AppLoop, BatchId, ChannelPair, FrameHeader, RecvOutcome, Socket};
use frt_store::answer::Answer;
use frt_store::app::{Package, Query};
use frt_store::batch::{BatchStep, ChangeBatch, RowStep, Submitted};
use frt_store::bundle::{Change, LiveId};
use frt_store::client::{Connection, Host, LiveGroup, connect};
use frt_store::grant::{AppId, Grant, Limits, TableGrant};
use frt_store::index::Index;
use frt_store::limits::Rate;
use frt_store::own::{Identity, Person, Role};
use frt_store::schema::StoreSchema;
use frt_store::store::{Settings, Store};
use frt_sync::change::Op;
use frt_sync::crypto::DeviceKey;
use frt_sync::schema::ColumnType;
use frt_sync::tx_fdb::Defaults;
use frt_sync::value::Value;

mod measure;
#[path = "../src/tables.rs"]
#[allow(dead_code)]
mod tables;
use measure::{Result, TempDir, part, sync_disk};

const PAGE: u64 = 200;
const QUERIES: [&str; 5] = [
    "SELECT id, title, votes FROM tasks WHERE space = $1 AND id BETWEEN $2 AND $3",
    "SELECT count(*) AS n, sum(votes) AS votes FROM tasks WHERE space = $1 AND id BETWEEN $2 AND $3",
    "SELECT t.id, t.votes, l.name FROM tasks t JOIN lists l ON t.space = l.space AND t.list = l.id WHERE t.space = $1 AND t.id BETWEEN $2 AND $3 AND l.space = $1 AND l.id = $4",
    "SELECT DISTINCT done, votes FROM tasks WHERE space = $1 AND id BETWEEN $2 AND $3",
    "SELECT id, votes FROM tasks WHERE space = $1 AND id BETWEEN $2 AND $3 ORDER BY id LIMIT 20",
];

/// The same rows, because page N is list N.
const BY_LIST: [&str; 5] = [
    "SELECT id, title, votes FROM tasks WHERE space = $1 AND list = $2",
    "SELECT count(*) AS n, sum(votes) AS votes FROM tasks WHERE space = $1 AND list = $2",
    "SELECT t.id, t.votes, l.name FROM tasks t JOIN lists l ON t.space = l.space AND t.list = l.id WHERE t.space = $1 AND t.list = $2 AND l.space = $1 AND l.id = $2",
    "SELECT DISTINCT done, votes FROM tasks WHERE space = $1 AND list = $2",
    "SELECT id, votes FROM tasks WHERE space = $1 AND list = $2 ORDER BY id LIMIT 20",
];

/// The mode without `-by-list`, and whether it was there.
fn split(mode: &str) -> (&str, bool) {
    match mode.strip_suffix("-by-list") {
        Some(mode) => (mode, true),
        None => (mode, false),
    }
}

const REST: Duration = Duration::from_millis(500);

fn grant(rests: bool) -> Grant {
    let mut limits = Limits::default();
    if rests {
        limits.unread_ms = REST.as_millis() as u64;
    }
    let names = ["space", "id", "list", "title", "done", "votes"].map(String::from);
    Grant {
        spaces: Some(vec![1]),
        tables: vec![
            TableGrant {
                table: "tasks".into(),
                read: names.to_vec(),
                update: vec!["votes".into()],
                ..TableGrant::default()
            },
            TableGrant {
                table: "lists".into(),
                read: ["space", "id", "name"].map(String::from).to_vec(),
                ..TableGrant::default()
            },
        ],
        limits,
    }
}

fn report(label: &str, mut times: Vec<Duration>) {
    times.sort_unstable();
    let [p50, p95, p99, max] = [50, 95, 99, 100].map(|p| part(&times, p));
    eprintln!(
        "{label} ({} samples) p50 {p50:.2?}, p95 {p95:.2?}, p99 {p99:.2?}, max {max:.2?}",
        times.len()
    );
}

fn run(mode: &str, rows: u64, samples: usize) -> Result<()> {
    let dir = TempDir::new("live")?;
    let schema = tables::schema().with_row_limit(1 << 20);
    measure::load(&dir.0, &schema, rows, |n| {
        use fdb::Value::*;
        vec![
            UInt64(1),
            UInt64(n),
            UInt64(n / PAGE),
            VarChar(format!("Buy something for the garden {n}")),
            Bool(false),
            Int64(0),
            Null,
        ]
    })?;
    let me = Identity {
        device: DeviceKey::from_u64_id(1),
        person: Person(1),
    };
    let settings = Settings {
        batch_rate: Rate {
            per_second: 1_000_000,
            burst: 1_000_000,
        },
        app_bytes: u64::MAX,
        ..Settings::default()
    };
    let store = Store::open(
        &dir.0,
        StoreSchema::new(schema, Defaults::new())?,
        me,
        settings,
    )?;
    store.create_space(1, me.device)?;
    store.set_role(1, me.person, Some(Role::Owner))?;
    let db = store.run_unlimited(Box::new(Arc::clone)).ok_or("closed")?;
    SqlSession::new(Arc::clone(&db)).execute(&format!(
        "INSERT INTO lists (space,id,name) SELECT 1,n-1,'List ' || CAST(n AS VARCHAR) FROM generate_series(1,{}) AS s(n)",rows/PAGE
    ))?;
    let (kind, by_list) = split(mode);
    let count = |i| if by_list { 2 } else { 3 + usize::from(i == 2) };
    let live: Vec<_> = (if by_list { BY_LIST } else { QUERIES })
        .iter()
        .enumerate()
        .map(|(i, sql)| Query::new(sql, &vec![ColumnType::UInt64; count(i)]))
        .collect();
    let indexes = [Index {
        table: "tasks".into(),
        columns: vec!["space".into(), "list".into()],
    }];
    let statements = [Query::new(
        "UPDATE tasks SET votes = votes + 1 WHERE space = 1 AND id BETWEEN 0 AND 1999",
        &[],
    )];
    let package = Package {
        live: &live,
        statements: &statements,
        indexes: if by_list { &indexes } else { &[] },
        ..Package::default()
    };
    let cases: &[(usize, usize)] = match kind {
        "open" | "burst" => &[(1, 1)],
        "change" => &[(1, 1), (1, 100), (1, 20), (6, 1)],
        "writer" => &[(1, 0), (1, 10), (1, 100), (3, 100)],
        "memory" => &[(1, 20), (1, 0), (16, 20), (16, 0)],
        "rest" => &[(1, 0), (16, 0)],
        "totals" => &[(1, 1), (1, 10), (1, 100)],
        _ => return Err("expected open, change, writer, memory, rest, totals or burst".into()),
    };
    let apps = (1..=cases.iter().map(|c| c.0).max().unwrap())
        .map(|id| {
            store
                .install(AppId(id as u64), &grant(kind == "rest"), package)
                .map(Arc::new)
        })
        .collect::<std::result::Result<Vec<_>, _>>()?;
    // The store creates the index while nobody writes.
    let start = Instant::now();
    while by_list && store.housekeeping().indexes_created == 0 {
        if start.elapsed() > Duration::from_secs(120) {
            return Err("no index".into());
        }
        thread::sleep(Duration::from_millis(10));
    }
    db.checkpoint()?;
    sync_disk()?;
    let mut probe = std::fs::File::create(dir.0.join("probe"))?;
    let mut times = Vec::new();
    for _ in 0..100 {
        let start = Instant::now();
        probe.write_all(&[0; 4096])?;
        probe.sync_data()?;
        times.push(start.elapsed());
    }
    report("disk", times);
    let host = Host::start()?;
    for (session, &(count, n)) in cases.iter().enumerate() {
        let (control, child) = ChannelPair::service_to_app()?;
        let mut process = Command::new(std::env::current_exe()?)
            .args([
                "app",
                mode,
                &rows.to_string(),
                &samples.to_string(),
                &count.to_string(),
                &n.to_string(),
                &(session + 1).to_string(),
            ])
            .stdin(Stdio::from(child.into_owned_fd()))
            .stdout(Stdio::piped())
            .spawn()?;
        for app in &apps[..count] {
            let sockets = host.sockets(app)?;
            let fds = sockets.each_ref().map(AsRawFd::as_raw_fd);
            control
                .send_frame(FrameHeader::event(1, 2), &[], &fds)
                .map_err(|e| format!("{e:?}"))?;
        }
        let evictions = db.stats().in_memory_views.evictions;
        for line in std::io::BufReader::new(process.stdout.take().unwrap()).lines() {
            let line = line?;
            let stats = db.stats().in_memory_views;
            if line == "resting" {
                assert_eq!(stats.views, 0);
            }
            let status = std::fs::read_to_string("/proc/self/status")?;
            let rss = status
                .lines()
                .find(|line| line.starts_with("VmRSS:"))
                .ok_or("no RSS")?;
            eprintln!(
                "{} {rss}, {} views, {} B claimed, largest app {} B",
                line, stats.views, stats.claimed_bytes, stats.fullest_user_pool_bytes
            );
            control
                .send_frame(FrameHeader::event(2, 0), &[], &[])
                .map_err(|e| format!("{e:?}"))?;
        }
        if !process.wait()?.success() {
            return Err("app failed".into());
        }
        assert_eq!(db.stats().in_memory_views.evictions, evictions);
        let start = Instant::now();
        while host.count() != 0 || !db.list_views().is_empty() {
            if start.elapsed() > Duration::from_secs(30) {
                return Err("channels or views left over".into());
            }
            thread::sleep(Duration::from_millis(1));
        }
    }
    assert_eq!(store.writer_races(), (0, 0));
    Ok(())
}

fn receive(control: &Socket) -> Result<frt_ipc::ReceivedFrame> {
    let start = Instant::now();
    loop {
        match control.recv_frame().map_err(|e| format!("{e:?}"))? {
            RecvOutcome::Frame(frame) => return Ok(frame),
            RecvOutcome::WouldBlock if start.elapsed() < Duration::from_secs(30) => {
                thread::sleep(Duration::from_millis(1))
            }
            _ => return Err("store did not answer".into()),
        }
    }
}

fn refused(a: Answer) -> String {
    format!("{a:?}")
}

#[derive(Clone, Copy)]
enum Expect {
    Open(LiveId),
    Changes,
    // A bulk update or a hidden app can exceed the limit for pending changes.
    CatchUp,
}

struct Client {
    db: Connection,
    group: LiveGroup,
    held: Vec<BatchId>,
    told: usize,
    resets: usize,
    queries: BTreeMap<LiveId, usize>,
    by_list: bool,
}

fn params(by_list: bool, query: usize, page: u64) -> Vec<Value> {
    if by_list {
        return [1, page].map(Value::UInt64).to_vec();
    }
    let mut values = [1, page * PAGE, (page + 1) * PAGE - 1]
        .map(Value::UInt64)
        .to_vec();
    if query == 2 {
        values.push(Value::UInt64(page));
    }
    values
}

impl Client {
    fn new(control: &Socket, driver: &AppLoop, by_list: bool) -> Result<Self> {
        let mut frame = receive(control)?;
        let mut socket =
            |at| Socket::from_owned_fd(frame.handles.take(at).expect("channel"), false);
        let (db, group) = connect(driver, [socket(0)?, socket(1)?]);
        Ok(Self {
            db,
            group,
            held: Vec::new(),
            told: 0,
            resets: 0,
            queries: BTreeMap::new(),
            by_list,
        })
    }

    fn wait(&self) -> Result<()> {
        let begin = Instant::now();
        while self.group.told() == self.told {
            let left = Duration::from_secs(10)
                .checked_sub(begin.elapsed())
                .ok_or("missing Changed")?;
            thread::park_timeout(left);
        }
        Ok(())
    }

    fn take(&mut self, expect: Expect) -> Result<u64> {
        let bundle = self.group.take(&self.held).map_err(refused)?;
        self.held.clear();
        self.told = self.group.told();
        if matches!(expect, Expect::Open(..)) {
            assert_eq!(bundle.parts.len(), 1);
        }
        for part in bundle.parts {
            match part.change {
                Change::Snapshot(rows) => {
                    match expect {
                        Expect::Open(id) => assert_eq!(id, part.live),
                        Expect::CatchUp => self.resets += 1,
                        Expect::Changes => return Err("unexpected snapshot".into()),
                    }
                    let query = self.queries[&part.live];
                    let count: usize = rows.iter().map(|r| r.batch.num_rows()).sum();
                    match query {
                        1 => assert_eq!(count, 1),
                        3 => assert!(count > 0),
                        4 => assert_eq!(count, 20),
                        _ => assert_eq!(count, PAGE as usize),
                    }
                    self.held.extend(rows.iter().map(|r| r.id));
                }
                Change::Delta(batch) if !matches!(expect, Expect::Open(..)) => {
                    self.held.push(batch.id)
                }
                other => return Err(format!("unexpected part {other:?}").into()),
            }
        }
        Ok(bundle.version)
    }

    fn open(&mut self, query: usize, page: u64) -> Result<LiveId> {
        let id = self
            .group
            .add(query, &params(self.by_list, query, page))
            .map_err(refused)?;
        self.queries.insert(id, query);
        self.wait()?;
        self.take(Expect::Open(id))?;
        Ok(id)
    }

    fn submit(&self, session: u64, no: u64, bulk: bool, id: u64) -> Result<u64> {
        let step = if bulk {
            BatchStep::Sql {
                statement: 0,
                params: vec![],
            }
        } else {
            BatchStep::Row(RowStep {
                table: "tasks".into(),
                op: Op::Update,
                key: vec![Value::UInt64(1), Value::UInt64(id)],
                set: vec![],
                add: vec![("votes".into(), 1)],
                expect: vec![],
            })
        };
        match self
            .db
            .submit(session, no, ChangeBatch { steps: vec![step] })
            .map_err(refused)?
        {
            Submitted::Committed { version } => Ok(version),
            other => Err(format!("write failed {other:?}").into()),
        }
    }
}

fn opening(app: &mut Client, pages: u64, samples: usize) -> Result<()> {
    for (query, label) in ["list", "total", "join"].iter().enumerate() {
        let mut opening = Vec::new();
        let mut scrolling = Vec::new();
        for n in 0..samples as u64 {
            let page = n * 7919 % pages;
            let start = Instant::now();
            let id = app.open(query, page)?;
            opening.push(start.elapsed());
            let start = Instant::now();
            app.group
                .change(id, &params(app.by_list, query, (page + 1) % pages))
                .map_err(refused)?;
            app.wait()?;
            app.take(Expect::Open(id))?;
            scrolling.push(start.elapsed());
            app.group.remove(id).map_err(refused)?;
            app.queries.remove(&id);
        }
        report(&format!("open {label}"), opening);
        report(&format!("scroll {label}"), scrolling);
    }
    Ok(())
}

fn burst(app: &mut Client, session: u64) -> Result<()> {
    let before = app.told;
    let start = Instant::now();
    let mut bundles = 0;
    let mut seen = 0;
    let mut last = 0;
    let mut frame = Duration::from_secs_f64(1. / 60.);
    for n in 1..=500 {
        last = app.submit(session, n, false, n % PAGE)?;
        if start.elapsed() >= frame && app.group.told() != app.told {
            seen = app.take(Expect::Changes)?;
            bundles += 1;
            frame = start.elapsed() + Duration::from_secs_f64(1. / 60.);
        }
    }
    let submitted = start.elapsed();
    if seen < last {
        app.wait()?;
        seen = app.take(Expect::Changes)?;
        bundles += 1;
    }
    assert!(seen >= last);
    let elapsed = start.elapsed();
    eprintln!(
        "500 commits in {submitted:.2?}, {} Changed, {bundles} bundles, current in {elapsed:.2?}, tail {:.2?}",
        app.told - before,
        elapsed - submitted
    );
    Ok(())
}

fn client(
    mode: &str,
    rows: u64,
    samples: usize,
    count: usize,
    n: usize,
    session: u64,
) -> Result<()> {
    let full = mode;
    let (mode, by_list) = split(mode);
    let control = Socket::from_owned_fd(std::io::stdin().as_fd().try_clone_to_owned()?, false)?;
    let owner = thread::current();
    let driver = AppLoop::spawn(move || owner.unpark())?;
    let mut apps = (0..count)
        .map(|_| Client::new(&control, &driver, by_list))
        .collect::<Result<Vec<_>>>()?;
    let measure = |label: &str| -> Result<()> {
        if matches!(mode, "memory" | "rest") {
            println!("{label}");
            receive(&control)?;
        }
        Ok(())
    };
    eprintln!("{full} {rows} rows, {count} apps, setting {n}");
    if mode == "open" {
        return opening(&mut apps[0], rows / PAGE, samples);
    }
    measure("before")?;
    for (at, app) in apps.iter_mut().enumerate() {
        let usual = matches!(mode, "memory" | "rest") || (mode == "change" && at > 0);
        for i in 0..if usual { 20 } else { n } {
            let query = if usual {
                i % 5
            } else {
                usize::from(mode == "totals" || (mode == "change" && n == 20))
            };
            let page = if usual { i / 5 } else { i };
            app.open(query, page as u64)?;
        }
    }
    measure("opened")?;
    if mode == "burst" {
        return burst(&mut apps[0], session);
    }
    let mut no = 0;
    let mut version = 0;
    let usual_rows = matches!(mode, "memory" | "rest");
    if mode == "rest" {
        // One row in each list, so that every app is told.
        for page in 0..4 {
            no += 1;
            apps[0].submit(session, no, false, page * PAGE)?;
        }
        thread::sleep(2 * REST);
        measure("resting")?;
    }
    for &bulk in if mode == "writer" {
        &[false, true][..]
    } else {
        &[false][..]
    } {
        let mut writes = Vec::new();
        let mut replies = Vec::new();
        // Replacing entire pages may also require fresh snapshots after every write.
        for i in 0..if bulk { samples.min(50) } else { samples } {
            no += 1;
            let id = if usual_rows {
                i as u64 % (4 * PAGE)
            } else {
                i as u64 % PAGE
            };
            let begin = Instant::now();
            version = apps[0].submit(session, no, bulk, id)?;
            writes.push(begin.elapsed());
            if n == 0 {
                continue;
            }
            for (at, app) in apps.iter_mut().enumerate() {
                if matches!(mode, "change" | "totals") && at == 0 {
                    app.wait()?;
                }
                let seen = app.take(if bulk {
                    Expect::CatchUp
                } else {
                    Expect::Changes
                })?;
                if at == 0 {
                    replies.push(begin.elapsed());
                }
                if seen < version || app.held.is_empty() {
                    return Err("missing change".into());
                }
            }
        }
        report(if bulk { "submit 2000" } else { "submit 1" }, writes);
        if bulk {
            let resets: usize = apps.iter().map(|app| app.resets).sum();
            eprintln!("{resets} replacement snapshots after bulk writes");
        }
        if matches!(mode, "change" | "totals") {
            report("submit to bundle", replies);
        }
    }
    measure("after writes")?;
    if usual_rows && n == 0 {
        let mut returns = Vec::new();
        for app in &mut apps {
            let begin = Instant::now();
            assert!(app.take(Expect::CatchUp)? >= version);
            returns.push(begin.elapsed());
            assert!(!app.held.is_empty());
        }
        let resets: usize = apps.iter().map(|app| app.resets).sum();
        eprintln!("{resets} replacement snapshots on return");
        report("return of an app", returns);
        measure("caught up")?;
    }
    Ok(())
}

fn main() -> Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    if let [app, mode, rows, samples, count, n, session] = args.as_slice()
        && app == "app"
    {
        return client(
            mode,
            rows.parse()?,
            samples.parse()?,
            count.parse()?,
            n.parse()?,
            session.parse()?,
        );
    }
    let mode = args.first().ok_or("expected MODE ROWS [SAMPLES]")?;
    let rows = args.get(1).ok_or("missing rows")?.parse()?;
    let samples = args.get(2).map(|s| s.parse()).transpose()?.unwrap_or(500);
    if rows < 100 * PAGE || rows % PAGE != 0 || samples == 0 {
        return Err("need at least 100 complete pages and one sample".into());
    }
    run(mode, rows, samples)
}
