//! Commands from end to end, with a real store in the same process.
#![cfg(feature = "in-process-store")]

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex};

use fdb_query::types::Value;
use frt_app::store_backend::{StoreBackend, StorePackage};
use frt_app::{
    Backend, Bundle, ChangeBatch, Command, CommandError, CommandRunner, ConflictKind, DoneWhen,
    LiveTable, LocalViewSet, NewRow, Previewed, Reason, Stage, StagedRow, Step, StoreError,
    Submitted, TableInfo, Version, command, ensure, execute,
};
use frt_store::app::App;
use frt_store::grant::{AppId, Grant, Limits, TableGrant};
use frt_store::limits::Rate;
use frt_store::own::{Identity, Person, Role};
use frt_store::schema::StoreSchema;
use frt_store::store::{Settings, Store};
use frt_sync::crypto::DeviceKey;
use frt_sync::schema::{Column, ColumnNo, ColumnType, Schema, Table, TableNo, UniqueIndex};
use frt_sync::tx_fdb::Defaults;
use frt_sync::value::Value as StoreValue;

mod schema {
    frt_app::schema!("tests/commands.sql");
}

mod queries {
    frt_app::queries! {
        #![schema = "tests/commands.sql"]

        live_query! {
            AllTasks(space: u64) -> TaskRow { key: id }
            = "SELECT id, title, done, owner, votes FROM tasks WHERE space = $space"
        }

        live_query! {
            AllHistory(space: u64) -> HistoryRow { key: id }
            = "SELECT id, task, who, note FROM history WHERE space = $space"
        }

        local_view! {
            Votes() -> VotesRow { key: () } = "SELECT sum(votes) AS votes FROM AllTasks"
        }
    }
}

use queries::*;
use schema::*;

// The commands of the specification.

/// Done once saved.
#[command(schema = "tests/commands.sql")]
fn complete_task(tx: &mut Stage, id: TaskId) -> frt_app::Result<()> {
    tx.tasks().update(id, |t| t.done(true))
}

#[command(done_when = Confirmed, schema = "tests/commands.sql")]
fn claim_task(tx: &mut Stage, id: TaskId, me: u64) -> frt_app::Result<()> {
    let task = tx.tasks().get(id)?;
    ensure!(task.owner().is_none(), "already taken");
    tx.tasks().update(id, |t| t.owner(Some(me)))?;
    tx.sql(
        "INSERT INTO history (space, id, task, who) VALUES (?, ?, ?, ?)",
        (id.space, id.id, id.id, me),
    )
}

#[command]
fn vote(tx: &mut Stage, id: TaskId, votes: i64) -> frt_app::Result {
    tx.tasks().add(id, |t| t.votes(), votes)
}

#[command(schema = "tests/commands.sql")]
fn vote_in_sql(tx: &mut Stage, id: TaskId, votes: i64) -> frt_app::Result {
    tx.sql("UPDATE tasks SET votes = votes + $votes WHERE space = $id.space AND id = $id.id")
}

/// Reads a value and writes another one, so it depends on what it has read.
#[command(retry)]
fn double_votes(tx: &mut Stage, id: TaskId) -> frt_app::Result {
    let votes = tx.tasks().get(id)?.votes();
    tx.tasks().update(id, |t| t.votes(votes * 2))
}

#[command]
fn double_votes_once(tx: &mut Stage, id: TaskId) -> frt_app::Result {
    let votes = tx.tasks().get(id)?.votes();
    tx.tasks().update(id, |t| t.votes(votes * 2))
}

/// Every kind of value for a `?`.
#[command(retry, schema = "tests/commands.sql")]
fn write_history(tx: &mut Stage, id: HistoryId, note: Option<String>) -> frt_app::Result {
    let who: u64 = 5 + id.id;
    let task = 7;
    tx.sql(
        "INSERT INTO history (space, id, task, who, note)
         SELECT ?, ?, ?, ?, ? WHERE ?",
        (id.space, id.id, task as u64, who, note, true),
    )?;
    if who == 6 {
        tx.sql("DELETE FROM history WHERE who = $who + 1 AND space = $id.space")?;
    }
    Ok(())
}

#[command]
fn nothing(_tx: &mut Stage, text: String) -> frt_app::Result {
    ensure!(text != "panic", "no {text}");
    assert!(!text.is_empty(), "an empty text");
    Ok(())
}

const TABLES: &[TableInfo] = schema::TABLES;

struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let number = NEXT.fetch_add(1, Ordering::Relaxed);
        let name = format!("frt_app_{}_{number}", std::process::id());
        let path = std::env::temp_dir().join(name);
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        _ = std::fs::remove_dir_all(&self.0);
    }
}

fn numbers(columns: impl IntoIterator<Item = usize>) -> Vec<ColumnNo> {
    let numbers = columns.into_iter().map(|no| ColumnNo(no as u16));
    numbers.collect()
}

/// The same tables for the store. `frt build` will do this later.
fn store_schema() -> StoreSchema {
    let text = |max_bytes| ColumnType::Text { max_bytes };
    let column = |name: &str, ty, nullable| Column {
        name: name.into(),
        ty,
        nullable,
        indexable: true,
    };
    let id = |name| column(name, ColumnType::UInt64, false);
    let tasks = Table {
        name: "tasks".into(),
        columns: vec![
            id("space"),
            id("id"),
            column("title", text(100), false),
            column("done", ColumnType::Bool, false),
            column("owner", ColumnType::UInt64, true),
            column("votes", ColumnType::Int64, false),
        ],
        key: numbers([0, 1]),
    };
    let history = Table {
        name: "history".into(),
        columns: vec![
            id("space"),
            id("id"),
            id("task"),
            column("who", ColumnType::UInt64, true),
            column("note", text(100), true),
        ],
        key: numbers([0, 1]),
    };
    let unique = UniqueIndex {
        name: "tasks_title".into(),
        table: TableNo(0),
        columns: numbers([0, 2]),
    };
    let defaults = Defaults::from([
        ((TableNo(0), ColumnNo(3)), StoreValue::Bool(false)),
        ((TableNo(0), ColumnNo(5)), StoreValue::Int64(0)),
    ]);
    let schema = Schema::new(vec![tasks, history], vec![unique]).unwrap();
    StoreSchema::new(schema, defaults).unwrap()
}

fn grant() -> Grant {
    let tables = TABLES.iter().map(|table| {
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

/// Everything that is in this test, as an app would find it at its start.
fn package() -> StorePackage {
    StorePackage::of_program(SCHEMA.id)
}

/// A store with some tasks, and an app.
struct World {
    app: Arc<StoreBackend>,
    _store: Store,
    _dir: TempDir,
}

const SPACE: u64 = 7;

fn id(id: u64) -> TaskId {
    TaskId { space: SPACE, id }
}

impl World {
    fn new() -> Self {
        let dir = TempDir::new();
        let me = Identity {
            device: DeviceKey::from_u64_id(1),
            person: Person(1),
        };
        let settings = Settings {
            batch_rate: Rate {
                per_second: 100_000,
                burst: 100_000,
            },
            ..Settings::default()
        };
        let store = Store::open_unsynced(&dir.0, store_schema(), me, settings).unwrap();
        let package = package();
        let app: App = store
            .install(AppId(1), &grant(), package.for_store())
            .unwrap();
        store.create_space(SPACE, me.device).unwrap();
        store
            .set_role(SPACE, me.person, Some(Role::Writer))
            .unwrap();
        let world = Self {
            app: Arc::new(StoreBackend::new(app, package, 1)),
            _store: store,
            _dir: dir,
        };
        let mut stage = world.stage();
        for (no, title) in [(1, "Paint"), (2, "Clean"), (3, "Cook")] {
            stage
                .tasks()
                .insert(NewTask::new(SPACE, no, title))
                .unwrap();
        }
        stage.commit().unwrap().unwrap();
        world
    }

    fn backend(&self) -> Arc<dyn Backend> {
        Arc::clone(&self.app) as _
    }

    fn stage(&self) -> Stage {
        Stage::new(self.backend())
    }

    fn run<C: Command>(&self, command: C) -> frt_app::Result<frt_app::Saved> {
        execute(&self.backend(), &command)
    }

    fn table<Q: frt_app::LiveQuery>(&self, query: Q) -> LiveTable<Q> {
        let (version, change) = self.app.snapshot(&query).unwrap();
        let mut table = LiveTable::new();
        table.apply_bundle(Bundle { version, change }).unwrap();
        table
    }

    /// Title, done, owner and votes.
    fn task(&self, id: u64) -> Option<(String, bool, Option<u64>, i64)> {
        let table = self.table(AllTasks { space: SPACE });
        let row = table.get(&AllTasksKey { id })?;
        Some((row.title().into(), row.done(), row.owner(), row.votes()))
    }

    /// Everything that the app can see.
    fn all(&self) -> Vec<Vec<Value>> {
        let tasks = self.table(AllTasks { space: SPACE });
        let history = self.table(AllHistory { space: SPACE });
        let tasks = (0..tasks.len()).filter_map(|at| tasks.values_at(at));
        let history = (0..history.len()).filter_map(|at| history.values_at(at));
        tasks.chain(history).collect()
    }
}

#[track_caller]
fn conflict<T: std::fmt::Debug>(result: frt_app::Result<T>) -> ConflictKind {
    match result {
        Err(CommandError::Conflict(conflict)) => conflict.kind,
        other => panic!("{other:?} is no conflict"),
    }
}

fn changed(column: &str) -> ConflictKind {
    let column = column.into();
    ConflictKind::Changed { column }
}

/// Lets something else happen between a command and its commit.
struct Meanwhile<F> {
    store: Arc<dyn Backend>,
    before: F,
    batches: Mutex<Vec<ChangeBatch>>,
}

impl<F: Fn(usize) + Send + Sync> Backend for Meanwhile<F> {
    fn get(
        &self,
        table: &'static TableInfo,
        key: &[Value],
    ) -> Result<Option<Vec<Value>>, StoreError> {
        self.store.get(table, key)
    }

    fn submit(&self, batch: &ChangeBatch) -> Result<Submitted, StoreError> {
        let count = {
            let mut batches = self.batches.lock().unwrap();
            batches.push(batch.clone());
            batches.len()
        };
        (self.before)(count);
        self.store.submit(batch)
    }

    fn preview(&self, batch: &ChangeBatch) -> Result<Previewed, StoreError> {
        self.store.preview(batch)
    }
}

impl World {
    /// Run a command, and `before` whenever it submits. Returns what it has submitted too.
    fn run_while<C: Command>(
        &self,
        command: C,
        before: impl Fn(usize) + Send + Sync + 'static,
    ) -> (frt_app::Result<frt_app::Saved>, Vec<ChangeBatch>) {
        let meanwhile = Arc::new(Meanwhile {
            store: self.backend(),
            before,
            batches: Mutex::default(),
        });
        let result = execute(&(Arc::clone(&meanwhile) as Arc<dyn Backend>), &command);
        let batches = std::mem::take(&mut *meanwhile.batches.lock().unwrap());
        (result, batches)
    }

    /// Changes the title of a task or whatever else.
    fn other<T: Fn(&mut Stage) -> frt_app::Result + Send + Sync>(
        &self,
        change: T,
    ) -> impl Fn(usize) + Send + Sync + use<T> {
        let backend = self.backend();
        move |_| {
            let mut stage = Stage::new(Arc::clone(&backend));
            change(&mut stage).unwrap();
            stage.commit().unwrap();
        }
    }
}

#[test]
fn a_command_saves_everything_at_once() {
    let world = World::new();
    let saved = world.run(CompleteTask { id: id(1) }).unwrap();
    assert_eq!((saved.done_when, saved.retries), (DoneWhen::Saved, 0));
    assert_eq!(world.task(1), Some(("Paint".into(), true, None, 0)));
    let table = world.table(AllTasks { space: SPACE });
    assert!(table.version() >= saved.version && saved.version.is_some());

    let saved = world.run(ClaimTask { id: id(1), me: 5 }).unwrap();
    assert_eq!(saved.done_when, DoneWhen::Confirmed);
    assert_eq!(world.task(1).unwrap().2, Some(5));
    let history = world.table(AllHistory { space: SPACE });
    let row = history.at(0).unwrap();
    assert_eq!((row.task(), row.who(), row.note()), (1, Some(5), None));

    let gone = world.run(ClaimTask { id: id(9), me: 5 });
    assert_eq!(gone, Err(CommandError::Missing { table: "tasks" }));
    // It does not read the row, so only the store notices.
    assert_eq!(
        conflict(world.run(CompleteTask { id: id(9) })),
        ConflictKind::Missing
    );
}

#[test]
fn a_failed_check_never_reaches_the_store() {
    let world = World::new();
    world.run(ClaimTask { id: id(1), me: 5 }).unwrap();
    let before = world.all();
    let (result, batches) = world.run_while(ClaimTask { id: id(1), me: 6 }, |_| {});
    assert_eq!(result, Err(CommandError::Ensure("already taken".into())));
    assert!(batches.is_empty());
    assert_eq!(world.all(), before);
}

#[test]
fn only_what_was_read_must_be_the_same() {
    let world = World::new();
    let other = world.other(|tx| {
        tx.tasks().update(id(1), |t| {
            t.title("Paint the door");
            t.votes(8);
        })
    });
    let (result, batches) = world.run_while(ClaimTask { id: id(1), me: 5 }, other);
    result.unwrap();
    assert_eq!(
        world.task(1),
        Some(("Paint the door".into(), false, Some(5), 8))
    );
    // Exactly one column.
    let Step::Row(step) = &batches[0].steps[0] else {
        panic!("{batches:?}");
    };
    assert_eq!(step.expect, [(4, Value::Null)]);
    assert_eq!(
        (batches[0].command, batches[0].done_when),
        ("claim_task", DoneWhen::Confirmed)
    );

    // Two people claim the same task.
    let other = world.other(|tx| tx.tasks().update(id(2), |t| t.owner(Some(6))));
    let (result, _) = world.run_while(ClaimTask { id: id(2), me: 5 }, other);
    assert_eq!(
        result.as_ref().unwrap_err().to_string(),
        "'owner' in 'tasks' has changed meanwhile"
    );
    assert_eq!(conflict(result), changed("owner"));
    assert_eq!(world.task(2).unwrap().2, Some(6));
    // Nothing of it was saved.
    assert_eq!(world.table(AllHistory { space: SPACE }).len(), 1);
}

#[test]
fn adding_never_conflicts() {
    let world = World::new();
    let other = world.other(|tx| tx.tasks().add(id(1), |t| t.votes(), 10));
    let (result, _) = world.run_while(
        Vote {
            id: id(1),
            votes: 1,
        },
        other,
    );
    result.unwrap();
    assert_eq!(world.task(1).unwrap().3, 11);
    let other = world.other(|tx| tx.tasks().add(id(1), |t| t.votes(), 10));
    let (result, _) = world.run_while(
        VoteInSql {
            id: id(1),
            votes: 100,
        },
        other,
    );
    result.unwrap();
    assert_eq!(world.task(1).unwrap().3, 121);

    // Whoever reads the value depends on it, also if the area has added to it before.
    let mut stage = world.stage();
    stage.tasks().add(id(1), |t| t.votes(), 1).unwrap();
    assert_eq!(stage.tasks().get(id(1)).unwrap().votes(), 122);
    world
        .run(Vote {
            id: id(1),
            votes: 1,
        })
        .unwrap();
    assert_eq!(conflict(stage.commit()), changed("votes"));
    // The user can still see what they wanted.
    assert_eq!(stage.batch().steps.len(), 1);
}

#[test]
fn only_saved_values_become_conditions() {
    let world = World::new();
    let mut tx = world.stage();
    let task = tx.tasks().get(id(1)).unwrap();
    // The key never changes, so it needs no condition.
    assert_eq!((task.id(), task.space()), (1, SPACE));
    tx.tasks().update(id(1), |t| t.title("Mine")).unwrap();
    assert_eq!(tx.tasks().get(id(1)).unwrap().title(), "Mine");
    let rename = |title: &str| {
        let mut other = world.stage();
        other.tasks().update(id(1), |t| t.title(title)).unwrap();
        other.commit().unwrap();
    };
    rename("Theirs");
    tx.commit().unwrap();
    assert_eq!(world.task(1).unwrap().0, "Mine");

    // The first look counts, also if the row is asked for again.
    assert_eq!(tx.tasks().get(id(1)).unwrap().title(), "Mine");
    rename("Theirs");
    assert!(!tx.tasks().get(id(1)).unwrap().done());
    tx.tasks().update(id(1), |t| t.done(true)).unwrap();
    assert_eq!(conflict(tx.commit()), changed("title"));
}

#[test]
fn only_a_command_that_allows_it_is_repeated() {
    let world = World::new();
    world
        .run(Vote {
            id: id(1),
            votes: 1,
        })
        .unwrap();
    let backend = world.backend();
    // Somebody else is faster, so many times.
    let faster = |times: usize| {
        let backend = Arc::clone(&backend);
        move |count: usize| {
            if count <= times {
                _ = execute(
                    &backend,
                    &Vote {
                        id: id(1),
                        votes: 1,
                    },
                )
                .unwrap();
            }
        }
    };
    let (result, batches) = world.run_while(DoubleVotesOnce { id: id(1) }, faster(1));
    assert_eq!(conflict(result), changed("votes"));
    assert_eq!((batches.len(), world.task(1).unwrap().3), (1, 2));

    let (result, batches) = world.run_while(DoubleVotes { id: id(1) }, faster(3));
    // It has used the last value.
    assert_eq!((result.unwrap().retries, batches.len()), (3, 4));
    assert_eq!(world.task(1).unwrap().3, 10);

    let (result, batches) = world.run_while(DoubleVotes { id: id(1) }, faster(usize::MAX));
    assert_eq!(conflict(result), changed("votes"));
    assert_eq!((batches.len(), world.task(1).unwrap().3), (4, 14));

    // Repeating helps only against conflicts.
    let gone = world.run(DoubleVotes { id: id(9) });
    assert_eq!(gone, Err(CommandError::Missing { table: "tasks" }));
}

#[test]
fn a_preview_changes_nothing() {
    let world = World::new();
    let before = (
        world.all(),
        world.table(AllTasks { space: SPACE }).version(),
    );
    let mut stage = world.stage();
    stage.tasks().update(id(1), |t| t.title("Paint!")).unwrap();
    stage.tasks().delete(id(2)).unwrap();
    let rows = stage.preview().unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].table, "tasks");
    assert_eq!(
        rows[0].old.as_ref().unwrap()[2],
        Value::VarChar("Paint".into())
    );
    assert_eq!(
        rows[0].new.as_ref().unwrap()[2],
        Value::VarChar("Paint!".into())
    );
    assert_eq!(
        (rows[1].key[1].clone(), &rows[1].new),
        (Value::UInt64(2), &None)
    );
    let after = (
        world.all(),
        world.table(AllTasks { space: SPACE }).version(),
    );
    assert_eq!(after, before);

    // A preview has the same conflicts, and the area keeps everything.
    stage.tasks().update(id(3), |t| t.title("Paint!")).unwrap();
    let columns = vec!["space".into(), "title".into()];
    assert_eq!(conflict(stage.preview()), ConflictKind::Taken { columns });
    stage.tasks().update(id(3), |t| t.title("Eat")).unwrap();
    stage.commit().unwrap().unwrap();
    assert_eq!(world.task(3).unwrap().0, "Eat");
    // Now it is empty.
    assert!(stage.is_empty() && stage.preview().unwrap().is_empty());
    assert_eq!(stage.commit(), Ok(None));
}

#[test]
fn an_area_shows_its_own_changes() {
    let world = World::new();
    let mut tx = world.stage();
    tx.tasks().update(id(1), |t| t.title("A")).unwrap();
    tx.tasks().add(id(1), |t| t.votes(), 2).unwrap();
    let task = tx.tasks().get(id(1)).unwrap();
    assert_eq!((task.title(), task.votes(), task.done()), ("A", 2, false));
    tx.tasks().delete(id(1)).unwrap();
    let missing = CommandError::Missing { table: "tasks" };
    assert_eq!(tx.tasks().get(id(1)).unwrap_err(), missing);
    assert_eq!(
        tx.tasks().update(id(1), |t| t.title("B")),
        Err(missing.clone())
    );
    assert_eq!(tx.tasks().delete(id(1)), Err(missing.clone()));

    // A row in place of the deleted one.
    let new = || NewTask::new(SPACE, 1, "New").votes(0);
    tx.tasks().insert(new()).unwrap();
    tx.tasks().add(id(1), |t| t.votes(), 7).unwrap();
    let task = tx.tasks().get(id(1)).unwrap();
    assert_eq!((task.title(), task.votes()), ("New", 7));
    let again = tx.tasks().insert(new());
    assert_eq!(again, Err(CommandError::Exists { table: "tasks" }));
    // Whoever takes it back still deletes the old one.
    tx.tasks().delete(id(1)).unwrap();
    assert_eq!(tx.tasks().get(id(1)).unwrap_err(), missing);

    // A new row that is taken back never existed.
    tx.tasks().insert(NewTask::new(SPACE, 4, "Sing")).unwrap();
    tx.tasks().delete(id(4)).unwrap();
    let batch = tx.batch();
    assert_eq!(batch.steps.len(), 1, "{batch:?}");
    tx.commit().unwrap();
    assert_eq!((world.task(1), world.task(4)), (None, None));
    assert_eq!(world.task(2).unwrap().0, "Clean");
}

/// A form changes the same field with each key.
#[test]
fn many_changes_of_a_row_are_one_step() {
    let world = World::new();
    let mut form = world.stage();
    for length in 1..=50 {
        form.tasks()
            .update(id(1), |t| t.title("x".repeat(length)))
            .unwrap();
        form.tasks().update(id(2), |t| t.done(true)).unwrap();
        form.tasks().add(id(1), |t| t.votes(), 1).unwrap();
        // Without any value, there is nothing to change.
        form.tasks().update(id(3), |_| {}).unwrap();
    }
    assert_eq!(form.batch().steps.len(), 2);
    let max = i64::MAX;
    let full = CommandError::CannotAdd {
        table: "tasks",
        column: "votes",
    };
    assert_eq!(
        form.tasks().add(id(1), |t| t.votes(), max),
        Err(full.clone())
    );
    form.tasks().update(id(2), |t| t.votes(max)).unwrap();
    assert_eq!(form.tasks().add(id(2), |t| t.votes(), 1), Err(full));
    form.commit().unwrap();
    assert_eq!(world.task(1), Some(("x".repeat(50), false, None, 50)));
    assert_eq!(world.task(2).unwrap().3, max);

    // What only the store can know.
    form.tasks().add(id(2), |t| t.votes(), 1).unwrap();
    let Err(CommandError::Rejected(rejected)) = form.commit() else {
        panic!("the sum is too large");
    };
    assert_eq!(
        (rejected.reason, rejected.column.as_deref()),
        (Reason::CannotAdd, Some("votes"))
    );
}

/// Rows can swap values that must be unique, because the store looks at the end of the batch.
#[test]
fn the_order_of_rows_makes_no_difference() {
    let world = World::new();
    let mut tx = world.stage();
    tx.tasks().update(id(1), |t| t.title("Clean")).unwrap();
    tx.tasks().update(id(2), |t| t.title("Paint")).unwrap();
    tx.commit().unwrap();
    assert_eq!(
        (world.task(1).unwrap().0, world.task(2).unwrap().0),
        ("Clean".into(), "Paint".into())
    );
}

#[test]
fn a_row_that_is_only_read_is_checked_on_request() {
    let world = World::new();
    let rename = |no| {
        let mut tx = world.stage();
        tx.tasks()
            .update(id(no), |t| t.title(format!("{no}!")))
            .unwrap();
        tx.tasks().add(id(no), |t| t.votes(), 1).unwrap();
        tx.commit().unwrap();
    };
    let read = |is_checked: bool| {
        let mut tx = world.stage();
        assert!(!tx.tasks().get(id(1)).unwrap().title().is_empty());
        if is_checked {
            tx.expect_unchanged(&id(1)).unwrap();
        }
        tx.tasks().update(id(2), |t| t.done(true)).unwrap();
        tx
    };
    let (mut without, mut with) = (read(false), read(true));
    assert_eq!(
        (without.batch().steps.len(), with.batch().steps.len()),
        (1, 2)
    );
    read(true).commit().unwrap();
    rename(1);
    without.commit().unwrap();
    assert_eq!(conflict(with.commit()), changed("title"));
    // Without any column, the row only has to exist.
    let mut tx = world.stage();
    tx.expect_unchanged(&id(1)).unwrap();
    rename(1);
    assert!(!tx.is_empty() || tx.batch().steps.len() == 1);
    tx.commit().unwrap().unwrap();
}

#[test]
fn a_statement_does_not_disturb_what_was_read_before() {
    let world = World::new();
    #[command(schema = "tests/commands.sql")]
    fn read_and_vote(tx: &mut Stage, id: TaskId) -> frt_app::Result {
        let before = tx.tasks().get(id)?.votes();
        tx.sql("UPDATE tasks SET votes = votes + 1 WHERE space = $id.space AND id = $id.id")?;
        // The statement has changed the row by then, so the condition must come before it.
        tx.tasks()
            .update(id, |t| t.title(format!("{before} before")))
    }
    let package = StorePackage::new(TABLES, &[], &[ReadAndVote::INFO]);
    let app = world
        ._store
        .open_app(AppId(1), package.for_store())
        .unwrap();
    let app: Arc<dyn Backend> = Arc::new(StoreBackend::new(app, package, 2));
    execute(&app, &ReadAndVote { id: id(1) }).unwrap();
    assert_eq!(world.task(1), Some(("0 before".into(), false, None, 1)));
    let mut tx = Stage::new(Arc::clone(&app));
    ReadAndVote { id: id(1) }.run(&mut tx).unwrap();
    world
        .run(Vote {
            id: id(1),
            votes: 1,
        })
        .unwrap();
    assert_eq!(conflict(tx.commit()), changed("votes"));
    // Everything happens in its order.
    let mut tx = Stage::new(Arc::clone(&app));
    tx.tasks().update(id(2), |t| t.votes(10)).unwrap();
    ReadAndVote { id: id(2) }.run(&mut tx).unwrap();
    tx.tasks().update(id(2), |t| t.votes(20)).unwrap();
    assert_eq!(tx.batch().steps.len(), 3);
    tx.commit().unwrap();
    let title = "10 before".to_owned();
    assert_eq!(world.task(2), Some((title, false, None, 20)));
    // A package without this statement.
    let empty = StorePackage::new(&[], &[], &[]);
    let app = world._store.open_app(AppId(1), empty.for_store()).unwrap();
    let app: Arc<dyn Backend> = Arc::new(StoreBackend::new(app, empty, 3));
    let unknown = execute(
        &app,
        &VoteInSql {
            id: id(1),
            votes: 1,
        },
    );
    assert_eq!(unknown, Err(CommandError::Store(StoreError::NotFound)));
}

#[test]
fn statements_get_their_values() {
    let world = World::new();
    let history = |id| HistoryId { space: SPACE, id };
    let note = Some("a note".to_owned());
    world
        .run(WriteHistory {
            id: history(2),
            note: None,
        })
        .unwrap();
    world
        .run(WriteHistory {
            id: history(3),
            note: None,
        })
        .unwrap();
    // It deletes the first one.
    world
        .run(WriteHistory {
            id: history(1),
            note,
        })
        .unwrap();
    let table = world.table(AllHistory { space: SPACE });
    let rows = table.rows(0..9);
    let rows: Vec<_> = rows
        .map(|(key, row)| (key.id, row.task(), row.who(), row.note()))
        .collect();
    assert_eq!(
        rows,
        [(1, 7, Some(6), Some("a note")), (3, 7, Some(8), None)]
    );
    assert_eq!(WriteHistory::INFO.statements.len(), 2);
    let retries = [WriteHistory::INFO, ClaimTask::INFO].map(|command| command.retry);
    assert_eq!(retries, [true, false]);
}

#[test]
fn commands_run_one_after_the_other() {
    let world = World::new();
    let runner = CommandRunner::new(world.backend()).unwrap();
    let caller = std::thread::current().id();
    let (sender, results) = channel();
    for votes in 0..20 {
        let sender = sender.clone();
        // Each depends on the one before.
        let command = if votes == 0 {
            None
        } else {
            Some(DoubleVotesOnce { id: id(1) })
        };
        let done = move |result: frt_app::Result<frt_app::Saved>| {
            assert_ne!(std::thread::current().id(), caller);
            sender
                .send((votes, result.map(|saved| saved.version)))
                .unwrap();
        };
        match command {
            Some(command) => runner.run(command, done),
            None => runner.run(
                Vote {
                    id: id(1),
                    votes: 1,
                },
                done,
            ),
        }
    }
    let results: Vec<_> = results.iter().take(20).collect();
    let versions: Vec<_> = results
        .iter()
        .map(|(_, version)| version.clone().unwrap())
        .collect();
    assert!(versions.is_sorted_by(|a, b| a < b) && results.is_sorted_by_key(|(no, _)| *no));
    assert_eq!(world.task(1).unwrap().3, 1 << 19);

    // A mistake in one command does not end the others.
    let run = |text: &str| runner.run_and_wait(Nothing { text: text.into() });
    assert_eq!(run("panic"), Err(CommandError::Ensure("no panic".into())));
    assert_eq!(run(""), Err(CommandError::Panicked("an empty text".into())));
    let (sender, result) = channel();
    runner.run(Nothing { text: "a".into() }, move |_| {
        sender.send(()).unwrap();
        panic!("in the function for the result");
    });
    result.recv().unwrap();
    assert_eq!(run("a").unwrap().version, None);

    // What was started is finished.
    let count = Arc::new(AtomicUsize::new(0));
    for _ in 0..10 {
        let count = Arc::clone(&count);
        runner.run(
            Vote {
                id: id(2),
                votes: 1,
            },
            move |result| {
                result.unwrap();
                count.fetch_add(1, Ordering::Relaxed);
            },
        );
    }
    drop(runner);
    assert_eq!(
        (count.load(Ordering::Relaxed), world.task(2).unwrap().3),
        (10, 10)
    );
}

#[test]
fn views_show_an_open_form_before_it_is_saved() {
    let world = World::new();
    let mut set = LocalViewSet::new();
    let tasks = set.add_source(AllTasks { space: SPACE });
    let votes = set.add_view(Votes {}, &[(&tasks).into()]).unwrap();
    let load = |set: &mut LocalViewSet, staged: Option<&Stage>| {
        let (version, change) = world.app.snapshot(&AllTasks { space: SPACE }).unwrap();
        let mut update = set.update(version).unwrap();
        update.bundle(&tasks, change);
        if let Some(stage) = staged {
            update.staged(stage.overlay());
        }
        update.finish();
        set.view(&votes).table().at(0).unwrap().votes().unwrap()
    };
    assert_eq!(load(&mut set, None), 0);
    let mut form = world.stage();
    form.tasks().add(id(1), |t| t.votes(), 5).unwrap();
    form.tasks().update(id(2), |t| t.votes(10)).unwrap();
    let new = NewTask::new(SPACE, 4, "Sing").votes(100);
    form.tasks().insert(new).unwrap();
    assert_eq!(load(&mut set, Some(&form)), 115);
    world
        .run(Vote {
            id: id(1),
            votes: 1_000,
        })
        .unwrap();
    assert_eq!(load(&mut set, None), 1_115);
    // After the commit, the area is empty and the store has everything.
    form.commit().unwrap().unwrap();
    assert!(form.overlay().is_empty());
    assert_eq!(load(&mut set, Some(&form)), 1_115);
    let one = StagedRow::Deleted;
    assert_ne!(one, StagedRow::Inserted(NewRow::new(vec![])));
    assert!(set.version() > Version(0));
}

#[test]
fn the_store_says_why_it_refuses() {
    let world = World::new();
    let mut tx = world.stage();
    tx.tasks()
        .update(id(1), |t| t.title("x".repeat(101)))
        .unwrap();
    let Err(CommandError::Rejected(rejected)) = tx.commit() else {
        panic!("the title is too long");
    };
    assert_eq!(rejected.to_string(), "a value is too long ('title')");
    tx.clear();
    // Two spaces.
    tx.tasks().add(id(1), |t| t.votes(), 1).unwrap();
    tx.tasks()
        .add(TaskId { space: 8, id: 1 }, |t| t.votes(), 1)
        .unwrap();
    let Err(CommandError::Rejected(rejected)) = tx.commit() else {
        panic!("a batch has one space");
    };
    assert_eq!(rejected.reason, Reason::Invalid);
    tx.clear();
    tx.tasks().insert(NewTask::new(SPACE, 1, "Again")).unwrap();
    assert_eq!(conflict(tx.commit()), ConflictKind::Exists);
}

/// The rights that `frt build` finds for these commands.
#[test]
fn a_new_row_needs_only_the_rights_for_its_values() {
    #[command(schema = "tests/commands.sql")]
    fn create_with_votes(tx: &mut Stage, id: TaskId, votes: i64) -> frt_app::Result {
        tx.tasks()
            .insert(NewTask::new(id.space, id.id, "Rest").votes(votes))?;
        // What the row was given can still change.
        tx.tasks().add(id, |t| t.votes(), 1)
    }
    #[command(schema = "tests/commands.sql")]
    fn create_finished(tx: &mut Stage, id: TaskId) -> frt_app::Result {
        tx.tasks().insert(NewTask::new(id.space, id.id, "Late"))?;
        // Also if it is not the last change of this row anymore.
        tx.sql("DELETE FROM history WHERE space = $id.space AND id = 0")?;
        tx.tasks().update(id, |t| t.done(true))
    }
    let world = World::new();
    let names = |names: &[&str]| names.iter().map(|&name| name.into()).collect::<Vec<_>>();
    let mut rights = TableGrant {
        table: "tasks".into(),
        read: names(&["space", "id", "title", "votes"]),
        insert: names(&["space", "id", "title", "votes"]),
        update: names(&["votes"]),
        delete: false,
        condition: None,
    };
    let run = |app: u64, id: TaskId, rights: &TableGrant| {
        let grant = Grant {
            tables: vec![rights.clone()],
            ..grant()
        };
        let package = StorePackage::new(&[], &[], &[]);
        let app = world
            ._store
            .install(AppId(app), &grant, package.for_store());
        let app: Arc<dyn Backend> = Arc::new(StoreBackend::new(app.unwrap(), package, 3));
        execute(&app, &CreateWithVotes { id, votes: 4 })
    };
    run(2, id(8), &rights).unwrap();
    assert_eq!(world.task(8), Some(("Rest".into(), false, None, 5)));
    // One right less is not enough, so it is needed.
    rights.insert.pop();
    let refused = run(3, id(9), &rights).unwrap_err();
    assert!(
        matches!(&refused, CommandError::Rejected(rejected) if rejected.reason == Reason::Denied),
        "{refused}"
    );
    assert_eq!(world.task(9), None);
    // The store would refuse this too, but only without the right to insert `done`, which is not
    // in the list of needs. So it fails for everybody, and every test finds it.
    let late = world.run(CreateFinished { id: id(9) }).unwrap_err();
    assert_eq!(
        late,
        CommandError::NotGiven {
            table: "tasks",
            column: "done"
        }
    );
    assert_eq!(world.task(9), None);
}
