//! How long live lists take to open and to move, and what they cost a commit.
//!
//! `cargo run --release -p frt-store --example live_times -- ROWS [views]`. All files are in the
//! directory for temporary files, without disk sync. With `views`, each list has a view.

use std::sync::Arc;
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use fdb::SqlSession;
use frt_store::app::{Package, Query};
use frt_store::bundle::{Change, LiveId};
use frt_store::grant::{AppId, Grant, Limits, TableGrant};
use frt_store::index::Index;
use frt_store::live::Group;
use frt_store::own::{Identity, Person};
use frt_store::schema::StoreSchema;
use frt_store::store::{Settings, Store};
use frt_sync::crypto::DeviceKey;
use frt_sync::schema::{Column, ColumnNo, ColumnType, Schema, Table};
use frt_sync::value::Value;

const ROWS_PER_LIST: u64 = 200;
const TIMES: u64 = 200;

fn schema() -> StoreSchema {
    let column = |name: &str, ty| Column {
        name: name.into(),
        ty,
        nullable: false,
        indexable: true,
    };
    let tasks = Table {
        name: "tasks".into(),
        columns: vec![
            column("space", ColumnType::UInt64),
            column("id", ColumnType::UInt64),
            column("list", ColumnType::UInt64),
            column("title", ColumnType::Text { max_bytes: 100 }),
            column("done", ColumnType::Bool),
        ],
        key: vec![ColumnNo(0), ColumnNo(1)],
    };
    let schema = Schema::new(vec![tasks], vec![]).unwrap();
    StoreSchema::new(schema, Default::default()).unwrap()
}

/// Run as the host, and return how long the statement took.
fn run(store: &Store, sql: String) -> Duration {
    let job = move |db: &Arc<fdb::Database>| {
        let mut session = SqlSession::new(Arc::clone(db));
        let begin = Instant::now();
        session.execute(&sql).unwrap();
        begin.elapsed()
    };
    store.run_unlimited(Box::new(job)).unwrap()
}

/// Wait for the snapshot of a query.
fn wait(group: &Group, told: &Receiver<()>, live: LiveId) -> usize {
    loop {
        told.recv_timeout(Duration::from_secs(20)).unwrap();
        for part in group.take().unwrap().parts {
            match part.change {
                Change::Snapshot(rows) if part.live == live => {
                    return rows.iter().map(|batch| batch.num_rows()).sum();
                }
                Change::Ended(answer) => panic!("it has ended: {answer:?}"),
                _ => {}
            }
        }
    }
}

fn print(what: &str, mut times: Vec<Duration>) {
    times.sort();
    let at = |percent: usize| times[(times.len() - 1) * percent / 100].as_secs_f64() * 1e3;
    let (half, late, last) = (at(50), at(99), at(100));
    println!("{what:<44} {half:>8.3} ms, p99 {late:>8.3} ms, at most {last:>8.3} ms");
}

fn memory(store: &Store) {
    let used = |db: &Arc<fdb::Database>| {
        let names = db.list_views();
        let bytes = names.iter().map(|name| db.view_memory_stats(name).unwrap());
        let bytes = bytes.map(|stats| (stats.state_bytes, stats.used_bytes));
        (names.len(), bytes.collect::<Vec<_>>())
    };
    let (views, bytes) = store.run_unlimited(Box::new(used)).unwrap();
    let state: usize = bytes.iter().map(|(state, _)| state).sum();
    let all: usize = bytes.iter().map(|(_, used)| used).sum();
    println!("{views} views with {state} bytes of rows, {all} bytes in all");
}

fn main() {
    let mut args = std::env::args().skip(1);
    let rows: u64 = args
        .next()
        .and_then(|rows| rows.parse().ok())
        .unwrap_or(100_000);
    let settings = Settings {
        lists_as_views: args.next().is_some(),
        housekeeping_pause: Duration::from_millis(200),
        ..Settings::default()
    };
    let path = std::env::temp_dir().join(format!("live_times_{}", std::process::id()));
    std::fs::create_dir_all(&path).unwrap();
    let device = DeviceKey::from_u64_id(1);
    let me = Identity {
        device,
        person: Person(1),
    };
    let store = Store::open_unsynced(&path, schema(), me, settings).unwrap();
    let begin = Instant::now();
    let mut from = 0;
    while from < rows {
        let to = rows.min(from + 500_000);
        run(
            &store,
            format!(
                "INSERT INTO tasks SELECT 1, n, CAST(n / {ROWS_PER_LIST} AS UINT64),
                 'Buy milk and bread, number ' || CAST(n AS VARCHAR), FALSE
                 FROM generate_series({from}, {}) AS s (n)",
                to - 1
            ),
        );
        from = to;
    }
    let names = |names: &[&str]| names.iter().map(|name| (*name).into()).collect();
    let grant = Grant {
        spaces: Some(vec![1]),
        tables: vec![TableGrant {
            table: "tasks".into(),
            read: names(&["space", "id", "list", "title", "done"]),
            ..TableGrant::default()
        }],
        limits: Limits::default(),
    };
    let id = ColumnType::UInt64;
    let live = [
        Query::new(
            "SELECT id, title FROM tasks WHERE space = $1 AND list = $2 AND NOT done",
            &[id, id],
        ),
        Query::new(
            "SELECT id, title FROM tasks WHERE space = $1 AND id BETWEEN $2 AND $3",
            &[id, id, id],
        ),
    ];
    let indexes = [Index::new("tasks", &["space", "list"])];
    let package = Package {
        live: &live,
        indexes: &indexes,
        ..Package::default()
    };
    let app = store.install(AppId(1), &grant, package).unwrap();
    assert!(app.lists_without_index().is_empty());
    while !store.is_quiet() {
        std::thread::sleep(Duration::from_millis(20));
    }
    println!("{rows} rows, there after {:.1?}", begin.elapsed());

    let (tell, told) = channel();
    let group = app
        .open_group(move || tell.send(()).unwrap_or_default())
        .unwrap();
    let list = |no: u64| {
        let no = no.wrapping_mul(7919) % (rows / ROWS_PER_LIST);
        [Value::UInt64(1), Value::UInt64(no)]
    };
    let range = |no: u64| {
        let from = no.wrapping_mul(7_919_000) % (rows - ROWS_PER_LIST);
        [1, from, from + ROWS_PER_LIST - 1].map(Value::UInt64)
    };
    let timed = |call: &dyn Fn() -> LiveId| {
        let begin = Instant::now();
        let live = call();
        assert_eq!(wait(&group, &told, live) as u64, ROWS_PER_LIST);
        (live, begin.elapsed())
    };

    // Each time without a source, then with the source of another list.
    let first = (0..TIMES).map(|no| {
        let (live, took) = timed(&|| group.add(0, &list(no)).unwrap());
        group.remove(live);
        took
    });
    print("open the first list", first.collect());
    let (kept, _) = timed(&|| group.add(0, &list(TIMES)).unwrap());
    let more = (0..TIMES).map(|no| {
        let (live, took) = timed(&|| group.add(0, &list(no)).unwrap());
        group.remove(live);
        took
    });
    print("open one more list", more.collect());
    let (window, _) = timed(&|| group.add(1, &range(0)).unwrap());
    let moved = (1..=TIMES).map(|no| {
        let change = || {
            group.change(window, &range(no)).unwrap();
            window
        };
        timed(&change).1
    });
    print("move a range", moved.collect());
    memory(&store);

    group.remove(kept);
    group.remove(window);
    let mut open = 0;
    for count in [0, 1, 10, 99] {
        while open < count {
            timed(&|| group.add(0, &list(open)).unwrap());
            open += 1;
        }
        // Leave time to drop the views from before.
        std::thread::sleep(Duration::from_millis(50));
        for (changed, times) in [(1, TIMES), (2000, 50)] {
            let times = (0..times).map(|no| {
                let from = no.wrapping_mul(7_919_000) % (rows - changed);
                let took = run(
                    &store,
                    format!(
                        "UPDATE tasks SET title = 'Changed {no}' WHERE space = 1 AND id BETWEEN {from} AND {}",
                        from + changed - 1
                    ),
                );
                let _ = group.take().unwrap();
                while told.try_recv().is_ok() {}
                took
            });
            // Without what happens while the memory for it is there for the first time.
            let times: Vec<_> = times.skip(10).collect();
            print(&format!("commit {changed} rows, {count} lists open"), times);
        }
    }
    memory(&store);
    drop(group);
    drop(app);
    drop(store);
    std::fs::remove_dir_all(&path).unwrap();
}
