//! How long synchronization takes, with real databases and commits that are safely on disk.
//!
//! ```text
//! cargo run --release -p frt-sim --example times -- receive|absent|offline|five-rows|bytes|large|long-rows [ROWS] [CACHE_MIB,...]
//! ```
//!
//! Only `receive` uses more than one size of the cache.
//!
//! The numbers say something only on an idle computer. The databases are in `TMPDIR`, so that must
//! not be in memory.

use std::collections::VecDeque;
use std::error::Error;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

use frt_sync::apply::Outcome;
use frt_sync::change::{Change, Op, Step};
use frt_sync::exchange::{Outgoing, Session};
use frt_sync::message::{Entries, Have, Message};
use frt_sync::ordered::{Entry, Member};
use frt_sync::schema::{ColumnNo, ColumnType, MAX_CHANGE_ROW_BYTES, Schema};
use frt_sync::tx::{DeviceId, Limit, Tx};
use frt_sync::tx_fdb::FdbStore;
use frt_sync::value::{Key, Value};

use fdb::exec::batch::rows_to_record_batch;
use fdb::{Database, DbConfig, ExecBatch, IngestDelta, SqlSession};

#[path = "../src/crash_copy.rs"]
mod crash_copy;
#[path = "../src/tables.rs"]
#[allow(dead_code)]
mod tables;

use tables::{TASK_TITLE, TASKS};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

const SPACE: u64 = 1;
const HOME: DeviceId = DeviceId(1);
const DEVICE: DeviceId = DeviceId(2);
/// Its changes come from the home.
const OTHER: DeviceId = DeviceId(3);
const VOTES: ColumnNo = ColumnNo(5);
const NOTE: ColumnNo = ColumnNo(6);
/// So many rows are in the live view, spread evenly over the table. Only these are changed.
const LIVE: u64 = 100_000;

/// Messages as bytes, with the device that each is for.
type Encoded = Vec<(DeviceId, Vec<u8>)>;

struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Result<Self> {
        let name = format!("frt_times_{}_{name}", std::process::id());
        let path = std::env::temp_dir().join(name);
        std::fs::create_dir_all(&path)?;
        Ok(Self(path))
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct Setup {
    schema: Schema,
    rows: u64,
    /// The first one, except in [`receive`].
    caches_mib: Vec<usize>,
}

struct Device<'a> {
    store: FdbStore,
    setup: &'a Setup,
    id: DeviceId,
    dir: TempDir,
}

impl<'a> Device<'a> {
    /// A device whose rows exist already, with one live view.
    fn new(setup: &'a Setup, id: DeviceId, sync: bool) -> Result<Self> {
        let dir = setup.load(&id.0.to_string())?;
        Self::open(setup, id, dir, setup.caches_mib[0], sync)
    }

    fn open(
        setup: &'a Setup,
        id: DeviceId,
        dir: TempDir,
        cache_mib: usize,
        sync: bool,
    ) -> Result<Self> {
        let db = open(&dir.0, cache_mib, sync)?;
        let store = FdbStore::open_unsynced(Arc::clone(&db), setup.schema.clone())?;
        SqlSession::new(Arc::clone(&db)).execute(
            "CREATE MATERIALIZED VIEW live REFRESH SYNC IN MEMORY AS \
             SELECT space, id, title, votes FROM tasks WHERE done = false",
        )?;
        // The files were just written or copied. Without this, the first commits would wait until
        // the system has put gigabytes on the disk.
        if sync && !Command::new("sync").status()?.success() {
            return Err("sync has failed".into());
        }
        let device = Self {
            store,
            setup,
            id,
            dir,
        };
        device
            .member()
            .create(&mut device.store.space(SPACE), HOME)?;
        Ok(device)
    }

    fn member(&self) -> Member<'a> {
        Member {
            schema: &self.setup.schema,
            space: SPACE,
            device: self.id,
        }
    }

    fn local(&self, change: &Change) -> Result<Duration> {
        let begin = Instant::now();
        let outcome = (self.member()).local(&mut self.store.space(SPACE), change)?;
        let time = begin.elapsed();
        match outcome {
            Outcome::Applied(_) => Ok(time),
            Outcome::DoesNotApply(reason) => Err(format!("refused: {reason:?}").into()),
        }
    }

    /// From the bytes of a message to those of the answers.
    fn handle(
        &self,
        session: &mut Session,
        from: DeviceId,
        message: &[u8],
    ) -> Result<(Duration, Encoded)> {
        let begin = Instant::now();
        let message = Message::decode(&self.setup.schema, message)?;
        let answers = session.handle(&mut self.store.space(SPACE), from, &message)?;
        let answers = encoded(answers);
        Ok((begin.elapsed(), answers))
    }

    /// The message with entries that follow the log of this device, all of [`OTHER`].
    fn entries(&self, changes: Vec<Change>) -> Result<Vec<u8>> {
        let tx = self.store.space(SPACE);
        let meta = tx.meta()?.ok_or("no space")?;
        let seen = tx.seen()?.get(&OTHER).copied().unwrap_or(0);
        let entries = (seen + 1..).zip(changes).map(|(number, change)| Entry {
            device: OTHER,
            device_number: number,
            change,
        });
        Ok(Message::Entries(Entries {
            space: SPACE,
            first: meta.log_number + 1,
            before: meta.log_hash,
            entries: entries.collect(),
        })
        .encode())
    }

    /// The times are too good if fdb has given up the view.
    fn check_view(&self) -> Result<()> {
        match self.store.db().view_memory_stats("live")?.evicted_at {
            None => Ok(()),
            Some(at) => Err(format!("the view was given up: {at:?}").into()),
        }
    }

    fn files(&self) -> Result<u64> {
        self.store.db().checkpoint()?;
        size(&self.dir.0)
    }
}

fn open(path: &Path, cache_mib: usize, sync: bool) -> Result<Arc<Database>> {
    let mut config = DbConfig {
        sync_on_commit: sync,
        ..DbConfig::default()
    };
    config.buffer_pool_pages = cache_mib * 1024 * 1024 / config.page_size;
    Ok(Arc::new(Database::open(path, config)?))
}

fn size(path: &Path) -> Result<u64> {
    let mut sum = 0;
    for entry in std::fs::read_dir(path)? {
        let entry = entry?;
        let data = entry.metadata()?;
        sum += if data.is_dir() {
            size(&entry.path())?
        } else {
            data.len()
        };
    }
    Ok(sum)
}

fn encoded(messages: Vec<Outgoing>) -> Encoded {
    (messages.into_iter())
        .map(|outgoing| (outgoing.to, outgoing.message.encode()))
        .collect()
}

impl Setup {
    /// Files with all rows and without a space.
    fn load(&self, name: &str) -> Result<TempDir> {
        let dir = TempDir::new(name)?;
        let begin = Instant::now();
        let db = open(&dir.0, 256, false)?;
        FdbStore::open_unsynced(Arc::clone(&db), self.schema.clone())?;
        let mut from = 0;
        while from < self.rows {
            let to = (from + 50_000).min(self.rows);
            let rows: Vec<_> = (from..to).map(|id| task(id, self.stride())).collect();
            let target = db.ingest_target("tasks")?;
            let weights = vec![1; rows.len()];
            let batch = rows_to_record_batch(target.schema(), &rows)?;
            let rows = ExecBatch::with_weights(batch, weights.into())?;
            let mut txn = db.begin_owned_txn();
            txn.apply_zset(&[IngestDelta { target, rows }])?;
            txn.commit()?;
            from = to;
        }
        db.checkpoint()?;
        drop(db);
        if self.rows > LIVE {
            let (time, mb) = (begin.elapsed(), size(&dir.0)? / 1_000_000);
            println!("{} rows, {mb} MB, in {time:.1?}", self.rows);
        }
        Ok(dir)
    }

    /// One of so many rows is in the live view.
    fn stride(&self) -> u64 {
        (self.rows / LIVE).max(1)
    }

    /// The ID of a row in the live view. Neighbours are far apart, so that each is on another page.
    fn id(&self, row: u64) -> u64 {
        row * 7_919 % LIVE * self.stride()
    }

    fn change(&self, steps: Vec<Step>) -> Result<Change> {
        Ok(Change::new(&self.schema, steps)?)
    }

    fn step(&self, row: u64) -> Step {
        Step {
            table: TASKS,
            key: Key(vec![Value::UInt64(SPACE), Value::UInt64(self.id(row))]),
            op: Op::Update,
            set: vec![],
            add: vec![],
            expect: vec![],
        }
    }

    /// Add 1 to a counter.
    fn vote(&self, row: u64) -> Result<Change> {
        let add = vec![(VOTES, 1)];
        self.change(vec![Step {
            add,
            ..self.step(row)
        }])
    }

    /// Give a row another title. Works once for each row.
    fn rename(&self, row: u64) -> Result<Change> {
        self.change(vec![Step {
            set: vec![(TASK_TITLE, title(self.id(row), 1))],
            expect: vec![(TASK_TITLE, title(self.id(row), 0))],
            ..self.step(row)
        }])
    }

    fn insert(&self, id: u64) -> Result<Change> {
        let columns = (2..).map(ColumnNo);
        let set = columns.zip([
            Value::UInt64(id % 100),
            title(id, 0),
            Value::Bool(false),
            Value::Int64(0),
        ]);
        self.change(vec![Step {
            table: TASKS,
            key: Key(vec![Value::UInt64(SPACE), Value::UInt64(id)]),
            op: Op::Insert,
            set: set.collect(),
            add: vec![],
            expect: vec![],
        }])
    }

    fn note(&self, row: u64, text: &str) -> Step {
        Step {
            set: vec![(NOTE, Value::Text(text.into()))],
            ..self.step(row)
        }
    }
}

fn title(id: u64, round: u64) -> Value {
    Value::Text(format!("Buy something for the garden {id}, {round}"))
}

fn task(id: u64, stride: u64) -> Vec<fdb::Value> {
    use fdb::Value::{Bool, Int64, Null, UInt64, VarChar};

    let Value::Text(title) = title(id, 0) else {
        unreachable!("a title is a text")
    };
    vec![
        UInt64(SPACE),
        UInt64(id),
        UInt64(id % 100),
        VarChar(title),
        Bool(!id.is_multiple_of(stride)),
        Int64(0),
        Null,
    ]
}

/// The median, the time that 5 % exceed, and the longest.
fn middle(mut times: Vec<Duration>) -> String {
    times.sort();
    let at = |part: usize| times[(times.len() * part / 100).min(times.len() - 1)];
    format!(
        "{:.2?} (95 %: {:.2?}, longest: {:.2?})",
        at(50),
        at(95),
        at(100)
    )
}

/// Own changes that are undone and repeated around the entries of others.
fn receive(setup: &Setup) -> Result<()> {
    let loaded = setup.load("loaded")?;
    // The large table shows what the cache does. Its rows are not needed twice for that.
    let same_row = if setup.rows > LIVE {
        &[false][..]
    } else {
        &[false, true]
    };
    let cases =
        (setup.caches_mib.iter()).flat_map(|&cache| same_row.iter().map(move |&s| (cache, s)));
    for (cache_mib, same_row) in cases {
        let dir = TempDir::new("receive")?;
        crash_copy::crash_copy(&loaded.0, &dir.0);
        let device = Device::open(setup, DEVICE, dir, cache_mib, true)?;
        println!("cache of {cache_mib} MiB");
        let mut session = Session::new(device.member());
        session.connect(&device.store.space(SPACE), HOME)?;
        let mut own = 0;
        // The entries rename each row only once.
        let mut first = 0;
        for (wanted, new, rounds) in [
            (0, 1, 50),
            (0, 1_000, 5),
            (10, 1, 50),
            (100, 1, 50),
            (100, 1_000, 5),
            (1_000, 1, 25),
            (1_000, 1_000, 5),
        ] {
            let mut local = Vec::new();
            while own < wanted {
                let row = if same_row { 0 } else { own };
                local.push(device.local(&setup.vote(row)?)?);
                own += 1;
            }
            if local.len() >= 90 {
                println!("one own change behind up to {own}: {}", middle(local));
            }
            let mut times = Vec::new();
            for _ in 0..rounds {
                let mut time = Duration::ZERO;
                for part in 0..u64::div_ceil(new, 500) {
                    let rows = part * 500..new.min((part + 1) * 500);
                    let changes = rows
                        .map(|n| setup.rename(2_000 + first + n))
                        .collect::<Result<Vec<_>>>()?;
                    let message = device.entries(changes)?;
                    time += device.handle(&mut session, HOME, &message)?.0;
                }
                first += new;
                times.push(time);
            }
            let rows = if same_row {
                "one row"
            } else {
                "different rows"
            };
            println!("receive: {own} own, {rows}, {new} new: {}", middle(times));
        }
        device.check_view()?;
    }
    Ok(())
}

/// Two devices talk until nobody has anything more to say.
fn exchange(home: &Device, device: &Device) -> Result<()> {
    let mut sessions = [home, device].map(|side| Session::new(side.member()));
    let mut messages = VecDeque::new();
    let mut times = [Duration::ZERO; 2];
    let mut longest = Duration::ZERO;
    let (mut count, mut bytes) = (0, 0);
    let begin = Instant::now();
    for (side, partner, session) in [(home, DEVICE, 0), (device, HOME, 1)] {
        let sent = sessions[session].connect(&side.store.space(SPACE), partner)?;
        messages.extend(encoded(sent));
    }
    while let Some((to, message)) = messages.pop_front() {
        count += 1;
        bytes += message.len();
        let (no, side, from) = if to == HOME {
            (0, home, DEVICE)
        } else {
            (1, device, HOME)
        };
        let (time, answers) = side.handle(&mut sessions[no], from, &message)?;
        times[no] += time;
        if to == DEVICE {
            longest = longest.max(time);
        }
        messages.extend(answers);
    }
    println!(
        "  {:.1?}: home {:.1?}, device {:.1?} (longest message {:.1?}); {count} messages, {bytes} bytes",
        begin.elapsed(),
        times[0],
        times[1],
        longest
    );
    let metas = [home, device].map(|side| side.store.space(SPACE).meta());
    let [Ok(Some(home)), Ok(Some(device))] = metas else {
        return Err("no space".into());
    };
    if (home.log_number, home.log_hash, home.row_hash)
        != (device.log_number, device.log_hash, device.row_hash)
    {
        return Err("the devices are not equal".into());
    }
    Ok(())
}

/// A device returns after 10,000 entries.
fn absent(setup: &Setup) -> Result<()> {
    for own in [0, 100, 1_000] {
        let home = Device::new(setup, HOME, true)?;
        for part in 0..20 {
            let changes = (part * 500..(part + 1) * 500)
                .map(|n| setup.rename(2_000 + n))
                .collect::<Result<Vec<_>>>()?;
            let mut tx = home.store.space(SPACE);
            (home.member()).order(&mut tx, OTHER, part * 500 + 1, &changes)?;
        }
        let device = Device::new(setup, DEVICE, true)?;
        for n in 0..own {
            device.local(&setup.vote(n)?)?;
        }
        println!("absent: 10,000 entries, {own} own changes");
        exchange(&home, &device)?;
        device.check_view()?;
    }
    Ok(())
}

/// A device returns with many own changes.
fn offline(setup: &Setup) -> Result<()> {
    for own in [1_000, 10_000] {
        let home = Device::new(setup, HOME, true)?;
        let device = Device::new(setup, DEVICE, true)?;
        for n in 0..own {
            device.local(&setup.vote(n)?)?;
        }
        println!("offline: {own} own changes");
        let have = Message::Have(Have {
            space: SPACE,
            log_number: 0,
            log_hash: Default::default(),
            row_hash: Default::default(),
            seen: Default::default(),
        })
        .encode();
        let mut session = Session::new(device.member());
        let mut times = Vec::new();
        for _ in 0..5 {
            times.push(device.handle(&mut session, HOME, &have)?.0);
        }
        println!("  first message with own changes: {}", middle(times));
        exchange(&home, &device)?;
        device.check_view()?;
    }
    Ok(())
}

/// 100,000 changes to the same five rows, and as many to different ones to compare. Without waiting
/// for the disk, which takes equally long for all of them.
fn five_rows(setup: &Setup) -> Result<()> {
    for rows in [5, LIVE] {
        let home = Device::new(setup, HOME, false)?;
        let before = home.files()?;
        for part in 1..=5 {
            let begin = Instant::now();
            for n in 0..20_000 {
                home.local(&setup.vote((part * 20_000 + n) % rows)?)?;
            }
            let each = begin.elapsed() / 20_000;
            let changes = part * 20_000;
            let files = (home.files()? - before) / 1_000_000;
            println!("{rows} rows: {changes} changes, {each:.1?} each, files grew by {files} MB");
        }
        home.check_view()?;
    }
    Ok(())
}

/// Bytes per change in the messages, the outbox, the log and the files.
fn bytes(setup: &Setup) -> Result<()> {
    type Make = fn(&Setup, u64) -> Result<Change>;
    let kinds: [(&str, Make); 3] = [
        ("add to a counter", |setup, n| setup.vote(n)),
        ("new title", |setup, n| setup.rename(n)),
        ("new task", |setup, n| setup.insert(setup.rows + n)),
    ];
    const COUNT: u64 = 10_000;
    for (name, make) in kinds {
        for id in [HOME, DEVICE] {
            let device = Device::new(setup, id, false)?;
            let before = device.files()?;
            for n in 0..COUNT {
                device.local(&make(setup, n)?)?;
            }
            let files = (device.files()? - before) / COUNT;
            if id == HOME {
                let entries = device.store.space(SPACE).log(1, Limit::NONE)?;
                let sum: usize = entries.iter().map(|entry| entry.change.encoded_len()).sum();
                let change = sum as u64 / COUNT;
                println!("bytes: {name}: change {change}, files with the log {files}");
            } else {
                let db = device.store.db();
                let mut rows = Vec::new();
                let txn = db.begin_owned_txn();
                for batch in txn.scan_all_arrow(db.table_id("frt_outbox")?, None)? {
                    ExecBatch::new(batch.into_record_batch()).append_rows(&mut rows)?;
                }
                txn.finish_readonly()?;
                let effects = rows.iter().map(|row| match &row[3] {
                    fdb::Value::VarBytes(effect) => effect.len() as u64,
                    _ => 0,
                });
                let effect = effects.sum::<u64>() / COUNT;
                println!("  effect {effect}, files with the outbox {files}");
            }
        }
    }
    Ok(())
}

/// The largest changes that are allowed.
fn large(setup: &Setup) -> Result<()> {
    let text = "x".repeat(2_000);
    let steps = (0..10_000).map(|n| Step {
        add: vec![(VOTES, 1)],
        ..setup.step(n)
    });
    let notes = (0..1_900).map(|n| setup.note(n, &text));
    for (name, change) in [
        ("10,000 steps", setup.change(steps.collect())?),
        ("1,900 long texts", setup.change(notes.collect())?),
    ] {
        let device = Device::new(setup, DEVICE, true)?;
        let mut session = Session::new(device.member());
        let message = device.entries(vec![change.clone()])?;
        let bytes = message.len();
        let (time, _) = device.handle(&mut session, HOME, &message)?;
        println!("large: {name}, {bytes} bytes: receive {time:.1?}");
        let time = device.local(&change)?;
        let message = device.entries(vec![setup.rename(50_000)?])?;
        let (again, _) = device.handle(&mut session, HOME, &message)?;
        println!("  own change {time:.1?}, an entry around it {again:.1?}");
        device.check_view()?;
    }
    Ok(())
}

/// One short change to rows with long texts. Its own size says nothing about the memory it takes.
fn long_rows(setup: &Setup) -> Result<()> {
    const TEXT: usize = 500_000;
    let mut tables: Vec<_> = setup
        .schema
        .tables()
        .map(|(_, table)| table.clone())
        .collect();
    let note = &mut tables[usize::from(TASKS.0)].columns[usize::from(NOTE.0)];
    note.ty = ColumnType::Text {
        max_bytes: TEXT as u32,
    };
    let unique = setup.schema.unique().map(|(_, index)| index.clone());
    let setup = &Setup {
        schema: Schema::new(tables, unique.collect())?,
        rows: setup.rows,
        caches_mib: setup.caches_mib.clone(),
    };
    let text = "x".repeat(TEXT);
    for count in [30, 400] {
        let device = Device::new(setup, DEVICE, false)?;
        let mut session = Session::new(device.member());
        for from in (0..count).step_by(5) {
            let notes = (from..from + 5).map(|row| setup.note(row, &text)).collect();
            let message = device.entries(vec![setup.change(notes)?])?;
            device.handle(&mut session, HOME, &message)?;
        }
        let votes = (0..count).map(|row| Step {
            add: vec![(VOTES, 1)],
            ..setup.step(row)
        });
        let message = device.entries(vec![setup.change(votes.collect())?])?;
        let bytes = message.len();
        let before = peak_memory_mb()?;
        let (time, _) = device.handle(&mut session, HOME, &message)?;
        let applied = device
            .store
            .space(SPACE)
            .log(count / 5 + 1, Limit::count(1))?[0]
            .applied;
        let rows = count as usize * TEXT / 1_000_000;
        println!(
            "long rows: {bytes} bytes change {rows} MB of rows in {time:.1?}, applied: {applied}, \
             memory up to {} MB, {before} MB before",
            peak_memory_mb()?
        );
    }
    Ok(())
}

/// The most memory that this process has had so far.
fn peak_memory_mb() -> Result<u64> {
    let status = std::fs::read_to_string("/proc/self/status")?;
    let line = (status.lines())
        .find_map(|line| line.strip_prefix("VmHWM:"))
        .ok_or("no memory in /proc/self/status")?;
    Ok(line.trim().trim_end_matches(" kB").parse::<u64>()? / 1_000)
}

fn main() -> Result<()> {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let number = |no: usize, default: u64| match arguments.get(no) {
        Some(text) => text.parse(),
        None => Ok(default),
    };
    let setup = Setup {
        schema: tables::schema().with_row_limit(MAX_CHANGE_ROW_BYTES),
        rows: number(1, LIVE)?.max(LIVE),
        caches_mib: (arguments.get(2).map_or("16", String::as_str))
            .split(',')
            .map(str::parse)
            .collect::<std::result::Result<_, _>>()?,
    };
    match arguments.first().map(String::as_str) {
        Some("receive") => receive(&setup),
        Some("absent") => absent(&setup),
        Some("offline") => offline(&setup),
        Some("five-rows") => five_rows(&setup),
        Some("bytes") => bytes(&setup),
        Some("large") => large(&setup),
        Some("long-rows") => long_rows(&setup),
        _ => {
            Err("which one? receive, absent, offline, five-rows, bytes, large or long-rows".into())
        }
    }
}
