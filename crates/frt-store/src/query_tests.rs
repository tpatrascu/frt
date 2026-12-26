//! Queries of apps, and each of their limits.

use std::sync::Barrier;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use frt_sync::schema::ColumnType;
use frt_sync::value::{Row, Value};

use crate::answer::{Answer, answer, is_outdated};
use crate::app::{App, Query};
use crate::errors::Error;
use crate::grant::{AppId, Grant, Limits, TableGrant};
use crate::reader::QueryRows;
use crate::store::{Settings, Store};
use crate::test_store::{
    Logged, TempDir, ask, fill, names, open_logged, open_with, queries, reports, rows,
};

const GREEDY: AppId = AppId(1);
const MODEST: AppId = AppId(2);
/// How much later than its limit a query may end.
const LATE: Duration = Duration::from_millis(50);
const ENDLESS: &str = "SELECT * FROM generate_series(1, 1000000000000)";
/// Computes for ever and returns nothing.
const BUSY: &str = "SELECT * FROM generate_series(1, 1000000000000) AS s (n) WHERE n < 0";

/// Everything in space 7 except the price.
fn tasks() -> Grant {
    Grant {
        spaces: Some(vec![7]),
        tables: vec![TableGrant {
            table: "tasks".into(),
            read: names(&["space", "id", "title", "done", "due", "archived"]),
            ..TableGrant::default()
        }],
        // Most tests are not about time, and can be slow.
        limits: Limits {
            query_ms: 30_000,
            ..Limits::default()
        },
    }
}

fn limited(query_ms: u64) -> Grant {
    let mut grant = tasks();
    grant.limits.query_ms = query_ms;
    grant
}

/// Tasks in space 7, whose titles all have 100 bytes.
fn many_tasks(store: &Store, count: usize) {
    let rest = "x".repeat(90);
    store.own().run(&format!(
        "INSERT INTO tasks (space, id, title)
         SELECT 7, CAST(n AS BIGINT UNSIGNED),
                CAST(1000000000 + n * 7919 % {count} AS VARCHAR) || '{rest}'
         FROM generate_series(1, {count}) AS s (n)"
    ));
}

fn open_quiet(dir: &TempDir, settings: Settings) -> Store {
    open_with(dir.path(), &Logged::default(), settings)
}

/// Wait until this holds.
fn soon(what: impl Fn() -> bool) {
    let end = Instant::now() + Duration::from_secs(60);
    while !what() {
        assert!(Instant::now() < end);
        std::thread::sleep(Duration::from_millis(1));
    }
}

fn rest(found: &mut QueryRows) -> (Vec<Row>, Option<Answer>) {
    let mut all = Vec::new();
    while let Some(batch) = found.next_batch() {
        match batch {
            Ok(batch) => all.extend(rows(&[batch])),
            Err(answer) => {
                // Nothing comes after an error.
                assert!(found.next_batch().is_none());
                return (all, Some(answer));
            }
        }
    }
    assert!(found.next_batch().is_none());
    (all, None)
}

fn first(found: &mut QueryRows) -> Vec<Row> {
    rows(&[found.next_batch().unwrap().unwrap()])
}

#[test]
fn parameters_must_fit() {
    let dir = TempDir::new();
    let logged = Logged::default();
    let store = open_logged(dir.path(), &logged);
    fill(&store);
    let text = ColumnType::Text { max_bytes: 5 };
    let sql = "SELECT id FROM tasks WHERE title = $2 AND id = $1";
    let query = Query::new(sql, &[ColumnType::UInt64, text]);
    let app = store.install(GREEDY, &tasks(), &[query]).unwrap();
    let title = |title: &str| Value::Text(title.into());
    let id = Value::UInt64(1);
    let found = ask(&app, 0, &[id.clone(), title("Paint")]);
    assert_eq!(found, Ok(vec![vec![id.clone()]]));
    assert_eq!(ask(&app, 0, &[id.clone(), Value::Null]), Ok(vec![]));
    for params in [
        vec![],
        vec![id.clone()],
        vec![id.clone(), title("Paint"), title("Paint")],
        vec![title("Paint"), id.clone()],
        vec![Value::Int64(1), title("Paint")],
        vec![id.clone(), title("Paints")],
    ] {
        assert_eq!(ask(&app, 0, &params), Err(Answer::Invalid), "{params:?}");
    }
    assert_eq!(ask(&app, 1, &[]), Err(Answer::NotFound));
    // fdb has seen none of them.
    assert_eq!(logged.take(), [] as [String; 0]);

    for (sql, params) in [
        ("SELECT $1", 0),
        ("SELECT 1", 1),
        ("SELECT $2", 1),
        ("SELECT $1, $3", 2),
        ("SELECT ?", 1),
        ("SELECT '$1'", 1),
    ] {
        let query = Query::new(sql, &vec![ColumnType::Int64; params]);
        let installed = store.install(MODEST, &tasks(), &[query]);
        assert!(
            matches!(installed.err(), Some(Error::Query { number: 0, .. })),
            "{sql}"
        );
    }
}

/// Independent concurrent writers commit rows with distinct keys. Every snapshot's rows,
/// whether empty, single-batch, or paused across multiple batches, must match the exact keys
/// committed through its reported version.
#[test]
fn a_query_knows_its_version() {
    let dir = TempDir::new();
    let store = open_quiet(&dir, Settings::default());
    let mut sql = queries(&[
        "SELECT count(*) FROM tasks",
        "SELECT id FROM tasks",
        "SELECT id FROM tasks WHERE id = 0",
    ]);
    sql.push(Query::new(
        "SELECT id FROM tasks WHERE space = 7 AND id = $1",
        &[ColumnType::UInt64],
    ));
    let app = store.install(GREEDY, &tasks(), &sql).unwrap();

    let task_row = |id: u64| {
        vec![
            fdb::Value::UInt64(7),
            fdb::Value::UInt64(id),
            fdb::Value::VarChar(format!("t{id}")),
            fdb::Value::Bool(false),
            fdb::Value::Null,
            fdb::Value::Bool(false),
            fdb::Value::Int64(5),
        ]
    };
    let extract_ids = |all: &[Row]| -> Vec<u64> {
        let mut ids: Vec<u64> = all
            .iter()
            .map(|row| match row[0] {
                Value::UInt64(id) => id,
                ref other => panic!("expected id, got {other:?}"),
            })
            .collect();
        ids.sort_unstable();
        ids
    };
    let expected_keys = |committed: &[(u64, u64)], version: u64| -> Vec<u64> {
        let end = committed.partition_point(|&(ts, _)| ts <= version);
        let mut keys: Vec<u64> = committed[..end].iter().map(|&(_, id)| id).collect();
        keys.sort_unstable();
        keys
    };

    let mut committed: Vec<(u64, u64)> = Vec::new();

    // Empty table before any inserts.
    let mut found = app.query(1, &[], u64::MAX).unwrap();
    let (all, error) = rest(&mut found);
    assert_eq!(error, None);
    assert!(all.is_empty());
    let empty_version = found.version().unwrap();
    assert_eq!(expected_keys(&committed, empty_version), [] as [u64; 0]);

    let mut found = app.query(0, &[], u64::MAX).unwrap();
    let (all, error) = rest(&mut found);
    assert_eq!(error, None);
    assert_eq!(all, vec![vec![Value::Int64(0)]]);
    assert_eq!(found.version(), Some(empty_version));

    let mut found = app.query(3, &[Value::UInt64(1)], u64::MAX).unwrap();
    let (all, error) = rest(&mut found);
    assert_eq!(error, None);
    assert!(all.is_empty());
    assert_eq!(found.version(), Some(empty_version));

    // Round 1: independent concurrent writers with empty and single-batch readers.
    let writers_count = 4_u64;
    let per_writer = 150_u64;
    let done = AtomicBool::new(false);
    let start = Barrier::new(writers_count as usize + 5);
    let (store_ref, app_ref, done_ref, start_ref) = (&store, &app, &done, &start);
    let (round1_commits, count_seen, scan_seen, point_seen, empty_seen) =
        std::thread::scope(|scope| {
            let count_reader = scope.spawn(move || {
                let mut seen = Vec::new();
                start_ref.wait();
                while !done_ref.load(Ordering::Acquire) {
                    let mut found = app_ref.query(0, &[], u64::MAX).unwrap();
                    let (all, error) = rest(&mut found);
                    assert_eq!(error, None);
                    let Value::Int64(count) = all[0][0] else {
                        panic!("expected count");
                    };
                    seen.push((found.version().unwrap(), usize::try_from(count).unwrap()));
                }
                seen
            });
            let scan_readers: Vec<_> = (0..2)
                .map(|_| {
                    scope.spawn(move || {
                        let mut seen = Vec::new();
                        start_ref.wait();
                        while !done_ref.load(Ordering::Acquire) {
                            let mut found = app_ref.query(1, &[], u64::MAX).unwrap();
                            let mut batches = 0_usize;
                            let mut all = Vec::new();
                            while let Some(batch) = found.next_batch() {
                                batches += 1;
                                all.extend(rows(&[batch.unwrap()]));
                            }
                            assert!(
                                batches <= 1,
                                "expected empty or single batch, got {batches}"
                            );
                            seen.push((found.version().unwrap(), extract_ids(&all)));
                        }
                        seen
                    })
                })
                .collect();
            let point_reader = scope.spawn(move || {
                let mut seen = Vec::new();
                let mut step = 0_u64;
                start_ref.wait();
                while !done_ref.load(Ordering::Acquire) {
                    let writer = step % writers_count;
                    let key = writer * 1_000 + (step / writers_count) % per_writer + 1;
                    step += 1;
                    let mut found = app_ref.query(3, &[Value::UInt64(key)], u64::MAX).unwrap();
                    let (all, error) = rest(&mut found);
                    assert_eq!(error, None);
                    seen.push((found.version().unwrap(), key, extract_ids(&all)));
                }
                seen
            });
            let empty_reader = scope.spawn(move || {
                let mut seen = Vec::new();
                start_ref.wait();
                while !done_ref.load(Ordering::Acquire) {
                    let mut found = app_ref.query(2, &[], u64::MAX).unwrap();
                    let (all, error) = rest(&mut found);
                    assert_eq!(error, None);
                    assert!(all.is_empty());
                    seen.push(found.version().unwrap());
                }
                seen
            });

            let writers: Vec<_> = (0..writers_count)
                .map(|writer| {
                    scope.spawn(move || {
                        let mut written = Vec::with_capacity(per_writer as usize);
                        start_ref.wait();
                        for i in 1..=per_writer {
                            let id = writer * 1_000 + i;
                            let ts = store_ref
                                .own()
                                .insert_rows("tasks", vec![task_row(id)])
                                .unwrap();
                            written.push((ts, id));
                        }
                        written
                    })
                })
                .collect();

            let mut all_written = Vec::new();
            for writer in writers {
                all_written.extend(writer.join().unwrap());
            }
            done_ref.store(true, Ordering::Release);

            let count_seen = count_reader.join().unwrap();
            let mut scan_seen = Vec::new();
            for reader in scan_readers {
                scan_seen.extend(reader.join().unwrap());
            }
            let point_seen = point_reader.join().unwrap();
            let empty_seen = empty_reader.join().unwrap();
            (all_written, count_seen, scan_seen, point_seen, empty_seen)
        });

    assert_eq!(round1_commits.len(), (writers_count * per_writer) as usize);
    committed.extend(round1_commits);
    committed.sort_unstable();
    assert!(
        committed
            .windows(2)
            .all(|pair| pair[0].0 < pair[1].0 && pair[0].0 > empty_version),
        "each independent insert should have a distinct commit timestamp"
    );

    assert!(!count_seen.is_empty());
    for (version, count) in count_seen {
        assert_eq!(count, expected_keys(&committed, version).len());
    }
    assert!(!scan_seen.is_empty());
    for (version, ids) in scan_seen {
        assert_eq!(ids, expected_keys(&committed, version));
    }
    assert!(!point_seen.is_empty());
    for (version, key, ids) in point_seen {
        let expected = expected_keys(&committed, version);
        let wanted = if expected.binary_search(&key).is_ok() {
            vec![key]
        } else {
            vec![]
        };
        assert_eq!(ids, wanted);
    }
    assert!(!empty_seen.is_empty());
    for version in empty_seen {
        assert!(version >= empty_version);
    }

    // Seed enough rows in one commit so a full scan spans multiple batches.
    let seed_ids: Vec<u64> = (10_000..15_000).collect();
    let seed_rows: Vec<_> = seed_ids.iter().map(|&id| task_row(id)).collect();
    let seed_ts = store.own().insert_rows("tasks", seed_rows).unwrap();
    committed.extend(seed_ids.into_iter().map(|id| (seed_ts, id)));
    committed.sort_unstable();

    // Round 2: independent concurrent writers with paused multi-batch readers.
    let done = AtomicBool::new(false);
    let start = Barrier::new(writers_count as usize + 2);
    let (done_ref, start_ref) = (&done, &start);
    let (round2_commits, paused_seen) = std::thread::scope(|scope| {
        let paused_readers: Vec<_> = (0..2)
            .map(|_| {
                scope.spawn(move || {
                    let mut seen = Vec::new();
                    start_ref.wait();
                    while !done_ref.load(Ordering::Acquire) {
                        let mut found = app_ref.query(1, &[], 1).unwrap();
                        let batch = found.next_batch().unwrap().unwrap();
                        let version = found.version().unwrap();
                        let mut batches = 1_usize;
                        let mut all = rows(&[batch]);
                        // Hold the snapshot while concurrent writers commit newer rows.
                        std::thread::sleep(Duration::from_millis(2));
                        found.allow(u64::MAX);
                        while let Some(batch) = found.next_batch() {
                            batches += 1;
                            all.extend(rows(&[batch.unwrap()]));
                        }
                        assert!(batches >= 2, "expected multi-batch result, got {batches}");
                        assert_eq!(found.version(), Some(version));
                        seen.push((version, extract_ids(&all)));
                    }
                    seen
                })
            })
            .collect();

        let writers: Vec<_> = (0..writers_count)
            .map(|writer| {
                scope.spawn(move || {
                    let mut written = Vec::with_capacity(per_writer as usize);
                    start_ref.wait();
                    for i in 1..=per_writer {
                        let id = 20_000 + writer * 1_000 + i;
                        let ts = store_ref
                            .own()
                            .insert_rows("tasks", vec![task_row(id)])
                            .unwrap();
                        written.push((ts, id));
                    }
                    written
                })
            })
            .collect();

        let mut all_written = Vec::new();
        for writer in writers {
            all_written.extend(writer.join().unwrap());
        }
        done_ref.store(true, Ordering::Release);

        let mut paused_seen = Vec::new();
        for reader in paused_readers {
            paused_seen.extend(reader.join().unwrap());
        }
        (all_written, paused_seen)
    });

    assert_eq!(round2_commits.len(), (writers_count * per_writer) as usize);
    committed.extend(round2_commits);
    committed.sort_unstable();

    assert!(!paused_seen.is_empty());
    for (version, ids) in paused_seen {
        assert_eq!(ids, expected_keys(&committed, version));
    }

    // Deterministic check: a query paused after batch 1 excludes rows committed while paused.
    let mut paused = app.query(1, &[], 1).unwrap();
    let batch = paused.next_batch().unwrap().unwrap();
    let version = paused.version().unwrap();
    let mut batches = 1_usize;
    let mut all = rows(&[batch]);
    let while_paused = std::thread::scope(|scope| {
        let writers: Vec<_> = (0..2_u64)
            .map(|writer| {
                scope.spawn(move || {
                    (1..=10_u64)
                        .map(|i| {
                            let id = 40_000 + writer * 100 + i;
                            let ts = store_ref
                                .own()
                                .insert_rows("tasks", vec![task_row(id)])
                                .unwrap();
                            (ts, id)
                        })
                        .collect::<Vec<_>>()
                })
            })
            .collect();
        writers
            .into_iter()
            .flat_map(|w| w.join().unwrap())
            .collect::<Vec<_>>()
    });
    assert!(while_paused.iter().all(|&(ts, _)| ts > version));
    committed.extend(while_paused);
    committed.sort_unstable();

    paused.allow(u64::MAX);
    while let Some(batch) = paused.next_batch() {
        batches += 1;
        all.extend(rows(&[batch.unwrap()]));
    }
    assert!(batches >= 2, "expected multi-batch result, got {batches}");
    assert_eq!(paused.version(), Some(version));
    assert_eq!(extract_ids(&all), expected_keys(&committed, version));
}

#[test]
fn missing_read_version_is_internal_and_cleans_up_session() {
    let dir = TempDir::new();
    let store = open_quiet(&dir, Settings::default());
    store.install(GREEDY, &tasks(), &[]).unwrap();
    let mut session = store
        .own()
        .session(GREEDY, &[fdb::StatementKind::Query])
        .unwrap();
    let version = store.own().start_reading(&mut session).unwrap();
    assert_eq!(session.read_ts(), Some(version));
    assert!(session.in_transaction());

    let err = store.own().started_reading(&mut session, None).unwrap_err();
    assert_eq!(answer(&err), Answer::Internal);
    assert!(!is_outdated(&err));
    assert!(!session.in_transaction());
    assert_eq!(session.read_ts(), None);
    // Query access is restored and the session can still run a read query.
    assert!(session.execute("SELECT 1").is_ok());
}

/// With one thread, a query without room for more must let go of it.
#[test]
fn a_paused_query_keeps_its_version_and_no_thread() {
    let dir = TempDir::new();
    let settings = Settings {
        query_threads: 1,
        ..Settings::default()
    };
    let store = open_quiet(&dir, settings);
    many_tasks(&store, 20_000);
    let sql = ["SELECT id FROM tasks", "SELECT count(*) FROM tasks"];
    let slow = store.install(GREEDY, &limited(1_000), &queries(&sql));
    let slow = slow.unwrap();
    let other = store.install(MODEST, &tasks(), &queries(&sql)).unwrap();

    let mut paused = slow.query(0, &[], 1).unwrap();
    let batch = paused.next_batch().unwrap().unwrap();
    let excess = u64::try_from(batch.batch.get_array_memory_size()).unwrap() - 1;
    let mut all = rows(&[batch]);
    let version = paused.version();
    assert!(!all.is_empty() && all.len() < 20_000);
    assert_eq!(ask(&other, 1, &[]), Ok(vec![vec![Value::Int64(20_000)]]));
    store.own().run("DELETE FROM tasks WHERE id <= 5");
    assert_eq!(ask(&other, 1, &[]), Ok(vec![vec![Value::Int64(19_995)]]));
    // Pausing does not use up its time.
    std::thread::sleep(Duration::from_millis(1_100));
    // What the first batch had too much counts for the next one.
    paused.allow(excess);
    std::thread::sleep(Duration::from_millis(20));
    assert_eq!(store.reader().unread_bytes(), 0);
    paused.allow(1);
    all.extend(first(&mut paused));
    paused.allow(u64::MAX);
    let (more, error) = rest(&mut paused);
    all.extend(more);
    assert_eq!(error, None);
    assert_eq!(paused.version(), version);
    let mut ids: Vec<_> = all.iter().map(|row| row[0].clone()).collect();
    ids.sort();
    let expected: Vec<_> = (1..=20_000).map(Value::UInt64).collect();
    assert_eq!(ids, expected);
}

/// The time limit holds for joins, sorts and endless series, with and without rows, and other
/// apps get their answers meanwhile.
#[test]
fn time_is_limited() {
    let dir = TempDir::new();
    let logged = Logged::default();
    let store = open_logged(dir.path(), &logged);
    many_tasks(&store, 5_000);
    let sql = [
        "SELECT count(*) FROM tasks a, tasks b, tasks c WHERE a.id + b.id < c.id",
        "SELECT n FROM generate_series(1, 1000000000) AS s (n) ORDER BY n * 7919 % 1000003",
        BUSY,
        ENDLESS,
    ];
    let greedy = store.install(GREEDY, &limited(300), &queries(&sql));
    let greedy = greedy.unwrap();
    let count = queries(&["SELECT count(*) FROM tasks WHERE done"]);
    let modest = store.install(MODEST, &tasks(), &count).unwrap();
    let done = AtomicBool::new(false);
    std::thread::scope(|scope| {
        let other = scope.spawn(|| {
            let mut longest = Duration::ZERO;
            while !done.load(Ordering::Relaxed) {
                let begin = Instant::now();
                assert_eq!(ask(&modest, 0, &[]), Ok(vec![vec![Value::Int64(0)]]));
                longest = longest.max(begin.elapsed());
            }
            longest
        });
        let late: Vec<_> = (0..sql.len())
            .map(|number| {
                let greedy = &greedy;
                scope.spawn(move || {
                    let begin = Instant::now();
                    let mut found = greedy.query(number, &[], u64::MAX).unwrap();
                    while let Some(batch) = found.next_batch() {
                        if let Err(answer) = batch {
                            assert_eq!(answer, Answer::Timeout, "{number}");
                            return begin.elapsed().checked_sub(Duration::from_millis(300));
                        }
                    }
                    panic!("query {number} has ended");
                })
            })
            .collect();
        let late: Vec<_> = late.into_iter().map(|query| query.join()).collect();
        // Before anything can fail, or the other thread would never end.
        done.store(true, Ordering::Relaxed);
        let late: Vec<_> = late.into_iter().map(|late| late.unwrap()).collect();
        let longest = other.join().unwrap();
        eprintln!("late: {late:?}, longest answer to the other app: {longest:?}");
        // The last one also waits for this thread to take its rows. For the sort, see the next
        // test.
        for number in [0, 2] {
            assert!(late[number].unwrap() < LATE, "{late:?}");
        }
        assert!(late[3].unwrap() < Duration::from_secs(5));
        assert!(longest < Duration::from_millis(250), "{longest:?}");
    });
    assert_eq!(logged.take().len(), sql.len());
}

/// A test for an optimized build.
#[test]
#[ignore = "fails until fdb can cancel the sort of an ORDER BY"]
fn time_is_limited_for_large_sorts() {
    let dir = TempDir::new();
    let store = open_quiet(&dir, Settings::default());
    let sql = "SELECT n FROM generate_series(1, 1000000000) AS s (n) ORDER BY n * 7919 % 1000003";
    let app = store.install(GREEDY, &tasks(), &queries(&[sql])).unwrap();
    let mut longest = Duration::ZERO;
    for step in 0..24 {
        let limit = 100 + step * 37;
        store.change_grant(GREEDY, &limited(limit)).unwrap();
        let begin = Instant::now();
        assert_eq!(ask(&app, 0, &[]), Err(Answer::Timeout));
        longest = longest.max(begin.elapsed() - Duration::from_millis(limit));
    }
    eprintln!("late by up to {longest:?}");
    assert!(longest < LATE, "{longest:?}");
}

#[test]
fn the_number_of_queries_is_limited() {
    let dir = TempDir::new();
    let store = open_quiet(&dir, Settings::default());
    many_tasks(&store, 5_000);
    let sql = ["SELECT title FROM tasks", "SELECT 1"];
    let greedy = store.install(GREEDY, &tasks(), &queries(&sql)).unwrap();
    let modest = store.install(MODEST, &tasks(), &queries(&sql)).unwrap();
    let mut open: Vec<_> = (0..32).map(|_| greedy.query(0, &[], 1).unwrap()).collect();
    assert_eq!(greedy.query(0, &[], 1).err(), Some(Answer::Busy));
    // Also from another handle for the same app.
    let again = store.open_app(GREEDY, &queries(&sql)).unwrap();
    assert_eq!(again.query(0, &[], 1).err(), Some(Answer::Busy));
    assert_eq!(ask(&modest, 1, &[]), Ok(vec![vec![Value::Int64(1)]]));

    soon(|| store.reader().states(GREEDY) == (4, 28));
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(store.reader().states(GREEDY), (4, 28));
    // Whoever is first in the queue comes next.
    drop(open.remove(1));
    assert!(!first(&mut open[3]).is_empty());
    assert_eq!(store.reader().states(GREEDY), (4, 27));
    // One that is over still counts while its rows wait.
    open.clear();
    soon(|| store.reader().states(GREEDY) == (0, 0));
    let mut small: Vec<_> = (0..5).map(|_| greedy.query(1, &[], 1).unwrap()).collect();
    soon(|| store.reader().states(GREEDY) == (4, 1));
    assert_eq!(first(&mut small[0]).len(), 1);
    assert_eq!(first(&mut small[4]).len(), 1);
    assert!(small[0].next_batch().is_none());
    drop(small);
    soon(|| store.reader().states(GREEDY) == (0, 0));
    assert_eq!(ask(&greedy, 1, &[]), Ok(vec![vec![Value::Int64(1)]]));
    // No session was lost, and none was made for nothing.
    soon(|| greedy.idle_sessions() == 4);
}

/// Nothing that an app does with its own queries keeps another one waiting for a thread.
#[test]
fn an_app_leaves_a_thread_for_others() {
    let dir = TempDir::new();
    let settings = Settings {
        query_threads: 3,
        ..Settings::default()
    };
    let store = open_quiet(&dir, settings);
    let sql = queries(&[BUSY, "SELECT 1"]);
    let greedy = store.install(GREEDY, &tasks(), &sql).unwrap();
    let modest = store.install(MODEST, &tasks(), &sql).unwrap();
    let busy: Vec<_> = (0..32).map(|_| greedy.query(0, &[], 1).unwrap()).collect();
    soon(|| store.reader().running(GREEDY) == 2);
    for _ in 0..100 {
        let begin = Instant::now();
        assert_eq!(ask(&modest, 1, &[]), Ok(vec![vec![Value::Int64(1)]]));
        assert!(begin.elapsed() < Duration::from_millis(500));
    }
    assert_eq!(store.reader().running(GREEDY), 2);
    drop(busy);
    soon(|| store.reader().running(GREEDY) == 0);
}

/// A receiver that allows everything but never reads gets a fixed amount, and does not hold back
/// housekeeping for ever.
#[test]
fn a_receiver_that_never_reads_is_limited() {
    let dir = TempDir::new();
    let settings = Settings {
        query_open_time: Duration::from_millis(400),
        ..Settings::default()
    };
    let store = open_quiet(&dir, settings);
    many_tasks(&store, 20_000);
    store.own().run("CREATE INDEX titles ON tasks (title)");
    let sql = queries(&["SELECT title FROM tasks", ENDLESS]);
    let app = store.install(GREEDY, &tasks(), &sql).unwrap();
    let begin = Instant::now();
    let mut unread: Vec<_> = [0, 0, 1, 1]
        .map(|number| app.query(number, &[], u64::MAX).unwrap())
        .into();
    soon(|| store.reader().paused(GREEDY) == 4);
    assert!(store.own().try_run("DROP INDEX titles").is_err());
    let bytes = store.reader().unread_bytes();
    assert!((1 << 20..12 << 20).contains(&bytes), "{bytes}");

    soon(|| store.reader().paused(GREEDY) == 0 && app.idle_sessions() == 4);
    let took = begin.elapsed();
    assert!(took >= Duration::from_millis(400), "{took:?}");
    assert!(took < Duration::from_millis(400) + LATE * 2, "{took:?}");
    store.own().try_run("DROP INDEX titles").unwrap();
    // What was there before still arrives.
    for found in &mut unread {
        let (all, error) = rest(found);
        assert!(!all.is_empty());
        assert_eq!(error, Some(Answer::Timeout));
    }
}

#[test]
fn memory_is_limited() {
    let dir = TempDir::new();
    let store = open_quiet(&dir, Settings::default());
    many_tasks(&store, 20_000);
    let mut grant = tasks();
    grant.limits.query_memory_bytes = 1 << 20;
    // 2 MB of titles. The sort uses the disk, and one text cannot.
    let sql = [
        "SELECT title FROM tasks ORDER BY title",
        "SELECT length(string_agg(title, '')) FROM tasks",
    ];
    let app = store.install(GREEDY, &grant, &queries(&sql)).unwrap();
    let sorted = ask(&app, 0, &[]).unwrap();
    assert!(sorted.len() == 20_000 && sorted.is_sorted());
    let peak = store.own().peak_query_memory();
    assert!(peak <= 1 << 20, "{peak}");
    assert_eq!(ask(&app, 1, &[]), Err(Answer::TooLarge));
    store.change_grant(GREEDY, &tasks()).unwrap();
    assert_eq!(ask(&app, 1, &[]), Ok(vec![vec![Value::Int64(2_000_000)]]));
}

/// Four large sorts that nobody reads hold as much memory as one app can get.
#[test]
fn one_app_leaves_memory_for_others() {
    let dir = TempDir::new();
    let store = open_quiet(&dir, Settings::default());
    many_tasks(&store, 10_000);
    let big = "SELECT a.title, b.title AS other FROM tasks a, generate_series(1, 30) AS s (n), \
               tasks b WHERE b.id = a.id ORDER BY a.title, n";
    let sql = queries(&[big, "SELECT title FROM tasks ORDER BY title"]);
    let greedy = store.install(GREEDY, &tasks(), &sql).unwrap();
    let modest = store.install(MODEST, &tasks(), &sql).unwrap();
    let mut held: Vec<_> = (0..4).map(|_| greedy.query(0, &[], 1).unwrap()).collect();
    std::thread::scope(|scope| {
        for found in &mut held {
            scope.spawn(|| assert!(!first(found).is_empty()));
        }
    });
    eprintln!("held by one app: {} bytes", store.own().query_memory());
    assert_eq!(ask(&modest, 1, &[]).map(|all| all.len()), Ok(10_000));
}

/// The same query works later, so the app must not think that it asked for too much.
#[test]
fn a_shortage_of_memory_is_not_the_fault_of_the_app() {
    let dir = TempDir::new();
    let store = open_quiet(&dir, Settings::default());
    many_tasks(&store, 20_000);
    let sql = queries(&["SELECT length(string_agg(title, '')) FROM tasks"]);
    let app = store.install(GREEDY, &tasks(), &sql).unwrap();
    let length = || ask(&app, 0, &[]);
    let right = Ok(vec![vec![Value::Int64(2_000_000)]]);
    assert_eq!(length(), right);
    let held = store.own().hold_query_memory((256 << 20) - (1 << 20));
    assert_eq!(length(), Err(Answer::Busy));
    drop(held);
    assert_eq!(length(), right);
}

#[test]
fn only_a_change_of_its_own_rights_ends_a_query_on_a_table() {
    let dir = TempDir::new();
    let store = open_quiet(&dir, Settings::default());
    many_tasks(&store, 5_000);
    let sql = queries(&["SELECT title FROM tasks"]);
    let app = store.install(GREEDY, &tasks(), &sql).unwrap();
    store.install(MODEST, &tasks(), &[]).unwrap();
    let begin = || {
        let mut found = app.query(0, &[], 1).unwrap();
        let count = first(&mut found).len();
        assert!(count > 0 && count < 5_000);
        (found, count)
    };

    let (mut found, count) = begin();
    store.change_grant(MODEST, &reports()).unwrap();
    found.allow(u64::MAX);
    let (more, error) = rest(&mut found);
    assert_eq!(error, None);
    assert_eq!(count + more.len(), 5_000);

    // Its own rights changed, but it can still read the title and ask again.
    let (mut found, _) = begin();
    store.change_grant(GREEDY, &reports()).unwrap();
    found.allow(u64::MAX);
    assert_eq!(rest(&mut found), (vec![], Some(Answer::Busy)));
    assert_eq!(ask(&app, 0, &[]).map(|all| all.len()), Ok(5_000));

    let (mut found, _) = begin();
    let mut nothing = tasks();
    nothing.tables.clear();
    store.change_grant(GREEDY, &nothing).unwrap();
    found.allow(u64::MAX);
    assert_eq!(rest(&mut found), (vec![], Some(Answer::Revoked)));
    assert_eq!(ask(&app, 0, &[]), Err(Answer::Revoked));

    store.change_grant(GREEDY, &tasks()).unwrap();
    let (mut found, _) = begin();
    store.remove(GREEDY).unwrap();
    found.allow(u64::MAX);
    assert_eq!(rest(&mut found), (vec![], Some(Answer::Revoked)));
}

/// It ends only the query. The session may be damaged and is not used again.
#[test]
fn a_panic_ends_one_query() {
    let dir = TempDir::new();
    let logged = Logged::default();
    let store = open_logged(dir.path(), &logged);
    many_tasks(&store, 5_000);
    let sql = queries(&["SELECT title FROM tasks", "SELECT 1"]);
    let app = store.install(GREEDY, &tasks(), &sql).unwrap();
    let hook = || (store.reader().hook.lock()).unwrap_or_else(|err| err.into_inner());
    let mut begun = app.query(0, &[], 1).unwrap();
    assert!(!first(&mut begun).is_empty());
    *hook() = Some(Box::new(|app, number| {
        assert!((app, number) != (GREEDY, 0), "planted");
    }));
    // Once for each thread, and one more.
    for _ in 0..9 {
        assert_eq!(ask(&app, 0, &[]), Err(Answer::Internal));
    }
    begun.allow(u64::MAX);
    assert_eq!(rest(&mut begun), (vec![], Some(Answer::Internal)));
    assert_eq!(ask(&app, 1, &[]), Ok(vec![vec![Value::Int64(1)]]));
    *hook() = None;
    assert_eq!(ask(&app, 0, &[]).map(|all| all.len()), Ok(5_000));
    let log = logged.take();
    assert!(log.len() == 10 && log[0].contains("planted"), "{log:?}");
    // The query that had begun no longer holds its version.
    store.own().run("CREATE INDEX titles ON tasks (title)");
    store.own().try_run("DROP INDEX titles").unwrap();
}

/// A session is used again after its query was cancelled.
#[test]
fn the_next_query_is_not_cancelled_too() {
    let dir = TempDir::new();
    let store = open_quiet(&dir, Settings::default());
    let sql = queries(&[BUSY, "SELECT 1"]);
    let app = store.install(GREEDY, &limited(20), &sql).unwrap();
    for _ in 0..5 {
        assert_eq!(ask(&app, 0, &[]), Err(Answer::Timeout));
        assert_eq!(app.idle_sessions(), 1);
        assert_eq!(ask(&app, 1, &[]), Ok(vec![vec![Value::Int64(1)]]));
    }
}

#[test]
fn closing_the_store_ends_all_queries() {
    let dir = TempDir::new();
    let logged = Logged::default();
    let store = open_logged(dir.path(), &logged);
    many_tasks(&store, 5_000);
    let sql = queries(&[BUSY, "SELECT title FROM tasks"]);
    let app = store.install(GREEDY, &tasks(), &sql).unwrap();
    let start = |number| app.query(number, &[], 1).unwrap();
    let mut open = [start(0), start(1), start(0), start(0), start(1)];
    soon(|| store.reader().states(GREEDY) == (4, 1) && store.reader().running(GREEDY) == 3);
    let begin = Instant::now();
    std::thread::scope(|scope| {
        let (running, others) = open.split_first_mut().unwrap();
        let blocked = scope.spawn(|| rest(running));
        drop(store);
        assert_eq!(blocked.join().unwrap(), (vec![], Some(Answer::Closed)));
        for found in others {
            assert_eq!(rest(found).1, Some(Answer::Closed));
        }
    });
    assert!(begin.elapsed() < Duration::from_secs(1));
    assert_eq!(app.query(1, &[], 1).err(), Some(Answer::Closed));
    assert_eq!(logged.take(), [] as [String; 0]);
}

/// The buffers of a batch could go to the app as they are, so they must not contain anything else.
#[test]
fn batches_contain_only_their_rows() {
    let dir = TempDir::new();
    let store = open_quiet(&dir, Settings::default());
    // Every row that the app does not see has a mark in its title, and all have one in the price.
    let mark = 0x5ec2_e7ab_cdef_0123_i64;
    store.own().run(&format!(
        "INSERT INTO tasks (space, id, title, archived, price)
         SELECT CAST(7 + n % 2 AS BIGINT UNSIGNED), CAST(n AS BIGINT UNSIGNED),
                CASE WHEN n % 2 = 0 AND n % 3 > 0 THEN 'visible' ELSE 'SECRET' END,
                n % 3 = 0, {mark}
         FROM generate_series(1, 9000) AS s (n)"
    ));
    store.own().run(
        "INSERT INTO lists (space, id, name, secret)
         SELECT 7, CAST(n AS BIGINT UNSIGNED), 'list', 'SECRET' FROM generate_series(1, 9000) AS s (n)",
    );
    let sql = [
        "SELECT * FROM tasks",
        "SELECT title FROM tasks ORDER BY id DESC",
        "SELECT title, id FROM tasks WHERE id > 100 LIMIT 5000",
        "SELECT t.title, l.name FROM tasks t JOIN lists l ON l.id = t.id",
        "SELECT title, max(id) FROM tasks GROUP BY title",
        "SELECT title FROM tasks WHERE space = 7 AND id = 2",
        "SELECT * FROM lists",
    ];
    let app = store.install(GREEDY, &reports(), &queries(&sql)).unwrap();
    for (number, sql) in sql.iter().enumerate() {
        let mut found = app.query(number, &[], u64::MAX).unwrap();
        let mut count = 0;
        while let Some(batch) = found.next_batch() {
            let batch = batch.unwrap();
            count += batch.num_rows();
            for column in batch.batch.columns() {
                let mut data = vec![column.to_data()];
                while let Some(part) = data.pop() {
                    for buffer in part.buffers() {
                        let bytes = buffer.as_slice();
                        assert!(!contains(bytes, b"SECRET"), "{sql}");
                        assert!(!contains(bytes, &mark.to_le_bytes()), "{sql}");
                    }
                    data.extend_from_slice(part.child_data());
                }
            }
        }
        assert!(count > 0, "{sql}");
    }
}

fn contains(bytes: &[u8], part: &[u8]) -> bool {
    bytes.windows(part.len()).any(|window| window == part)
}

/// Dropping the receiver at any moment leaves nothing behind.
#[test]
fn dropping_a_query_ends_it() {
    let dir = TempDir::new();
    let logged = Logged::default();
    let store = open_logged(dir.path(), &logged);
    many_tasks(&store, 5_000);
    let sql = queries(&["SELECT title FROM tasks", BUSY]);
    let app = store.install(GREEDY, &tasks(), &sql).unwrap();
    let run = |app: &App, round: u64| {
        let number = usize::from(round.is_multiple_of(3));
        let found = app.query(
            number,
            &[],
            if round.is_multiple_of(2) { 1 } else { u64::MAX },
        );
        std::thread::sleep(Duration::from_micros(round * 37 % 1_500));
        drop(found);
    };
    std::thread::scope(|scope| {
        for seed in 0..4 {
            let app = &app;
            scope.spawn(move || (0..300).for_each(|round| run(app, seed * 1_000 + round)));
        }
    });
    soon(|| store.reader().is_empty());
    assert!(app.idle_sessions() <= 4);
    assert_eq!(logged.take(), [] as [String; 0]);
}
