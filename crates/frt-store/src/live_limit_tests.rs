//! Live queries when the rights change, when limits are reached and when fdb gives up a view.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use arrow_data::ArrayData;
use fdb::{Error as Fdb, EvictionReason, ExecBatch};
use frt_sync::schema::ColumnType;
use frt_sync::value::Value;

use crate::answer::{Answer, answer};
use crate::app::{Package, Query};
use crate::bundle::{Bundle, Change, LiveId};
use crate::grant::{AppId, Grant};
use crate::live_tests::{APP, Seen, Test, begin_in, begin_with, text};
use crate::store::{Settings, Store};
use crate::test_store::{Logged, ME, TempDir, names, queries, reports, schema_with_titles};

const PATIENCE: Duration = Duration::from_secs(20);

/// Whether a text is anywhere in the memory of a batch.
fn contains(batch: &ExecBatch, text: &str) -> bool {
    fn found(data: &ArrayData, text: &[u8]) -> bool {
        let mut buffers = data.buffers().iter();
        buffers.any(|buffer| {
            let bytes = buffer.as_slice();
            bytes.windows(text.len()).any(|part| part == text)
        }) || data.child_data().iter().any(|child| found(child, text))
    }
    let columns = batch.batch.columns();
    (columns.iter()).any(|column| found(&column.to_data(), text.as_bytes()))
}

fn batches(bundle: &Bundle) -> impl Iterator<Item = &ExecBatch> {
    bundle.parts.iter().flat_map(|part| match &part.change {
        Change::Snapshot(batches) => &batches[..],
        Change::Delta(batch) => std::slice::from_ref(batch),
        Change::Ended(_) => &[],
    })
}

fn with_condition(condition: &str) -> Grant {
    let mut grant = reports();
    grant.tables[0].condition = Some(condition.into());
    grant
}

fn long_titles() -> Test {
    let live = queries(&[
        "SELECT title FROM tasks",
        "SELECT DISTINCT title FROM tasks",
        "SELECT title FROM tasks WHERE done",
    ]);
    let dir = TempDir::new();
    let settings = Settings {
        log: Arc::new(|_, text| eprintln!("log: {text}")),
        views_ms: 5_000,
        ..Settings::default()
    };
    let schema = schema_with_titles(1 << 20);
    let store = Store::open_unsynced(dir.path(), schema, ME.clone(), settings).unwrap();
    let mut grant = reports();
    grant.limits.query_ms = 30_000;
    begin_in(dir, store, Logged::default(), &grant, &live)
}

impl Test {
    /// Insert so many rows whose titles have so many bytes and are all different, in one commit.
    fn insert_long(&self, from: usize, count: usize, bytes: usize) {
        let (long, to) = ("x".repeat(bytes), from + count - 1);
        self.write(&format!(
            "INSERT INTO tasks (space, id, title) SELECT 7, n, '{long}' || CAST(n AS VARCHAR)
             FROM generate_series({from}, {to}) AS s (n)"
        ));
    }
}

impl Test {
    /// Change the rights when the next reader of a view is about to be opened.
    fn change_before_reader(&self, grant: Grant) {
        let own = Arc::downgrade(self.store.shared_own());
        *self.store.own().before_reader.lock().unwrap() = Some(Box::new(move || {
            own.upgrade().unwrap().change_grant(APP, &grant).unwrap();
        }));
    }

    fn changed_before_reader(&self) -> bool {
        self.store.own().before_reader.lock().unwrap().is_none()
    }

    fn until_known(&mut self, live: LiveId) {
        self.seen.until(&self.group, |seen| {
            seen.rows.contains_key(&live) || seen.ended.contains_key(&live)
        });
    }
}

const BY_TITLE: &str = "SELECT title, count(*) AS n FROM tasks GROUP BY title";

/// fdb drops the view after it was created and before anybody reads it. The query is still allowed,
/// with a view that has rows or as a list.
#[test]
fn a_view_can_be_gone_before_its_first_reader() {
    for sql in [BY_TITLE, "SELECT title FROM tasks"] {
        let mut test = begin_with(&with_condition("title = 'Paint'"), &queries(&[sql]));
        test.change_before_reader(with_condition("title <> 'Secret'"));
        let id = test.group.add(0, &[]).unwrap();
        test.until_known(id);
        assert!(test.changed_before_reader());
        assert!(test.seen.ended.is_empty(), "{:?}", test.logged.take());
        assert_eq!(test.seen.titles(id), ["Old", "Paint"]);
        test.wait_views(1);
    }
}

/// The same with a view that others already read. The thread for changes mostly notices it first, so
/// it has to wait until the reader has failed.
#[test]
fn a_view_can_be_gone_before_its_next_reader() {
    let grant = with_condition("title = 'Paint'");
    let mut test = begin_with(&grant, &queries(&[BY_TITLE]));
    let first = test.group.add(0, &[]).unwrap();
    test.seen.load(&test.group, first);
    let own = Arc::downgrade(test.store.shared_own());
    let (arrived, wait) = channel();
    let (go, held) = channel();
    *test.store.own().before_reader.lock().unwrap() = Some(Box::new(move || {
        arrived.send(()).unwrap();
        held.recv_timeout(PATIENCE).unwrap();
        let grant = with_condition("title <> 'Secret'");
        own.upgrade().unwrap().change_grant(APP, &grant).unwrap();
    }));
    let second = test.group.add(0, &[]).unwrap();
    wait.recv_timeout(PATIENCE).unwrap();
    let follower = test.store.follower().hold.lock().unwrap();
    go.send(()).unwrap();
    let begin = Instant::now();
    while test.store.reader().states(APP) != (0, 0) {
        assert!(begin.elapsed() < PATIENCE, "the reader does not end");
        std::thread::sleep(Duration::from_millis(1));
    }
    drop(follower);
    test.until_known(second);
    test.take();
    assert!(test.seen.ended.is_empty(), "{:?}", test.logged.take());
    for live in [first, second] {
        assert_eq!(test.seen.titles(live), ["Old", "Paint"]);
    }
    test.wait_views(1);
}

/// If the new rights do not allow the query, it still ends.
#[test]
fn a_view_that_is_gone_does_not_hide_a_lost_right() {
    let mut grant = reports();
    grant.tables[0].read = names(&["space", "id", "title", "done"]);
    let grouped = "SELECT due, count(*) AS n FROM tasks GROUP BY due";
    for (sql, is_shared) in [
        ("SELECT due FROM tasks", false),
        (grouped, false),
        (grouped, true),
    ] {
        let mut test = begin_with(&reports(), &queries(&[sql]));
        if is_shared {
            let first = test.group.add(0, &[]).unwrap();
            test.seen.load(&test.group, first);
        }
        test.change_before_reader(grant.clone());
        let id = test.group.add(0, &[]).unwrap();
        (test.seen).until(&test.group, |seen| seen.ended.contains_key(&id));
        assert!(test.changed_before_reader());
        test.take();
        assert_eq!(test.seen.ended.len(), 1 + usize::from(is_shared));
        assert!((test.seen.ended.values()).all(|answer| *answer == Answer::Revoked));
        test.wait_views(0);
    }
}

#[test]
fn a_change_of_rights_replaces_what_the_app_reads() {
    let live = queries(&[
        "SELECT title FROM tasks",
        "SELECT name FROM lists",
        "SELECT due FROM tasks",
    ]);
    let mut test = begin_with(&reports(), &live);
    let ids = [0, 1, 2].map(|no| test.group.add(no, &[]).unwrap());
    for live in ids {
        test.seen.load(&test.group, live);
    }
    let [titles, lists, due] = ids;

    // The app cannot change anything anymore, but reads the same.
    let mut grant = reports();
    grant.tables[0].update.clear();
    test.store.change_grant(APP, &grant).unwrap();
    assert_eq!(test.take(), 0);

    // A row that waits, and that the app may not see anymore.
    let told = test.told();
    test.insert(3, "Secret");
    test.wait_told(told + 1);
    grant.tables[0].condition = Some("title <> 'Secret'".into());
    grant.tables[0].read = names(&["space", "id", "title"]);
    test.store.change_grant(APP, &grant).unwrap();
    let bundle = test.group.take().unwrap();
    assert!(batches(&bundle).all(|batch| !contains(batch, "Secret")));
    test.seen.apply(bundle);
    // Everything with one bundle. The other table is as before.
    assert_eq!(test.seen.titles(titles), ["Old", "Paint"]);
    assert_eq!(test.seen.ended, BTreeMap::from([(due, Answer::Revoked)]));
    assert_eq!(
        test.seen.snapshots,
        BTreeMap::from([(titles, 2), (lists, 1), (due, 1)])
    );
    test.insert(4, "Clean");
    assert_eq!(test.take(), 1);
    assert_eq!(test.seen.titles(titles), ["Clean", "Old", "Paint"]);

    // The rows are ready, but were not taken before the change.
    let told = test.told();
    test.group.add(0, &[]).unwrap();
    test.wait_told(told + 1);
    grant.tables[0].condition = Some("title = 'Paint'".into());
    test.store.change_grant(APP, &grant).unwrap();
    assert_eq!(test.take(), 2);
    assert!(test.seen.rows.values().all(|rows| rows.len() == 1));

    test.store.remove(APP).unwrap();
    test.take();
    assert_eq!(test.seen.ended.len(), 4);
    assert!(
        test.seen
            .ended
            .values()
            .all(|answer| *answer == Answer::Revoked)
    );
    let late = test.group.add(0, &[]).unwrap();
    let group = &test.group;
    test.seen
        .until(group, |seen| seen.ended.contains_key(&late));
    assert_eq!(test.seen.ended[&late], Answer::Revoked);
    test.wait_views(0);
}

/// While others write and the app takes bundles, its rights change all the time. After each change,
/// nothing of what it has lost arrives, and another app notices nothing.
#[test]
fn nothing_hidden_arrives_after_a_change_of_rights() {
    const CHANGES: usize = 1_000;
    let live = [
        Query::new("SELECT id, title FROM tasks", &[]),
        Query::new("SELECT title, count(*) AS n FROM tasks GROUP BY title", &[]),
        Query::new("SELECT id, due FROM tasks", &[]),
    ];
    let mut test = begin_with(&reports(), &live);
    let package = Package {
        live: &live,
        ..Package::default()
    };
    let other = test.store.install(AppId(2), &reports(), package).unwrap();
    let other = other.open_group(|| ()).unwrap();
    let mut others = Seen::default();
    for number in 0..3 {
        test.group.add(number, &[]).unwrap();
        let live = other.add(number, &[]).unwrap();
        others.load(&other, live);
    }
    let stop = Arc::new(AtomicBool::new(false));
    let (stopped, own) = (Arc::clone(&stop), Arc::clone(test.store.shared_own()));
    let wake = Arc::clone(test.store.follower().wake());
    let writer = std::thread::spawn(move || {
        // Not with the session of the host, or a change of rights would wait for its lock.
        let write = |sql: String| {
            own.run_unlimited(Box::new(move |db| {
                fdb::SqlSession::new(Arc::clone(db)).execute(&sql).unwrap();
            }));
        };
        let mut no = 0;
        while !stopped.load(Ordering::Relaxed) {
            no += 1;
            let id = 10 + no % 40;
            write(format!("DELETE FROM tasks WHERE space = 7 AND id = {id}"));
            write(format!(
                "INSERT INTO tasks (space, id, title, due) VALUES (7, {id}, '{}{}', {})",
                ["red", "blue"][no % 2],
                no % 6,
                "TIMESTAMP '2001-02-03 04:05:06'"
            ));
            wake.wake();
        }
    });
    let mut deltas = 0;
    let mut lives: Vec<_> = Vec::new();
    for no in 0..CHANGES {
        let (hidden, shown) = [("red", "blue"), ("blue", "red")][no % 2];
        let mut grant = with_condition(&format!("title LIKE '{shown}%'"));
        grant.tables[0].update.clear();
        let has_due = no % 3 == 0;
        if !has_due {
            grant.tables[0].read = names(&["space", "id", "title"]);
        }
        test.store.change_grant(APP, &grant).unwrap();
        if lives.len() < 3 {
            lives.push(test.group.add(no % 2, &[]).unwrap());
        }
        for _ in 0..1 + no % 3 {
            let bundle = test.group.take().unwrap();
            for batch in batches(&bundle) {
                assert!(!contains(batch, hidden), "change {no}");
            }
            let is_delta = |part: &crate::bundle::Part| matches!(part.change, Change::Delta(_));
            deltas += bundle.parts.iter().filter(|part| is_delta(part)).count();
            test.seen.apply(bundle);
            for rows in test.seen.rows.values() {
                for row in rows.keys() {
                    let hides =
                        |value: &Value| matches!(value, Value::Text(t) if t.starts_with(hidden));
                    assert!(!row.iter().any(hides), "change {no}: {row:?}");
                }
            }
        }
        for (live, answer) in std::mem::take(&mut test.seen.ended) {
            assert_eq!(answer, Answer::Revoked, "{live:?}");
            test.seen.rows.remove(&live);
        }
        if has_due {
            test.group.add(2, &[]).unwrap();
        }
        others.apply(other.take().unwrap());
    }
    stop.store(true, Ordering::Relaxed);
    writer.join().unwrap();
    assert!(deltas > 0);
    assert!(
        others.snapshots.values().all(|count| *count == 1),
        "{:?}",
        others.snapshots
    );
    assert_eq!(others.ended, BTreeMap::new());
}

#[test]
fn an_app_that_takes_nothing_uses_a_fixed_amount_of_memory() {
    // Without optimization, reading 100,000 rows takes longer than a query may.
    const COMMITS: u64 = if cfg!(debug_assertions) {
        10_000
    } else {
        100_000
    };
    let live = queries(&[
        "SELECT id, title FROM tasks",
        "SELECT title, id FROM tasks WHERE id > 5",
        "SELECT count(*) AS n FROM tasks",
    ]);
    let mut test = begin_with(&reports(), &live);
    let taken = test.group.add(0, &[]).unwrap();
    test.seen.load(&test.group, taken);
    let told = test.told();
    let others = [1, 2, 0].map(|number| test.group.add(number, &[]).unwrap());
    test.wait_told(told + 1);
    let row = |id: u64| {
        let title = format!("a title with some length {id}");
        let row = crate::test_store::task(7, id, &title, false);
        row.iter().map(frt_sync::tx_fdb::to_fdb).collect()
    };
    for id in 0..COMMITS {
        let rows = vec![row(10 + id)];
        test.store.own().insert_rows("tasks", rows).unwrap();
        test.store.follower().committed();
    }
    // Everything comes with one bundle.
    test.take();
    for live in [taken, others[0], others[2]] {
        assert_eq!(
            test.seen.rows[&live].len() as u64,
            COMMITS + u64::from(live != others[0])
        );
    }
    let count = vec![Value::Int64(COMMITS as i64 + 1)];
    assert_eq!(test.seen.rows[&others[1]], BTreeMap::from([(count, 1)]));
    assert_eq!(test.seen.ended, BTreeMap::new());
    // The first rows were small, so little could wait. Then the thread was not that far behind.
    let [waiting, _] = test.app.peaks();
    assert!(waiting < 1 << 20, "{waiting}");
}

/// More waits than the rows themselves need, so these replace it.
#[test]
fn too_many_changes_become_a_snapshot() {
    let mut test = long_titles();
    let live = test.group.add(0, &[]).unwrap();
    test.seen.load(&test.group, live);
    test.insert_long(10, 5, 1_000);
    assert_eq!(test.take(), 1);
    assert_eq!(test.seen.snapshots[&live], 1);
    // 100 kB, and the smallest limit is 64 KiB.
    let told = test.told();
    test.insert_long(20, 100, 1_000);
    test.wait_told(told + 1);
    assert_eq!(test.take(), 1);
    assert_eq!(test.seen.snapshots[&live], 2);
    assert_eq!(test.seen.rows[&live].len(), 106);
    // Now the rows need more, so the same is a change again.
    test.insert_long(200, 60, 1_000);
    assert_eq!(test.take(), 1);
    assert_eq!(test.seen.snapshots[&live], 2);
    assert_eq!(test.seen.rows[&live].len(), 166);
}

#[test]
fn all_queries_together_have_a_limit_for_changes() {
    let mut test = long_titles();
    // 5 MB, so each query can have changes of 4 MiB.
    test.insert_long(1_000, 500, 10_000);
    // They share a view, but each has its own changes.
    let lives = [0; 5].map(|no| test.group.add(no, &[]).unwrap());
    let small = test.group.add(2, &[]).unwrap();
    for live in lives {
        test.seen.load(&test.group, live);
    }
    test.seen.load(&test.group, small);
    // 3.7 MB for each of the five.
    for no in 0..37 {
        test.insert_long(2_000 + 10 * no, 10, 10_000);
    }
    test.write("UPDATE tasks SET done = TRUE WHERE id = 1");
    test.take();
    let snapshots = lives.map(|live| test.seen.snapshots[&live]);
    assert_eq!(snapshots.iter().sum::<usize>(), 6, "{snapshots:?}");
    assert_eq!(test.seen.snapshots[&small], 1);
    assert_eq!(test.seen.rows[&small].len(), 1);
    for live in lives {
        assert_eq!(test.seen.rows[&live].len(), 871);
    }
    let [waiting, _] = test.app.peaks();
    assert!(waiting <= 17 << 20, "{waiting}");
}

#[test]
fn a_result_that_is_too_large_ends_alone() {
    let mut test = long_titles();
    let small = test.group.add(2, &[]).unwrap();
    test.seen.load(&test.group, small);
    // 15 MB for each. Four fit into what can be ready, and a fifth one does not.
    test.insert_long(1_000, 150, 100_000);
    // Lists would read their rows one after the other, so the app could take them in between.
    let held = test.store.follower().hold.lock().unwrap();
    let lives = [1; 5].map(|no| test.group.add(no, &[]).unwrap());
    drop(held);
    let group = &test.group;
    test.seen.until(group, |seen| {
        (lives.iter()).all(|live| seen.rows.contains_key(live) || seen.ended.contains_key(live))
    });
    let kept = lives[0];
    assert_eq!(
        test.seen.ended,
        BTreeMap::from([(lives[4], Answer::TooLarge)])
    );
    let [_, ready] = test.app.peaks();
    assert!(ready <= 64 << 20, "{ready}");
    // Together with the last ones, the rows need more than 16 MiB. A change alone does not end it.
    test.insert_long(2_000, 30, 100_000);
    test.take();
    assert!(test.seen.rows.contains_key(&kept));
    let live = test.group.add(0, &[]).unwrap();
    let group = &test.group;
    test.seen
        .until(group, |seen| seen.ended.contains_key(&live));
    assert_eq!(test.seen.ended[&live], Answer::TooLarge);
    assert_eq!(test.seen.snapshots[&small], 1);
    assert!(!test.seen.ended.contains_key(&small));
}

/// A view that needs too much memory is given up. It cannot be created again, and says why.
#[test]
fn views_that_need_too_much_memory_end() {
    let mut test = long_titles();
    let small = test.group.add(2, &[]).unwrap();
    let live = test.group.add(1, &[]).unwrap();
    test.seen.load(&test.group, small);
    test.seen.load(&test.group, live);
    for no in 0..7 {
        test.insert_long(1_000 + 100 * no, 100, 100_000);
    }
    let group = &test.group;
    test.seen
        .until(group, |seen| seen.ended.contains_key(&live));
    assert_eq!(test.seen.ended[&live], Answer::TooLarge);
    assert!(!test.seen.ended.contains_key(&small));
}

/// The thread was too slow to read a view. The rows come again, and the log says so.
#[test]
fn a_reader_that_was_too_slow_begins_again() {
    let mut test = begin_with(&reports(), &queries(&["SELECT title FROM tasks"]));
    let live = test.group.add(0, &[]).unwrap();
    test.seen.load(&test.group, live);
    let held = test.store.follower().hold.lock().unwrap();
    for id in 0..6_000 {
        let row = crate::test_store::task(7, 10 + id, "x", false);
        let row = row.iter().map(frt_sync::tx_fdb::to_fdb).collect();
        test.store.own().insert_rows("tasks", vec![row]).unwrap();
    }
    drop(held);
    test.take();
    assert_eq!(test.seen.titles(live).len(), 6_001);
    assert_eq!(test.seen.snapshots[&live], 2);
    let logged = test.logged.take();
    assert_eq!(logged.len(), 1, "{logged:?}");
    assert!(logged[0].contains("too slow"), "{logged:?}");
    test.wait_views(1);
}

#[test]
fn a_view_that_is_given_up_comes_back_once() {
    let live = queries(&[
        "SELECT 1 / (id - 9) AS n FROM tasks",
        "SELECT title FROM tasks",
        "SELECT 2 / (id - 9) AS n FROM tasks",
    ]);
    let mut test = begin_with(&reports(), &live);
    let [fails, works, other] = [0, 1, 2].map(|no| test.group.add(no, &[]).unwrap());
    for live in [fails, works, other] {
        test.seen.load(&test.group, live);
    }
    let fail = |test: &Test| {
        test.insert(9, "Nine");
        // The thread has to see it before the row is gone.
        let begin = Instant::now();
        while !test
            .logged
            .take()
            .iter()
            .any(|line| line.contains("division by zero"))
        {
            assert!(begin.elapsed() < PATIENCE, "nothing was given up");
            std::thread::sleep(Duration::from_millis(1));
        }
        test.write("DELETE FROM tasks WHERE id = 9");
    };
    fail(&test);
    test.take();
    // As if nothing had happened, except that the rows came again.
    assert_eq!(test.seen.ended, BTreeMap::new());
    assert_eq!(
        test.seen.snapshots,
        BTreeMap::from([(fails, 2), (works, 1), (other, 2)])
    );
    test.insert(4, "Four");
    assert_eq!(test.take(), 3);

    // Another query with the same text does not help.
    test.group.remove(fails);
    let again = test.group.add(0, &[]).unwrap();
    test.seen.load(&test.group, again);
    fail(&test);
    test.take();
    // Only now it is certain that the pause has begun. The log knows of the failure before.
    let paused = Instant::now();
    let expected = [(again, Answer::Invalid), (other, Answer::Invalid)];
    assert_eq!(test.seen.ended, BTreeMap::from(expected));
    // Nor does another group. What needs no new view goes on.
    let same = test.group.add(1, &[]).unwrap();
    test.seen.load(&test.group, same);
    test.group = {
        drop(test.group);
        test.app.open_group(|| ()).unwrap()
    };
    test.wait_views(0);
    test.seen = Seen::default();
    let refused = test.group.add(1, &[]).unwrap();
    test.seen
        .until(&test.group, |seen| seen.ended.contains_key(&refused));
    assert_eq!(test.seen.ended[&refused], Answer::Busy);
    assert!(
        paused.elapsed() < Duration::from_secs(9),
        "too slow to say something"
    );
    std::thread::sleep(Duration::from_secs(10).saturating_sub(paused.elapsed()));
    let live = test.group.add(0, &[]).unwrap();
    test.seen.load(&test.group, live);
}

#[test]
fn every_reason_to_give_up_a_view_has_an_answer() {
    let limit = Duration::from_millis(50);
    let (requested, bytes) = (2, 1);
    for (reason, expected) in [
        (
            EvictionReason::OutOfMemory {
                requested,
                limit: bytes,
            },
            Answer::TooLarge,
        ),
        (EvictionReason::TooSlow { limit }, Answer::Timeout),
        (EvictionReason::UserTooSlow { limit }, Answer::Timeout),
        (EvictionReason::Failed(String::new()), Answer::Invalid),
        (EvictionReason::Panicked(String::new()), Answer::Internal),
    ] {
        let (view, cause) = ("v".to_string(), "v".to_string());
        let at_commit_ts = 0;
        let err = Fdb::ViewEvicted {
            view,
            at_commit_ts,
            cause,
            reason,
        };
        assert_eq!(answer(&err), expected);
    }
}

/// Rows that do not come in time end only their own query, and the others go on.
#[test]
fn a_bundle_does_not_wait_for_ever() {
    let live = queries(&["SELECT title FROM tasks", "SELECT name FROM lists"]);
    let mut grant = reports();
    grant.limits.query_ms = 300;
    let mut test = begin_with(&grant, &live);
    let [titles, names] = [0, 1].map(|no| test.group.add(no, &[]).unwrap());
    test.seen.load(&test.group, titles);
    test.seen.load(&test.group, names);
    let (go, goes) = channel::<()>();
    let goes = Mutex::new(goes);
    *test.store.reader().hook.lock().unwrap() = Some(Box::new(move |_, _| {
        let _ = goes.lock().unwrap().recv();
    }));
    grant.tables[0].condition = None;
    test.store.change_grant(APP, &grant).unwrap();
    test.write("INSERT INTO lists (space, id, name) VALUES (7, 5, 'New')");
    // A new query holds up nobody, and is still to come.
    let new = test.group.add(1, &[]).unwrap();
    let begin = Instant::now();
    assert_eq!(test.take(), 2);
    let took = begin.elapsed();
    assert!(
        took >= Duration::from_millis(290) && took < Duration::from_secs(5),
        "{took:?}"
    );
    assert_eq!(test.seen.ended, BTreeMap::from([(titles, Answer::Timeout)]));
    assert_eq!(test.seen.titles(names), ["Home", "New"]);
    drop(go);
    let _ = new;
}

/// Taking other values while the rows for the last ones are missing gives only the new ones.
#[test]
fn other_values_replace_rows_that_are_lost() {
    let title = [ColumnType::Text { max_bytes: 100 }];
    let live = [Query::new(
        "SELECT title FROM tasks WHERE title = $1",
        &title,
    )];
    let mut test = begin_with(&reports(), &live);
    let live = test.group.add(0, &[text("Paint")]).unwrap();
    test.seen.load(&test.group, live);
    let mut grant = reports();
    grant.tables[0].condition = None;
    test.store.change_grant(APP, &grant).unwrap();
    test.group.change(live, &[text("Old")]).unwrap();
    assert_eq!(test.take(), 1);
    assert_eq!(test.seen.titles(live), ["Old"]);
    assert_eq!(test.seen.snapshots[&live], 2);
    test.wait_views(1);
}

/// A view that is too slow for a commit is given up, and the commit goes on.
#[test]
fn a_view_that_is_too_slow_ends_with_a_timeout() {
    let dir = TempDir::new();
    let logged = Logged::default();
    let settings = Settings {
        views_ms: 1,
        ..Settings::default()
    };
    let store = crate::test_store::open_with(dir.path(), &logged, settings);
    let live = queries(&[
        "SELECT a.id, b.id AS other FROM tasks a JOIN tasks b ON a.space + b.id + a.id < 0",
    ]);
    let mut grant = reports();
    grant.limits.query_ms = 30_000;
    let mut test = begin_in(dir, store, logged, &grant, &live);
    let slow = test.group.add(0, &[]).unwrap();
    test.seen.load(&test.group, slow);
    for no in 0..2 {
        let from = 150 * (no + 1);
        test.write(&format!(
            "INSERT INTO tasks (space, id, title) SELECT 7, n, 'x' FROM generate_series({from}, {}) AS s (n)",
            from + 149
        ));
        test.take();
        if no == 0 {
            // Creating it again is not limited to the time of a commit.
            assert_eq!(test.seen.ended, BTreeMap::new(), "{:?}", test.logged.take());
            assert_eq!(test.seen.snapshots[&slow], 2);
        }
    }
    assert_eq!(test.seen.ended, BTreeMap::from([(slow, Answer::Timeout)]));
}

fn unread_after(ms: u64) -> Grant {
    let mut grant = reports();
    grant.limits.unread_ms = ms;
    grant
}

/// A list, a view for its values and one more, each with its rows.
fn begin_unread(grant: &Grant) -> (Test, [LiveId; 3]) {
    let live = [
        "SELECT title FROM tasks",
        "SELECT DISTINCT title FROM tasks",
        "SELECT name FROM lists",
    ];
    let mut test = begin_with(grant, &queries(&live));
    let ids = [0, 1, 2].map(|number| test.group.add(number, &[]).unwrap());
    ids.iter().for_each(|id| test.seen.load(&test.group, *id));
    test.wait_views(3);
    (test, ids)
}

/// An app that takes nothing loses its views, and later gets all rows at once.
#[test]
fn unread_changes_cost_an_app_its_views() {
    let (mut test, ids) = begin_unread(&unread_after(200));
    // Nothing has changed, so nothing is unread, however long it takes.
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(test.store.own().views().len(), 3);
    let told = test.told();
    test.insert(20, "New");
    test.wait_told(told + 1);
    test.wait_views(0);
    // Nothing brings them back but the app.
    test.insert(21, "Newer");
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(test.store.own().views().len(), 0);
    assert_eq!(test.told(), told + 1);
    let snapshots = test.seen.snapshots.clone();
    // Also those that have not changed, because nobody knows it.
    assert_eq!(test.take(), 3);
    for id in ids {
        assert_eq!(test.seen.snapshots[&id], snapshots[&id] + 1);
    }
    for id in [ids[0], ids[1]] {
        assert_eq!(test.seen.titles(id), ["New", "Newer", "Paint"]);
    }
    assert_eq!(test.seen.titles(ids[2]), ["Home"]);
    assert_eq!(test.seen.ended, BTreeMap::new());
    test.wait_views(3);
    // From here on, only changes come again.
    test.insert(22, "Newest");
    assert_eq!(test.take(), 2);
    assert_eq!(test.seen.titles(ids[0]).len(), 4);
    assert_eq!(test.seen.snapshots[&ids[0]], snapshots[&ids[0]] + 1);
}

/// Resting often is no fault of a view, so it does not end the query as giving it up twice would.
#[test]
fn an_app_can_rest_as_often_as_it_wants() {
    let (mut test, ids) = begin_unread(&unread_after(20));
    for no in 0..5 {
        test.insert(20 + no, &format!("New {no}"));
        test.wait_views(0);
        assert_eq!(test.take(), 3);
        assert_eq!(test.seen.titles(ids[0]).len(), 2 + no as usize);
        assert_eq!(test.seen.ended, BTreeMap::new());
    }
}

/// An app that takes its bundles keeps its views, although each of them is older than the time.
#[test]
fn an_app_that_takes_everything_keeps_its_views() {
    let (mut test, ids) = begin_unread(&unread_after(400));
    let snapshots = test.seen.snapshots.clone();
    let begin = Instant::now();
    let mut no = 20;
    while begin.elapsed() < Duration::from_millis(1_200) {
        let told = test.told();
        test.insert(no, "New");
        test.wait_told(told + 1);
        test.take();
        no += 1;
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(test.seen.snapshots, snapshots);
    assert_eq!(test.seen.titles(ids[0]).len() as u64, no - 19);
}

/// The time counts from when the app was told, also if the user changes it meanwhile.
#[test]
fn the_time_for_unread_changes_can_change_meanwhile() {
    let (mut test, ids) = begin_unread(&unread_after(80_000_000));
    let told = test.told();
    test.insert(20, "New");
    test.wait_told(told + 1);
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(test.store.own().views().len(), 3);
    test.store.change_grant(APP, &unread_after(50)).unwrap();
    test.wait_views(0);
    assert_eq!(test.take(), 3);
    assert_eq!(test.seen.titles(ids[0]), ["New", "Paint"]);
    for ms in [0, 86_400_001] {
        assert!(test.store.change_grant(APP, &unread_after(ms)).is_err());
    }
}

/// What the app asks for while it takes nothing has to wait until it does.
#[test]
fn queries_of_an_app_that_rests_wait_for_it() {
    let (mut test, ids) = begin_unread(&unread_after(50));
    test.insert(20, "New");
    test.wait_views(0);
    let new = test.group.add(0, &[]).unwrap();
    // Its view is opened, but nobody takes its rows either.
    test.wait_views(1);
    test.wait_views(0);
    test.group.remove(ids[2]);
    test.take();
    test.seen.load(&test.group, new);
    for id in [ids[0], ids[1], new] {
        assert_eq!(test.seen.titles(id), ["New", "Paint"]);
    }
    assert_eq!(test.seen.ended, BTreeMap::new());
    test.wait_views(2);
}

/// Rights that are lost while the app rests are not forgotten.
#[test]
fn an_app_that_rests_can_lose_its_rights() {
    let (mut test, ids) = begin_unread(&unread_after(50));
    test.insert(20, "New");
    test.wait_views(0);
    let mut less = unread_after(50);
    less.tables.retain(|table| table.table != "lists");
    less.tables[0].condition = Some("title = 'New'".into());
    test.store.change_grant(APP, &less).unwrap();
    test.take();
    assert_eq!(test.seen.titles(ids[0]), ["New"]);
    assert_eq!(test.seen.titles(ids[1]), ["New"]);
    assert_eq!(test.seen.ended, BTreeMap::from([(ids[2], Answer::Revoked)]));
}

/// Only some queries can be read at once. If all of them together need longer than one query may, the
/// bundle still waits for them.
#[test]
fn many_queries_can_come_back_together() {
    const COUNT: u64 = 24;
    let title = [ColumnType::Text { max_bytes: 100 }];
    let live = [Query::new(
        "SELECT DISTINCT title FROM tasks WHERE title <> $1",
        &title,
    )];
    let mut grant = unread_after(50);
    grant.limits.query_ms = 2_000;
    let mut test = begin_with(&grant, &live);
    let ids: Vec<_> = (0..COUNT)
        .map(|no| test.group.add(0, &[text(&no.to_string())]).unwrap())
        .collect();
    ids.iter().for_each(|id| test.seen.load(&test.group, *id));
    test.insert(20, "New");
    test.wait_views(0);
    *test.store.reader().hook.lock().unwrap() = Some(Box::new(|_, _| {
        // The others wait meanwhile, and each query comes here a few times.
        std::thread::sleep(Duration::from_millis(100));
    }));
    let begin = Instant::now();
    test.take();
    assert!(begin.elapsed() > Duration::from_millis(grant.limits.query_ms));
    assert_eq!(test.seen.ended, BTreeMap::new());
    for id in ids {
        assert_eq!(test.seen.titles(id), ["New", "Paint"]);
    }
}

/// The time can end while a view is being opened. That must not begin again and again.
#[test]
fn a_view_is_not_opened_for_an_app_that_rests() {
    let (mut test, ids) = begin_unread(&unread_after(50));
    test.insert(20, "New");
    test.wait_views(0);
    let calls = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&calls);
    *test.store.reader().hook.lock().unwrap() = Some(Box::new(move |_, _| {
        counted.fetch_add(1, Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(150));
    }));
    let new = test.group.add(1, &[]).unwrap();
    std::thread::sleep(Duration::from_millis(1_000));
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    test.wait_views(0);
    *test.store.reader().hook.lock().unwrap() = None;
    test.take();
    test.seen.load(&test.group, new);
    for id in [ids[0], ids[1], new] {
        assert_eq!(test.seen.titles(id), ["New", "Paint"]);
    }
    assert_eq!(test.seen.ended, BTreeMap::new());
}
