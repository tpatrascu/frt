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
    CdcSubscription, Database, DbConfig, ExecBatch, IngestDelta, OwnedTransaction, SqlSession,
    Value,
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
