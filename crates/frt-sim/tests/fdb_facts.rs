//! What the synchronization relies on in fdb.
//!
//! FRT follows the latest fdb, so each of these can change with any update. The tests of `frt-sync`
//! cover the rest: longest keys, equal values, failing views, and rows that are not visible.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use fdb::exec::batch::rows_to_record_batch;
use fdb::{
    CdcSubscription, Database, DbConfig, ExecBatch, IngestDelta, IngestRowsDelta, OwnedTransaction,
    SqlSession, Value,
};

#[path = "../src/crash_copy.rs"]
mod crash_copy;

/// A new directory that is deleted in the end.
struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let number = NEXT.fetch_add(1, Ordering::Relaxed);
        let name = format!("frt_facts_{}_{number}", std::process::id());
        let path = std::env::temp_dir().join(name);
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn open(path: &Path) -> Arc<Database> {
    let config = DbConfig {
        sync_on_commit: false,
        ..DbConfig::default()
    };
    Arc::new(Database::open(path, config).unwrap())
}

const TASKS: &str =
    "CREATE TABLE tasks (id BIGINT PRIMARY KEY, title TEXT UNIQUE, votes BIGINT NOT NULL)";

fn sql(db: &Arc<Database>, sql: &str) {
    SqlSession::new(Arc::clone(db)).execute(sql).unwrap();
}

fn task(id: i64, title: &str, votes: i64) -> Vec<Value> {
    vec![
        Value::Int64(id),
        Value::VarChar(title.into()),
        Value::Int64(votes),
    ]
}

fn write(txn: &mut OwnedTransaction, rows: &[(Vec<Value>, i64)]) -> fdb::Result<()> {
    let target = txn.db().ingest_target("tasks")?;
    let (rows, weights): (Vec<_>, Vec<_>) = rows.iter().cloned().unzip();
    let batch = rows_to_record_batch(target.schema(), &rows)?;
    let rows = ExecBatch::with_weights(batch, weights.into())?;
    txn.apply_zset(&[IngestDelta { target, rows }]).map(|_| ())
}

fn rows(db: &Arc<Database>) -> Vec<Vec<Value>> {
    let table = db.table_id("tasks").unwrap();
    let txn = db.begin_owned_txn();
    let mut rows = Vec::new();
    for batch in txn.scan_all_arrow(table, None).unwrap() {
        (ExecBatch::new(batch.into_record_batch()).append_rows(&mut rows)).unwrap();
    }
    txn.finish_readonly().unwrap();
    rows.sort_by_key(|row| match row[0] {
        Value::Int64(id) => id,
        _ => panic!("no ID"),
    });
    rows
}

#[test]
fn a_transaction_goes_on_after_refused_rows() {
    let dir = TempDir::new();
    let db = open(&dir.0);
    sql(&db, TASKS);
    let mut txn = db.begin_owned_txn();
    write(&mut txn, &[(task(1, "a", 0), 1), (task(2, "b", 0), 1)]).unwrap();
    let mut no_votes = task(3, "c", 0);
    no_votes[2] = Value::Null;
    for refused in [
        vec![(task(1, "x", 0), -1)],
        vec![(task(3, "c", 0), -1)],
        vec![(task(1, "c", 0), 1)],
        vec![(task(3, "a", 0), 1)],
        vec![(task(1, "a", 0), -1), (task(1, "b", 0), 1)],
        vec![(task(3, "c", 0), 1), (task(4, "c", 0), 1)],
        vec![(task(3, "c", 0), 2)],
        vec![(no_votes, 1)],
    ] {
        write(&mut txn, &refused).expect_err(&format!("{refused:?}"));
    }
    write(&mut txn, &[(task(3, "c", 0), 1)]).unwrap();
    txn.commit().unwrap();
    assert_eq!(
        rows(&db),
        [task(1, "a", 0), task(2, "b", 0), task(3, "c", 0)]
    );
}

/// The store writes rows without a batch in between. Each of the deltas in both forms, checked and
/// written, as the host and as a user with a condition and a hidden column.
#[test]
fn rows_and_batches_have_the_same_effect() {
    // The ID, the title, the votes and the weight.
    type Changes = &'static [(i64, &'static str, i64, i64)];
    const DELTAS: &[Changes] = &[
        &[(4, "d", 1, 1)],
        &[(1, "a", 1, -1), (1, "a", 5, 1)],
        &[(1, "a", 1, -1)],
        // Two rows swap a unique value.
        &[
            (1, "a", 1, -1),
            (2, "b", 1, -1),
            (1, "b", 1, 1),
            (2, "a", 1, 1),
        ],
        &[(4, "d", 1, 1), (4, "d", 1, -1)],
        &[(4, "d", 1, 1), (4, "d", 1, 1), (4, "d", 1, -1)],
        &[(1, "a", 1, 1), (1, "a", 1, -1)],
        &[(4, "d", 1, 0)],
        &[],
        // These three are only refused for the app, because of its condition.
        &[(3, "h", 0, -1)],
        &[(4, "d", 0, 1)],
        &[(1, "a", 1, -1), (1, "a", 0, 1)],
        // These are refused for both.
        &[(1, "x", 1, -1)],
        &[(9, "c", 1, -1)],
        &[(1, "d", 1, 1)],
        &[(4, "a", 1, 1)],
        &[(4, "h", 1, 1)],
        &[(3, "d", 1, 1)],
        &[(4, "d", 1, 1), (5, "d", 1, 1)],
        &[(4, "d", 1, 2)],
        &[(1, "a", 1, -2)],
        &[(4, "d", 1, 1), (9, "x", 1, -1)],
    ];
    for (user, expected) in [(None, 12), (Some("app"), 9)] {
        for (at, changes) in DELTAS.iter().enumerate() {
            let [batches, slices] = [false, true].map(|as_rows| {
                let dir = TempDir::new();
                let db = open(&dir.0);
                sql(
                    &db,
                    "CREATE TABLE tasks (id BIGINT PRIMARY KEY, title TEXT UNIQUE,
                                         votes BIGINT NOT NULL, note TEXT)",
                );
                // The app does not see the third one.
                sql(
                    &db,
                    "INSERT INTO tasks VALUES (1, 'a', 1, 'n'), (2, 'b', 1, 'n'), (3, 'h', 0, 'n')",
                );
                sql(&db, "CREATE USER app");
                sql(
                    &db,
                    "GRANT SELECT (id, title, votes), INSERT (id, title, votes),
                           UPDATE (title, votes), DELETE ON tasks TO app WHERE votes > 0",
                );
                let mut session = SqlSession::new(Arc::clone(&db));
                session.set_user(user).unwrap();
                let target = session.ingest_target("tasks").unwrap();
                let rows = changes.iter().map(|&(id, title, votes, weight)| {
                    let mut row = task(id, title, votes);
                    if user.is_none() {
                        row.push(Value::VarChar("n".into()));
                    }
                    (row, weight)
                });
                let rows: Vec<_> = rows.collect();
                let results = if as_rows {
                    let (target, rows) = (&target, &rows[..]);
                    let delta = [IngestRowsDelta { target, rows }];
                    let checked = session.check_zset_rows(&delta);
                    [checked, session.apply_zset_rows(&delta)]
                } else {
                    let (rows, weights): (Vec<_>, Vec<i64>) = rows.into_iter().unzip();
                    let batch = rows_to_record_batch(target.schema(), &rows).unwrap();
                    let rows = ExecBatch::with_weights(batch, weights.into()).unwrap();
                    let delta = [IngestDelta { target, rows }];
                    let checked = session.check_zset(&delta);
                    [checked, session.apply_zset(&delta)]
                };
                let results = results.map(|result| result.map_err(|err| err.to_string()));
                (results, self::rows(&db))
            });
            assert_eq!(batches, slices, "{user:?}, delta {at}");
            assert_eq!(slices.0[1].is_ok(), at < expected, "{user:?}, delta {at}");
        }
    }
}

/// So the limit for a change has to be ours.
#[test]
fn fdb_accepts_a_value_of_40_mb() {
    let dir = TempDir::new();
    let db = open(&dir.0);
    sql(&db, "CREATE TABLE tasks (id BIGINT PRIMARY KEY, note TEXT)");
    let row = vec![Value::Int64(1), Value::VarChar("x".repeat(40_000_000))];
    let mut txn = db.begin_owned_txn();
    write(&mut txn, &[(row.clone(), 1)]).unwrap();
    txn.commit().unwrap();
    assert!(rows(&db) == [row]);
}

/// With a view and a slot, whose threads write during the copy.
#[test]
fn a_copy_of_the_files_has_what_was_committed_and_nothing_else() {
    let dir = TempDir::new();
    let db = open(&dir.0.join("db"));
    sql(&db, TASKS);
    sql(
        &db,
        "CREATE MATERIALIZED VIEW sums REFRESH ASYNC AS SELECT votes, COUNT(*) AS n FROM tasks GROUP BY votes",
    );
    let next = db.latest_commit_ts() + 1;
    db.create_cdc_slot("reader", next, CdcSubscription::AllTables)
        .unwrap();
    let mut expected = Vec::new();
    for id in 0..40 {
        let row = task(id, &id.to_string(), id % 3);
        let mut txn = db.begin_owned_txn();
        write(&mut txn, &[(row.clone(), 1)]).unwrap();
        txn.commit().unwrap();
        expected.push(row);
        let mut open_txn = db.begin_owned_txn();
        write(&mut open_txn, &[(task(1_000, "open", 0), 1)]).unwrap();

        let copy = dir.0.join(format!("copy_{id}"));
        crash_copy::crash_copy(&dir.0.join("db"), &copy);
        open_txn.abort().unwrap();
        let copy = open(&copy);
        assert_eq!(rows(&copy), expected);
        assert!(copy.cdc_degradation().is_none());
    }
}

/// Undo own changes, apply foreign ones and repeat the own ones, once with every step written to
/// fdb and once only the difference. Also 40,000 transactions on the same five rows.
///
/// ```text
/// cargo test --release -p frt-sim --test fdb_facts -- --ignored --nocapture
/// ```
#[test]
#[ignore = "measures, and says something only in a release build on an idle computer"]
fn times() {
    let dir = TempDir::new();
    let db = open(&dir.0);
    sql(&db, TASKS);
    let title = |id: i64| format!("t{id}");
    let mut now: BTreeMap<i64, i64> = (0..20_000).map(|id| (id, 0)).collect();
    let start: Vec<_> = now.keys().map(|&id| (task(id, &title(id), 0), 1)).collect();
    let mut txn = db.begin_owned_txn();
    write(&mut txn, &start).unwrap();
    txn.commit().unwrap();
    sql(
        &db,
        "CREATE MATERIALIZED VIEW live REFRESH SYNC IN MEMORY AS SELECT id, votes FROM tasks WHERE votes >= 0",
    );

    println!("own | same row | new | every step | difference");
    for (own, same_row, new) in [
        (100, false, 1),
        (100, true, 1),
        (1_000, false, 1),
        (1_000, true, 1),
        (1_000, false, 1_000),
        (0, false, 1_000),
    ] {
        // Each change adds a vote, foreign ones to other rows.
        let own_row = |n: i64| if same_row { 0 } else { n };
        let steps: Vec<(i64, i64)> = (0..own)
            .rev()
            .map(|n| (own_row(n), -1))
            .chain((0..new).map(|n| (10_000 + n, 1)))
            .chain((0..own).map(|n| (own_row(n), 1)))
            .collect();
        // Before the first round, the own changes are applied.
        let mut txn = db.begin_owned_txn();
        for &(id, by) in &steps[steps.len() - own as usize..] {
            step(&mut txn, &mut now, id, by, &title);
        }
        txn.commit().unwrap();

        let mut every = Vec::new();
        let mut difference = Vec::new();
        for _ in 0..12 {
            let begin = Instant::now();
            let mut txn = db.begin_owned_txn();
            for &(id, by) in &steps {
                step(&mut txn, &mut now, id, by, &title);
            }
            txn.commit().unwrap();
            every.push(begin.elapsed());

            let begin = Instant::now();
            let mut txn = db.begin_owned_txn();
            let table = db.table_id("tasks").unwrap();
            let index = db.index_by_name("tasks_pkey").unwrap().index_id;
            let mut rows: BTreeMap<i64, (i64, i64)> = BTreeMap::new();
            for &(id, by) in &steps {
                let votes = rows.entry(id).or_insert_with(|| {
                    let found = txn.index_get(index, &[Value::Int64(id)]).unwrap();
                    let row = (found.into_iter())
                        .find_map(|row| txn.get(table, row).unwrap())
                        .unwrap();
                    let Value::Int64(votes) = row.values[2] else {
                        panic!("no number")
                    };
                    (votes, votes)
                });
                votes.1 += by;
            }
            let delta: Vec<_> = (rows.iter())
                .filter(|(_, (old, new))| old != new)
                .flat_map(|(&id, &(old, new))| {
                    now.insert(id, new);
                    [
                        (task(id, &title(id), old), -1),
                        (task(id, &title(id), new), 1),
                    ]
                })
                .collect();
            write(&mut txn, &delta).unwrap();
            txn.commit().unwrap();
            difference.push(begin.elapsed());
        }
        let [every, difference] = [every, difference].map(|mut times: Vec<Duration>| {
            times.sort();
            times[times.len() / 2]
        });
        println!("{own} | {same_row} | {new} | {every:.1?} | {difference:.1?}");
    }

    for part in 0..4 {
        let begin = Instant::now();
        for n in 0..10_000 {
            let mut txn = db.begin_owned_txn();
            step(&mut txn, &mut now, n % 5, 1, &title);
            txn.commit().unwrap();
        }
        println!("10,000 transactions, part {part}: {:.1?}", begin.elapsed());
    }
    let stats = db.view_memory_stats("live").unwrap();
    assert_eq!(stats.evicted_at, None, "the times are without a view");
}

/// Write one change of a row right away.
fn step(
    txn: &mut OwnedTransaction,
    now: &mut BTreeMap<i64, i64>,
    id: i64,
    by: i64,
    title: &impl Fn(i64) -> String,
) {
    let votes = now.get_mut(&id).unwrap();
    let old = task(id, &title(id), *votes);
    *votes += by;
    write(txn, &[(old, -1), (task(id, &title(id), *votes), 1)]).unwrap();
}

/// Print the smallest time for all views of an app with which none of them is given up during six
/// commits. The table has 100,000 other rows.
///
/// ```text
/// cargo test --release -p frt-sim --test fdb_facts times_of_views -- --ignored --nocapture
/// ```
fn time_views(what: &str, query: &str, counts: &[usize]) {
    const OTHERS: i64 = 100_000;
    let dir = TempDir::new();
    let mut config = DbConfig {
        sync_on_commit: false,
        ..DbConfig::default()
    };
    config.exec.in_memory_view_default_limit_step_ms = 50;
    config.exec.in_memory_view_user_limit_step_ms = 50;
    config.exec.in_memory_view_user_budget_bytes = 1 << 30;
    config.exec.in_memory_view_budget_bytes = 1 << 30;
    config.exec.user_views_in_memory_only = true;
    let db = Arc::new(Database::open(&dir.0, config).unwrap());
    sql(&db, TASKS);
    let row = |id: i64| task(id, &format!("t{id}"), id % 1_000);
    let mut txn = db.begin_owned_txn();
    let others: Vec<_> = (0..OTHERS).map(|id| (row(id), 1)).collect();
    write(&mut txn, &others).unwrap();
    txn.commit().unwrap();
    db.change_rights(&[
        "CREATE USER app",
        "GRANT SELECT ON tasks TO app",
        "GRANT CREATE VIEW ON DATABASE TO app",
    ])
    .unwrap();
    let mut app = SqlSession::new(Arc::clone(&db));
    app.set_user(Some("app")).unwrap();

    let mut next = OTHERS;
    for &count in counts {
        let names: Vec<_> = (0..count).map(|n| format!("{what}_{n}")).collect();
        // More rows never need less time.
        let mut limits = [10, 25, 50, 100, 250, 500, 1_000, 2_500]
            .into_iter()
            .peekable();
        for rows in [2_000, 5_000] {
            loop {
                let limit = *limits.peek().expect("a limit that is enough");
                let time = Some(Duration::from_millis(limit));
                for name in &names {
                    let sql = format!("CREATE MATERIALIZED VIEW {name} IN MEMORY AS {query}");
                    app.execute(&sql).unwrap();
                }
                let mut longest = Duration::ZERO;
                let enough = (0..6).all(|_| {
                    // Always new rows. Those that come back make each search in the index slower.
                    let delta: Vec<_> = (next..next + rows).map(|id| (row(id), 1)).collect();
                    next += rows;
                    let mut txn = db.begin_owned_txn();
                    write(&mut txn, &delta).unwrap();
                    txn.set_view_step_limits(time, time);
                    let begin = Instant::now();
                    txn.commit().unwrap();
                    longest = longest.max(begin.elapsed());
                    (names.iter()).all(|name| {
                        let stats = db.view_memory_stats(name);
                        stats.is_ok_and(|stats| stats.evicted_at.is_none())
                    })
                });
                for name in &names {
                    let sql = format!("DROP MATERIALIZED VIEW {name}");
                    app.execute(&sql).unwrap();
                }
                if enough {
                    println!(
                        "{count} {what} views, {rows} rows: {limit} ms are enough, the longest \
                         commit took {longest:.1?}"
                    );
                    break;
                }
                limits.next();
            }
        }
    }
}

#[test]
#[ignore = "measures, and says something only in a release build on an idle computer"]
fn times_of_views_with_lists() {
    let query = "SELECT id, title FROM tasks WHERE votes >= 0";
    time_views("list", query, &[1, 5, 20]);
}

#[test]
#[ignore = "measures, and says something only in a release build on an idle computer"]
fn times_of_views_with_sums() {
    let query = "SELECT votes, COUNT(*) AS n FROM tasks GROUP BY votes";
    time_views("sum", query, &[1, 5, 20]);
}

#[test]
#[ignore = "measures, and says something only in a release build on an idle computer"]
fn times_of_views_with_joins() {
    let query = "SELECT t.id, u.title FROM tasks t JOIN tasks u ON t.votes = u.id";
    time_views("join", query, &[1, 5]);
}

/// Why the store uses `look_ahead`, which is right for every query. With `next_batch_with_eof`, a query
/// of the second half whose receiver has allowed just enough for the last batch would wait for more,
/// and keep its version of the database until it times out.
#[test]
fn scans_do_not_announce_their_last_batch() {
    let dir = TempDir::new();
    let db = open(&dir.0);
    sql(&db, TASKS);
    sql(
        &db,
        "INSERT INTO tasks SELECT n, 't' || CAST(n AS VARCHAR), n % 10 FROM generate_series(1, 20000) AS s (n)",
    );
    let announced = |query: &str| {
        let session = SqlSession::new(Arc::clone(&db));
        let mut stream = session.execute_stream(query).unwrap();
        let mut announced = false;
        while let Some(batch) = stream.next_batch_with_eof() {
            assert!(!announced, "a batch after the last one: {query}");
            announced = batch.unwrap().1;
        }
        announced
    };
    let looks_ahead = |query: &str| {
        let session = SqlSession::new(Arc::clone(&db));
        let mut stream = session.execute_stream(query).unwrap();
        let mut more = true;
        while let Some(batch) = stream.next_batch() {
            batch.unwrap();
            assert!(more, "a batch after the last one: {query}");
            more = stream.look_ahead().unwrap();
        }
        assert!(!more, "no batch after one was promised: {query}");
    };
    for query in [
        "SELECT id FROM tasks",
        "SELECT id FROM tasks WHERE id = 5",
        "SELECT id FROM tasks WHERE id > 19000",
        "SELECT id FROM tasks LIMIT 5000",
        "SELECT id FROM tasks ORDER BY title",
        "SELECT votes, COUNT(*) FROM tasks GROUP BY votes",
        "SELECT a.id FROM tasks a JOIN tasks b ON a.id = b.id",
    ] {
        assert!(announced(query), "{query}");
        looks_ahead(query);
    }
    for query in [
        "SELECT id FROM tasks WHERE id <= 4096",
        "SELECT id FROM tasks WHERE id + 0 <= 5",
        "SELECT id FROM tasks UNION ALL SELECT id FROM tasks WHERE id + 0 < 0",
    ] {
        assert!(!announced(query), "{query}");
        looks_ahead(query);
    }
}

/// The store prepares the queries of an app while its tables are empty, and does not do it again as
/// they grow. fdb plans them again by itself. Also with a second index that begins with `space`,
/// which for an empty table is as good as the key. That includes recursive queries since fdb
/// `4dbc924`.
#[test]
fn prepared_queries_follow_tables_that_grow() {
    let dir = TempDir::new();
    let db = open(&dir.0);
    sql(
        &db,
        "CREATE TABLE tasks (space BIGINT NOT NULL, id BIGINT NOT NULL, list BIGINT, PRIMARY KEY (space, id))",
    );
    sql(
        &db,
        "CREATE TABLE lists (space BIGINT NOT NULL, id BIGINT NOT NULL, name TEXT, PRIMARY KEY (space, id))",
    );
    sql(&db, "CREATE INDEX tasks_list ON tasks (space, list)");
    let mut session = SqlSession::new(Arc::clone(&db));
    // With the most rows that each may read when there are 20,000 tasks.
    let queries = [
        ("SELECT list FROM tasks WHERE space = $1 AND id = $2", 2),
        ("SELECT id FROM tasks WHERE space = $1 AND list = $2", 40),
        (
            "SELECT t.id, l.name FROM tasks t JOIN lists l ON l.space = t.space AND l.id = t.list
             WHERE t.space = $1 AND t.list = $2",
            60,
        ),
        (
            "SELECT t.id, l.name FROM tasks t LEFT JOIN lists l ON l.space = t.space AND l.id = t.list
             WHERE t.space = $1 AND t.id = $2",
            4,
        ),
    ];
    let prepared = queries.map(|(query, most)| (session.prepare(query).unwrap(), query, most));
    // Tasks 500, 25 and 1. fdb may read the whole table for a step, so no fixed number fits.
    let recursive = "WITH RECURSIVE above (id, list) AS (
             SELECT id, list FROM tasks WHERE space = $1 AND id = $2
             UNION
             SELECT t.id, t.list FROM above a JOIN tasks t ON t.space = $1 AND t.id = a.list
         ) SELECT id FROM above";
    let chain = session.prepare(recursive).unwrap();
    let empty = chain.plan();
    let params = [Value::Int64(1), Value::Int64(500)];
    let mut all: Vec<_> = prepared.iter().map(|(statement, ..)| statement).collect();
    all.push(&chain);
    for statement in &all {
        session.execute_prepared(statement, &params).unwrap();
    }
    for (first, last) in [(1, 100), (101, 2_000), (2_001, 20_000)] {
        sql(
            &db,
            &format!(
                "INSERT INTO tasks SELECT 1, n, n / 20 FROM generate_series({first}, {last}) AS s (n)"
            ),
        );
        sql(
            &db,
            &format!(
                "INSERT INTO lists SELECT 1, n, 'List' FROM generate_series({first} / 20 + 1, {last} / 20) AS s (n)"
            ),
        );
        for table in ["tasks", "lists"] {
            // Without this, it takes a moment.
            db.refresh_statistics(db.table_id(table).unwrap()).unwrap();
        }
        for statement in &all {
            session.execute_prepared(statement, &params).unwrap();
        }
    }
    for (statement, query, most) in &prepared {
        session.execute_prepared(statement, &params).unwrap();
        let read = session.last_exec_stats().rows_scanned;
        assert!(read <= *most, "{read} rows for {query}");
    }
    assert!(!Arc::ptr_eq(&empty, &chain.plan()), "the plan for no rows");
    let new = session.prepare(recursive).unwrap();
    let read = [&chain, &new].map(|statement| {
        session.execute_prepared(statement, &params).unwrap();
        session.last_exec_stats().rows_scanned
    });
    assert!(read[0] <= read[1], "{read:?} rows, the second one is new");
}

/// What live queries rely on.
mod live {
    use fdb::{Error, EvictionReason, SqlResult, StatementKind};

    use super::*;

    fn open_live(path: &Path) -> Arc<Database> {
        open_buffering(path, false)
    }

    fn open_buffering(path: &Path, buffer: bool) -> Arc<Database> {
        let mut config = DbConfig {
            sync_on_commit: false,
            always_buffer_logical_deltas: buffer,
            ..DbConfig::default()
        };
        config.exec.in_memory_view_user_budget_bytes = 64 << 20;
        config.exec.user_views_in_memory_only = true;
        config.exec.in_memory_view_default_limit_step_ms = 50;
        config.exec.in_memory_view_user_limit_step_ms = 50;
        let db = Arc::new(Database::open(path, config).unwrap());
        sql(&db, TASKS);
        db
    }

    fn user(db: &Arc<Database>, name: &str, rights: &str) -> SqlSession {
        db.change_rights(&[
            &format!("CREATE USER {name}"),
            &format!("GRANT {rights} ON tasks TO {name}"),
            &format!("GRANT CREATE VIEW ON DATABASE TO {name}"),
        ])
        .unwrap();
        let mut session = SqlSession::new(Arc::clone(db));
        session.set_allowed(&[StatementKind::Query, StatementKind::Schema]);
        session.set_user(Some(name)).unwrap();
        session
    }

    fn insert(db: &Arc<Database>, id: i64, votes: i64) {
        sql(
            db,
            &format!("INSERT INTO tasks VALUES ({id}, 't{id}', {votes})"),
        );
    }

    fn view(session: &mut SqlSession, name: &str, query: &str) -> fdb::Result<SqlResult> {
        session.execute(&format!(
            "CREATE MATERIALIZED VIEW {name} IN MEMORY AS {query}"
        ))
    }

    /// The rows of the next change, or `None` if there is none.
    fn next(reader: &mut fdb::ViewReader) -> fdb::Result<Option<(u64, usize)>> {
        let Some(mut change) = reader.next_batch()? else {
            return Ok(None);
        };
        let mut rows = 0;
        while let Some(batch) = change.rows.next_batch()? {
            rows += batch.num_rows();
        }
        Ok(Some((change.commit_ts, rows)))
    }

    #[test]
    fn buffering_includes_a_write_before_the_first_view() {
        for buffer in [false, true] {
            let dir = TempDir::new();
            let db = open_buffering(&dir.0, buffer);
            let mut app = user(&db, "app", "SELECT");
            let mut txn = db.begin_owned_txn();
            write(&mut txn, &[(task(1, "a", 0), 1)]).unwrap();
            view(&mut app, "live", "SELECT id FROM tasks").unwrap();
            let (mut reader, mut snapshot) =
                app.open_view_cdc_reader_with_snapshot("live").unwrap();
            assert!(snapshot.next_batch().unwrap().is_none());
            let committed = txn.commit();
            if buffer {
                assert_eq!(next(&mut reader).unwrap(), Some((committed.unwrap(), 1)));
            } else {
                assert!(
                    matches!(committed, Err(Error::CdcConsumerRaced { .. })),
                    "{committed:?}"
                );
            }
            assert_eq!(next(&mut reader).unwrap(), None);
        }
    }

    #[test]
    fn a_reader_only_ends_if_its_user_reads_something_else() {
        let dir = TempDir::new();
        let db = open_live(&dir.0);
        let mut one = user(&db, "one", "SELECT, UPDATE");
        let mut two = user(&db, "two", "SELECT");
        view(&mut one, "v1", "SELECT id FROM tasks WHERE votes > 0").unwrap();
        view(&mut two, "v2", "SELECT id FROM tasks WHERE votes > 0").unwrap();
        let (mut first, _) = one.open_view_cdc_reader_with_snapshot("v1").unwrap();
        let (mut other, _) = two.open_view_cdc_reader_with_snapshot("v2").unwrap();
        db.change_rights(&[
            "REVOKE ALL ON tasks FROM one",
            "GRANT SELECT ON tasks TO one",
        ])
        .unwrap();
        assert_eq!(next(&mut first).unwrap(), None);
        insert(&db, 1, 1);
        assert_eq!(next(&mut first).unwrap().unwrap().1, 1);
        insert(&db, 2, 1);
        db.change_rights(&[
            "REVOKE ALL ON tasks FROM one",
            "GRANT SELECT (id, votes) ON tasks TO one",
        ])
        .unwrap();
        // Also what was waiting, and it says so again and again.
        for _ in 0..2 {
            let ended = next(&mut first);
            assert!(matches!(ended, Err(Error::RightsChanged(_))), "{ended:?}");
        }
        assert_eq!(next(&mut other).unwrap().unwrap().1, 1);
        assert!(db.get_view("v1").is_none());
        // The same without anything waiting, which is what a store with nothing to read sees.
        assert_eq!(next(&mut other).unwrap().unwrap().1, 1);
        db.change_rights(&["REVOKE ALL ON tasks FROM two"]).unwrap();
        let ended = next(&mut other);
        assert!(matches!(ended, Err(Error::RightsChanged(_))), "{ended:?}");
    }

    #[test]
    fn views_go_with_their_user() {
        let dir = TempDir::new();
        let db = open_live(&dir.0);
        let mut app = user(&db, "app", "SELECT");
        view(&mut app, "live", "SELECT id FROM tasks").unwrap();
        let (mut reader, _) = app.open_view_cdc_reader_with_snapshot("live").unwrap();
        db.change_rights(&["DROP USER app"]).unwrap();
        assert!(db.get_view("live").is_none());
        assert!(next(&mut reader).is_err());
    }

    #[test]
    fn a_failing_view_is_given_up_and_the_commit_goes_on() {
        let dir = TempDir::new();
        let db = open_live(&dir.0);
        let mut app = user(&db, "app", "SELECT");
        view(&mut app, "fails", "SELECT id, 1 / votes AS n FROM tasks").unwrap();
        view(&mut app, "works", "SELECT id FROM tasks").unwrap();
        view(
            &mut app,
            "slow",
            // With `b.id`, because fdb would otherwise join only the different votes of `b`.
            "SELECT a.id, b.id AS other FROM tasks a JOIN tasks b ON a.votes + b.votes < 0",
        )
        .unwrap();
        let open = |name| app.open_view_cdc_reader_with_snapshot(name).unwrap().0;
        let (mut fails, mut works, mut slow) = (open("fails"), open("works"), open("slow"));
        insert(&db, 1, 0);
        let reason = next(&mut fails);
        let Err(Error::ViewEvicted {
            reason: EvictionReason::Failed(_),
            ..
        }) = reason
        else {
            panic!("{reason:?}");
        };
        assert_eq!(next(&mut works).unwrap().unwrap().1, 1);
        // As long as the row is there, it cannot be created again.
        assert!(db.drop_view("fails").unwrap());
        assert!(view(&mut app, "fails", "SELECT id, 1 / votes AS n FROM tasks").is_err());

        sql(
            &db,
            "INSERT INTO tasks SELECT n + 10, 'x' || CAST(n AS VARCHAR), 1 FROM generate_series(1, 20000) AS s (n)",
        );
        let reason = next(&mut slow);
        let Err(Error::ViewEvicted { reason, .. }) = reason else {
            panic!("{reason:?}");
        };
        assert!(
            matches!(
                reason,
                EvictionReason::TooSlow { .. } | EvictionReason::UserTooSlow { .. }
            ),
            "{reason:?}"
        );
    }

    #[test]
    fn a_reader_that_is_not_read_fails_and_its_view_stays() {
        let dir = TempDir::new();
        let db = open_live(&dir.0);
        let mut app = user(&db, "app", "SELECT");
        view(&mut app, "live", "SELECT id, title FROM tasks").unwrap();
        let (mut reader, _) = app.open_view_cdc_reader_with_snapshot("live").unwrap();
        for id in 0..6_000 {
            insert(&db, id, 1);
        }
        let mut result = next(&mut reader);
        while matches!(result, Ok(Some(_))) {
            result = next(&mut reader);
        }
        assert!(
            matches!(result, Err(Error::CdcSlotExpired { .. })),
            "{result:?}"
        );
        assert!(app.open_view_cdc_reader_with_snapshot("live").is_ok());
    }

    #[test]
    fn a_commit_that_does_not_concern_a_view_tells_its_reader_nothing() {
        let dir = TempDir::new();
        let db = open_live(&dir.0);
        let mut app = user(&db, "app", "SELECT");
        view(&mut app, "live", "SELECT id FROM tasks WHERE votes = 7").unwrap();
        let (mut reader, _) = app.open_view_cdc_reader_with_snapshot("live").unwrap();
        let position = reader.position();
        insert(&db, 1, 1);
        assert_eq!(next(&mut reader).unwrap(), None);
        assert_eq!(reader.position(), position);
        insert(&db, 2, 7);
        let last = db.latest_commit_ts();
        assert_eq!(next(&mut reader).unwrap(), Some((last, 1)));
        // A column that the view does not show.
        sql(&db, "UPDATE tasks SET title = 'x' WHERE id = 2");
        assert_eq!(next(&mut reader).unwrap(), None);
    }

    fn count(session: &mut SqlSession) -> i64 {
        match session.execute("SELECT count(*) FROM tasks").unwrap() {
            SqlResult::Query { rows, .. } => match rows[0][0] {
                Value::Int64(count) => count,
                ref other => panic!("{other:?}"),
            },
            _ => panic!("no rows"),
        }
    }

    /// Once the last commit is known, all of its changes are there. A transaction that begins later
    /// is never before the position of a reader.
    #[test]
    fn readers_have_everything_up_to_the_last_commit() {
        let dir = TempDir::new();
        let db = open_live(&dir.0);
        let mut app = user(&db, "app", "SELECT");
        let create =
            "CREATE MATERIALIZED VIEW live IN MEMORY (contents = none) AS SELECT id FROM tasks";
        app.execute(create).unwrap();
        let writing = Arc::clone(&db);
        let writer = std::thread::spawn(move || (0..2_000).for_each(|id| insert(&writing, id, 1)));
        for _ in 0..200 {
            let mut reader = app.open_view_cdc_reader("live").unwrap();
            let mut session = SqlSession::new(Arc::clone(&db));
            session.execute("BEGIN").unwrap();
            let at = session.read_ts().unwrap();
            assert!(at >= reader.position());
            let mut seen = count(&mut session);
            session.execute("ROLLBACK").unwrap();
            let last = db.latest_commit_ts();
            let mut read = at;
            while let Some((commit, rows)) = next(&mut reader).unwrap() {
                if commit > at {
                    seen += rows as i64;
                    read = commit;
                }
            }
            assert!(read >= last, "{read} {last}");
            assert!(count(&mut session) >= seen);
        }
        writer.join().unwrap();
    }

    #[test]
    fn a_user_view_binds_the_same_values_as_a_query() {
        let dir = TempDir::new();
        let db = open_live(&dir.0);
        db.change_rights(&[
            "CREATE USER app",
            "GRANT SELECT ON tasks TO app WHERE id < 3",
            "GRANT CREATE VIEW ON DATABASE TO app",
        ])
        .unwrap();
        let mut app = SqlSession::new(Arc::clone(&db));
        app.set_user(Some("app")).unwrap();
        insert(&db, 1, 0);
        insert(&db, 2, 1);
        insert(&db, 3, 1);
        let sql = "SELECT title, $2 AS label FROM tasks WHERE votes = $1";
        let params = [Value::Int64(1), Value::VarChar("'; -- $1".into())];
        let SqlResult::Query { rows, .. } = app.execute_params(sql, &params).unwrap() else {
            panic!("expected rows");
        };
        assert_eq!(rows, [vec![Value::VarChar("t2".into()), params[1].clone()]]);
        app.create_in_memory_view_params("live", sql, &params, Default::default())
            .unwrap();
        let (reader, mut snapshot) = app.open_view_cdc_reader_with_snapshot("live").unwrap();
        let mut found = Vec::new();
        while let Some(batch) = snapshot.next_batch().unwrap() {
            batch.append_rows(&mut found).unwrap();
            assert!(
                batch
                    .weights_slice()
                    .is_none_or(|weights| weights.iter().all(|w| *w == 1))
            );
        }
        assert_eq!(found, rows);
        drop((reader, snapshot));
        db.drop_view("live").unwrap();
    }

    #[test]
    fn a_view_has_no_parameters() {
        let dir = TempDir::new();
        let db = open_live(&dir.0);
        let mut app = user(&db, "app", "SELECT");
        assert!(view(&mut app, "live", "SELECT id FROM tasks WHERE votes = $1").is_err());
    }
}
