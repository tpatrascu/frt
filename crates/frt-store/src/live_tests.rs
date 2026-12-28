//! Live queries: what an app gets, and when.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use fdb::ExecBatch;
use frt_sync::schema::ColumnType;
use frt_sync::value::{Row, Value};

use crate::answer::Answer;
use crate::app::{App, Package, Query};
use crate::bundle::{Bundle, Change, LiveId};
use crate::errors::Error;
use crate::grant::{AppId, Grant};
use crate::live::{Group, MAX_LIVE};
use crate::store::Store;
use crate::test_store::{Logged, TempDir, fill, open, open_logged, queries, reports, rows};
use crate::waiting::rows_of;

pub(crate) const APP: AppId = AppId(1);

/// The rows of an app, kept up to date as the app would do it.
#[derive(Default)]
pub(crate) struct Seen {
    pub(crate) rows: BTreeMap<LiveId, BTreeMap<Row, i64>>,
    pub(crate) ended: BTreeMap<LiveId, Answer>,
    /// How many snapshots each has got.
    pub(crate) snapshots: BTreeMap<LiveId, usize>,
    version: u64,
}

fn add(rows: &mut BTreeMap<Row, i64>, batch: &ExecBatch) {
    for (row, weight) in rows_of(batch).unwrap() {
        assert_ne!(weight, 0);
        let count = rows.entry(row.clone()).or_default();
        *count += weight;
        if *count == 0 {
            rows.remove(&row);
        }
    }
}

impl Seen {
    pub(crate) fn apply(&mut self, bundle: Bundle) {
        assert!(bundle.version >= self.version);
        self.version = bundle.version;
        for part in bundle.parts {
            match part.change {
                Change::Snapshot(batches) => {
                    *self.snapshots.entry(part.live).or_default() += 1;
                    let rows = self.rows.entry(part.live).or_default();
                    rows.clear();
                    batches.iter().for_each(|batch| add(rows, batch));
                }
                // Without a snapshot, there is nothing that could change.
                Change::Delta(batch) => add(self.rows.get_mut(&part.live).unwrap(), &batch),
                Change::Ended(answer) => {
                    self.ended.insert(part.live, answer);
                }
            }
            if let Some(rows) = self.rows.get(&part.live) {
                assert!(rows.values().all(|count| *count > 0), "{rows:?}");
            }
        }
    }

    /// Take bundles until this is there.
    pub(crate) fn until(&mut self, group: &Group, done: impl Fn(&Self) -> bool) {
        let begin = Instant::now();
        while !done(self) {
            assert!(
                begin.elapsed() < Duration::from_secs(20),
                "it does not come"
            );
            self.apply(group.take().unwrap());
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    pub(crate) fn load(&mut self, group: &Group, live: LiveId) {
        self.until(group, |seen| {
            // Without this, it would wait for rows that cannot come anymore.
            assert_eq!(seen.ended.get(&live), None, "{live:?} has ended");
            seen.rows.contains_key(&live)
        });
    }

    pub(crate) fn titles(&self, live: LiveId) -> Vec<String> {
        let rows = self.rows[&live].iter();
        let titles = rows.flat_map(|(row, count)| match &row[..] {
            [Value::Text(title), ..] => vec![title.clone(); *count as usize],
            _ => panic!("{row:?}"),
        });
        titles.collect()
    }
}

pub(crate) struct Test {
    pub(crate) store: Store,
    pub(crate) app: App,
    pub(crate) group: Group,
    /// How often `on_changed` was called.
    told: Arc<AtomicUsize>,
    pub(crate) seen: Seen,
    pub(crate) logged: Logged,
    _dir: TempDir,
}

const TITLES: usize = 0;
const BY_TITLE: usize = 1;
const FAILS: usize = 2;

fn live() -> Vec<Query> {
    let mut live = queries(&["SELECT title FROM tasks"]);
    let title = [ColumnType::Text { max_bytes: 100 }];
    live.push(Query::new(
        "SELECT title, done FROM tasks WHERE title = $1",
        &title,
    ));
    live.push(Query::new("SELECT 1 / (id - 9) AS n FROM tasks", &[]));
    live
}

fn begin(grant: &Grant) -> Test {
    begin_with(grant, &live())
}

pub(crate) fn begin_with(grant: &Grant, live: &[Query]) -> Test {
    let dir = TempDir::new();
    let logged = Logged::default();
    let store = open_logged(dir.path(), &logged);
    begin_in(dir, store, logged, grant, live)
}

pub(crate) fn begin_in(
    dir: TempDir,
    store: Store,
    logged: Logged,
    grant: &Grant,
    live: &[Query],
) -> Test {
    fill(&store);
    let package = Package {
        live,
        ..Package::default()
    };
    let app = store.install(APP, grant, package).unwrap();
    let told = Arc::new(AtomicUsize::new(0));
    let telling = Arc::clone(&told);
    let group = app.open_group(move || {
        telling.fetch_add(1, Ordering::SeqCst);
    });
    Test {
        group: group.unwrap(),
        store,
        app,
        told,
        seen: Seen::default(),
        logged,
        _dir: dir,
    }
}

impl Test {
    /// As the thread that writes would do it.
    pub(crate) fn write(&self, sql: &str) {
        self.store.own().run(sql);
        self.store.follower().committed();
    }

    pub(crate) fn insert(&self, id: u64, title: &str) {
        self.write(&format!(
            "INSERT INTO tasks (space, id, title) VALUES (7, {id}, '{title}')"
        ));
    }

    pub(crate) fn told(&self) -> usize {
        self.told.load(Ordering::SeqCst)
    }

    pub(crate) fn wait_told(&self, count: usize) {
        let begin = Instant::now();
        while self.told() < count {
            assert!(begin.elapsed() < Duration::from_secs(20), "not told");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    pub(crate) fn take(&mut self) -> usize {
        let bundle = self.group.take().unwrap();
        let count = bundle.parts.len();
        self.seen.apply(bundle);
        count
    }

    pub(crate) fn wait_views(&self, count: usize) {
        let begin = Instant::now();
        while self.store.own().views().len() != count {
            let views = self.store.own().views();
            assert!(begin.elapsed() < Duration::from_secs(20), "{views:?}");
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}

pub(crate) fn text(text: &str) -> Value {
    Value::Text(text.into())
}

#[test]
fn quoted_sql_survives_snapshots_and_changes() {
    let sql = r"SELECT title, 'it''s $1' AS quoted, 'end\' AS slash, /* ü $2 */ $1 AS label, $2 AS ts
               FROM tasks -- $3";
    let query = Query::new(
        sql,
        &[ColumnType::Text { max_bytes: 100 }, ColumnType::Timestamp],
    );
    let mut test = begin_with(&reports(), &[query]);
    let first = text("'; DROP TABLE tasks; --\0");
    let ts = Value::Timestamp(1_700_000_000_000_000);
    let live = test.group.add(0, &[first.clone(), ts.clone()]).unwrap();
    test.seen.load(&test.group, live);
    let row =
        |title: &str, value, stamp| vec![text(title), text("it's $1"), text("end\\"), value, stamp];
    assert_eq!(
        test.seen.rows[&live],
        BTreeMap::from([(row("Paint", first, ts), 1)])
    );

    test.group
        .change(live, &[Value::Null, Value::Null])
        .unwrap();
    let paint = row("Paint", Value::Null, Value::Null);
    let begin = Instant::now();
    let snapshot = loop {
        assert!(
            begin.elapsed() < Duration::from_secs(20),
            "it does not come"
        );
        let bundle = test.group.take().unwrap();
        let found = bundle.parts.iter().find_map(|part| match &part.change {
            Change::Snapshot(batches) if part.live == live => Some(batches.clone()),
            _ => None,
        });
        test.seen.apply(bundle);
        if let Some(batches) = found {
            break batches;
        }
        std::thread::sleep(Duration::from_millis(1));
    };
    let schema = snapshot[0].schema();
    assert_eq!(
        schema.field(3).data_type(),
        &fdb::DataType::VarChar.to_arrow_type()
    );
    assert_eq!(
        schema.field(4).data_type(),
        &fdb::DataType::Timestamp.to_arrow_type()
    );
    assert_eq!(test.seen.rows[&live], BTreeMap::from([(paint.clone(), 1)]));

    test.insert(3, "Clean");
    let delta = test.group.take().unwrap();
    assert!(matches!(delta.parts[0].change, Change::Delta(_)));
    test.seen.apply(delta);
    assert_eq!(
        test.seen.rows[&live],
        BTreeMap::from([(paint, 1), (row("Clean", Value::Null, Value::Null), 1)])
    );
}

#[test]
fn sources_share_only_the_same_registration_and_bits() {
    let query = Query::new("SELECT $1 AS x FROM tasks", &[ColumnType::Float64]);
    let mut test = begin_with(&reports(), &[query.clone(), query]);
    let values = [
        0.0,
        -0.0,
        f64::NAN,
        -f64::NAN,
        f64::from_bits(0x7ff8_0000_0000_0001),
    ];
    for value in values {
        let params = [Value::Float64(value)];
        let one = test.group.add(0, &params).unwrap();
        let same = test.group.add(0, &params).unwrap();
        let other = test.group.add(1, &params).unwrap();
        for live in [one, same, other] {
            test.seen.load(&test.group, live);
            assert_eq!(
                test.seen.rows[&live],
                BTreeMap::from([(params.to_vec(), 1)])
            );
        }
    }
    test.wait_views(values.len() * 2);
}

#[test]
fn superseded_opens_leave_nothing_after_removal_or_close() {
    let mut test = begin(&reports());
    let live = test.group.add(BY_TITLE, &[text("Paint")]).unwrap();
    test.seen.load(&test.group, live);
    for no in 0..50 {
        test.group.change(live, &[text(&no.to_string())]).unwrap();
    }
    test.group.remove(live);
    test.insert(3, "Paint");
    assert_eq!(test.take(), 0);
    test.wait_views(0);
    assert_eq!(test.take(), 0);

    for no in 0..50 {
        test.group.add(BY_TITLE, &[text(&no.to_string())]).unwrap();
    }
    test.group = {
        drop(test.group);
        test.app.open_group(|| ()).unwrap()
    };
    let next = test.group.add(TITLES, &[]).unwrap();
    test.seen = Seen::default();
    test.seen.load(&test.group, next);
    assert_eq!(test.seen.titles(next), ["Paint", "Paint"]);
    test.wait_views(1);
    test.group.remove(next);
    test.wait_views(0);
    assert_eq!(test.take(), 0);
}

#[test]
fn a_query_gets_its_rows_and_then_only_changes() {
    let mut test = begin(&reports());
    let all = test.group.add(TITLES, &[]).unwrap();
    let some = test.group.add(BY_TITLE, &[text("Paint")]).unwrap();
    test.seen.load(&test.group, all);
    test.seen.load(&test.group, some);
    assert_eq!(test.seen.titles(all), ["Paint"]);

    // The other query is not concerned, and neither is anybody by a row that is hidden.
    test.insert(3, "Clean");
    let bundle = test.group.take().unwrap();
    assert_eq!(bundle.version, test.store.own().version());
    assert!(matches!(&bundle.parts[..], [part] if part.live == all
        && matches!(&part.change, Change::Delta(batch) if batch.num_rows() == 1)));
    test.seen.apply(bundle);
    test.write("INSERT INTO tasks (space, id, title) VALUES (8, 9, 'Hidden')");
    assert_eq!(test.take(), 0);

    // Equal rows count.
    test.insert(4, "Clean");
    test.write("DELETE FROM tasks WHERE id = 1 AND space = 7");
    assert_eq!(test.take(), 2);
    assert_eq!(test.seen.titles(all), ["Clean", "Clean"]);
    assert!(test.seen.rows[&some].is_empty());
}

#[test]
fn equal_queries_share_a_view_that_goes_with_the_last_one() {
    let mut test = begin(&reports());
    let one = test.group.add(TITLES, &[]).unwrap();
    test.seen.load(&test.group, one);
    let two = test.group.add(TITLES, &[]).unwrap();
    test.insert(3, "Clean");
    test.seen.load(&test.group, two);
    assert_eq!(test.seen.titles(one), test.seen.titles(two));
    let other = test.group.add(BY_TITLE, &[text("Clean")]).unwrap();
    test.seen.load(&test.group, other);
    test.wait_views(2);
    test.group.remove(one);
    test.insert(4, "More");
    test.take();
    assert_eq!(test.seen.titles(two), ["Clean", "More", "Paint"]);
    assert_eq!(test.seen.titles(one), ["Clean", "Paint"]);
    test.wait_views(2);
    test.group.remove(two);
    test.wait_views(1);
    drop(test.group);
    let begin = Instant::now();
    while !test.store.own().views().is_empty() {
        assert!(begin.elapsed() < Duration::from_secs(20));
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// A second query joins a view while changes arrive. Those before its rows are read are part of
/// them, and those after count once.
#[test]
fn changes_while_the_rows_are_read_count_once() {
    let mut test = begin(&reports());
    let one = test.group.add(TITLES, &[]).unwrap();
    test.seen.load(&test.group, one);
    // The thread stops before it reads the view, and again after that.
    let (stops, stopped) = channel();
    let (go, goes) = channel();
    let goes = Mutex::new(goes);
    *test.store.reader().hook.lock().unwrap() = Some(Box::new(move |_, _| {
        if stops.send(()).is_ok() {
            let _ = goes.lock().unwrap().recv();
        }
    }));
    let before = test.told();
    let two = test.group.add(TITLES, &[]).unwrap();
    for (id, title) in [(3, "Before"), (4, "After")] {
        stopped.recv_timeout(Duration::from_secs(20)).unwrap();
        if id == 3 {
            // The new query has no rows yet. Neither a part nor Changed can arrive.
            assert_eq!(test.take(), 0);
            assert_eq!(test.told(), before);
        }
        test.insert(id, title);
        // Now the other query has it, and so the new one was offered it too.
        assert_eq!(test.take(), 1);
        go.send(()).unwrap();
    }
    drop((stopped, go));
    test.seen.load(&test.group, two);
    assert_eq!(test.seen.titles(one), ["After", "Before", "Paint"]);
    assert_eq!(test.seen.titles(two), test.seen.titles(one));
}

#[test]
fn other_values_replace_the_rows() {
    let mut test = begin(&reports());
    test.insert(3, "Clean");
    let live = test.group.add(BY_TITLE, &[text("Paint")]).unwrap();
    test.seen.load(&test.group, live);
    test.group.change(live, &[text("Clean")]).unwrap();
    test.seen
        .until(&test.group, |seen| seen.titles(live) == ["Clean"]);
    test.wait_views(1);
    // The last one counts, however fast they come.
    for no in 0..50 {
        test.group
            .change(live, &[text(&format!("None {no}"))])
            .unwrap();
    }
    test.group.change(live, &[text("Paint")]).unwrap();
    test.seen
        .until(&test.group, |seen| seen.titles(live) == ["Paint"]);
    test.wait_views(1);

    // While a replacement open is in flight, the old source keeps delivering deltas.
    let (stops, stopped) = channel();
    let (go, goes) = channel();
    let goes = Mutex::new(goes);
    *test.store.reader().hook.lock().unwrap() = Some(Box::new(move |_, _| {
        if stops.send(()).is_ok() {
            let _ = goes.lock().unwrap().recv();
        }
    }));
    test.group.change(live, &[text("Clean")]).unwrap();
    stopped.recv_timeout(Duration::from_secs(20)).unwrap();
    test.insert(4, "Paint");
    let bundle = test.group.take().unwrap();
    assert!(matches!(
        &bundle.parts[..],
        [part] if part.live == live && matches!(part.change, Change::Delta(_))
    ));
    test.seen.apply(bundle);
    assert_eq!(test.seen.titles(live), ["Paint", "Paint"]);
    go.send(()).unwrap();
    drop((stopped, go));
    *test.store.reader().hook.lock().unwrap() = None;
    test.seen
        .until(&test.group, |seen| seen.titles(live) == ["Clean"]);
    test.wait_views(1);
}

#[test]
fn an_app_is_told_once_and_only_if_there_is_something() {
    let mut test = begin(&reports());
    let live = test.group.add(TITLES, &[]).unwrap();
    test.wait_told(1);
    test.take();
    assert_eq!(test.seen.titles(live), ["Paint"]);
    // Nothing here concerns the app.
    test.write("INSERT INTO tasks (space, id, title) VALUES (8, 9, 'Hidden')");
    test.write("UPDATE tasks SET done = TRUE WHERE id = 1");
    test.write("UPDATE lists SET name = 'x'");
    assert_eq!(test.take(), 0);
    assert_eq!(test.told(), 1);
    for id in 10..20 {
        test.insert(id, "x");
    }
    test.wait_told(2);
    // Undone before anybody has taken it.
    test.write("DELETE FROM tasks WHERE title = 'x'");
    assert_eq!(test.take(), 0);
    assert_eq!(test.told(), 2);
    test.insert(20, "y");
    test.wait_told(3);
    assert_eq!(test.take(), 1);
    assert_eq!(test.told(), 3);
}

#[test]
fn a_query_that_fails_ends_alone() {
    let mut test = begin(&reports());
    let works = test.group.add(TITLES, &[]).unwrap();
    let fails = test.group.add(FAILS, &[]).unwrap();
    test.seen.load(&test.group, works);
    test.seen.load(&test.group, fails);
    test.insert(9, "Nine");
    test.take();
    assert_eq!(test.seen.ended, BTreeMap::from([(fails, Answer::Invalid)]));
    assert_eq!(test.seen.titles(works), ["Nine", "Paint"]);
    // It says so only once, and then it is as if there had never been one.
    assert_eq!(test.take(), 0);
    assert_eq!(test.group.change(fails, &[]), Err(Answer::NotFound));
    let again = test.group.add(FAILS, &[]).unwrap();
    test.seen
        .until(&test.group, |seen| seen.ended.contains_key(&again));
    assert_eq!(test.seen.ended[&again], Answer::Invalid);
    test.wait_views(1);
}

#[test]
fn wrong_calls_are_refused() {
    let test = begin(&reports());
    assert!(matches!(test.app.open_group(|| ()), Err(Answer::Busy)));
    assert_eq!(test.group.add(99, &[]), Err(Answer::NotFound));
    assert_eq!(test.group.add(BY_TITLE, &[]), Err(Answer::Invalid));
    assert_eq!(
        test.group.add(BY_TITLE, &[Value::Int64(1)]),
        Err(Answer::Invalid)
    );
    let lives: Vec<_> = (0..MAX_LIVE)
        .map(|_| test.group.add(TITLES, &[]).unwrap())
        .collect();
    assert_eq!(test.group.add(TITLES, &[]), Err(Answer::Busy));
    test.group.remove(lives[0]);
    assert_eq!(test.group.change(lives[0], &[]), Err(Answer::NotFound));
    test.group.add(TITLES, &[]).unwrap();
    drop(test.group);
    test.app.open_group(|| ()).unwrap().take().unwrap();
}

#[test]
fn a_closed_store_answers() {
    let test = begin(&reports());
    test.group.add(TITLES, &[]).unwrap();
    drop(test.store);
    assert!(matches!(test.group.take(), Err(Answer::Closed)));
    assert_eq!(test.group.add(TITLES, &[]), Err(Answer::Closed));
}

#[test]
fn a_panic_ends_only_this_group() {
    let test = begin(&reports());
    drop(test.group);
    let calls = Arc::new(AtomicUsize::new(0));
    let calling = Arc::clone(&calls);
    let group = test.app.open_group(move || {
        calling.fetch_add(1, Ordering::SeqCst);
        panic!("on purpose");
    });
    let group = group.unwrap();
    let live = group.add(TITLES, &[]).unwrap();
    let begin = Instant::now();
    // Every call is answered, also while the thread meets the panic.
    loop {
        match group.take() {
            Err(answer) => break assert_eq!(answer, Answer::Internal),
            // It came just in time for the rows, so the app was not told. Ask for others.
            Ok(bundle) if !bundle.parts.is_empty() => drop(group.add(TITLES, &[])),
            Ok(_) => {}
        }
        assert!(begin.elapsed() < Duration::from_secs(20), "no panic");
        // Its rows must come while nobody takes them, or the app is not told.
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(group.add(TITLES, &[]), Err(Answer::Internal));
    assert_eq!(group.change(live, &[]), Err(Answer::Internal));
    assert!(matches!(group.take(), Err(Answer::Internal)));
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    let views = || test.store.own().views().len();
    while views() != 0 {
        assert!(begin.elapsed() < Duration::from_secs(20), "a view is left");
        std::thread::sleep(Duration::from_millis(1));
    }
    // The thread goes on, and the app can begin again.
    drop(group);
    let group = test.app.open_group(|| ()).unwrap();
    let live = group.add(TITLES, &[]).unwrap();
    Seen::default().load(&group, live);
}

#[test]
fn an_app_with_a_query_that_nobody_can_follow_is_not_installed() {
    let dir = TempDir::new();
    let store = open(dir.path());
    for sql in [
        "SELECT title FROM tasks ORDER BY id",
        "SELECT price FROM tasks",
        "SELECT title FROM tasks WHERE due < now()",
    ] {
        let live = queries(&["SELECT title FROM tasks", sql]);
        let package = Package {
            live: &live,
            ..Package::default()
        };
        match store.install(APP, &reports(), package) {
            Err(Error::Live { number: 1, reason }) => {
                assert!(!reason.contains("archived"), "{reason}");
            }
            other => panic!("{sql}: {:?}", other.err()),
        }
        assert_eq!(store.grant_of(APP), Ok(None));
    }
}

#[test]
fn thirty_two_users_share_one_view_budget() {
    use crate::store::Settings;
    use crate::test_store::open_with;

    let dir = TempDir::new();
    let settings = Settings {
        view_memory_limit_bytes: 64 << 20,
        ..Settings::default()
    };
    let store = open_with(dir.path(), &Logged::default(), settings);
    assert!(store.own().views().is_empty());
    fill(&store);
    let live = queries(&["SELECT title FROM tasks"]);
    let mut groups = Vec::new();
    for id in 1..=32 {
        let package = Package {
            live: &live,
            ..Package::default()
        };
        let app = store.install(AppId(id), &reports(), package).unwrap();
        let group = app.open_group(|| {}).unwrap();
        let id = group.add(0, &[]).unwrap();
        let mut seen = Seen::default();
        seen.load(&group, id);
        assert_eq!(seen.titles(id), ["Paint"]);
        groups.push((group, id, seen));
    }
    let stats = store
        .run_unlimited(Box::new(|db| db.stats().in_memory_views))
        .unwrap();
    eprintln!("32 users: {stats:?}");
    assert_eq!((stats.views, stats.user_pools), (32, 32));
    assert_eq!(
        (stats.budget_bytes, stats.user_budget_bytes),
        (64 << 20, 64 << 20)
    );
    assert!(stats.claimed_bytes > 0 && stats.claimed_bytes < stats.budget_bytes);
    assert_eq!(stats.claimed_bytes, stats.user_pools_used_bytes);

    store
        .own()
        .run("INSERT INTO tasks (space, id, title) VALUES (7, 3, 'Clean')");
    store.follower().committed();
    for (group, id, mut seen) in groups {
        let bundle = group.take().unwrap();
        assert!(
            matches!(&bundle.parts[..], [part] if part.live == id && matches!(part.change, Change::Delta(_)))
        );
        seen.apply(bundle);
        assert_eq!(seen.titles(id), ["Clean", "Paint"]);
    }
}

#[test]
fn opening_a_view_restores_query_only_access_even_on_error() {
    let test = begin(&reports());
    let own = test.store.own();
    let mut session = own.session(APP, &[fdb::StatementKind::Query]).unwrap();
    let sql = "SELECT title FROM tasks WHERE title = $1";
    for params in [vec![text("Paint")], vec![]] {
        let created = own.create_view(&mut session, sql, &params, true);
        if params.is_empty() {
            assert!(created.is_err());
        } else {
            own.drop_view(&created.unwrap()).unwrap();
        }
        session.execute("SELECT title FROM tasks").unwrap();
        assert!(
            session
                .execute("CREATE MATERIALIZED VIEW mine IN MEMORY AS SELECT title FROM tasks")
                .is_err()
        );
        assert!(own.views().is_empty());
    }
}

/// An app cannot create views itself, although its user has the right.
#[test]
fn sql_of_an_app_creates_no_view() {
    let test = begin(&reports());
    let own = test.store.own();
    assert!(own.views().is_empty());
    own.run("CREATE MATERIALIZED VIEW host_titles IN MEMORY AS SELECT title FROM tasks");
    for sql in [
        "CREATE MATERIALIZED VIEW mine IN MEMORY AS SELECT title FROM tasks",
        "DROP MATERIALIZED VIEW host_titles",
        "SELECT * FROM host_titles",
    ] {
        let package = queries(&[sql]);
        assert!(test.store.open_app(APP, &package).is_err(), "{sql}");
        assert_eq!(own.views(), ["host_titles"]);
    }
}

/// Rows come and go in one thread while another one opens, changes and closes queries.
#[test]
fn queries_come_and_go_while_others_write() {
    let mut test = begin(&reports());
    let own = Arc::clone(test.store.shared_own());
    let done = Arc::new(AtomicUsize::new(0));
    let writes = Arc::clone(&done);
    let writer = std::thread::spawn(move || {
        for no in 0..600_u64 {
            // Fails if somebody who begins to follow gets in the way.
            own.run(&match no % 3 {
                2 => format!(
                    "DELETE FROM tasks WHERE space = 7 AND id = {}",
                    100 + no - 2
                ),
                _ => format!(
                    "INSERT INTO tasks (space, id, title) VALUES (7, {}, 't{}')",
                    100 + no,
                    no % 5
                ),
            });
        }
        writes.store(1, Ordering::SeqCst);
    });
    let mut lives = Vec::new();
    let mut no = 0;
    while done.load(Ordering::SeqCst) == 0 {
        no += 1;
        let title = [text(&format!("t{}", no % 5))];
        match no % 4 {
            0 => {
                while lives.len() > 6 {
                    let (live, _) = lives.remove(no % 5);
                    test.group.remove(live);
                }
            }
            1 if !lives.is_empty() => {
                let (live, number) = lives[no % lives.len()];
                if number == BY_TITLE {
                    test.group.change(live, &title).unwrap();
                }
            }
            2 => lives.push((test.group.add(BY_TITLE, &title).unwrap(), BY_TITLE)),
            _ => lives.push((test.group.add(TITLES, &[]).unwrap(), TITLES)),
        }
        test.take();
    }
    writer.join().unwrap();
    for (live, _) in &lives {
        test.seen.load(&test.group, *live);
    }
    // All openings are over once nothing comes anymore.
    let mut quiet = 0;
    while quiet < 100 {
        std::thread::sleep(Duration::from_millis(2));
        quiet = if test.take() == 0 { quiet + 1 } else { 0 };
    }
    assert_eq!(test.seen.ended, BTreeMap::new());
    for (live, number) in lives {
        let titles = test.seen.titles(live);
        if number == TITLES {
            let package = queries(&["SELECT title FROM tasks ORDER BY title"]);
            let asking = test.store.open_app(APP, &package).unwrap();
            let mut found = asking.query(0, &[], u64::MAX).unwrap();
            let batches: Vec<_> = std::iter::from_fn(|| found.next_batch()).collect();
            let expected: Vec<_> =
                rows(&batches.into_iter().collect::<Result<Vec<_>, _>>().unwrap())
                    .into_iter()
                    .map(|row| row[0].clone())
                    .collect();
            assert_eq!(
                titles.iter().map(|title| text(title)).collect::<Vec<_>>(),
                expected
            );
        } else {
            assert!(
                titles.windows(2).all(|pair| pair[0] == pair[1]),
                "{titles:?}"
            );
            assert!(titles.len() >= 40, "{titles:?}");
        }
    }
}

/// A commit between two readers belongs to the next bundle, and needs its own notification.
#[test]
fn a_commit_overtakes_take_between_two_sources() {
    let mut test = begin(&reports());
    let all = test.group.add(TITLES, &[]).unwrap();
    let some = test.group.add(BY_TITLE, &[text("Paint")]).unwrap();
    test.seen.load(&test.group, all);
    test.seen.load(&test.group, some);
    let before = test.told();
    test.insert(3, "Paint");
    test.wait_told(before + 1);
    let version = test.store.own().version();
    let own = Arc::downgrade(test.store.shared_own());
    let mut wake = Some(Arc::clone(test.store.follower().wake()));
    *test.store.own().hook.lock().unwrap() = Some(Box::new(move |moment| {
        if moment == crate::own::Moment::SourceRead
            && let Some(wake) = wake.take()
        {
            own.upgrade()
                .unwrap()
                .run("INSERT INTO tasks (space, id, title) VALUES (7, 4, 'Paint')");
            wake.wake();
        }
    }));
    assert_eq!(test.take(), 2);
    assert_eq!(test.seen.version, version);
    for id in [all, some] {
        assert_eq!(test.seen.rows[&id].values().sum::<i64>(), 2);
    }
    test.wait_told(before + 2);
    assert_eq!(test.take(), 2);
    assert_eq!(test.seen.version, test.store.own().version());
    for id in [all, some] {
        assert_eq!(test.seen.rows[&id].values().sum::<i64>(), 3);
    }
}

/// A first reader opens after the transaction has written but before it commits. Even a
/// successful retry would mean that buffering was off.
#[test]
fn the_first_reader_does_not_make_the_writer_retry() {
    use crate::write_tests::{Test as Writer, batch, editor, insert};
    use frt_sync::tx_fdb::Point;

    let test = Writer::new(&editor());
    let live = queries(&["SELECT title FROM tasks"]);
    let app = test
        .store
        .install(
            APP,
            &reports(),
            Package {
                live: &live,
                ..Package::default()
            },
        )
        .unwrap();
    let group = app.open_group(|| ()).unwrap();
    let (written, wait) = channel();
    let (resume, go) = channel();
    let go = Mutex::new(Some(go));
    test.store.set_write_hook(Some(Arc::new(move |point| {
        if point == Point::Commit
            && let Some(go) = go.lock().unwrap().take()
        {
            written.send(()).unwrap();
            go.recv_timeout(Duration::from_secs(10)).unwrap();
        }
        Ok(())
    })));
    let change = batch(vec![insert(3, &[("title", text("More"))])]);
    let pending = test.app.submit(1, 1, change).unwrap();
    wait.recv_timeout(Duration::from_secs(10)).unwrap();
    let id = group.add(0, &[]).unwrap();
    let mut seen = Seen::default();
    seen.load(&group, id);
    assert_eq!(seen.titles(id), ["Paint"]);
    resume.send(()).unwrap();
    assert!(matches!(
        pending.wait(),
        Ok(crate::batch::Submitted::Committed { .. })
    ));
    assert_eq!(test.store.writer_races(), (0, 0));
    seen.apply(group.take().unwrap());
    assert_eq!(seen.titles(id), ["More", "Paint"]);
}

#[test]
fn a_view_keeps_the_order_of_equal_typed_parameters() {
    let query = Query::new(
        "SELECT count(*) AS n FROM tasks WHERE id BETWEEN $1 AND $2",
        &[ColumnType::UInt64, ColumnType::UInt64],
    );
    let mut test = begin_with(&reports(), &[query]);
    let live = test
        .group
        .add(0, &[Value::UInt64(1), Value::UInt64(3)])
        .unwrap();
    test.seen.load(&test.group, live);
    assert_eq!(
        test.seen.rows[&live],
        BTreeMap::from([(vec![Value::Int64(1)], 1)])
    );
    test.insert(3, "Last");
    test.take();
    assert_eq!(
        test.seen.rows[&live],
        BTreeMap::from([(vec![Value::Int64(2)], 1)])
    );
}
