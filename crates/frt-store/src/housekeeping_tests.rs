//! Indexes for apps, `VACUUM` and checkpoints, while others read and write.

use std::collections::BTreeSet;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use fdb::{CancelToken, ExecBatch};
use frt_sync::schema::ColumnType;
use frt_sync::value::Value;

use crate::answer::Answer;
use crate::app::{App, Package, Query};
use crate::batch::{BatchStep, ChangeBatch, MAX_ROWS, Reject, RowStep, Submitted};
use crate::errors::Error;
use crate::grant::AppId;
use crate::index::Index;
use crate::limits::Rate;
use crate::live_tests::Seen;
use crate::own::Moment;
use crate::reader::QueryRows;
use crate::store::{Settings, Store};
use crate::test_store::{Logged, TempDir, ask, crash_copy, open_with, queries, reports};
use crate::write_tests::{
    APP, OTHER, SESSION, Test, all, content, delete, done, editor, insert, patient, text, update,
};

/// So often, an index is dropped while others read with it.
const DROPS: usize = 300;

fn fast() -> Settings {
    Settings {
        batch_rate: Rate {
            per_second: 1_000_000,
            burst: 1_000_000,
        },
        ..patient()
    }
}

/// Housekeeping begins almost at once.
fn eager() -> Settings {
    Settings {
        housekeeping_pause: Duration::from_millis(10),
        ..fast()
    }
}

fn quiet(store: &Store) {
    // The tests also write in ways that nobody else can.
    store.keeper().has_written();
    let begin = Instant::now();
    while !store.is_quiet() {
        assert!(
            begin.elapsed() < Duration::from_secs(20),
            "{:?}",
            store.housekeeping()
        );
        std::thread::sleep(Duration::from_millis(1));
    }
}

fn wanting(indexes: &[Index]) -> Package<'_> {
    Package {
        indexes,
        ..Package::default()
    }
}

/// The indexes on `tasks` and `lists` that exist, without those of the schema.
fn there(store: &Store) -> Vec<String> {
    store.own().app_indexes().into_iter().collect()
}

fn requested(store: &Store) -> Vec<String> {
    store.own().wanted_indexes().unwrap().into_iter().collect()
}

fn names(columns: &[&str]) -> Vec<String> {
    columns
        .iter()
        .map(|columns| format!("frt_index_{columns}_on_tasks"))
        .collect()
}

fn many_tasks(store: &Store, count: u64) {
    store.own().run(&format!(
        "INSERT INTO tasks (space, id, title) SELECT 7, i + 100, 'Task ' || i
         FROM generate_series(1, {count}) AS g(i)"
    ));
}

fn batch(steps: Vec<RowStep>) -> ChangeBatch {
    let steps = steps.into_iter().map(BatchStep::Row).collect();
    ChangeBatch { steps }
}

fn save(app: &App, session: u64, number: u64, steps: Vec<RowStep>) {
    let answer = app.submit(session, number, batch(steps)).unwrap().wait();
    assert!(
        matches!(answer, Ok(Submitted::Committed { .. })),
        "{answer:?}"
    );
}

fn data_bytes(path: &Path) -> u64 {
    path.join("data.pax").metadata().unwrap().len()
}

/// What fdb can use again.
fn free_bytes(store: &Store) -> u64 {
    let free = store.run_unlimited(Box::new(|db| db.stats().size.free_data_bytes));
    free.unwrap()
}

fn log_bytes(path: &Path) -> u64 {
    path.join("wal.log").metadata().unwrap().len()
}

#[test]
fn apps_share_an_index_until_the_last_one_is_gone() {
    let test = Test::with(&all(), eager());
    let store = &test.store;
    let due = Index::new("tasks", &["due"]);
    let done = Index::new("tasks", &["done", "due"]);
    let app = store.open_app(APP, wanting(&[due.clone(), done.clone()]));
    let other = store.install(OTHER, &reports(), wanting(&[due.clone(), due.clone()]));
    quiet(store);
    assert_eq!(there(store), names(&["3_4", "4"]));
    assert_eq!(store.housekeeping().indexes_created, 2);

    // Another package of the same app.
    drop(app.unwrap());
    store.open_app(APP, wanting(&[done])).unwrap();
    quiet(store);
    assert_eq!(there(store), names(&["3_4", "4"]));
    store.open_app(APP, &[]).unwrap();
    quiet(store);
    assert_eq!(there(store), names(&["4"]));
    drop(other.unwrap());
    store.remove(OTHER).unwrap();
    quiet(store);
    assert_eq!(there(store), [] as [String; 0]);
    let housekept = store.housekeeping();
    assert_eq!(
        (housekept.indexes_created, housekept.indexes_dropped),
        (2, 2)
    );
    assert_eq!(housekept.last_error, None);
}

#[test]
fn an_app_gets_only_the_indexes_that_its_grant_allows() {
    let test = Test::with(&all(), eager());
    let store = &test.store;
    let error = |package: &[Index]| match store.install(OTHER, &reports(), wanting(package)) {
        Err(Error::Index { number, reason }) => {
            assert_eq!(store.grant_of(OTHER), Ok(None));
            (number, reason)
        }
        Err(err) => panic!("{err}"),
        Ok(_) => panic!("accepted"),
    };
    let due = Index::new("tasks", &["due"]);
    let hidden = Index::new("tasks", &["price"]);
    let reason = "'tasks' has no column 'price'".to_owned();
    assert_eq!(error(&[due.clone(), hidden]), (1, reason));
    let four = ["due", "done", "title", "id"].map(|column| Index::new("tasks", &[column]));
    assert_eq!(error(&four), (3, "there can be only 3".into()));
    assert_eq!(requested(store), [] as [String; 0]);

    store
        .install(OTHER, &reports(), wanting(&four[..3]))
        .unwrap();
    quiet(store);
    assert_eq!(there(store), names(&["2", "3", "4"]));
    // The app no longer reads `due`, and may only have one of the two others.
    let mut less = reports();
    less.tables[0].read.retain(|name| name != "due");
    less.limits.indexes = 1;
    store.change_grant(OTHER, &less).unwrap();
    quiet(store);
    assert_eq!(there(store), names(&["2"]));
    assert_eq!(requested(store), there(store));
}

#[test]
fn queries_and_statements_use_a_new_index() {
    let mut test = Test::with(&all(), eager());
    let store = &test.store;
    many_tasks(store, 5_000);
    let sql = "SELECT id FROM tasks WHERE title = $1";
    let title = [ColumnType::Text { max_bytes: 100 }];
    let statement = "UPDATE tasks SET price = 1 WHERE space = 7 AND title = $1";
    let (query, statement) = ([Query::new(sql, &title)], [Query::new(statement, &title)]);
    let uses_index = || {
        let plan = store
            .own()
            .run("EXPLAIN SELECT id FROM tasks WHERE title = 'Task 7'");
        format!("{plan:?}").contains("frt_index_2_on_tasks")
    };
    let index = [Index::new("tasks", &["title"])];
    let package = |indexes| Package {
        queries: &query,
        statements: &statement,
        indexes,
        ..Package::default()
    };
    test.app = store.open_app(APP, package(&[])).unwrap();
    let wanted = [text("Task 7")];
    let found = vec![vec![Value::UInt64(107)]];
    assert_eq!(ask(&test.app, 0, &wanted).unwrap(), found);
    assert!(!uses_index());
    let old = test.app.kept_statement(0).lock().unwrap().clone().unwrap();

    store.open_app(APP, package(&index)).unwrap();
    quiet(store);
    assert!(uses_index());
    // The app that was opened before learns of it too.
    assert_eq!(ask(&test.app, 0, &wanted).unwrap(), found);
    let new = test.app.kept_statement(0).lock().unwrap().clone().unwrap();
    assert!(!Arc::ptr_eq(&old.1, &new.1));
    let change = |number| {
        let step = BatchStep::Sql {
            statement: 0,
            params: wanted.to_vec(),
        };
        let batch = ChangeBatch { steps: vec![step] };
        let answer = test.app.submit(SESSION, number, batch).unwrap().wait();
        assert!(
            matches!(answer, Ok(Submitted::Committed { .. })),
            "{answer:?}"
        );
    };
    change(1);

    // Both are prepared with the index now, and must work without it.
    store.open_app(APP, package(&[])).unwrap();
    quiet(store);
    assert!(!uses_index());
    assert_eq!(ask(&test.app, 0, &wanted).unwrap(), found);
    change(2);
    assert_eq!(test.logged.take(), [] as [String; 0]);
}

/// The whole result of a query of one column of text that has paused after its first batch.
fn finish(mut found: QueryRows, first: ExecBatch) -> Vec<String> {
    found.allow(u64::MAX);
    let rest = std::iter::from_fn(|| found.next_batch()).map(|batch| batch.unwrap());
    let mut titles = Vec::new();
    for batch in std::iter::once(first).chain(rest) {
        let mut rows = Vec::new();
        batch.append_rows(&mut rows).unwrap();
        titles.extend(rows.into_iter().map(|row| format!("{row:?}")));
    }
    titles.sort_unstable();
    titles
}

/// The same, for a query that nothing interrupts.
fn whole(app: &App) -> Vec<String> {
    let mut found = app.query(0, &[], 1).unwrap();
    let first = found.next_batch().unwrap().unwrap();
    finish(found, first)
}

/// Longer than anything here may take, so that only the test itself ends its queries.
fn long_queries(settings: Settings) -> Settings {
    Settings {
        query_open_time: Duration::from_secs(120),
        ..settings
    }
}

fn wait_until(store: &Store, what: &str, ready: impl Fn() -> bool) {
    let begin = Instant::now();
    while !ready() {
        let kept = store.housekeeping();
        assert!(
            begin.elapsed() < Duration::from_secs(20),
            "{what}: {kept:?}"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn an_index_is_dropped_while_a_query_is_open() {
    let test = Test::with(&all(), long_queries(eager()));
    let store = &test.store;
    many_tasks(store, 20_000);
    let index = [Index::new("tasks", &["title"])];
    let all_titles = queries(&["SELECT title FROM tasks"]);
    let package = Package {
        queries: &all_titles,
        indexes: &index,
        ..Package::default()
    };
    let app = store.open_app(APP, package).unwrap();
    quiet(store);
    let before = whole(&app);
    assert_eq!(before.len(), 20_003);
    // Pauses after the first batch.
    let mut found = app.query(0, &[], 1).unwrap();
    let first = found.next_batch().unwrap().unwrap();
    assert_eq!(there(store), names(&["2"]));
    store.open_app(APP, &all_titles).unwrap();
    wait_until(store, "the index stays", || there(store).is_empty());
    // Others can go on meanwhile.
    save(&app, SESSION, 1, vec![update(1, &[("title", text("b"))])]);
    assert_eq!(store.reader().paused(APP), 1);
    // Its pages are not free yet.
    let pages = || free_bytes(store);
    let kept = pages();

    assert!(finish(found, first) == before);
    assert_ne!(whole(&app), before);
    quiet(store);
    assert!(pages() > kept, "{} of {kept}", pages());
    assert_eq!(store.housekeeping().last_error, None);
}

/// fdb looks whether a statement can still be used, and only then takes its indexes. One that is
/// dropped in between must not become a fault that the app sees.
#[test]
fn a_query_does_not_notice_that_its_index_is_dropped_just_now() {
    let test = Test::with(&all(), patient());
    let store = &test.store;
    many_tasks(store, 2_000);
    // It takes the index once for each part, so there is a lot of time in between.
    let parts = (1..=30).map(|n| format!("SELECT id FROM tasks WHERE title = 'Task {n}'"));
    let sql = parts.collect::<Vec<_>>().join(" UNION ALL ");
    let sql = queries(&[&sql]);
    let index = &names(&["2"])[0];
    let never = CancelToken::new();
    let app = store.open_app(APP, &sql).unwrap();
    let over = AtomicBool::new(false);
    let asked = AtomicU64::new(0);
    std::thread::scope(|scope| {
        for _ in 0..3 {
            scope.spawn(|| {
                while !over.load(Ordering::Acquire) {
                    match ask(&app, 0, &[]) {
                        // Somebody else may have all the places.
                        Ok(_) | Err(Answer::Busy) => {}
                        Err(err) => {
                            over.store(true, Ordering::Release);
                            panic!("{err:?}: {:?}", test.logged.take());
                        }
                    }
                    asked.fetch_add(1, Ordering::Relaxed);
                }
            });
        }
        for _ in 0..DROPS {
            if over.load(Ordering::Acquire) {
                break;
            }
            store.own().create_index(index, &never).unwrap();
            let begin = asked.load(Ordering::Relaxed);
            while asked.load(Ordering::Relaxed) < begin + 4 && !over.load(Ordering::Acquire) {
                std::thread::yield_now();
            }
            while !store.own().drop_index(index).unwrap() {
                std::thread::yield_now();
            }
        }
        over.store(true, Ordering::Release);
    });
    assert_eq!(test.logged.take(), [] as [String; 0]);
}

/// The same for a live query. It begins again and again, because only its begin can use the index.
#[test]
fn a_live_query_does_not_notice_that_its_index_is_dropped_just_now() {
    let test = Test::with(&all(), patient());
    let store = &test.store;
    many_tasks(store, 2_000);
    let parts = (1..=30).map(|n| format!("SELECT title FROM tasks WHERE title = 'Task {n}'"));
    let sql = parts.collect::<Vec<_>>().join(" UNION ALL ");
    let live = &queries(&[&sql, "SELECT title FROM tasks WHERE title = 'Task 7'"]);
    let index = &names(&["2"])[0];
    let never = CancelToken::new();
    let package = Package {
        live,
        ..Package::default()
    };
    // Each has only one group.
    let apps = [11, 12, 13].map(|id| store.install(AppId(id), &all(), package).unwrap());
    let over = AtomicBool::new(false);
    let begun = AtomicU64::new(0);
    std::thread::scope(|scope| {
        for (app, number) in apps.iter().zip([0, 0, 1]) {
            let (over, begun) = (&over, &begun);
            scope.spawn(move || {
                let _ends = Ends(over);
                let group = app.open_group(|| {}).unwrap();
                while !over.load(Ordering::Acquire) {
                    let mut seen = Seen::default();
                    let id = group.add(number, &[]).unwrap();
                    seen.load(&group, id);
                    let count = if number == 0 { 30 } else { 1 };
                    assert_eq!(seen.titles(id).len(), count);
                    group.remove(id);
                    begun.fetch_add(1, Ordering::Relaxed);
                }
            });
        }
        let _ends = Ends(&over);
        for _ in 0..DROPS {
            store.own().create_index(index, &never).unwrap();
            let begin = begun.load(Ordering::Relaxed);
            while begun.load(Ordering::Relaxed) < begin + 2 && !over.load(Ordering::Acquire) {
                std::thread::yield_now();
            }
            while !store.own().drop_index(index).unwrap() {
                std::thread::yield_now();
            }
            if over.load(Ordering::Acquire) {
                break;
            }
        }
    });
    assert_eq!(test.logged.take(), [] as [String; 0]);
}

/// All others stop as well if one thread fails.
struct Ends<'a>(&'a AtomicBool);

impl Drop for Ends<'_> {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

/// Everything happens all the time, and nobody notices.
#[test]
fn nobody_fails_during_housekeeping() {
    let test = Test::with(
        &all(),
        Settings {
            housekeeping_pause: Duration::ZERO,
            max_log_bytes: 1 << 20,
            ..fast()
        },
    );
    let store = &test.store;
    let grant = editor();
    many_tasks(store, 2_000);
    let count = queries(&["SELECT id, title FROM tasks WHERE title >= 'a' AND id > 100"]);
    let (writer, reader) = (AppId(1), AppId(2));
    let writing = store.install(writer, &grant, &[]).unwrap();
    let reading = store.install(reader, &all(), &count).unwrap();
    let over = AtomicBool::new(false);
    std::thread::scope(|scope| {
        scope.spawn(|| {
            for number in 1..=400 {
                let id = 100 + number % 50 + 1;
                let title = text(&format!("a{number}"));
                save(&writing, 1, number, vec![update(id, &[("title", title)])]);
                let new = insert(10_000 + number, &[("title", text("a new one"))]);
                save(&writing, 2, number, vec![new]);
                if number % 2 == 0 {
                    save(&writing, 3, number, vec![delete(10_000 + number)]);
                }
            }
            over.store(true, Ordering::Release);
        });
        scope.spawn(|| {
            while !over.load(Ordering::Acquire) {
                ask(&reading, 0, &[]).unwrap();
            }
        });
        let columns = ["title", "due", "done", "price"];
        let mut round = 0;
        while !over.load(Ordering::Acquire) {
            let indexes = [0, 1].map(|n| Index::new("tasks", &[columns[(round + n) % 4]]));
            store.open_app(APP, wanting(&indexes)).unwrap();
            std::thread::sleep(Duration::from_millis(round as u64 % 7));
            round += 1;
        }
    });
    quiet(store);
    assert_eq!(there(store), requested(store));
    let kept = store.housekeeping();
    assert_eq!(kept.last_error, None);
    assert!(kept.indexes_created > 3 && kept.checkpoints > 3, "{kept:?}");
    let found = ask(&reading, 0, &[]).unwrap();
    let changed: BTreeSet<_> = (1..=400_u64)
        .rev()
        .take(50)
        .map(|n| (100 + n % 50 + 1, format!("a{n}")))
        .chain(
            (1..=400)
                .step_by(2)
                .map(|n| (10_000 + n, "a new one".into())),
        )
        .map(|(id, title)| format!("{:?}", vec![Value::UInt64(id), text(&title)]))
        .collect();
    let found: BTreeSet<_> = found.iter().map(|row| format!("{row:?}")).collect();
    assert_eq!(found, changed);
    assert_eq!(test.logged.take(), [] as [String; 0]);
}

/// Open a copy of the files, and check that it ends with the indexes that it says.
fn check_copy(moment: &str, copy: &TempDir, possible: &[Vec<String>]) {
    let store = open_with(copy.path(), &Logged::default(), eager());
    quiet(&store);
    let wanted = requested(&store);
    assert_eq!(there(&store), wanted, "{moment}");
    assert!(possible.contains(&wanted), "{moment}: {wanted:?}");
    assert_eq!(store.housekeeping().last_error, None, "{moment}");
}

#[test]
fn after_a_crash_the_indexes_are_as_requested() {
    // Without checkpoints, which a copy cannot be made of.
    let test = Test::new(&all());
    let store = &test.store;
    let copies = Arc::new(Mutex::new(Vec::new()));
    let (from, to) = (test.dir.path().to_owned(), Arc::clone(&copies));
    *store.own().hook.lock().unwrap() = Some(Box::new(move |moment| {
        let copy = TempDir::new();
        crash_copy::crash_copy(&from, copy.path());
        to.lock().unwrap().push((moment, copy));
    }));
    let until = |wanted: &[String]| {
        while there(store) != wanted {
            std::thread::sleep(Duration::from_millis(1));
        }
    };
    let index = |column| Index::new("tasks", &[column]);
    let (first, second) = (names(&["2", "4"]), names(&["3", "4"]));
    store
        .open_app(APP, wanting(&[index("title"), index("due")]))
        .unwrap();
    until(&first);
    store
        .open_app(APP, wanting(&[index("due"), index("done")]))
        .unwrap();
    until(&second);
    let mut less = all();
    less.limits.indexes = 1;
    store.change_grant(APP, &less).unwrap();
    until(&names(&["3"]));
    store.remove(APP).unwrap();
    until(&[]);
    // The index is gone from the list a little earlier than the store learns of it.
    while store.housekeeping().indexes_dropped < 3 {
        std::thread::sleep(Duration::from_millis(1));
    }
    *store.own().hook.lock().unwrap() = None;

    let copies = std::mem::take(&mut *copies.lock().unwrap());
    let count = |wanted| {
        (copies.iter())
            .filter(|(moment, _)| *moment == wanted)
            .count()
    };
    assert_eq!(count(Moment::IndexesNoted), 2);
    assert_eq!(count(Moment::IndexCreated), 3);
    assert_eq!(count(Moment::IndexDropped), 3);
    // New requests are noted before old ones are forgotten.
    let between = names(&["2", "3", "4"]);
    let possible = [first, between, second, names(&["3"]), vec![]];
    for (moment, copy) in copies {
        check_copy(&format!("{moment:?}"), &copy, &possible);
    }
}

#[test]
fn a_crash_while_an_index_is_built_begins_again() {
    let test = Test::new(&all());
    many_tasks(&test.store, 30_000);
    let index = [Index::new("tasks", &["title", "due"])];
    test.store.open_app(APP, wanting(&index)).unwrap();
    let mut copies = Vec::new();
    while there(&test.store).is_empty() && copies.len() < 6 {
        let copy = TempDir::new();
        crash_copy::crash_copy(test.dir.path(), copy.path());
        copies.push(copy);
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(!copies.is_empty());
    for copy in &copies {
        check_copy("building", copy, &[names(&["2_4"])]);
    }
}

#[test]
fn nobody_waits_for_an_index_that_is_no_longer_needed() {
    let test = Test::new(&all());
    let store = &test.store;
    many_tasks(store, 60_000);
    let index = [Index::new("tasks", &["title", "due"])];
    let begin = Instant::now();
    store.open_app(APP, wanting(&index)).unwrap();
    while there(store).is_empty() {
        std::thread::sleep(Duration::from_millis(1));
    }
    let whole = begin.elapsed();
    let other = [Index::new("tasks", &["title", "done"])];
    store.open_app(APP, wanting(&other)).unwrap();
    std::thread::sleep(whole / 10);
    store.open_app(APP, wanting(&index)).unwrap();
    // The other one is given up, so this returns long before it could be finished.
    let begin = Instant::now();
    drop(store.hold_housekeeping());
    let given_up = begin.elapsed();
    assert!(given_up < whole / 2, "{given_up:?} of {whole:?}");
    assert_eq!(there(store), names(&["2_4"]));
    assert_eq!(store.housekeeping().indexes_created, 1);

    store.open_app(APP, wanting(&other)).unwrap();
    std::thread::sleep(whole / 10);
    let begin = Instant::now();
    // The directory stays, because building would fail at once without it.
    drop((test.app, test.store));
    let closed = begin.elapsed();
    assert!(closed < whole / 2, "{closed:?} of {whole:?}");
}

#[test]
fn cleaning_waits_for_a_pause() {
    let mut test = Test::with(
        &all(),
        Settings {
            housekeeping_pause: Duration::from_millis(400),
            ..fast()
        },
    );
    quiet(&test.store);
    let before = test.store.housekeeping();
    let begin = Instant::now();
    let mut number = 0;
    while begin.elapsed() < Duration::from_secs(1) {
        test.commit(vec![update(1, &[("price", Value::Int64(number))])]);
        number += 1;
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(test.store.housekeeping(), before);
    quiet(&test.store);
    let kept = test.store.housekeeping();
    assert!(kept.vacuums > before.vacuums + 3, "{kept:?}");
    assert_eq!(kept.checkpoints, before.checkpoints + 1);
    // Without another write, nothing more happens.
    std::thread::sleep(Duration::from_millis(600));
    assert_eq!(test.store.housekeeping(), kept);
}

/// The rows that a query could still see must be removed later.
#[test]
fn cleaning_waits_for_older_queries() {
    let mut test = Test::with(&all(), eager());
    many_tasks(&test.store, 20_000);
    let titles = queries(&["SELECT title FROM tasks"]);
    let reading = test.store.install(OTHER, &all(), &titles).unwrap();
    quiet(&test.store);
    let mut found = reading.query(0, &[], 1).unwrap();
    found.next_batch().unwrap().unwrap();
    for number in 0..50 {
        test.commit(vec![update(1, &[("price", Value::Int64(number))])]);
    }
    let before = test.store.housekeeping();
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(test.store.housekeeping(), before);
    drop(found);
    quiet(&test.store);
    assert!(test.store.housekeeping().vacuums > before.vacuums);
    assert!(log_bytes(test.dir.path()) < 200_000);
}

/// Change the same five rows so many times, with pauses.
fn check_size(batches: i64) {
    let mut test = Test::with(&all(), eager());
    let five = |number: i64| {
        let ids = 200..205;
        ids.map(|id| update(id, &[("price", Value::Int64(number))]))
            .collect()
    };
    many_tasks(&test.store, 200);
    let mut sizes = Vec::new();
    let round = batches / 8;
    for number in 1..=batches {
        test.commit(five(number));
        if number % round == 0 {
            // This grows with every change, until all devices have it.
            test.store.own().run("DELETE FROM frt_outbox");
            quiet(&test.store);
            let path = test.dir.path();
            sizes.push((data_bytes(path), log_bytes(path)));
        }
    }
    eprintln!("data and log: {sizes:?}");
    let (data, log) = sizes[1];
    let (data_after, log_after) = sizes[7];
    // The size depends on how much comes together before the next pause, which is not always the
    // same. Without cleaning, it would grow with every round.
    assert!(data_after <= 2 * data + (1 << 20), "{sizes:?}");
    // Each transaction takes 16 bytes in a checkpoint.
    assert!(log_after <= log + (1 << 20), "{sizes:?}");
}

#[test]
fn the_files_stay_small() {
    check_size(800);
}

/// Takes about a minute with `--release`.
#[test]
#[ignore = "slow"]
fn the_files_stay_small_after_100_000_changes() {
    check_size(20_000);
}

#[test]
fn a_long_log_does_not_wait_for_a_pause() {
    let max_log_bytes = 1 << 20;
    let mut test = Test::with(
        &all(),
        Settings {
            max_log_bytes,
            ..fast()
        },
    );
    let mut longest = 0;
    for number in 0..150 {
        let title = text(&format!("{number:0>100}"));
        let steps = (0..50).map(|id| insert(number * 50 + id + 100, &[("title", title.clone())]));
        test.commit(steps.collect());
        longest = longest.max(log_bytes(test.dir.path()));
    }
    let kept = test.store.housekeeping();
    assert_eq!(kept.vacuums, 0);
    assert!(kept.checkpoints >= 2, "{kept:?}");
    assert!(longest < 4 * max_log_bytes, "{longest}, {kept:?}");
}

/// An open query does not need the old log.
#[test]
fn a_new_log_begins_while_a_query_is_open() {
    let mut test = Test::with(
        &all(),
        long_queries(Settings {
            max_log_bytes: 1 << 20,
            housekeeping_pause: Duration::from_millis(200),
            ..fast()
        }),
    );
    many_tasks(&test.store, 20_000);
    let titles = queries(&["SELECT title FROM tasks"]);
    let reading = test.store.install(OTHER, &all(), &titles).unwrap();
    quiet(&test.store);
    let path = test.dir.path().to_owned();
    assert!(log_bytes(&path) < 200_000);
    let all_before = whole(&reading);
    let mut found = reading.query(0, &[], 1).unwrap();
    let first = found.next_batch().unwrap().unwrap();
    let before = test.store.housekeeping().checkpoints;
    let written = test.store.own().log_written();
    let mut number = 0;
    while test.store.housekeeping().checkpoints == before {
        // Few batches, see `writing_goes_on_during_a_long_query`.
        number += 100;
        let title = text(&format!("{number:0>100}"));
        let steps = (0..100).map(|id| insert(100_000 + number + id, &[("title", title.clone())]));
        test.commit(steps.collect());
    }
    assert!(test.store.own().log_written() - written > 1 << 20);
    wait_until(&test.store, "the log is long", || {
        log_bytes(&path) < 1 << 20
    });
    assert_eq!(test.store.reader().paused(OTHER), 1);
    // The new rows are not for this query.
    assert!(finish(found, first) == all_before);
    assert_eq!(whole(&reading).len(), all_before.len() + number as usize);
    quiet(&test.store);
    assert!(log_bytes(&path) < 1 << 20);
}

/// The same if everything is clean already, and nobody writes anymore.
#[test]
fn a_new_log_begins_although_nobody_writes() {
    let test = Test::with(
        &all(),
        long_queries(Settings {
            housekeeping_pause: Duration::from_millis(400),
            ..fast()
        }),
    );
    // On a busy computer, this can take longer than the pause.
    let held = test.store.hold_housekeeping();
    many_tasks(&test.store, 20_000);
    let titles = queries(&["SELECT title FROM tasks"]);
    let reading = test.store.install(OTHER, &all(), &titles).unwrap();
    let before = whole(&reading);
    let mut found = reading.query(0, &[], 1).unwrap();
    let first = found.next_batch().unwrap().unwrap();
    assert!(log_bytes(test.dir.path()) > 1 << 20);
    let written = test.store.own().version();
    drop(held);
    wait_until(&test.store, "the log is long", || {
        log_bytes(test.dir.path()) < 1 << 20
    });
    assert_eq!(test.store.reader().paused(OTHER), 1);
    assert_eq!(test.store.own().version(), written);
    assert!(finish(found, first) == before);
}

fn narrow(max_database_bytes: u64) -> Settings {
    Settings {
        max_database_bytes: Some(max_database_bytes),
        ..fast()
    }
}

/// Only a lack of room or a long log can start cleaning.
fn without_pauses(max_database_bytes: u64) -> Settings {
    Settings {
        housekeeping_pause: Duration::from_secs(3_600),
        ..narrow(max_database_bytes)
    }
}

/// Nobody has to wait for a pause if there is no room.
#[test]
fn a_full_database_is_cleaned_at_once() {
    let mut test = Test::with(&all(), without_pauses(40 << 20));
    let title = |n: u64| [("title", text(&format!("{n:0>100}")))];
    let mut number = 0;
    let refused = loop {
        number += 1;
        // Only the log and old versions of the same rows grow.
        let steps: Vec<_> = (0..500)
            .map(|id| match number {
                1 => insert(100 + id, &title(number)),
                _ => update(100 + id, &title(number)),
            })
            .collect();
        match test.submit(steps.clone()).unwrap() {
            Submitted::Committed { .. } => assert!(number < 5_000, "never full"),
            Submitted::Rejected(Reject::Full) => break steps,
            other => panic!("{other:?}"),
        }
        test.store.own().run("DELETE FROM frt_outbox");
    };
    let begin = Instant::now();
    while test.store.housekeeping().checkpoints == 0 {
        assert!(begin.elapsed() < Duration::from_secs(30));
        std::thread::sleep(Duration::from_millis(1));
    }
    test.commit(refused);
}

/// Here fdb refuses the first step already when it is tried for the statement after it.
#[test]
fn a_database_that_is_full_for_a_statement_is_cleaned_too() {
    let mut test = Test::with(&all(), without_pauses(16 << 20));
    let sql = "UPDATE tasks SET price = price * 2 WHERE space = 7 AND id = 1";
    let statements = queries(&[sql]);
    let package = Package {
        statements: &statements,
        ..Package::default()
    };
    test.app = test.store.open_app(APP, package).unwrap();
    let fill = "INSERT INTO lists (space, id, name) SELECT 7, i, 'A long name for list ' || i
         FROM generate_series(";
    let mut from = 1_000;
    for size in [2_000, 100, 1] {
        let next = |from| format!("{fill}{from}, {}) AS g(i)", from + size - 1);
        while test.store.own().try_run(&next(from)).is_ok() {
            from += size;
        }
    }
    let title = text(&"x".repeat(100));
    let new = |id| BatchStep::Row(insert(id, &[("title", title.clone())]));
    let mut steps: Vec<_> = (1..MAX_ROWS as u64).map(|id| new(1_000 + id)).collect();
    steps.push(BatchStep::Sql {
        statement: 0,
        params: vec![],
    });
    let answer = test.app.submit(SESSION, 1, ChangeBatch { steps });
    let full = Submitted::Rejected(Reject::Full);
    assert_eq!(answer.unwrap().wait(), Ok(full));
    let begin = Instant::now();
    while test.store.housekeeping().checkpoints == 0 {
        assert!(begin.elapsed() < Duration::from_secs(20));
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// The store sleeps after a failure, and tries again after the next write.
#[test]
fn an_index_that_fails_is_tried_again_later() {
    let mut test = Test::with(
        &all(),
        Settings {
            housekeeping_pause: Duration::from_millis(10),
            ..narrow(16 << 20)
        },
    );
    let store = &test.store;
    let mut count = 0;
    while store
        .own()
        .try_run(&format!(
        "INSERT INTO tasks (space, id, title) SELECT 7, i + {count}, 'A long title for task ' || i
         FROM generate_series(1000, 1999) AS g(i)"
    ))
        .is_ok()
    {
        count += 1_000;
        store.own().run("CHECKPOINT");
    }
    let index = [Index::new("tasks", &["title", "due", "id"])];
    store.open_app(APP, wanting(&index)).unwrap();
    quiet(store);
    let kept = store.housekeeping();
    assert!(kept.last_error.is_some(), "{kept:?}");
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(store.housekeeping(), kept);
    assert_eq!(there(store), [] as [String; 0]);

    store.own().run("DELETE FROM tasks WHERE id > 1000");
    // The deletion itself can fill the log. Make room for the write that wakes housekeeping.
    store.own().run("CHECKPOINT");
    test.commit(vec![delete(1)]);
    let begin = Instant::now();
    while there(&test.store).is_empty() {
        // Each write is another chance. It can be refused itself until the rows are gone.
        let answer = test.submit(vec![update(2, &[("title", text("b"))])]);
        assert!(answer.is_ok(), "{answer:?}, {:?}", test.logged.take());
        std::thread::sleep(Duration::from_millis(50));
        assert!(
            begin.elapsed() < Duration::from_secs(30),
            "{:?}",
            test.store.housekeeping()
        );
    }
    assert_eq!(there(&test.store), names(&["2_4_1"]));
}

#[test]
fn a_store_without_a_checkpoint_cleans_up_after_opening() {
    let dir = TempDir::new();
    {
        let store = open_with(dir.path(), &Logged::default(), patient());
        many_tasks(&store, 20_000);
        assert!(log_bytes(dir.path()) > 1 << 20);
    }
    let store = open_with(dir.path(), &Logged::default(), eager());
    quiet(&store);
    assert_eq!(store.housekeeping().checkpoints, 1);
    assert!(log_bytes(dir.path()) < 200_000);
    drop(store);
    // The second time, there is nothing to do.
    let store = open_with(dir.path(), &Logged::default(), eager());
    std::thread::sleep(Duration::from_millis(100));
    assert!(store.is_quiet());
    assert_eq!(store.housekeeping().checkpoints, 0);
}

#[test]
fn housekeeping_changes_no_content() {
    let mut test = Test::with(&all(), eager());
    many_tasks(&test.store, 500);
    for id in 0..200 {
        test.commit(vec![delete(101 + id)]);
    }
    let index = [Index::new("tasks", &["title"])];
    let before = {
        let _held = test.store.hold_housekeeping();
        test.store.open_app(APP, wanting(&index)).unwrap();
        content(&test.store)
    };
    quiet(&test.store);
    assert!(test.store.housekeeping().vacuums > 0);
    assert_eq!(there(&test.store), names(&["2"]));
    assert_eq!(content(&test.store), before);
    let (dir, logged) = (test.dir, test.logged);
    drop((test.app, test.store));
    assert_eq!(content(&open_with(dir.path(), &logged, patient())), before);
}

/// Of a row that changes, fdb keeps all versions since the oldest query began, and they must fit on
/// one page. Every batch changes the row of its space.
#[test]
fn writing_goes_on_during_a_long_query() {
    let mut test = Test::with(&all(), fast());
    many_tasks(&test.store, 20_000);
    let titles = queries(&["SELECT title FROM tasks"]);
    let reading = test.store.install(OTHER, &all(), &titles).unwrap();
    let mut found = reading.query(0, &[], 1).unwrap();
    found.next_batch().unwrap().unwrap();
    // As many as one app can make while a query is open.
    for id in 0..1_600 {
        test.commit(vec![insert(100_000 + id, &[("title", text("a"))])]);
    }
}

/// Cleaning also renews the plans, but on a busy device it does not begin for a long time.
#[test]
fn a_new_index_is_used_before_the_next_pause() {
    let test = Test::with(&all(), fast());
    let store = &test.store;
    let title = [ColumnType::Text { max_bytes: 100 }];
    let query = [Query::new("SELECT id FROM tasks WHERE title = $1", &title)];
    let index = [Index::new("tasks", &["title"])];
    let package = Package {
        queries: &query,
        indexes: &index,
        ..Package::default()
    };
    let (before, begin) = (store.own().plans(), Instant::now());
    let app = store.open_app(APP, package).unwrap();
    while there(store).is_empty() || store.own().plans() == before {
        assert_eq!(store.housekeeping().vacuums, 0);
        std::thread::sleep(Duration::from_millis(1));
        assert!(begin.elapsed() < Duration::from_secs(20), "old plans");
    }
    assert_eq!(ask(&app, 0, &[text("Paint")]).unwrap().len(), 1);
    assert_eq!(store.housekeeping().vacuums, 0);
}

/// Whoever keeps the rights may have prepared something with the index.
#[test]
fn an_index_stays_while_somebody_keeps_the_rights() {
    let test = Test::with(&all(), eager());
    let store = &test.store;
    let index = [Index::new("tasks", &["title"])];
    store.open_app(APP, wanting(&index)).unwrap();
    quiet(store);
    let name = &there(store)[0];
    let kept = store.own().keep_rights();
    assert!(!store.own().drop_index(name).unwrap());
    drop(kept);
    assert_eq!(there(store).len(), 1);
    assert!(store.own().drop_index(name).unwrap());
}

#[test]
fn statements_are_prepared_again_for_a_new_index() {
    let mut test = Test::with(&all(), eager());
    test.commit(vec![done(1)]);
    let old = test.app.plans_of_writer();
    test.store.own().renew_plans();
    test.commit(vec![done(1)]);
    assert_ne!(test.app.plans_of_writer(), old);
    assert_eq!(test.app.plans_of_writer(), Some(test.store.own().plans()));
}

#[test]
fn every_changed_row_counts_for_cleaning() {
    let test = Test::with(&all(), eager());
    quiet(&test.store);
    let _held = test.store.hold_housekeeping();
    test.store.own().take_dead();
    let new = insert(50, &[("title", text("a"))]);
    save(&test.app, SESSION, 1, vec![done(1), new]);
    save(&test.app, SESSION, 2, vec![delete(50)]);
    let dead = test.store.own().take_dead();
    let of = |table: &str| dead.iter().find(|(name, _)| name == table).unwrap().1;
    assert_eq!((of("tasks"), of("lists")), (3, 0));
    assert_eq!((of("frt_space"), of("frt_usage")), (2, 2));
}

/// Write in a way that housekeeping does not expect. It can take longer than the pause.
fn prepare(store: &Store, write: impl FnOnce(&Store)) {
    let _held = store.hold_housekeeping();
    write(store);
}

/// Cleaning goes on in the next pause.
#[test]
fn cleaning_stops_as_soon_as_somebody_writes() {
    let mut test = Test::with(
        &all(),
        Settings {
            housekeeping_pause: Duration::from_millis(500),
            max_log_bytes: 1 << 30,
            ..fast()
        },
    );
    prepare(&test.store, |store| many_tasks(store, 100_000));
    let mut stopped = false;
    // On a busy computer, cleaning can be over before the first batch.
    for number in 0..5 {
        test.commit(vec![update(1, &[("price", Value::Int64(number))])]);
        let before = test.store.housekeeping().checkpoints;
        // Before that, the thread only looks how long it has to wait.
        std::thread::sleep(Duration::from_millis(450));
        while !test.store.keeper().is_working() {
            std::thread::sleep(Duration::from_micros(100));
        }
        let begin = Instant::now();
        while begin.elapsed() < Duration::from_millis(400) {
            test.commit(vec![update(1, &[("price", Value::Int64(number))])]);
            std::thread::sleep(Duration::from_millis(1));
        }
        stopped |= test.store.housekeeping().checkpoints == before;
        if stopped {
            break;
        }
        quiet(&test.store);
        // Every page has something to clean again.
        prepare(&test.store, |store| {
            store
                .own()
                .run("UPDATE tasks SET price = price + 1 WHERE id > 100");
        });
    }
    assert!(stopped);
    quiet(&test.store);
}
