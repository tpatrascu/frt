//! Views in the app: they follow the live queries that they read, and staged changes.

use std::sync::mpsc::channel;
use std::time::Duration;

use arrow_array::cast::AsArray;
use fdb_query::exec::batch::ExecBatch;
use fdb_query::types::Value;
use frt_app::{
    Batch, BatchId, BundleError, Change, ChangedRow, Input, LocalViewSet, NewRow, Query, Report,
    SourceId, StageOverlay, StagedRow, TableKey, Version, ViewError, ViewId, ViewState, Worker,
};

mod schema {
    frt_app::schema!("tests/schema.sql");
}

mod queries {
    use super::schema::ListId;

    frt_app::queries! {
        #![schema = "tests/schema.sql"]

        live_query! {
            Open(list: ListId) -> OpenRow { key: id, order: pos }
            = "SELECT id, title, upper(title) AS loud, votes, pos, due FROM tasks
               WHERE space = $list.space AND list = $list.id AND NOT done"
        }

        live_query! {
            Names(space: u64) -> NameRow { key: id } = "SELECT id, name FROM lists WHERE space = $space"
        }

        local_view! {
            Found(text: String) -> FoundRow { key: id, order: pos }
            = "SELECT id, title, votes, pos FROM Open WHERE title ILIKE '%' || $text || '%'"
        }

        local_view! {
            Total() -> TotalRow { key: () } = "SELECT count(*) AS n, sum(votes) AS votes FROM Found"
        }

        local_view! {
            Share() -> ShareRow { key: id } = "SELECT id, 100 / votes AS share FROM Open"
        }

        // Several tasks can have the same title.
        local_view! {
            Titles() -> TitleRow { key: title }
            = "SELECT o.title, n.name FROM Open o JOIN Names n ON n.id = o.votes"
        }

        local_view! {
            Pairs(least: i64) -> PairRow { key: () }
            = "SELECT count(*) AS n FROM Open a JOIN Open b
               ON a.votes = b.votes AND a.id <> b.id AND a.votes > $least"
        }
    }
}

use queries::*;
use schema::*;

const LIST: ListId = ListId { space: 1, id: 7 };

fn text(text: &str) -> Value {
    Value::VarChar(text.into())
}

/// A row of `Open`.
fn open(id: u64, title: &str, votes: i64) -> Vec<Value> {
    vec![
        Value::UInt64(id),
        text(title),
        text(&title.to_uppercase()),
        Value::Int64(votes),
        Value::Float64(id as f64),
        Value::Null,
    ]
}

/// A row of `tasks`.
fn task(space: u64, id: u64, list: u64, title: &str, votes: i64) -> Vec<Value> {
    vec![
        Value::UInt64(space),
        Value::UInt64(id),
        Value::UInt64(list),
        text(title),
        Value::Bool(false),
        Value::Null,
        Value::Int64(votes),
        Value::Float64(id as f64),
    ]
}

fn batch<Q: Query>(rows: &[(Vec<Value>, i64)]) -> ExecBatch {
    let (rows, weights): (Vec<_>, Vec<_>) = rows.iter().cloned().unzip();
    ExecBatch::with_weights(Q::INFO.table().batch(rows).unwrap(), weights.into()).unwrap()
}

fn snapshot<Q: Query>(rows: &[Vec<Value>]) -> Change {
    let rows: Vec<_> = rows.iter().map(|row| (row.clone(), 1)).collect();
    Change::Snapshot(vec![batch::<Q>(&rows).into()])
}

fn delta<Q: Query>(rows: &[(Vec<Value>, i64)]) -> Change {
    Change::Delta(vec![batch::<Q>(rows).into()])
}

struct App {
    set: LocalViewSet,
    open: SourceId<Open>,
    found: ViewId<Found>,
    total: ViewId<Total>,
}

impl App {
    /// Three open tasks, two of them with "milk".
    fn new() -> Self {
        let mut set = LocalViewSet::new();
        let open_id = set.add_source(Open { list: LIST });
        let found = Found {
            text: "milk".into(),
        };
        let found = set.add_view(found, &[(&open_id).into()]).unwrap();
        let total = set.add_view(Total {}, &[(&found).into()]).unwrap();
        assert_eq!(set.view(&total).state(), ViewState::Waiting);
        let mut app = Self {
            set,
            open: open_id,
            found,
            total,
        };
        let rows = [
            open(1, "Milk", 1),
            open(2, "Bread", 2),
            open(3, "Oat milk", 3),
        ];
        let report = app.change(1, snapshot::<Open>(&rows));
        assert!(report.view(&app.found).unwrap().as_ref().unwrap().replaced);
        app
    }

    fn change(&mut self, version: u64, change: Change) -> Report {
        let mut update = self.set.update(Version(version)).unwrap();
        update.bundle(&self.open, change);
        let report = update.finish();
        self.finished(report)
    }

    /// No error stays unnoticed.
    fn finished(&self, report: Report) -> Report {
        let staged = report
            .source(&self.open)
            .and_then(|source| source.staged.as_ref());
        assert!(staged.is_none(), "{staged:?}");
        report
    }

    fn stage(&mut self, changes: &[(TaskId, StagedRow)]) -> Report {
        let mut update = self.set.update(self.set.version()).unwrap();
        update.staged(overlay(changes));
        let report = update.finish();
        self.finished(report)
    }

    /// IDs of the found tasks, and the total.
    #[track_caller]
    fn shows(&self, ids: &[u64], total: (i64, Option<i64>)) {
        let (found, totals) = (self.set.view(&self.found), self.set.view(&self.total));
        found.check().unwrap();
        totals.check().unwrap();
        let all = 0..found.table().len();
        let shown: Vec<_> = found.table().rows(all).map(|(key, _)| key.id).collect();
        assert_eq!(shown, ids);
        let row = totals.table().at(0).unwrap();
        assert_eq!((row.n(), row.votes()), total);
        assert_eq!(found.table().version(), totals.table().version());
    }
}

fn overlay(changes: &[(TaskId, StagedRow)]) -> StageOverlay {
    let mut overlay = StageOverlay::default();
    for (id, row) in changes {
        overlay.change(&TaskId::TABLE, &id.values(), row.clone());
    }
    overlay
}

fn id(space: u64, id: u64) -> TaskId {
    TaskId { space, id }
}

fn updated(set: &[(usize, Value)], add: &[(usize, i64)]) -> StagedRow {
    StagedRow::Updated {
        set: set.to_vec(),
        add: add.to_vec(),
    }
}

// Positions in `tasks`.
const TITLE: usize = 3;
const DONE: usize = 4;
const VOTES: usize = 6;

#[test]
fn a_view_and_what_reads_it_follow_a_live_query() {
    let mut app = App::new();
    app.shows(&[1, 3], (2, Some(4)));
    let report = app.change(
        2,
        delta::<Open>(&[
            (open(2, "Bread", 2), -1),
            (open(2, "Milk bread", 2), 1),
            (open(3, "Oat milk", 3), -1),
        ]),
    );
    app.shows(&[1, 2], (2, Some(3)));
    let found = report.view(&app.found).unwrap().as_ref().unwrap();
    let [inserted, removed] = [2, 3].map(|id| FoundKey { id });
    assert!(found.rows.contains(&ChangedRow::Inserted { key: inserted }));
    assert!(found.rows.contains(&ChangedRow::Removed { key: removed }));
    assert_eq!((found.rows.len(), found.version), (2, Version(2)));

    // Nothing of this concerns the view, so it reports nothing, but shows the version.
    let report = app.change(3, delta::<Open>(&[(open(9, "Tea", 1), 1)]));
    assert!(report.view(&app.found).is_none() && report.view(&app.total).is_none());
    app.shows(&[1, 2], (2, Some(3)));
    assert_eq!(app.set.view(&app.total).table().version(), Some(Version(3)));
    let old = app.set.update(Version(2)).unwrap_err();
    assert!(matches!(old, BundleError::OldVersion { .. }));
}

impl std::fmt::Debug for App {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.set.fmt(f)
    }
}

#[test]
fn staged_changes_lie_on_top_of_the_saved_rows() {
    let mut app = App::new();
    let changes = [
        (
            id(1, 2),
            updated(&[(TITLE, text("Milk bread"))], &[(VOTES, 10)]),
        ),
        (id(1, 3), StagedRow::Deleted),
        (
            id(1, 4),
            StagedRow::Inserted(NewRow::complete(task(1, 4, 7, "More milk", 5))),
        ),
        // Other lists, also with the same `id`.
        (
            id(1, 5),
            StagedRow::Inserted(NewRow::complete(task(1, 5, 8, "Milk", 5))),
        ),
        (id(2, 1), StagedRow::Deleted),
        // Not there.
        (id(1, 6), updated(&[(TITLE, text("Milk"))], &[])),
    ];
    let report = app.stage(&changes);
    app.shows(&[1, 2, 4], (3, Some(18)));
    // The live query itself has only what is saved.
    let saved = app.set.source(&app.open).table();
    assert_eq!((saved.len(), saved.at(1).unwrap().title()), (3, "Bread"));
    assert!(report.source(&app.open).unwrap().saved.is_none());
    assert_eq!(
        report
            .view(&app.found)
            .unwrap()
            .as_ref()
            .unwrap()
            .rows
            .len(),
        3
    );

    // A new view sees them too.
    let all = Found {
        text: String::new(),
    };
    let all = app.set.add_view(all, &[(&app.open).into()]).unwrap();
    assert_eq!(app.set.view(&all).table().len(), 3);

    // Cancel.
    app.stage(&[]);
    app.shows(&[1, 3], (2, Some(4)));
}

/// It stays on the screen until it is saved, so it stays in the view.
#[test]
fn a_staged_row_stays_in_its_list() {
    let mut app = App::new();
    let done = updated(&[(DONE, Value::Bool(true))], &[]);
    let report = app.stage(&[(id(1, 1), done)]);
    assert!(report.view(&app.found).is_none());
    app.shows(&[1, 3], (2, Some(4)));
    // Computed columns are those of the store.
    let loud = updated(&[(TITLE, text("milky"))], &[]);
    app.stage(&[(id(1, 1), loud)]);
    let row = app.set.view(&app.found).table().at(0).unwrap();
    assert_eq!(row.title(), "milky");
}

#[test]
fn a_commit_and_the_end_of_its_area_cancel_out() {
    let mut app = App::new();
    let staged = [(id(1, 1), updated(&[], &[(VOTES, 4)]))];
    app.stage(&staged);
    app.shows(&[1, 3], (2, Some(8)));
    let commit = delta::<Open>(&[(open(1, "Milk", 1), -1), (open(1, "Milk", 5), 1)]);
    let mut update = app.set.update(Version(2)).unwrap();
    update
        .bundle(&app.open, commit)
        .staged(StageOverlay::default());
    let report = update.finish();
    assert!(report.view(&app.found).is_none() && report.view(&app.total).is_none());
    app.shows(&[1, 3], (2, Some(8)));

    // Somebody else changes a staged row. Both changes show, and the removed row is the staged one.
    app.stage(&[(id(1, 1), updated(&[(TITLE, text("Milk!"))], &[]))]);
    app.change(
        3,
        delta::<Open>(&[(open(1, "Milk", 5), -1), (open(1, "Milk", 6), 1)]),
    );
    app.shows(&[1, 3], (2, Some(9)));
    let row = app.set.view(&app.found).table().at(0).unwrap();
    assert_eq!((row.title(), row.votes()), ("Milk!", 6));
    // Or removes it.
    app.change(4, delta::<Open>(&[(open(1, "Milk", 6), -1)]));
    app.shows(&[3], (1, Some(3)));
}

#[test]
fn a_view_that_fails_keeps_its_rows_until_it_is_built_again() {
    let mut app = App::new();
    let share = app.set.add_view(Share {}, &[(&app.open).into()]).unwrap();
    let zero = [(open(2, "Bread", 2), -1), (open(2, "Bread", 0), 1)];
    let report = app.change(2, delta::<Open>(&zero));
    let error = report.view(&share).unwrap().as_ref().unwrap_err();
    assert!(matches!(error, ViewError::Query(_)), "{error}");
    let rows = |app: &App| {
        let table = app.set.view(&share).table();
        let rows = table
            .rows(0..9)
            .map(|(key, row)| (key.id, row.share().unwrap()));
        rows.collect::<Vec<_>>()
    };
    let before = [(1, 100), (2, 50), (3, 33)];
    assert_eq!(rows(&app), before);
    assert_eq!(app.set.view(&share).state(), ViewState::Stale);
    // The others go on.
    app.shows(&[1, 3], (2, Some(4)));

    // It has missed a change, so it takes no other one.
    let better = [(open(2, "Bread", 0), -1), (open(2, "Bread", 4), 1)];
    assert!(app.set.rebuild(&share).is_err());
    let report = app.change(3, delta::<Open>(&better));
    assert!(report.view(&share).is_none());
    assert_eq!(rows(&app), before);
    let report = app.set.rebuild(&share).unwrap();
    assert!(report.view(&share).unwrap().as_ref().unwrap().replaced);
    assert_eq!(rows(&app), [(1, 100), (2, 25), (3, 33)]);
    app.change(4, delta::<Open>(&[(open(1, "Milk", 1), -1)]));
    assert_eq!(rows(&app), [(2, 25), (3, 33)]);
}

#[test]
fn what_reads_a_failed_view_waits_for_it() {
    let mut app = App::new();
    let inputs = [(&app.open).into()];
    let found = Found {
        text: String::new(),
    };
    let found = app.set.add_view_with(found, &inputs, 1 << 20).unwrap();
    let total = app.set.add_view(Total {}, &[(&found).into()]).unwrap();
    // More than 1 MiB of texts.
    let long = "x".repeat(10_000);
    let many = |weight| -> Vec<_> {
        let rows = (100..400).map(|id| (open(id, &format!("{long}{id}"), 1), weight));
        rows.collect()
    };
    let report = app.change(2, delta::<Open>(&many(1)));
    assert!(report.view(&found).unwrap().is_err());
    let waiting = report.view(&total).unwrap().as_ref().unwrap_err();
    assert!(matches!(waiting, ViewError::Waiting));
    let states = |app: &App| (app.set.view(&found).state(), app.set.view(&total).state());
    assert_eq!(states(&app), (ViewState::Stale, ViewState::Waiting));
    assert_eq!(app.set.view(&total).table().at(0).unwrap().n(), 3);
    assert!(app.set.rebuild(&found).is_err());

    app.change(3, delta::<Open>(&many(-1)));
    app.change(4, delta::<Open>(&[(open(1, "Milk", 1), -1)]));
    assert_eq!(states(&app), (ViewState::Stale, ViewState::Waiting));
    // Both at once.
    let report = app.set.rebuild(&found).unwrap();
    assert!(report.view(&total).unwrap().is_ok());
    assert_eq!(states(&app), (ViewState::Current, ViewState::Current));
    let row = app.set.view(&total).table().at(0).unwrap();
    assert_eq!((row.n(), row.votes()), (2, Some(5)));
}

#[test]
fn a_view_with_a_wrong_key_ends() {
    let mut app = App::new();
    let names = app.set.add_source(Names { space: 1 });
    let name = |id, name: &str| vec![Value::UInt64(id), text(name)];
    let inputs: [Input; 2] = [(&app.open).into(), (&names).into()];
    let titles = app.set.add_view(Titles {}, &inputs).unwrap();
    // It waits until everything is there.
    assert_eq!(app.set.view(&titles).state(), ViewState::Waiting);
    let mut update = app.set.update(Version(2)).unwrap();
    update.bundle(&names, snapshot::<Names>(&[name(1, "a"), name(2, "b")]));
    update.finish();
    assert_eq!(app.set.view(&titles).table().len(), 2);
    // Nothing has come for the tasks, but they are of the same version.
    let version = app.set.source(&app.open).table().version();
    assert_eq!(version, Some(Version(2)));

    let twice = delta::<Open>(&[(open(8, "Milk", 2), 1)]);
    let report = app.change(3, twice);
    let error = report.view(&titles).unwrap().as_ref().unwrap_err();
    assert!(matches!(
        error,
        ViewError::Rows(BundleError::DuplicateKey { .. })
    ));
    assert_eq!(app.set.view(&titles).table().len(), 2);
    assert_eq!(app.set.view(&titles).state(), ViewState::Ended);
    // Never again, also after a snapshot without the second row.
    app.change(4, snapshot::<Open>(&[open(1, "Milk", 1)]));
    assert!(matches!(app.set.rebuild(&titles), Err(ViewError::Ended)));
    assert_eq!(app.set.view(&titles).state(), ViewState::Ended);
}

#[test]
fn a_reset_shows_the_old_rows_until_the_snapshot() {
    let mut app = App::new();
    app.change(2, Change::Reset);
    assert!(app.set.source(&app.open).table().is_empty());
    app.shows(&[1, 3], (2, Some(4)));
    assert_eq!(app.set.view(&app.found).state(), ViewState::Waiting);
    app.change(3, snapshot::<Open>(&[open(5, "Milk", 5)]));
    app.shows(&[5], (1, Some(5)));

    // The same if the store sends something wrong.
    let report = app.change(4, delta::<Open>(&[(open(6, "Milk", 5), -1)]));
    let saved = report.source(&app.open).unwrap().saved.as_ref().unwrap();
    assert!(matches!(saved, Err(BundleError::UnknownRow { .. })));
    app.shows(&[5], (1, Some(5)));

    // Another list.
    app.change(5, snapshot::<Open>(&[open(5, "Milk", 5)]));
    app.stage(&[(
        id(1, 9),
        StagedRow::Inserted(NewRow::complete(task(1, 9, 8, "Milk", 1))),
    )]);
    app.shows(&[5], (1, Some(5)));
    let other = Open {
        list: ListId { space: 1, id: 8 },
    };
    app.set.change_source(&app.open, other);
    app.shows(&[5], (1, Some(5)));
    app.change(6, snapshot::<Open>(&[]));
    app.shows(&[9], (1, Some(1)));
}

#[test]
fn new_parameters_compute_the_view_from_the_rows_in_memory() {
    let mut app = App::new();
    app.stage(&[(
        id(1, 4),
        StagedRow::Inserted(NewRow::complete(task(1, 4, 7, "Breadcrumbs", 5))),
    )]);
    let bread = Found {
        text: "bread".into(),
    };
    let report = app.set.set_params(&app.found, bread.clone()).unwrap();
    assert!(report.view(&app.total).unwrap().is_ok());
    app.shows(&[2, 4], (2, Some(7)));
    assert_eq!(app.set.view(&app.found).query(), &bread);
    app.change(2, delta::<Open>(&[(open(2, "Bread", 2), -1)]));
    app.shows(&[4], (1, Some(5)));

    // A view without rows gets them when they come.
    app.change(3, Change::Reset);
    app.set
        .set_params(&app.found, Found { text: "oat".into() })
        .unwrap();
    app.shows(&[4], (1, Some(5)));
    app.change(
        4,
        snapshot::<Open>(&[open(1, "Milk", 1), open(3, "Oat milk", 3)]),
    );
    app.shows(&[3], (1, Some(3)));
}

#[test]
fn a_second_thread_computes_new_parameters() {
    let mut app = App::new();
    let worker = Worker::new().unwrap();
    let prepare = |app: &mut App, text: &str| {
        let (sender, ready) = channel();
        let query = Found { text: text.into() };
        let ready_now = move || sender.send(()).unwrap();
        app.set
            .prepare_params(&app.found, query, &worker, ready_now)
            .unwrap();
        ready
    };
    assert!(app.set.finish_params(&app.found).is_none());
    let ready = prepare(&mut app, "bread");
    // The view goes on with its old parameters, and nothing gets lost.
    app.change(
        2,
        delta::<Open>(&[(open(4, "Milk bread", 4), 1), (open(2, "Bread", 2), -1)]),
    );
    app.shows(&[1, 3, 4], (3, Some(8)));
    app.stage(&[(id(1, 1), updated(&[(TITLE, text("Breadcrumbs"))], &[]))]);
    app.shows(&[3, 4], (2, Some(7)));
    ready.recv().unwrap();
    let report = app.set.finish_params(&app.found).unwrap().unwrap();
    assert!(report.view(&app.found).unwrap().is_ok() && report.view(&app.total).unwrap().is_ok());
    app.shows(&[1, 4], (2, Some(5)));
    app.change(3, delta::<Open>(&[(open(4, "Milk bread", 4), -1)]));
    app.shows(&[1], (1, Some(1)));

    // The next letter replaces the one before.
    let first = prepare(&mut app, "o");
    let second = prepare(&mut app, "oa");
    first.recv().unwrap();
    second.recv().unwrap();
    app.set.finish_params(&app.found).unwrap().unwrap();
    assert_eq!(app.set.view(&app.found).query().text, "oa");
    app.shows(&[3], (1, Some(3)));

    // Rows that were replaced say nothing about the new ones.
    let ready = prepare(&mut app, "tea");
    app.change(4, snapshot::<Open>(&[open(7, "Oat", 1)]));
    ready.recv().unwrap();
    let outdated = app.set.finish_params(&app.found).unwrap().unwrap_err();
    assert!(matches!(outdated, ViewError::Outdated));
    app.shows(&[7], (1, Some(1)));

    let ready = prepare(&mut app, "tea");
    app.set.cancel_params(&app.found);
    ready.recv().unwrap();
    assert!(app.set.finish_params(&app.found).is_none());
}

/// This join has 36 million rows, but ends soon after nobody wants it anymore.
#[test]
fn a_slow_view_can_be_cancelled() {
    let mut set = LocalViewSet::new();
    let many = set.add_source(Open { list: LIST });
    // Nothing is large enough, so this is fast.
    let pairs = set.add_view_with(Pairs { least: 10 }, &[(&many).into()], 1 << 30);
    let pairs = pairs.unwrap();
    let rows: Vec<_> = (0..6_000).map(|id| open(id, "x", 1)).collect();
    let mut update = set.update(Version(1)).unwrap();
    update.bundle(&many, snapshot::<Open>(&rows));
    update.finish();
    assert_eq!(set.view(&pairs).table().at(0).unwrap().n(), 0);

    let worker = Worker::new().unwrap();
    let (sender, ready) = channel();
    let ready_now = move || sender.send(()).unwrap();
    let slow = Pairs { least: 0 };
    set.prepare_params(&pairs, slow, &worker, ready_now)
        .unwrap();
    std::thread::sleep(Duration::from_millis(50));
    assert!(
        ready.try_recv().is_err(),
        "the join is too fast for this test"
    );
    set.cancel_params(&pairs);
    let stopped = ready.recv_timeout(Duration::from_secs(1));
    assert!(stopped.is_ok(), "the join goes on");
    assert!(set.finish_params(&pairs).is_none());
    assert_eq!(set.view(&pairs).query(), &Pairs { least: 10 });
}

#[test]
fn views_do_not_keep_memory_of_the_store() {
    let mut app = App::new();
    let rows = batch::<Open>(&[(open(4, "Milk that does not fit into the view", 1), 1)]);
    let texts = rows.batch.column(1).as_string_view().data_buffers()[0].clone();
    let shared = Batch::shared(BatchId(5), rows);
    app.change(2, Change::Delta(vec![shared]));
    app.shows(&[1, 3, 4], (3, Some(5)));
    assert_eq!(app.set.take_released(&app.open), [BatchId(5)]);
    assert_eq!(texts.strong_count(), 1, "somebody still reads the batch");

    // Also while a second thread computes new parameters, for which the change is kept.
    let worker = Worker::new().unwrap();
    let (sender, ready) = channel();
    let ready_now = move || sender.send(()).unwrap();
    let query = Found {
        text: "long".into(),
    };
    app.set
        .prepare_params(&app.found, query, &worker, ready_now)
        .unwrap();
    let title = "A long text for the view that is prepared";
    let rows = batch::<Open>(&[(open(5, title, 1), 1)]);
    let texts = rows.batch.column(1).as_string_view().data_buffers()[0].clone();
    let shared = Batch::shared(BatchId(7), rows);
    app.change(3, Change::Delta(vec![shared]));
    assert_eq!(app.set.take_released(&app.open), [BatchId(7)]);
    assert_eq!(texts.strong_count(), 1, "somebody still reads the batch");
    ready.recv().unwrap();
    app.set.finish_params(&app.found).unwrap().unwrap();
    app.shows(&[5], (1, Some(1)));
    let milk = Found {
        text: "milk".into(),
    };
    app.set.set_params(&app.found, milk).unwrap();

    // A large one stays in the table, but not in the view.
    let long = "milk ".repeat(20_000);
    let large = batch::<Open>(&[(open(6, &long, 1), 1)]);
    let texts = large.batch.column(1).as_string_view().data_buffers()[0].clone();
    let shared = Batch::shared(BatchId(6), large);
    app.change(4, Change::Snapshot(vec![shared]));
    app.shows(&[6], (1, Some(1)));
    // The second thread has other work, so it reads the rows only after they were released.
    let (go, wait) = channel::<()>();
    let other = app
        .set
        .add_view(Found { text: "a".into() }, &[(&app.open).into()]);
    let other = other.unwrap();
    let block = move || wait.recv().unwrap();
    let query = Found { text: "b".into() };
    app.set
        .prepare_params(&other, query, &worker, block)
        .unwrap();
    let (sender, ready) = channel();
    let ready_now = move || sender.send(()).unwrap();
    let query = Found {
        text: "milk".into(),
    };
    app.set
        .prepare_params(&app.found, query, &worker, ready_now)
        .unwrap();
    app.change(
        5,
        delta::<Open>(&[(open(6, &long, 1), -1), (open(7, "Milk", 1), 1)]),
    );
    assert_eq!(app.set.take_released(&app.open), [BatchId(6)]);
    assert_eq!(texts.strong_count(), 1, "somebody still reads the batch");
    go.send(()).unwrap();
    ready.recv().unwrap();
    app.set.finish_params(&app.found).unwrap().unwrap();
    app.shows(&[7], (1, Some(1)));
}

/// The memory of a result counts for the view as long as somebody has it, so the table needs a copy.
#[test]
fn shown_rows_do_not_use_the_memory_of_the_view() {
    let mut app = App::new();
    let all = Found {
        text: String::new(),
    };
    let inputs = [(&app.open).into()];
    let all = app.set.add_view_with(all, &inputs, 4 << 20).unwrap();
    // Eight of them fit, but only four if the results count too.
    for id in 10..16 {
        // Larger than what the table copies anyway.
        let long = "x".repeat(140_000);
        let report = app.change(id, delta::<Open>(&[(open(id, &long, 1), 1)]));
        let result = report.view(&all).unwrap();
        assert!(result.is_ok(), "row {id}: {result:?}");
    }
    assert_eq!(app.set.view(&all).table().len(), 9);
}

#[test]
fn a_view_needs_exactly_what_it_names() {
    let mut app = App::new();
    let error = |inputs: &[Input], set: &mut LocalViewSet| {
        set.add_view(Total {}, inputs).unwrap_err().to_string()
    };
    let (open, found) = ((&app.open).into(), (&app.found).into());
    let missing = error(&[open], &mut app.set);
    assert!(
        missing.contains("Total needs 'found' as an input"),
        "{missing}"
    );
    let more = error(&[found, open], &mut app.set);
    assert!(more.contains("an input that it does not name"), "{more}");
    let twice = error(&[found, found], &mut app.set);
    assert!(twice.contains("Total got 'found' twice"), "{twice}");

    // What is read cannot be removed.
    let App {
        mut set,
        open,
        found,
        total,
    } = app;
    let found = set.remove_view(found).unwrap_err();
    let open = set.remove_source(open).unwrap_err();
    set.remove_view(total).unwrap();
    set.remove_view(found).unwrap();
    set.remove_source(open).unwrap();
}
