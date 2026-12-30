//! Times of an app whose store runs in another process, in its real sandbox and with the disk
//! (`plans/app_a2_plan.md`, phase H).
//!
//! Run it on an idle computer. It takes about a minute for 10,000 rows:
//!   cargo build --locked --release --workspace
//!   cargo run --locked --release -p frt-app --features in-process-store --example channel_times -- ROWS [PART]
//! PART is read, vote, claim, early or many. With `FRT_TEST_FOLDER=/dev/shm`, there is no disk.
//!
//! The main thread does what the thread of a user interface does: it sleeps until something wakes
//! it, takes what is there, for which it waits 2 ms at most, and applies it. Commands run on their own thread.

use std::cell::Cell;
use std::fs::File;
use std::io::Write;
use std::sync::Arc;
use std::sync::mpsc::channel;
use std::thread;
use std::time::{Duration, Instant};

use arrow_array::builder::StringViewBuilder;
use arrow_array::{
    Array, ArrayRef, BooleanArray, Int64Array, RecordBatch, StringViewArray, UInt64Array,
};
use fdb_query::exec::batch::ExecBatch;
use frt_app::store_backend::StorePackage;
use frt_app::{
    Batch, Bundle, Change, Command, CommandRunner, LiveTable, Stage, Taken, command, ensure,
};
use frt_store::grant::{Grant, Limits, TableGrant};
use stores::{LONG, Place, SPACE, TempDir, TestApp, TestStore};

#[path = "../tests/stores/mod.rs"]
mod stores;

mod schema {
    frt_app::schema!("tests/commands.sql");
}

mod queries {
    frt_app::queries! {
        #![schema = "tests/commands.sql"]

        live_query! {
            Page(space: u64, from: u64, to: u64) -> TaskRow { key: id }
            = "SELECT id, title, done, owner, votes FROM tasks
               WHERE space = $space AND id BETWEEN $from AND $to"
        }
    }
}

use queries::*;
use schema::*;

/// The rows on the screen.
const PAGE: u64 = 200;
/// So long does a frame wait for a bundle that is on its way (`FrameDriver`).
const FRAME: Duration = Duration::from_millis(2);
/// The store allows an app 50 batches per second.
const PACE: Duration = Duration::from_millis(25);

#[command]
fn vote(tx: &mut Stage, id: TaskId, votes: i64) -> frt_app::Result {
    tx.tasks().add(id, |t| t.votes(), votes)
}

/// Reads the row first, so it asks the store twice.
#[command]
fn claim(tx: &mut Stage, id: TaskId, me: u64) -> frt_app::Result {
    ensure!(tx.tasks().get(id)?.owner() != Some(me), "claimed already");
    tx.tasks().update(id, |t| t.owner(Some(me)))
}

#[command(schema = "tests/commands.sql")]
fn vote_for_many(tx: &mut Stage, space: u64, from: u64, to: u64) -> frt_app::Result {
    tx.sql("UPDATE tasks SET votes = votes + 1 WHERE space = $space AND id BETWEEN $from AND $to")
}

fn id(id: u64) -> TaskId {
    TaskId { space: SPACE, id }
}

fn grant() -> Grant {
    let tables = schema::TABLES.iter().map(|table| {
        let names = |with_key: bool| {
            let columns = table.columns.iter().enumerate();
            let columns = columns.filter(|(no, _)| with_key || !table.key.contains(no));
            columns.map(|(_, column)| column.name.to_owned()).collect()
        };
        TableGrant {
            table: table.name.into(),
            read: names(true),
            insert: names(true),
            update: names(false),
            delete: true,
            condition: None,
        }
    });
    Grant {
        spaces: None,
        tables: tables.collect(),
        limits: Limits::default(),
    }
}

fn report(label: &str, mut times: Vec<Duration>) {
    times.sort_unstable();
    let at = |percent: usize| times[(times.len() * percent).div_ceil(100).max(1) - 1];
    println!(
        "{label:<58} {:>5} x  p50 {:>8.1?}  p95 {:>8.1?}  p99 {:>8.1?}  max {:>8.1?}",
        times.len(),
        at(50),
        at(95),
        at(99),
        at(100)
    );
}

fn fill(app: &TestApp, rows: u64) {
    for start in (0..rows).step_by(200) {
        let begin = Instant::now();
        let mut stage = Stage::new(Arc::clone(&app.backend));
        for no in start..(start + 200).min(rows) {
            let title = format!("Buy something for the garden {no}");
            stage
                .tasks()
                .insert(NewTask::new(SPACE, no, title))
                .unwrap();
        }
        stage.commit().unwrap();
        thread::sleep(PACE.saturating_sub(begin.elapsed()));
    }
}

/// The same rows in memory of this process, as a store in the same process would give them.
fn copy(change: &Change) -> Change {
    let copy = |batches: &Vec<Batch>| batches.iter().map(|batch| copy_rows(&batch.rows)).collect();
    match change {
        Change::Snapshot(batches) => Change::Snapshot(copy(batches)),
        Change::Delta(batches) => Change::Delta(copy(batches)),
        Change::Reset => Change::Reset,
    }
}

fn copy_rows(rows: &ExecBatch) -> Batch {
    let batch = rows.clone().into_record_batch();
    let columns = batch.columns().iter().map(|column| -> ArrayRef {
        let any = column.as_any();
        if let Some(column) = any.downcast_ref::<StringViewArray>() {
            let mut copied = StringViewBuilder::new();
            column.iter().for_each(|text| copied.append_option(text));
            Arc::new(copied.finish())
        } else if let Some(column) = any.downcast_ref::<UInt64Array>() {
            Arc::new(column.iter().collect::<UInt64Array>())
        } else if let Some(column) = any.downcast_ref::<Int64Array>() {
            Arc::new(column.iter().collect::<Int64Array>())
        } else if let Some(column) = any.downcast_ref::<BooleanArray>() {
            Arc::new(column.iter().collect::<BooleanArray>())
        } else {
            panic!("a column of {}", column.data_type())
        }
    });
    let copied = RecordBatch::try_new(batch.schema(), columns.collect()).unwrap();
    match rows.weights_slice() {
        None => ExecBatch::new(copied).into(),
        Some(weights) => ExecBatch::with_weights(copied, weights.to_vec().into())
            .unwrap()
            .into(),
    }
}

/// What the thread of the user interface has spent on one bundle.
struct Spent {
    /// When the bundle was there. Copying its rows for the comparison comes after that.
    arrived: Instant,
    /// In all calls of `take`, also in those that found nothing yet.
    taking: Duration,
    /// Only what this thread has computed for that, without waiting for the store.
    computing: Duration,
    applying: Duration,
    /// The same rows from memory of this process, in another table.
    applying_copy: Duration,
}

/// The processor time of this thread.
fn computed() -> Duration {
    let mut time = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: the kernel writes only to `time`.
    unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut time) };
    Duration::new(time.tv_sec as u64, time.tv_nsec as u32)
}

fn apply(table: &mut LiveTable<Page>, bundle: Bundle) -> Duration {
    let begin = Instant::now();
    table.apply_bundle(bundle).unwrap();
    begin.elapsed()
}

fn reads(place: Place, rows: u64) {
    let store = TestStore::new(place, SCHEMA.text);
    let app = store.install(1, &grant(), StorePackage::of_program(SCHEMA.id));
    fill(&app, rows);
    let mut times = Vec::new();
    let start = Instant::now();
    for no in 0..5_100u64 {
        // Another row each time, all over the table.
        let id = id(no * 7_919 % rows);
        let begin = Instant::now();
        let mut stage = Stage::new(Arc::clone(&app.backend));
        let found = stage.tasks().get(id).unwrap().id();
        let time = begin.elapsed();
        assert_eq!(found, id.id);
        if time > Duration::from_millis(3) && std::env::var_os("SLOW").is_some() {
            println!("slow {no} at {:.0?}: {time:.1?}", start.elapsed());
        }
        // The first ones wait for pages and for the plan of the query.
        if no >= 100 {
            times.push(time);
        }
    }
    report(&format!("read a row, {place:?}"), times);
}

/// Run a command and measure until its rows are in the table of the screen.
fn commands<C: Command>(
    label: &str,
    place: Place,
    rows: u64,
    samples: u64,
    early: bool,
    command: impl Fn(u64) -> C,
) {
    let store = TestStore::new(place, SCHEMA.text);
    let first = store.install(1, &grant(), StorePackage::of_program(SCHEMA.id));
    fill(&first, rows);
    let (app, channels) = store.start(1, 2, |_| {});
    let (backend, mut live) = app.split();
    let runner = CommandRunner::new(backend).unwrap();
    // In the middle of the table.
    let from = rows / 2 / PAGE * PAGE;
    let (mut table, mut copied) = (LiveTable::<Page>::new(), LiveTable::<Page>::new());
    let query = Page {
        space: SPACE,
        from,
        to: from + PAGE - 1,
    };
    live.add(&query).unwrap();
    let mut later = 0;
    let mut next = |table: &mut LiveTable<Page>, copy_first: bool| {
        let end = Instant::now() + LONG;
        let (mut taking, mut computing) = (Duration::ZERO, Duration::ZERO);
        let (version, change) = loop {
            assert!(Instant::now() < end, "no bundle: {live:?}");
            let seen = channels.count();
            let (begin, before) = (Instant::now(), computed());
            let released = table.take_released();
            let taken = if early && live.ask(&released) {
                taking += begin.elapsed();
                // The next frame is not due yet. When it comes, the reply is there already.
                thread::sleep(FRAME);
                let begin = Instant::now();
                let taken = live.take(&[], FRAME);
                taking += begin.elapsed();
                taken
            } else {
                let taken = live.take(&released, FRAME);
                taking += begin.elapsed();
                taken
            };
            computing += computed() - before;
            match taken {
                Taken::Bundle(mut bundle) => {
                    assert_eq!(bundle.parts.len(), 1);
                    break (bundle.version, bundle.parts.remove(0).change);
                }
                Taken::Nothing => channels.wait(seen, LONG),
                // The next frame looks again.
                Taken::Later => later += 1,
            }
        };
        let arrived = Instant::now();
        // The table that comes second finds more of its instructions in the cache.
        let copy = copy(&change);
        let bundle = Bundle { version, change };
        let copy = Bundle {
            version,
            change: copy,
        };
        let (applying, applying_copy);
        if copy_first {
            applying_copy = apply(&mut copied, copy);
            applying = apply(table, bundle);
        } else {
            applying = apply(table, bundle);
            applying_copy = apply(&mut copied, copy);
        }
        Spent {
            arrived,
            taking,
            computing,
            applying,
            applying_copy,
        }
    };
    while table.len() < PAGE as usize {
        next(&mut table, false);
    }
    let (mut saved, mut shown) = (Vec::new(), Vec::new());
    let (mut taking, mut computing, mut more) = (Vec::new(), Vec::new(), Vec::new());
    let (mut applying, mut applying_copy) = (Vec::new(), Vec::new());
    for no in 0..samples + 20 {
        let begin = Instant::now();
        let (sender, result) = channel();
        let done = move |result: frt_app::Result<_>| _ = sender.send((result, begin.elapsed()));
        runner.run(command(from + no % PAGE), done);
        let version = table.version();
        let spent = next(&mut table, no % 2 == 1);
        assert!(table.version() > version);
        let (result, time) = result.recv_timeout(LONG).unwrap();
        result.unwrap();
        if no >= 20 {
            saved.push(time);
            shown.push(spent.arrived - begin + spent.applying);
            taking.push(spent.taking);
            computing.push(spent.computing);
            applying.push(spent.applying);
            applying_copy.push(spent.applying_copy);
            more.push((spent.taking + spent.applying).saturating_sub(spent.applying_copy));
        }
        thread::sleep(PACE.saturating_sub(begin.elapsed()));
    }
    report(&format!("{label}: saved"), saved);
    report(&format!("{label}: row in the LiveTable"), shown);
    report("  thread of the user interface: take", taking);
    report("  ... of which it computes", computing);
    report("  ... apply the shared rows", applying);
    report("  ... apply the same rows from own memory", applying_copy);
    report("  ... additional: take and apply, less the last line", more);
    println!("  bundles that came after more than {FRAME:?}: {later}");
}

/// How long the disk needs for 4 KB. Every command waits for that.
fn disk() {
    let folder = TempDir::new();
    let mut file = File::create(folder.0.join("probe")).unwrap();
    let times = (0..200).map(|_| {
        let begin = Instant::now();
        file.write_all(&[0; 4096]).unwrap();
        file.sync_data().unwrap();
        begin.elapsed()
    });
    report("disk: write 4 KB and sync", times.collect());
}

fn main() {
    let mut arguments = std::env::args().skip(1);
    let rows = arguments
        .next()
        .map_or(10_000, |rows| rows.parse().unwrap());
    let part = arguments.next();
    let wants = |name: &str| part.as_deref().is_none_or(|part| part == name);
    println!("{rows} rows, {PAGE} of them in the live query");
    disk();
    if wants("read") {
        reads(Place::Direct, rows);
        reads(Place::Process, rows);
    }
    let place = Place::Process;
    let vote = |no| Vote {
        id: id(no),
        votes: 1,
    };
    if wants("vote") {
        commands("vote", place, rows, 400, false, vote);
    }
    if wants("early") {
        commands("vote, asked before the frame", place, rows, 400, true, vote);
    }
    if wants("claim") {
        // Rows come up again, and nobody can claim one twice.
        let people = Cell::new(0);
        commands("claim", place, rows, 400, false, |no| Claim {
            id: id(no),
            me: people.replace(people.get() + 1),
        });
    }
    if wants("many") {
        commands("vote for 100", place, rows, 400, false, |no| VoteForMany {
            space: SPACE,
            from: no / PAGE * PAGE,
            to: no / PAGE * PAGE + 99,
        });
    }
    disk();
}
