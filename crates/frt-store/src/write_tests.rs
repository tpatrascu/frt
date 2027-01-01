//! Saving batches: every answer that an app can get, and what is in the database afterwards.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Barrier, LazyLock, Mutex};
use std::time::{Duration, Instant};

use frt_sync::change::Op;
use frt_sync::crypto::PersonKey;
use frt_sync::errors::Error as SyncError;
use frt_sync::schema::{ColumnNo, ColumnType, Schema, UniqueIndex};
use frt_sync::tx_fdb::Point;
use frt_sync::value::{Key, Row, Value};

use crate::answer::Answer;
use crate::app::{App, Query};
use crate::batch::{
    BatchStep, ChangeBatch, Conflict, ConflictKind, CurrentRow, Previewed, Reject, RowStep,
    Submitted,
};
use crate::grant::{AppId, Grant, TableGrant};
use crate::limits::Rate;
use crate::own::{Identity, Role, TestSpace};
use crate::schema::StoreSchema;
use crate::store::{Settings, Store};
use crate::test_store::{
    Logged, ME, TASKS, TempDir, ask, crash_copy, fill, names, open, open_with, queries, reports,
    schema, schema_with_titles,
};
use crate::turns::Source;

pub(crate) const APP: AppId = AppId(17);
pub(crate) const OTHER: AppId = AppId(18);
pub(crate) static HOME: LazyLock<Identity> = LazyLock::new(|| Identity::for_tests(5));
pub(crate) const SESSION: u64 = 99;

pub(crate) fn text(text: &str) -> Value {
    Value::Text(text.into())
}

fn step(op: Op, space: u64, id: u64) -> RowStep {
    RowStep {
        table: "tasks".into(),
        op,
        key: vec![Value::UInt64(space), Value::UInt64(id)],
        set: vec![],
        add: vec![],
        expect: vec![],
    }
}

fn named<T: Clone>(values: &[(&str, T)]) -> Vec<(String, T)> {
    let named = |(name, value): &(&str, T)| ((*name).to_owned(), value.clone());
    values.iter().map(named).collect()
}

pub(crate) fn insert(id: u64, set: &[(&str, Value)]) -> RowStep {
    RowStep {
        set: named(set),
        ..step(Op::Insert, 7, id)
    }
}

pub(crate) fn update(id: u64, set: &[(&str, Value)]) -> RowStep {
    RowStep {
        set: named(set),
        ..step(Op::Update, 7, id)
    }
}

pub(crate) fn delete(id: u64) -> RowStep {
    step(Op::Delete, 7, id)
}

pub(crate) fn done(id: u64) -> RowStep {
    update(id, &[("done", Value::Bool(true))])
}

pub(crate) fn batch(steps: Vec<RowStep>) -> ChangeBatch {
    let steps = steps.into_iter().map(BatchStep::Row).collect();
    ChangeBatch { steps }
}

/// "Reports", and it may also insert and delete tasks.
pub(crate) fn editor() -> Grant {
    let mut grant = reports();
    grant.tables[0].insert = names(&["space", "id", "title", "done"]);
    grant.tables[0].update = names(&["title", "done"]);
    grant.tables[0].delete = true;
    grant
}

/// Everything in tasks, in all spaces.
pub(crate) fn all() -> Grant {
    let columns = ["space", "id", "title", "done", "due", "archived", "price"];
    Grant {
        spaces: None,
        tables: vec![TableGrant {
            table: "tasks".into(),
            read: names(&columns),
            insert: names(&columns),
            update: names(&columns[2..]),
            delete: true,
            condition: None,
        }],
        limits: reports().limits,
    }
}

/// The spaces 7 and 8 with the usual rows. The person may write in 7.
pub(crate) fn prepare(store: &Store) {
    fill(store);
    store
        .create_test_space(7, TestSpace::at(&HOME, &ME))
        .unwrap();
    store
        .create_test_space(8, TestSpace::at(&HOME, &ME))
        .unwrap();
    store
        .pretend_role(7, ME.person(), Some(Role::Writer))
        .unwrap();
}

/// On a busy computer, any batch could take too long.
pub(crate) fn patient() -> Settings {
    Settings {
        batch_time: Duration::from_secs(60),
        ..Settings::default()
    }
}

pub(crate) struct Test {
    pub(crate) dir: TempDir,
    pub(crate) store: Store,
    pub(crate) app: App,
    pub(crate) logged: Logged,
    pub(crate) number: u64,
}

const VISIBLE: &str = "SELECT id FROM tasks ORDER BY space, id";

impl Test {
    pub(crate) fn with(grant: &Grant, settings: Settings) -> Self {
        let dir = TempDir::new();
        let logged = Logged::default();
        let store = open_with(dir.path(), &logged, settings);
        prepare(&store);
        let app = store.install(APP, grant, &queries(&[VISIBLE])).unwrap();
        Self {
            dir,
            store,
            app,
            logged,
            number: 0,
        }
    }

    pub(crate) fn new(grant: &Grant) -> Self {
        Self::with(grant, patient())
    }

    pub(crate) fn submit(&mut self, steps: Vec<RowStep>) -> Result<Submitted, Answer> {
        self.number += 1;
        self.app.submit(SESSION, self.number, batch(steps))?.wait()
    }

    pub(crate) fn commit(&mut self, steps: Vec<RowStep>) -> u64 {
        match self.submit(steps) {
            Ok(Submitted::Committed { version, .. }) => version,
            other => panic!("{other:?}, {:?}", self.logged.take()),
        }
    }

    /// Must also have changed nothing.
    pub(crate) fn refuse(&mut self, steps: Vec<RowStep>) -> Submitted {
        let before = content(&self.store);
        let answer = self.submit(steps).unwrap();
        assert_eq!(content(&self.store), before, "{answer:?}");
        answer
    }

    pub(crate) fn reject(&mut self, steps: Vec<RowStep>) -> Reject {
        match self.refuse(steps) {
            Submitted::Rejected(reject) => reject,
            other => panic!("{other:?}"),
        }
    }

    pub(crate) fn conflict(&mut self, steps: Vec<RowStep>) -> Conflict {
        match self.refuse(steps) {
            Submitted::Conflict(conflict) => conflict,
            other => panic!("{other:?}"),
        }
    }
}

pub(crate) type Rows = Vec<Vec<fdb::Value>>;

/// Everything that saving a batch can change.
pub(crate) fn content(store: &Store) -> [Rows; 7] {
    [
        "tasks ORDER BY space, id",
        "lists ORDER BY space, id",
        "frt_space ORDER BY space",
        "frt_outbox ORDER BY space, number",
        "frt_log ORDER BY space, number",
        "frt_answers ORDER BY app, session",
        "frt_usage ORDER BY app",
    ]
    .map(|table| store.own().run(&format!("SELECT * FROM {table}")))
}

fn number(store: &Store, sql: &str) -> u64 {
    match store.own().run(sql)[0][0] {
        fdb::Value::UInt64(number) => number,
        fdb::Value::Int64(number) => u64::try_from(number).unwrap(),
        ref other => panic!("{other:?}"),
    }
}

pub(crate) fn outbox(store: &Store) -> u64 {
    number(store, "SELECT count(*) FROM frt_outbox")
}

fn used(store: &Store) -> u64 {
    number(store, "SELECT bytes FROM frt_usage WHERE app = 17")
}

/// What the app sees of a task.
pub(crate) fn task(id: u64, title: &str, done: bool) -> CurrentRow {
    let row = vec![
        Value::UInt64(7),
        Value::UInt64(id),
        text(title),
        Value::Bool(done),
        Value::Null,
    ];
    CurrentRow {
        row: Some(row),
        ..nothing(id)
    }
}

pub(crate) fn nothing(id: u64) -> CurrentRow {
    CurrentRow {
        table: "tasks".into(),
        key: Key(vec![Value::UInt64(7), Value::UInt64(id)]),
        row: None,
    }
}

#[test]
fn a_batch_is_saved_with_defaults_and_shown_to_queries() {
    let mut test = Test::new(&editor());
    let version = test.commit(vec![insert(3, &[("title", text("New"))]), done(1)]);
    let mut rows = test.app.query(0, &[], u64::MAX).unwrap();
    while let Some(batch) = rows.next_batch() {
        batch.unwrap();
    }
    assert!(rows.version().unwrap() >= version);
    let ids = [[1], [3]].map(|ids| ids.map(Value::UInt64).to_vec());
    assert_eq!(ask(&test.app, 0, &[]).unwrap(), ids);
    // The app sees neither `archived` nor `price`, but other devices need their defaults.
    let new = test
        .store
        .own()
        .run("SELECT * FROM tasks WHERE space = 7 AND id = 3");
    use fdb::Value::{Bool, Int64, Null, UInt64, VarChar};
    let expected = vec![
        UInt64(7),
        UInt64(3),
        VarChar("New".into()),
        Bool(false),
        Null,
        Bool(false),
        Int64(5),
    ];
    assert_eq!(new, [expected]);
    let sent = test.store.own().run("SELECT payload FROM frt_outbox");
    let fdb::Value::VarBytes(bytes) = &sent[0][0] else {
        panic!("{sent:?}");
    };
    let frt_sync::governance::LogPayload::Data(change) =
        frt_sync::governance::LogPayload::decode(schema().tables(), bytes).unwrap()
    else {
        panic!("expected data payload in outbox");
    };
    let price = (ColumnNo(6), Value::Int64(5));
    assert_eq!(change.steps()[0].set.last(), Some(&price));
    assert_eq!(change.steps()[0].table, TASKS);
}

#[test]
fn on_the_home_a_batch_goes_into_the_log() {
    let mut test = Test::new(&all());
    test.store.create_space(9).unwrap();
    test.store
        .pretend_role(9, ME.person(), Some(Role::Owner))
        .unwrap();
    let mut new = step(Op::Insert, 9, 1);
    new.set = named(&[("title", text("New"))]);
    test.commit(vec![new]);
    assert_eq!(outbox(&test.store), 0);
    assert_eq!(number(&test.store, "SELECT count(*) FROM frt_log"), 1);
}

#[test]
fn a_conflict_shows_the_visible_columns_as_they_are() {
    let mut test = Test::new(&editor());
    let missing = |step| ConflictKind::Missing { step };
    let nothing_there = |step, id| Conflict {
        kind: missing(step),
        rows: vec![nothing(id)],
    };
    // Task 2 is hidden, and there is no task 9.
    for id in [2, 9] {
        assert_eq!(test.conflict(vec![done(id)]), nothing_there(0, id));
        assert_eq!(
            test.conflict(vec![done(1), delete(id)]),
            nothing_there(1, id)
        );
        // Without an effect, fdb would not even be asked.
        assert_eq!(test.conflict(vec![update(id, &[])]), nothing_there(0, id));
    }
    let exists = Conflict {
        kind: ConflictKind::Exists { step: 0 },
        rows: vec![task(1, "Paint", false)],
    };
    let new = |id| insert(id, &[("title", text("x"))]);
    assert_eq!(test.conflict(vec![new(1)]), exists);
    // The app may insert this key, so it has to learn that it is taken, but not by what.
    let hidden = Conflict {
        kind: ConflictKind::Exists { step: 1 },
        rows: vec![nothing(2)],
    };
    assert_eq!(test.conflict(vec![done(1), new(2)]), hidden);

    let mut expecting = done(1);
    expecting.expect = named(&[("title", text("Other"))]);
    let changed = Conflict {
        kind: ConflictKind::NotExpected {
            step: 0,
            column: "title".into(),
        },
        rows: vec![task(1, "Paint", false)],
    };
    assert_eq!(test.conflict(vec![expecting.clone()]), changed);
    expecting.expect = named(&[("title", text("Paint")), ("due", Value::Null)]);
    test.commit(vec![expecting]);
}

/// Every right is needed for what a step says, also if it has no effect on this device. It could
/// have one on another.
#[test]
fn each_step_needs_its_right() {
    let mut test = Test::new(&editor());
    let title = ("title", text("x"));
    let mut in_other_space = done(1);
    in_other_space.key[0] = Value::UInt64(8);
    let mut unknown_space = done(1);
    unknown_space.key[0] = Value::UInt64(1_000);
    for denied in [
        vec![update(1, &[("due", Value::Null)])],
        vec![insert(3, &[title.clone(), ("due", Value::Null)])],
        vec![in_other_space],
        vec![unknown_space],
    ] {
        assert_eq!(test.reject(denied.clone()), Reject::Denied, "{denied:?}");
    }

    let without = |change: fn(&mut TableGrant)| {
        let mut grant = editor();
        change(&mut grant.tables[0]);
        Test::new(&grant)
    };
    let same = update(1, &[("done", Value::Bool(false))]);
    let replaced = vec![delete(1), insert(1, &[("title", text("Paint"))])];
    let mut no_insert = without(|rights| rights.insert.clear());
    // With another key, `insert` would be the only problem in the first one.
    for steps in [
        vec![insert(3, std::slice::from_ref(&title))],
        replaced.clone(),
    ] {
        assert_eq!(no_insert.reject(steps), Reject::Denied);
    }
    no_insert.commit(vec![same.clone()]);
    let mut no_update = without(|rights| rights.update.clear());
    for steps in [vec![same.clone()], vec![update(1, &[])]] {
        assert_eq!(no_update.reject(steps), Reject::Denied);
    }
    let mut no_delete = without(|rights| rights.delete = false);
    for steps in [vec![delete(1)], replaced.clone()] {
        assert_eq!(no_delete.reject(steps), Reject::Denied);
    }
    // The hidden price would become 5, and nobody would notice.
    assert_eq!(
        test.reject(replaced.clone()),
        Reject::HiddenColumns { step: 1 }
    );
    // Task 2 is hidden and there is no task 9, but the answer is the same.
    for id in [2, 9] {
        let steps = vec![insert(id, &[("title", text("x"))]), delete(id)];
        assert_eq!(test.reject(steps), Reject::DeletesOwnRow { step: 1 });
    }
    let mut test = Test::new(&all());
    test.commit(replaced);
    let price = "SELECT price FROM tasks WHERE space = 7 AND id = 1";
    assert_eq!(number(&test.store, price), 5);
}

/// After a statement, a command sends its conditions as a step of their own, before it deletes the row.
#[test]
fn a_check_next_to_a_change_needs_no_right_to_update() {
    let mut grant = all();
    grant.tables[0].update.clear();
    let mut test = Test::new(&grant);
    let check = |id, done| {
        let mut step = update(id, &[]);
        step.expect = named(&[("done", Value::Bool(done))]);
        step
    };
    assert_eq!(test.reject(vec![check(1, false)]), Reject::Denied);
    test.conflict(vec![check(1, true), delete(1)]);
    test.commit(vec![check(1, false), delete(1)]);
    // It says no more about a hidden row than about one that does not exist.
    grant.tables[0].condition = Some("price < 55".into());
    let mut test = Test::new(&grant);
    let both = |id| vec![check(id, false), delete(1)];
    let (hidden, missing) = (test.conflict(both(2)), test.conflict(both(9)));
    assert_eq!(hidden.kind, missing.kind);
}

/// fdb checks the condition of the grant against the rows.
#[test]
fn an_app_cannot_write_outside_of_its_condition() {
    let mut grant = all();
    grant.tables[0].condition = Some("price < 100".into());
    let mut test = Test::new(&grant);
    let price = |price| ("price", Value::Int64(price));
    let title = ("title", text("x"));
    let expensive = insert(3, &[title.clone(), price(200)]);
    assert_eq!(test.reject(vec![expensive]), Reject::Denied);
    assert_eq!(test.reject(vec![update(1, &[price(200)])]), Reject::Denied);
    let mut raise = update(1, &[]);
    raise.add = named(&[("price", 50)]);
    assert_eq!(test.reject(vec![raise.clone()]), Reject::Denied);
    raise.add = named(&[("price", 49)]);
    test.commit(vec![raise, insert(3, &[title, price(99)])]);
}

/// The key of a hidden row must look free if the app could not insert it anyway.
#[test]
fn an_app_cannot_probe_keys_that_it_may_not_insert() {
    let mut grant = all();
    grant.tables[0].condition = Some("price < 55".into());
    let mut test = Test::new(&grant);
    let new = |id, price| {
        let price = ("price", Value::Int64(price));
        vec![insert(id, &[("title", text("x")), price])]
    };
    // Task 2 costs 60, and there is no task 9.
    assert_eq!(test.reject(new(2, 60)), Reject::Denied);
    assert_eq!(test.reject(new(9, 60)), Reject::Denied);
    let hidden = Conflict {
        kind: ConflictKind::Exists { step: 0 },
        rows: vec![nothing(2)],
    };
    assert_eq!(test.conflict(new(2, 50)), hidden);
    test.commit(new(9, 50));
}

#[test]
fn a_person_needs_a_role_in_the_space() {
    let mut test = Test::new(&all());
    test.commit(vec![done(1)]);
    for role in [Some(Role::Reader), None] {
        test.store.pretend_role(7, ME.person(), role).unwrap();
        assert_eq!(test.reject(vec![delete(1)]), Reject::Denied, "{role:?}");
    }
    // The role of somebody else, and one in another space, do not help.
    test.store
        .pretend_role(7, PersonKey::from_u64_id(2), Some(Role::Owner))
        .unwrap();
    test.store
        .pretend_role(8, ME.person(), Some(Role::Owner))
        .unwrap();
    assert_eq!(test.reject(vec![delete(1)]), Reject::Denied);
    test.commit(vec![step(Op::Delete, 8, 1)]);
}

/// A hidden name gets the same answer as one that does not exist.
#[test]
fn batches_that_say_something_impossible_are_rejected() {
    let mut test = Test::new(&editor());
    let unknown = |column: &str| Reject::UnknownColumn {
        step: 0,
        column: column.into(),
    };
    for name in ["price", "prize"] {
        let set = update(1, &[(name, Value::Int64(1))]);
        assert_eq!(test.reject(vec![set]), unknown(name));
        let mut add = update(1, &[]);
        add.add = named(&[(name, 1)]);
        assert_eq!(test.reject(vec![add]), unknown(name));
        let mut expect = done(1);
        expect.expect = named(&[(name, Value::Int64(50))]);
        assert_eq!(test.reject(vec![expect]), unknown(name));
    }
    for name in ["frt_apps", "xyz_apps"] {
        let mut other = done(1);
        other.table = name.into();
        let reject = test.reject(vec![done(1), other]);
        assert_eq!(reject, Reject::UnknownTable { step: 1 });
    }
    assert_eq!(test.reject(vec![]), Reject::Empty);

    let form = Reject::WrongForm { step: 0 };
    let mut short = done(1);
    short.key.pop();
    let mut both = done(1);
    both.add = named(&[("done", 1)]);
    let mut expecting = insert(3, &[("title", text("x"))]);
    expecting.expect = named(&[("title", text("x"))]);
    let mut setting = delete(1);
    setting.set = named(&[("title", text("x"))]);
    let twice = update(1, &[("title", text("x")), ("title", text("y"))]);
    let key = update(1, &[("id", Value::UInt64(3))]);
    for steps in [short, both, expecting, setting, twice, key] {
        assert_eq!(test.reject(vec![steps.clone()]), form, "{steps:?}");
    }

    let column = || "title".to_owned();
    let new = |title| vec![done(1), insert(3, &[("title", title)])];
    for (steps, reject) in [
        (
            new(Value::Int64(1)),
            Reject::WrongType {
                step: 1,
                column: column(),
            },
        ),
        (
            new(text(&"x".repeat(101))),
            Reject::TooLong {
                step: 1,
                column: column(),
            },
        ),
        (
            new(Value::Null),
            Reject::NullNotAllowed {
                step: 1,
                column: column(),
            },
        ),
        (
            vec![insert(3, &[])],
            Reject::NullNotAllowed {
                step: 0,
                column: column(),
            },
        ),
    ] {
        assert_eq!(test.reject(steps), reject);
    }
    let mut wrong = done(1);
    wrong.key[1] = Value::Int64(1);
    let column = "id".to_owned();
    assert_eq!(
        test.reject(vec![wrong]),
        Reject::WrongType { step: 0, column }
    );

    let mut test = Test::new(&all());
    let mut other = done(1);
    other.key[0] = Value::UInt64(8);
    let reject = test.reject(vec![done(1), other]);
    assert_eq!(reject, Reject::OtherSpace { step: 1 });
    let mut add = update(1, &[]);
    add.add = named(&[("price", i64::MAX)]);
    let column = "price".to_owned();
    assert_eq!(
        test.reject(vec![add]),
        Reject::AddOverflow { step: 0, column }
    );
    assert_eq!(
        test.app.submit(SESSION, 0, batch(vec![])).err(),
        Some(Answer::Invalid)
    );
}

/// `tasks`, where `columns` must be unique together.
fn with_unique(columns: &[u16]) -> StoreSchema {
    let tables = schema()
        .tables()
        .tables()
        .map(|(_, table)| table.clone())
        .collect();
    let index = UniqueIndex {
        name: "unique_tasks".into(),
        table: TASKS,
        columns: columns.iter().copied().map(ColumnNo).collect(),
    };
    let tables = Schema::new(tables, vec![index]).unwrap();
    StoreSchema::new(tables, schema().defaults().clone()).unwrap()
}

fn open_unique(columns: &[u16], grant: &Grant) -> Test {
    let dir = TempDir::new();
    let store =
        Store::open_unsynced(dir.path(), with_unique(columns), ME.clone(), patient()).unwrap();
    prepare(&store);
    let app = store.install(APP, grant, &queries(&[VISIBLE])).unwrap();
    Test {
        dir,
        store,
        app,
        logged: Logged::default(),
        number: 0,
    }
}

#[test]
fn a_unique_value_can_be_taken_by_a_visible_or_a_hidden_row() {
    let mut test = open_unique(&[0, 2], &editor());
    let taken = |rows| Conflict {
        kind: ConflictKind::Taken {
            columns: names(&["space", "title"]),
        },
        rows,
    };
    let new = |title| insert(3, &[("title", text(title))]);
    let paint = task(1, "Paint", false);
    assert_eq!(test.conflict(vec![new("Paint")]), taken(vec![paint]));
    // Task 2 has this title.
    assert_eq!(test.conflict(vec![new("Old")]), taken(vec![]));
    let rename = update(1, &[("title", text("Old"))]);
    assert_eq!(test.conflict(vec![rename]), taken(vec![]));
    let same = insert(4, &[("title", text("New"))]);
    assert_eq!(test.conflict(vec![new("New"), same]), taken(vec![]));
    // Two are taken, and the owner of the first one is hidden. Not even its key may be named.
    let second = insert(4, &[("title", text("Paint"))]);
    assert_eq!(test.conflict(vec![new("Old"), second]), taken(vec![]));
    test.commit(vec![delete(1), new("Paint")]);
    // Without the right to change it, the app does not learn who has the title.
    let mut less = editor();
    less.tables[0].insert.clear();
    less.tables[0].update = names(&["done"]);
    test.store.change_grant(APP, &less).unwrap();
    for title in ["Old", "Free"] {
        let rename = update(3, &[("title", text(title))]);
        assert_eq!(test.reject(vec![rename]), Reject::Denied);
    }
}

/// The columns of an index can be hidden. Only an app that could make the change otherwise learns
/// that they are the same in two rows.
#[test]
fn a_unique_value_with_hidden_columns_is_checked_after_the_rights() {
    let mut grant = editor();
    // The app may give a task any title except for this one.
    grant.tables[0].condition = Some("not archived AND title <> 'Secret'".into());
    let mut test = open_unique(&[0, 2, 6], &grant);
    let same_price = "INSERT INTO tasks (space, id, title, price) VALUES (7, 4, 'x', 50)";
    test.store.own().run(same_price);
    let title = |title| [("title", text(title))];
    let to_same = update(4, &title("Paint"));
    let taken = ConflictKind::Taken {
        columns: names(&["space", "title"]),
    };
    assert_eq!(test.conflict(vec![to_same]).kind, taken);
    let forbidden = vec![update(1, &title("Secret")), update(4, &title("Secret"))];
    assert_eq!(test.reject(forbidden), Reject::Denied);
}

/// fdb computes `$1 + 3` once it finds a row in the index, before it checks the rights. So an app
/// could find a hidden title letter by letter, by trying other ranges. An index that it has asked
/// for itself is enough.
#[test]
fn a_failing_calculation_does_not_tell_what_hidden_rows_contain() {
    let mut grant = editor();
    grant.tables[0].condition = Some("price > 10".into());
    let range = "space = 7 AND title >= 's' AND title < 't'";
    for (wrong, params) in [
        ("1 / (CAST(id AS BIGINT) - 50) = 5", vec![]),
        ("id = $1 + 3", vec![Value::UInt64(u64::MAX)]),
    ] {
        let sql = format!("SELECT id FROM tasks WHERE {range} AND {wrong}");
        let types = &[ColumnType::UInt64][..params.len()];
        let answers = ["other", "secret"].map(|hidden| {
            let dir = TempDir::new();
            let unique = with_unique(&[0, 2]);
            let store = Store::open_unsynced(dir.path(), unique, ME.clone(), patient()).unwrap();
            store.own().run(&format!(
                "INSERT INTO tasks (space, id, title, price)
                 VALUES (7, 1, 'visible', 50), (7, 50, '{hidden}', 5)"
            ));
            let app = store.install(APP, &grant, &[Query::new(&sql, types)]);
            ask(&app.unwrap(), 0, &params)
        });
        assert_eq!(answers[0], answers[1], "{sql}");
    }
}

#[test]
fn large_batches_can_be_divided() {
    let mut test = Test::new(&editor());
    let steps = |count: u64| (0..count).map(|id| delete(1_000 + id)).collect::<Vec<_>>();
    assert_eq!(test.reject(steps(2_001)), Reject::TooLarge);
    // More bytes than a change can have, although each step alone would be too long as well.
    let long = |id| insert(id, &[("title", text(&"x".repeat(1 << 20)))]);
    assert_eq!(test.reject((0..4).map(long).collect()), Reject::TooLarge);
}

#[test]
fn a_batch_ends_when_its_time_is_over() {
    let mut test = Test::with(
        &editor(),
        Settings {
            batch_time: Duration::from_millis(30),
            ..Settings::default()
        },
    );
    test.store.own().run(
        "INSERT INTO tasks (space, id, title) SELECT 7, 100 + g, 't' FROM generate_series(0, 1999) AS s(g)",
    );
    let begin = Instant::now();
    let many = (0..2_000).map(|id| done(100 + id)).collect();
    assert_eq!(test.reject(many), Reject::Timeout);
    println!(
        "late: {:?}",
        begin.elapsed().saturating_sub(Duration::from_millis(30))
    );
    // The next one has all of its time again. On a busy computer, not even that is always enough.
    let next = (0..50).any(|_| {
        let next = test.submit(vec![done(1)]);
        matches!(next, Ok(Submitted::Committed { .. }))
    });
    assert!(next);
}

/// The title of each row has 1 MB.
fn with_long_rows(count: u64, settings: Settings) -> (TempDir, Store) {
    let dir = TempDir::new();
    let schema = schema_with_titles(1 << 20);
    let store = Store::open_unsynced(dir.path(), schema, ME.clone(), settings).unwrap();
    prepare(&store);
    let title = "x".repeat(1_000_000);
    for id in 100..100 + count {
        store.own().run(&format!(
            "INSERT INTO tasks (space, id, title) VALUES (7, {id}, '{title}')"
        ));
    }
    (dir, store)
}

#[test]
fn long_rows_count_as_far_as_the_app_sees_them() {
    let (_dir, store) = with_long_rows(10, patient());
    let mut blind = editor();
    blind.tables[0].read.retain(|name| name != "title");
    blind.tables[0].insert.clear();
    blind.tables[0].update.retain(|name| name != "title");
    let seeing = store.install(APP, &editor(), &[]).unwrap();
    let blind = store.install(OTHER, &blind, &[]).unwrap();
    let submit = |app: &App, number, steps: Vec<RowStep>| {
        app.submit(SESSION, number, batch(steps)).unwrap().wait()
    };
    let mark = |ids: std::ops::Range<u64>| ids.map(done).collect::<Vec<_>>();
    // Each row counts before and after.
    let too_large = Ok(Submitted::Rejected(Reject::TooLarge));
    assert_eq!(submit(&seeing, 1, mark(100..104)), too_large);
    let preview = seeing.preview(batch(mark(100..104))).unwrap().wait();
    assert_eq!(preview, Ok(Previewed::Rejected(Reject::TooLarge)));
    let saved = |answer| matches!(answer, Ok(Submitted::Committed { .. }));
    assert!(saved(submit(&seeing, 2, mark(100..103))));
    assert!(saved(submit(&blind, 1, mark(103..110))));
}

#[test]
fn one_row_can_be_longer_than_the_limit() {
    let settings = Settings {
        batch_row_bytes: 1_000,
        ..patient()
    };
    let (_dir, store) = with_long_rows(2, settings);
    let app = store.install(APP, &editor(), &[]).unwrap();
    let submit = |number, steps| app.submit(SESSION, number, batch(steps)).unwrap().wait();
    let answer = submit(1, vec![done(100), done(101)]);
    assert_eq!(answer, Ok(Submitted::Rejected(Reject::TooLarge)));
    let answer = submit(2, vec![done(100)]);
    assert!(matches!(answer, Ok(Submitted::Committed { .. })));
}

/// Long rows that are hidden from the app take their time only then.
#[test]
fn a_batch_ends_also_while_it_writes() {
    let settings = Settings {
        batch_time: Duration::from_millis(500),
        ..Settings::default()
    };
    let mut test = Test::with(&editor(), settings);
    let before = content(&test.store);
    let slow = Arc::new(AtomicUsize::new(1));
    let left = Arc::clone(&slow);
    hook(&test.store, move |point| {
        if point == Point::Write && left.swap(0, Ordering::Relaxed) == 1 {
            std::thread::sleep(Duration::from_millis(700));
        }
        Ok(())
    });
    assert_eq!(test.reject(vec![done(1)]), Reject::Timeout);
    assert_eq!(content(&test.store), before);
    assert!(!test.store.needs_reopening());
    test.commit(vec![done(1)]);
}

/// Also if fdb is not asked as the app, because the rows are new.
#[test]
fn a_batch_looks_at_the_time_before_every_row() {
    let settings = Settings {
        batch_time: Duration::from_millis(50),
        ..Settings::default()
    };
    let mut test = Test::with(&editor(), settings);
    let reads = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&reads);
    hook(&test.store, move |point| {
        // Before the first row, the number, the role and the state of the space are read.
        if point == Point::Read && counted.fetch_add(1, Ordering::Relaxed) == 10 {
            std::thread::sleep(Duration::from_millis(200));
        }
        Ok(())
    });
    let new = |id: u64| insert(100 + id, &[("title", text("x"))]);
    let answer = test.submit((0..1_000).map(new).collect());
    assert_eq!(answer, Ok(Submitted::Rejected(Reject::Timeout)));
    let reads = reads.load(Ordering::Relaxed);
    assert!(reads < 100, "{reads}");
}

#[test]
fn an_app_that_is_too_fast_gets_busy() {
    let settings = Settings {
        batch_rate: Rate {
            per_second: 1,
            burst: 3,
        },
        ..patient()
    };
    let mut test = Test::with(&editor(), settings);
    for _ in 0..3 {
        test.commit(vec![done(1)]);
    }
    assert_eq!(test.submit(vec![done(1)]), Err(Answer::Busy));
    // A second handle is the same app, and another app is not affected.
    let again = test.store.open_app(APP, &[]).unwrap();
    let submitted = again.submit(1, 1, batch(vec![done(1)]));
    assert_eq!(submitted.err(), Some(Answer::Busy));
    let other = test.store.install(OTHER, &editor(), &[]).unwrap();
    let submitted = other.submit(1, 1, batch(vec![done(1)])).unwrap().wait();
    assert!(matches!(submitted, Ok(Submitted::Committed { .. })));
    std::thread::sleep(Duration::from_millis(1_100));
    test.commit(vec![done(1)]);
}

/// Holds up the writer until the result is dropped.
pub(crate) fn hold(store: &Store) -> impl Drop + use<> {
    struct Held(Arc<Barrier>);
    impl Drop for Held {
        fn drop(&mut self) {
            self.0.wait();
        }
    }
    let (began, end) = (Arc::new(Barrier::new(2)), Arc::new(Barrier::new(2)));
    let (begins, ends) = (Arc::clone(&began), Arc::clone(&end));
    let held = store.writer().start(Source::Sync, move |_| {
        begins.wait();
        ends.wait();
    });
    drop(held.unwrap());
    began.wait();
    Held(end)
}

/// Ten batches of one app delay another one by one turn at most, and so do changes of the store. The
/// order in general is tested in [`turns`](crate::turns).
#[test]
fn everybody_who_writes_takes_turns() {
    let test = Test::new(&all());
    let other = test.store.install(OTHER, &all(), &[]).unwrap();
    let order = Arc::new(Mutex::new(Vec::new()));
    let held = hold(&test.store);
    let turn = |number| {
        let order = Arc::clone(&order);
        let job = move |_: &_| order.lock().unwrap().push(number);
        drop(test.store.writer().start(Source::Sync, job).unwrap());
    };
    let mine: Vec<_> = (1..=10)
        .map(|number| {
            let new = insert(100 + number, &[("title", text("mine"))]);
            test.app.submit(SESSION, number, batch(vec![new])).unwrap()
        })
        .collect();
    let theirs: Vec<_> = (1..=2)
        .map(|number| {
            let new = insert(200 + number, &[("title", text("theirs"))]);
            other.submit(SESSION, number, batch(vec![new])).unwrap()
        })
        .collect();
    turn(1);
    turn(2);
    drop(held);
    let version = |pending: crate::batch::Pending| match pending.wait() {
        Ok(Submitted::Committed { version, .. }) => version,
        other => panic!("{other:?}"),
    };
    let mine: Vec<_> = mine.into_iter().map(version).collect();
    let theirs: Vec<_> = theirs.into_iter().map(version).collect();
    assert!(mine.is_sorted());
    assert!(theirs[0] < mine[1], "{mine:?} {theirs:?}");
    assert!(theirs[1] < mine[9], "{mine:?} {theirs:?}");
    assert_eq!(*order.lock().unwrap(), [1, 2]);
}

/// Otherwise an app could hold up another one with a preview, and at once again with a batch.
#[test]
fn a_preview_counts_as_a_turn() {
    let mut test = Test::new(&all());
    let other = test.store.install(OTHER, &all(), &[]).unwrap();
    test.commit(vec![done(1)]);
    let submit = |app: &App, number| app.submit(SESSION, number, batch(vec![done(1)])).unwrap();
    let version = |pending: crate::batch::Pending| match pending.wait() {
        Ok(Submitted::Committed { version, .. }) => version,
        other => panic!("{other:?}"),
    };
    version(submit(&other, 1));

    let barriers = Arc::new([Barrier::new(2), Barrier::new(2)]);
    let first = AtomicUsize::new(0);
    let waits = Arc::clone(&barriers);
    hook(&test.store, move |_| {
        if first.fetch_add(1, Ordering::Relaxed) == 0 {
            for barrier in waits.iter() {
                barrier.wait();
            }
        }
        Ok(())
    });
    let preview = test.app.preview(batch(vec![done(1)])).unwrap();
    barriers[0].wait();
    let (mine, theirs) = (submit(&test.app, 2), submit(&other, 2));
    // Longer than the other app has needed for its first batch.
    std::thread::sleep(Duration::from_millis(300));
    barriers[1].wait();
    assert!(matches!(preview.wait(), Ok(Previewed::Changes(_))));
    assert!(version(theirs) < version(mine));
}

#[test]
fn an_app_can_have_only_some_batches_waiting() {
    let test = Test::new(&editor());
    let held = hold(&test.store);
    let waiting: Vec<_> = (1..=32)
        .map(|number| {
            test.app
                .submit(SESSION, number, batch(vec![done(1)]))
                .unwrap()
        })
        .collect();
    let next = || test.app.submit(SESSION, 33, batch(vec![done(1)]));
    assert_eq!(next().err(), Some(Answer::Busy));
    drop(held);
    for pending in waiting {
        assert!(matches!(pending.wait(), Ok(Submitted::Committed { .. })));
    }
    assert!(matches!(
        next().unwrap().wait(),
        Ok(Submitted::Committed { .. })
    ));
    assert_eq!(test.store.writer().waiting(), 0);
}

#[test]
fn a_repeated_batch_is_saved_once() {
    let mut test = Test::new(&all());
    let more = || {
        let mut step = update(1, &[]);
        step.add = named(&[("price", 1)]);
        batch(vec![step])
    };
    let price = |test: &Test| {
        number(
            &test.store,
            "SELECT price FROM tasks WHERE space = 7 AND id = 1",
        )
    };
    let send = |test: &Test, session, number| {
        test.app
            .submit(session, number, more())
            .unwrap()
            .wait()
            .unwrap()
    };
    let version = |answer| match answer {
        Submitted::Committed { version, .. } => version,
        other => panic!("{other:?}"),
    };
    let first = version(send(&test, 1, 1));
    assert_eq!(price(&test), 51);
    assert!(version(send(&test, 1, 1)) >= first);
    assert_eq!(price(&test), 51);
    // Another session has numbers of its own, and numbers can be left out or come late.
    send(&test, 2, 1);
    send(&test, 1, 70);
    send(&test, 1, 65);
    assert_eq!(price(&test), 54);
    for number in [70, 65] {
        send(&test, 1, number);
    }
    assert_eq!(price(&test), 54);
    assert_eq!(send(&test, 1, 6), Submitted::Rejected(Reject::Forgotten));
    send(&test, 1, 7);
    assert_eq!(price(&test), 55);
    // Even if the app may do nothing anymore, it learns that its batch was saved.
    test.store.pretend_role(7, ME.person(), None).unwrap();
    version(send(&test, 1, 7));
    assert_eq!(send(&test, 1, 71), Submitted::Rejected(Reject::Denied));
    test.store
        .pretend_role(7, ME.person(), Some(Role::Writer))
        .unwrap();
    // It was refused before, and nothing remembers that.
    version(send(&test, 1, 71));

    let dir = test.dir;
    drop((test.app, test.store));
    test.store = open(dir.path());
    test.app = test.store.open_app(APP, &[]).unwrap();
    test.dir = dir;
    version(send(&test, 1, 71));
    assert_eq!(price(&test), 56);
}

/// Otherwise an app could fill the table by starting again and again.
#[test]
fn only_the_latest_sessions_are_remembered() {
    let test = Test::with(
        &editor(),
        Settings {
            batch_rate: Rate {
                per_second: 1_000,
                burst: 1_000,
            },
            ..patient()
        },
    );
    let send = |session, number| {
        let sent = test.app.submit(session, number, batch(vec![done(1)]));
        assert!(matches!(
            sent.unwrap().wait(),
            Ok(Submitted::Committed { .. })
        ));
    };
    for session in 0..40 {
        send(1_000 - session, 1);
        // This one is always in use.
        send(5, session + 1);
    }
    let sessions = test
        .store
        .own()
        .run("SELECT session FROM frt_answers ORDER BY session");
    assert_eq!(sessions.len(), 32);
    assert_eq!(sessions[0], [fdb::Value::UInt64(5)]);
    assert_eq!(sessions[1], [fdb::Value::UInt64(961)]);
    // They go together with the app, and so do its used bytes.
    test.store.remove(APP).unwrap();
    for table in ["frt_answers", "frt_usage"] {
        assert!(
            test.store
                .own()
                .run(&format!("SELECT * FROM {table}"))
                .is_empty()
        );
    }
}

#[test]
fn an_app_can_use_only_its_bytes() {
    let mut test = Test::with(
        &editor(),
        Settings {
            app_bytes: 1_000,
            ..patient()
        },
    );
    let new = |id| insert(id, &[("title", text(&"x".repeat(100)))]);
    let mut count = 0;
    while let Ok(Submitted::Committed { .. }) = test.submit(vec![new(100 + count)]) {
        count += 1;
    }
    // A row has 7 columns, and its change is about twice as long.
    assert_eq!(count, 2);
    let full = used(&test.store);
    assert!((500..=1_000).contains(&full), "{full}");
    assert_eq!(test.reject(vec![new(200)]), Reject::Full);
    assert_eq!(used(&test.store), full);
    // Deleting always works, and makes room.
    test.commit(vec![delete(100), delete(101)]);
    assert!(used(&test.store) < full);
    test.commit(vec![new(300)]);
}

/// Otherwise an app could delete a row, and then add bytes until the store is full for it.
#[test]
fn used_bytes_do_not_tell_how_long_a_hidden_value_was() {
    let mut grant = editor();
    grant.tables[0].read = names(&["space", "id", "done"]);
    grant.tables[0].insert = Vec::new();
    grant.tables[0].update = names(&["done"]);
    let used_after = |length: usize| {
        let mut test = Test::new(&grant);
        test.store.own().run(&format!(
            "UPDATE tasks SET title = '{}' WHERE space = 7 AND id = 1",
            "x".repeat(length)
        ));
        for number in 0..20 {
            test.commit(vec![update(1, &[("done", Value::Bool(number % 2 == 0))])]);
        }
        test.commit(vec![delete(1)]);
        used(&test.store)
    };
    assert_eq!(used_after(1), used_after(100));
}

#[test]
fn apps_leave_room_in_the_database_for_others() {
    let limit = 32 << 20;
    let settings = Settings {
        max_database_bytes: Some(limit),
        batch_rate: Rate {
            per_second: 100_000,
            burst: 100_000,
        },
        ..patient()
    };
    let mut test = Test::with(&editor(), settings);
    let new = |id| insert(id, &[("title", text(&"x".repeat(100)))]);
    let many = |from| (from..from + 500).map(new).collect::<Vec<_>>();
    let mut from = 1_000;
    let full = loop {
        match test.submit(many(from)) {
            Ok(Submitted::Committed { .. }) => from += 500,
            other => break other,
        }
    };
    assert_eq!(full, Ok(Submitted::Rejected(Reject::Full)));
    // The store noticed it itself, before fdb had to refuse anything.
    assert_eq!(test.logged.take(), [] as [String; 0]);
    let (used, writable) = test.store.own().size();
    let writable = writable.unwrap();
    println!("used: {used} of {writable}");
    assert!(used > writable / 2 && used < writable / 100 * 95, "{used}");
    test.commit(vec![delete(1_000)]);
    // Others still have room.
    test.store
        .own()
        .run("INSERT INTO lists (space, id, name) VALUES (8, 2, 'x')");
}

fn hook(store: &Store, hook: impl Fn(Point) -> Result<(), SyncError> + Send + Sync + 'static) {
    store.set_write_hook(Some(Arc::new(hook)));
}

pub(crate) fn with_signal(grant: &Grant) -> (Test, Receiver<()>) {
    let (signal, received) = mpsc::channel();
    let settings = Settings {
        on_reopen: Some(Arc::new(move || signal.send(()).unwrap())),
        ..patient()
    };
    (Test::with(grant, settings), received)
}

pub(crate) fn signalled(received: &Receiver<()>) {
    received.recv_timeout(Duration::from_secs(10)).unwrap();
}

#[test]
fn recovery_required_closes_the_writer_and_preserves_the_reason() {
    for at in [Point::Read, Point::Write] {
        check_recovery_required(at);
    }
}

fn check_recovery_required(at: Point) {
    let (mut test, received) = with_signal(&editor());
    hook(&test.store, move |point| {
        if point == at {
            return Err(SyncError::RecoveryRequired("table 7".into()));
        }
        Ok(())
    });
    assert_eq!(test.submit(vec![done(1)]), Err(Answer::Closed));
    signalled(&received);
    assert!(test.store.needs_reopening());
    assert!(test.store.reopen_reason().unwrap().contains("table 7"));
    assert!(test.logged.take()[0].contains("table 7"));
    assert_eq!(test.submit(vec![done(1)]), Err(Answer::Closed));
    assert_eq!(outbox(&test.store), 0);
    ask(&test.app, 0, &[]).unwrap();
    drop((test.app, test.store));
    assert_eq!(received.try_recv(), Err(mpsc::TryRecvError::Disconnected));
    let store = open(test.dir.path());
    assert!(!store.needs_reopening());
    let app = store.open_app(APP, &[]).unwrap();
    let saved = app.submit(SESSION, 1, batch(vec![done(1)])).unwrap().wait();
    assert!(matches!(saved, Ok(Submitted::Committed { .. })));
    assert_eq!(outbox(&store), 1);
}

#[test]
fn two_failures_wake_an_idle_writer_once() {
    let (test, received) = with_signal(&editor());
    let own = test.store.own();
    let together = Barrier::new(2);
    let causes = [
        SyncError::RecoveryRequired("first table".into()),
        SyncError::Unknown("other table".into()),
    ];
    std::thread::scope(|scope| {
        for cause in &causes {
            scope.spawn(|| {
                together.wait();
                let result = own.observe_write::<()>(Err(cause.clone()));
                assert_eq!(result, Err(cause.clone()));
            });
        }
    });
    signalled(&received);
    let reason = test.store.reopen_reason().unwrap();
    assert!(causes.iter().any(|cause| cause.to_string() == reason));
    own.observe_write(Ok(())).unwrap();
    own.request_reopen("later".into());
    assert_eq!(test.store.reopen_reason(), Some(reason));
    drop(test);
    assert_eq!(received.try_recv(), Err(mpsc::TryRecvError::Disconnected));
}

#[test]
fn a_save_in_progress_neither_requests_nor_clears_a_reopen() {
    for race in [false, true] {
        let (test, received) = with_signal(&editor());
        let (entered, paused) = mpsc::channel();
        let (resume, wait) = mpsc::channel();
        let wait = Mutex::new(wait);
        hook(&test.store, move |point| {
            if point == Point::Commit {
                entered.send(()).unwrap();
                wait.lock()
                    .unwrap()
                    .recv_timeout(Duration::from_secs(10))
                    .unwrap();
            }
            Ok(())
        });
        let pending = test.app.submit(SESSION, 1, batch(vec![done(1)])).unwrap();
        signalled(&paused);
        assert!(!test.store.needs_reopening());
        assert_eq!(received.try_recv(), Err(mpsc::TryRecvError::Empty));
        if race {
            let err = SyncError::RecoveryRequired("another write".into());
            assert_eq!(
                test.store.own().observe_write::<()>(Err(err.clone())),
                Err(err)
            );
            assert!(test.store.needs_reopening());
        }
        resume.send(()).unwrap();
        assert!(matches!(pending.wait(), Ok(Submitted::Committed { .. })));
        assert_eq!(test.store.needs_reopening(), race);
        assert_eq!(outbox(&test.store), 1);
        if race {
            signalled(&received);
        }
        drop(test);
        assert_eq!(received.try_recv(), Err(mpsc::TryRecvError::Disconnected));
    }
}

/// Force an actual CDC append error after publication. Only the directory of the
/// logical log is unavailable. The WAL is intact and repairs the gap on reopen.
#[test]
fn a_degraded_commit_keeps_its_version_and_survives_reopen() {
    for host in [false, true] {
        let (test, received) = with_signal(&editor());
        let held = test.store.hold_housekeeping();
        test.store
            .run_unlimited(Box::new(|db| {
                db.update_cdc_config(|config| {
                    config.capture = fdb::CdcCaptureMode::AllTables;
                    config.segment_size_bytes = 512;
                })
                .unwrap();
            }))
            .unwrap();
        let before = test.store.own().version();
        let cdc = test.dir.path().join("cdc");
        let aside = test.dir.path().join("aside");
        std::fs::rename(&cdc, &aside).unwrap();
        if host {
            test.store
                .pretend_role(7, ME.person(), Some(Role::Owner))
                .unwrap();
        } else {
            let pending = test.app.submit(SESSION, 1, batch(vec![done(1)])).unwrap();
            assert_eq!(
                pending.wait(),
                Ok(Submitted::Committed {
                    version: before + 1,
                    change: Some(1),
                })
            );
        }
        std::fs::rename(&aside, &cdc).unwrap();
        signalled(&received);
        assert!(test.store.needs_reopening());
        assert_eq!(test.store.own().version(), before + 1);
        assert_eq!(
            test.app.submit(SESSION, 2, batch(vec![done(1)])).err(),
            Some(Answer::Closed)
        );
        drop(held);
        drop((test.app, test.store));
        let store = open(test.dir.path());
        assert!(!store.needs_reopening());
        if host {
            assert_eq!(store.role(7, ME.person()), Ok(Some(Role::Owner)));
        } else {
            assert_eq!(outbox(&store), 1);
            assert_eq!(
                number(
                    &store,
                    "SELECT count(*) FROM tasks WHERE id = 1 AND space = 7 AND done"
                ),
                1
            );
        }
    }
}

/// The disk fails at every single call, and then the same batch is sent again.
#[test]
fn a_failure_leaves_nothing_behind() {
    let mut test = Test::new(&editor());
    let calls = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&calls);
    hook(&test.store, move |_| {
        counted.fetch_add(1, Ordering::Relaxed);
        Ok(())
    });
    test.commit(vec![done(1)]);
    // The last one is behind the commit.
    let calls = calls.load(Ordering::Relaxed) - 1;
    assert!(calls > 10, "{calls}");
    for fails in 0..calls {
        let before = content(&test.store);
        let left = AtomicUsize::new(fails);
        hook(&test.store, move |_| {
            match left.fetch_sub(1, Ordering::Relaxed) {
                0 => Err(SyncError::Device("simulated".into())),
                _ => Ok(()),
            }
        });
        let new = |id| vec![insert(id, &[("title", text("x"))])];
        let id = 100 + fails as u64;
        assert_eq!(test.submit(new(id)), Err(Answer::Internal), "{fails}");
        assert_eq!(content(&test.store), before, "{fails}");
        assert_eq!(test.logged.take().len(), 1);
        test.store.set_write_hook(None);
        test.number -= 1;
        test.commit(new(id));
    }
    assert!(!test.store.needs_reopening());
}

/// Somebody begins to follow the table while a batch is saved. The store repeats it by itself, but
/// not for ever.
#[test]
fn a_batch_is_repeated_after_a_race() {
    let mut test = Test::new(&editor());
    let races = |test: &Test, count| {
        let left = AtomicUsize::new(count);
        hook(&test.store, move |point| {
            let races = point == Point::Commit
                && (left.try_update(Ordering::Relaxed, Ordering::Relaxed, |left| {
                    left.checked_sub(1)
                }))
                .is_ok();
            if races { Err(SyncError::Raced) } else { Ok(()) }
        });
    };
    let new = |id| vec![insert(id, &[("title", text("x"))])];
    races(&test, 3);
    test.commit(new(100));
    assert_eq!(test.store.writer_races(), (3, 3));
    let before = content(&test.store);
    races(&test, 4);
    assert_eq!(test.submit(new(101)), Err(Answer::Internal));
    assert_eq!(test.store.writer_races(), (7, 6));
    assert_eq!(content(&test.store), before);
    assert_eq!(test.logged.take().len(), 1);
    assert!(!test.store.needs_reopening());
}

/// If nobody knows whether a batch was saved, the store saves nothing more until it is opened
/// again. Then the repeated batch is saved exactly once.
#[test]
fn after_an_unknown_commit_the_store_must_be_opened_again() {
    for at in [Point::Commit, Point::Committed] {
        let (test, received) = with_signal(&all());
        let more = || {
            let mut step = update(1, &[]);
            step.add = named(&[("price", 1)]);
            batch(vec![step])
        };
        hook(&test.store, move |point| {
            if point == at {
                return Err(SyncError::Unknown("simulated".into()));
            }
            Ok(())
        });
        let held = hold(&test.store);
        let first = test.app.submit(SESSION, 1, more()).unwrap();
        let second = test.app.submit(SESSION, 2, more()).unwrap();
        drop(held);
        assert_eq!(first.wait(), Err(Answer::Closed));
        assert_eq!(second.wait(), Err(Answer::Closed));
        signalled(&received);
        assert!(test.store.needs_reopening());
        assert_eq!(
            test.app.submit(SESSION, 3, more()).err(),
            Some(Answer::Closed)
        );
        assert!(
            test.store
                .create_test_space(20, TestSpace::at(&HOME, &ME))
                .is_err()
        );
        ask(&test.app, 0, &[]).unwrap();

        drop((test.app, test.store));
        let store = open(test.dir.path());
        let app = store.open_app(APP, &[]).unwrap();
        let price = "SELECT price FROM tasks WHERE space = 7 AND id = 1";
        for _ in 0..2 {
            let sent = app.submit(SESSION, 1, more()).unwrap().wait();
            assert!(matches!(sent, Ok(Submitted::Committed { .. })));
            assert_eq!(number(&store, price), 51, "{at:?}");
            assert_eq!(outbox(&store), 1);
            let answers = store
                .own()
                .run("SELECT app, session, last, before FROM frt_answers");
            assert_eq!(
                answers,
                vec![[APP.0, SESSION, 1, 1].map(fdb::Value::UInt64)]
            );
        }
        for number in [2, 1] {
            let sent = app.submit(SESSION, number, more()).unwrap().wait();
            assert!(matches!(sent, Ok(Submitted::Committed { .. })));
        }
        assert_eq!(number(&store, price), 52, "{at:?}");
    }
}

/// The files are copied at every write and commit, as a crash would leave them.
#[test]
fn a_crash_at_any_moment_saves_a_repeated_batch_once() {
    let mut test = Test::new(&editor());
    test.commit(vec![done(1)]);
    let (from, copies) = (test.dir.path().to_owned(), Arc::new(Mutex::new(Vec::new())));
    let to = Arc::clone(&copies);
    hook(&test.store, move |point| {
        if point != Point::Read {
            let copy = TempDir::new();
            crash_copy::crash_copy(&from, copy.path());
            to.lock().unwrap().push((point, copy));
        }
        Ok(())
    });
    let before = content(&test.store);
    let steps = || vec![delete(1), insert(3, &[("title", text("New"))])];
    test.commit(steps());
    test.store.set_write_hook(None);
    let after = content(&test.store);
    let copies = std::mem::take(&mut *copies.lock().unwrap());
    assert!(copies.len() > 5, "{}", copies.len());
    // `used` in the table of answers is a version, which can be another one after a crash.
    let without_versions = |mut content: [Rows; 7]| {
        for row in &mut content[5] {
            row.pop();
        }
        content
    };
    for (point, copy) in copies {
        let store = open(copy.path());
        let found = content(&store);
        assert_eq!(
            found,
            if point == Point::Committed {
                &after
            } else {
                &before
            }
            .clone()
        );
        let app = store.open_app(APP, &[]).unwrap();
        for _ in 0..2 {
            let sent = app.submit(SESSION, 2, batch(steps())).unwrap().wait();
            assert!(
                matches!(sent, Ok(Submitted::Committed { .. })),
                "{point:?}: {sent:?}"
            );
            let (now, after) = (content(&store), after.clone());
            assert_eq!(without_versions(now), without_versions(after), "{point:?}");
        }
    }
}

/// Saved with the old rights before the change returns, or not at all.
#[test]
fn a_change_of_rights_or_roles_waits_for_the_batch() {
    for by_role in [false, true] {
        let mut test = Test::new(&editor());
        test.commit(vec![done(1)]);
        let (began, saved) = (Arc::new(Barrier::new(2)), Arc::new(AtomicUsize::new(0)));
        let (begins, saves) = (Arc::clone(&began), Arc::clone(&saved));
        let first = AtomicUsize::new(0);
        hook(&test.store, move |point| {
            if point == Point::Commit && first.fetch_add(1, Ordering::Relaxed) == 0 {
                begins.wait();
                std::thread::sleep(Duration::from_millis(100));
            }
            if point == Point::Committed {
                saves.fetch_add(1, Ordering::SeqCst);
            }
            Ok(())
        });
        let pending = test.app.submit(SESSION, 2, batch(vec![delete(1)])).unwrap();
        began.wait();
        if by_role {
            test.store
                .pretend_role(7, ME.person(), Some(Role::Reader))
                .unwrap();
        } else {
            test.store.change_grant(APP, &reports()).unwrap();
        }
        // The change of a role is saved in the same way.
        assert_eq!(saved.load(Ordering::SeqCst), 1 + usize::from(by_role));
        assert!(matches!(pending.wait(), Ok(Submitted::Committed { .. })));
        test.number = 2;
        let new = insert(3, &[("title", text("x"))]);
        assert_eq!(test.reject(vec![new]), Reject::Denied);
    }
}

#[test]
fn a_removed_app_can_save_nothing() {
    let test = Test::new(&editor());
    let held = hold(&test.store);
    let waiting = test.app.submit(SESSION, 1, batch(vec![done(1)])).unwrap();
    test.store.remove(APP).unwrap();
    drop(held);
    assert_eq!(waiting.wait(), Err(Answer::Revoked));
    let next = test.app.submit(SESSION, 2, batch(vec![done(1)]));
    assert_eq!(next.err(), Some(Answer::Revoked));
    // The app that has the number now is another one.
    let new = test.store.install(APP, &editor(), &[]).unwrap();
    let next = test.app.submit(SESSION, 2, batch(vec![done(1)]));
    assert_eq!(next.err(), Some(Answer::Revoked));
    let sent = new.submit(SESSION, 1, batch(vec![done(1)])).unwrap().wait();
    assert!(matches!(sent, Ok(Submitted::Committed { .. })));
    assert_eq!(outbox(&test.store), 1);
}

#[test]
fn an_app_does_not_notice_changes_for_another_one_while_writing() {
    let mut test = Test::new(&editor());
    test.store.install(OTHER, &editor(), &[]).unwrap();
    for round in 0..50 {
        test.commit(vec![update(1, &[("done", Value::Bool(round % 2 == 0))])]);
        let grant = if round % 2 == 0 { reports() } else { editor() };
        test.store.change_grant(OTHER, &grant).unwrap();
    }
    assert_eq!(test.logged.take(), [] as [String; 0]);
}

/// What was prepared for the old rights has other columns.
#[test]
fn an_app_writes_with_its_new_rights_at_once() {
    let mut test = Test::new(&editor());
    let price = || update(1, &[("price", Value::Int64(1))]);
    let unknown = Reject::UnknownColumn {
        step: 0,
        column: "price".into(),
    };
    for _ in 0..3 {
        test.store.change_grant(APP, &all()).unwrap();
        test.commit(vec![price()]);
        test.store.change_grant(APP, &editor()).unwrap();
        assert_eq!(test.reject(vec![price()]), unknown);
        test.commit(vec![done(1)]);
    }
    assert_eq!(test.logged.take(), [] as [String; 0]);
}

#[test]
fn a_panic_ends_only_one_batch_unless_it_was_being_saved() {
    let (mut test, received) = with_signal(&editor());
    let panic_at = |test: &Test, wanted: Point| {
        hook(&test.store, move |point| {
            assert!(point != wanted, "planted");
            Ok(())
        });
    };
    panic_at(&test, Point::Read);
    assert_eq!(test.submit(vec![done(1)]), Err(Answer::Internal));
    assert!(!test.store.needs_reopening());
    assert_eq!(received.try_recv(), Err(mpsc::TryRecvError::Empty));
    test.store.set_write_hook(None);
    assert!(test.logged.take()[0].contains("panic in a batch"));
    test.commit(vec![done(1)]);
    panic_at(&test, Point::Commit);
    assert_eq!(test.submit(vec![delete(1)]), Err(Answer::Closed));
    signalled(&received);
    assert!(test.store.reopen_reason().unwrap().contains("planted"));
    assert!(test.store.needs_reopening());
}

#[test]
fn closing_the_store_ends_waiting_batches() {
    let test = Test::new(&editor());
    let held = hold(&test.store);
    let waiting = test.app.submit(SESSION, 1, batch(vec![done(1)])).unwrap();
    let (store, app) = (test.store, test.app);
    std::thread::scope(|scope| {
        let closing = scope.spawn(move || drop(store));
        // It waits for the job that is running.
        std::thread::sleep(Duration::from_millis(50));
        assert!(!closing.is_finished());
        drop(held);
    });
    assert_eq!(waiting.wait(), Err(Answer::Closed));
    let next = app.submit(SESSION, 2, batch(vec![done(1)]));
    assert_eq!(next.err(), Some(Answer::Closed));
}

/// A stopped space can only be read.
#[test]
fn a_stopped_space_takes_no_batches() {
    let mut test = Test::new(&editor());
    let stop = test
        .store
        .writer()
        .run(Source::Sync, |own| own.stop_space(7));
    stop.unwrap().unwrap();
    assert_eq!(test.reject(vec![done(1)]), Reject::SpaceStopped);
    let rows: Vec<Row> = ask(&test.app, 0, &[]).unwrap();
    assert_eq!(rows.len(), 1);
}
