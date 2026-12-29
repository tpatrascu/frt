//! The app, and what each of its commands must do, written a second time with plain tables.
//!
//! The model shares only names with the library. It is slow and obvious on purpose.

use std::cell::RefCell;
use std::collections::BTreeMap;

use frt_app::{CommandError, ConflictKind, Rejected, Stage, StoreError, command, ensure};
use frt_test::{Device, Reason};

pub mod schema {
    frt_app::schema!("src/app_world.sql");
}

pub use schema::{NameId, NewName, NewTask, SCHEMA, Tables as _, TaskId};

frt_app::queries! {
    #![schema = "src/app_world.sql"]

    live_query! {
        AllTasks(space: u64) -> OneTask { key: id, order: id }
        = "SELECT id, title, done, owner, points FROM tasks WHERE space = $space"
    }

    live_query! {
        AllNames(space: u64) -> OneName { key: person, order: person }
        = "SELECT person, name FROM names WHERE space = $space"
    }

    query! {
        Load(space: u64) -> LoadRow
        = "SELECT owner, count(*) AS n, sum(points) AS points FROM tasks
           WHERE space = $space AND NOT done GROUP BY owner"
    }
}

// ---------------------------------------------------------------------------------------------
// The commands of the app
// ---------------------------------------------------------------------------------------------

thread_local! {
    /// The device whose command runs next, and then the rows that the command finds.
    static LOOKING: RefCell<Option<(Device, Option<Tables>)>> = const { RefCell::new(None) };
}

/// Every command begins with it. Time can pass before a command runs, so only the command itself
/// knows which rows it finds.
fn look() {
    let device =
        LOOKING.with(|looking| looking.borrow().as_ref().map(|(device, _)| device.clone()));
    let Some(device) = device else { return };
    let rows = tables(&device);
    LOOKING.with(|looking| *looking.borrow_mut() = Some((device, Some(rows))));
}

/// Run something that runs one command, and return the rows that the command has found.
pub fn with_look<T>(device: &Device, run: impl FnOnce() -> T) -> (Tables, T) {
    LOOKING.with(|looking| *looking.borrow_mut() = Some((device.clone(), None)));
    let result = run();
    let found = LOOKING.with(|looking| looking.borrow_mut().take());
    let rows = found.and_then(|(_, rows)| rows);
    (rows.expect("the command has run"), result)
}

#[command]
fn create(tx: &mut Stage, id: TaskId, title: String, points: Option<i32>) -> frt_app::Result {
    look();
    tx.tasks()
        .insert(NewTask::new(id.space, id.id, title).points(points))
}

#[command]
fn claim(tx: &mut Stage, id: TaskId, me: u64) -> frt_app::Result {
    look();
    let task = tx.tasks().get(id)?;
    ensure!(task.owner().is_none(), "somebody has it already");
    tx.tasks().update(id, |t| t.owner(Some(me)))
}

#[command]
fn rename(tx: &mut Stage, id: TaskId, title: String) -> frt_app::Result {
    look();
    tx.tasks().update(id, |t| t.title(title))
}

#[command]
fn add(tx: &mut Stage, id: TaskId, points: i64) -> frt_app::Result {
    look();
    tx.tasks().add(id, |t| t.points(), points)
}

#[command]
fn shift(tx: &mut Stage, from: TaskId, to: TaskId, points: i64) -> frt_app::Result {
    look();
    ensure!(from != to, "this is the same task");
    tx.tasks().add(from, |t| t.points(), -points)?;
    tx.tasks().add(to, |t| t.points(), points)
}

#[command]
fn finish(tx: &mut Stage, id: TaskId, me: u64) -> frt_app::Result {
    look();
    let task = tx.tasks().get(id)?;
    ensure!(!task.done(), "it is done already");
    ensure!(task.owner() == Some(me), "it belongs to somebody else");
    tx.tasks().update(id, |t| t.done(true))
}

#[command]
fn clean_up(tx: &mut Stage, id: TaskId) -> frt_app::Result {
    look();
    ensure!(tx.tasks().get(id)?.done(), "it is not done");
    tx.tasks().delete(id)
}

#[command]
fn take_name(tx: &mut Stage, id: NameId, name: String) -> frt_app::Result {
    look();
    tx.names().insert(NewName::new(id.space, id.person, name))
}

#[command]
fn drop_name(tx: &mut Stage, id: NameId) -> frt_app::Result {
    look();
    tx.names().delete(id)
}

#[command]
fn assign(tx: &mut Stage, id: TaskId, to: NameId) -> frt_app::Result {
    look();
    tx.expect_unchanged(&to)?;
    tx.tasks().update(id, |t| t.owner(Some(to.person)))
}

/// What a user does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    Create {
        id: u64,
        title: u8,
        points: Option<i32>,
    },
    Claim {
        id: u64,
    },
    Rename {
        id: u64,
        title: u8,
    },
    Add {
        id: u64,
        points: i64,
    },
    Shift {
        from: u64,
        to: u64,
        points: i64,
    },
    Finish {
        id: u64,
    },
    CleanUp {
        id: u64,
    },
    TakeName {
        person: u64,
        name: u8,
    },
    DropName {
        person: u64,
    },
    Assign {
        id: u64,
        person: u64,
    },
}

fn title(number: u8) -> String {
    format!("Title {number}")
}

fn name(number: u8) -> String {
    format!("Name {number}")
}

impl Action {
    pub fn run(&self, device: &Device) -> frt_app::Result<frt_app::Saved> {
        let space = device.space;
        let me = device.id;
        let task = |id| TaskId { space, id };
        let person = |person| NameId { space, person };
        match *self {
            Self::Create {
                id,
                title: no,
                points,
            } => device.run(Create {
                id: task(id),
                title: title(no),
                points,
            }),
            Self::Claim { id } => device.run(Claim { id: task(id), me }),
            Self::Rename { id, title: no } => device.run(Rename {
                id: task(id),
                title: title(no),
            }),
            Self::Add { id, points } => device.run(Add {
                id: task(id),
                points,
            }),
            Self::Shift { from, to, points } => device.run(Shift {
                from: task(from),
                to: task(to),
                points,
            }),
            Self::Finish { id } => device.run(Finish { id: task(id), me }),
            Self::CleanUp { id } => device.run(CleanUp { id: task(id) }),
            Self::TakeName {
                person: no,
                name: text,
            } => device.run(TakeName {
                id: person(no),
                name: name(text),
            }),
            Self::DropName { person: no } => device.run(DropName { id: person(no) }),
            Self::Assign { id, person: no } => device.run(Assign {
                id: task(id),
                to: person(no),
            }),
        }
    }

    /// What the command must do with these rows: nothing, or this change. By hand, from reading the
    /// commands above.
    pub fn plan(&self, rows: &Tables, me: u64) -> Result<Change, Failed> {
        let task = |id: u64| rows["tasks"].get(&id).ok_or(Failed::Missing);
        let ensure = |condition: bool| condition.then_some(()).ok_or(Failed::Ensure);
        let number = |value: u64| Value::Number(value.try_into().expect("a small number"));
        let on = |table, key, op| Step {
            table,
            key,
            op,
            expect: Vec::new(),
        };
        let steps = match *self {
            Self::Create {
                id,
                title: no,
                points,
            } => {
                let row = [
                    ("title", Value::Text(title(no))),
                    ("done", Value::Bool(false)),
                    ("owner", Value::Null),
                    (
                        "points",
                        points.map_or(Value::Null, |points| Value::Number(points.into())),
                    ),
                ];
                vec![on("tasks", id, Op::Insert(row.into()))]
            }
            Self::Claim { id } => {
                ensure(task(id)?["owner"] == Value::Null)?;
                vec![Step {
                    expect: vec![("owner", Value::Null)],
                    ..on("tasks", id, Op::Set("owner", number(me)))
                }]
            }
            Self::Rename { id, title: no } => {
                vec![on("tasks", id, Op::Set("title", Value::Text(title(no))))]
            }
            Self::Add { id, points } => vec![on("tasks", id, Op::Add("points", points))],
            Self::Shift { from, to, points } => {
                ensure(from != to)?;
                vec![
                    on("tasks", from, Op::Add("points", -points)),
                    on("tasks", to, Op::Add("points", points)),
                ]
            }
            Self::Finish { id } => {
                let task = task(id)?;
                ensure(task["done"] == Value::Bool(false))?;
                ensure(task["owner"] == number(me))?;
                vec![Step {
                    expect: vec![("done", Value::Bool(false)), ("owner", number(me))],
                    ..on("tasks", id, Op::Set("done", Value::Bool(true)))
                }]
            }
            Self::CleanUp { id } => {
                ensure(task(id)?["done"] == Value::Bool(true))?;
                vec![Step {
                    expect: vec![("done", Value::Bool(true))],
                    ..on("tasks", id, Op::Delete)
                }]
            }
            Self::TakeName { person, name: no } => {
                let row = [("name", Value::Text(name(no)))];
                vec![on("names", person, Op::Insert(row.into()))]
            }
            Self::DropName { person } => vec![on("names", person, Op::Delete)],
            Self::Assign { id, person } => {
                rows["names"].get(&person).ok_or(Failed::Missing)?;
                vec![
                    on("names", person, Op::Look),
                    on("tasks", id, Op::Set("owner", number(person))),
                ]
            }
        };
        Ok(Change(steps))
    }
}

// ---------------------------------------------------------------------------------------------
// Rows
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Value {
    Null,
    Bool(bool),
    Number(i64),
    Text(String),
}

/// By the name of the column, without the key.
pub type Row = BTreeMap<&'static str, Value>;
/// By the name of the table and by the key.
pub type Tables = BTreeMap<&'static str, BTreeMap<u64, Row>>;

pub fn no_rows() -> Tables {
    [("tasks", BTreeMap::new()), ("names", BTreeMap::new())].into()
}

/// All rows that a device shows now. The third query must fit to the other two.
pub fn tables(device: &Device) -> Tables {
    let space = device.space;
    let number = |value: Option<u64>| {
        value.map_or(Value::Null, |value| {
            Value::Number(value.try_into().expect("a small number"))
        })
    };
    let mut found = no_rows();
    let table = device
        .table(AllTasks { space })
        .expect("the app may read all tasks");
    for (_, row) in table.rows(0..table.len()) {
        let points = row
            .points()
            .map_or(Value::Null, |points| Value::Number(points.into()));
        let values = [
            ("title", Value::Text(row.title().into())),
            ("done", Value::Bool(row.done())),
            ("owner", number(row.owner())),
            ("points", points),
        ];
        let tasks = found.get_mut("tasks").expect("it is there");
        assert!(
            tasks.insert(row.id(), values.into()).is_none(),
            "a task is there twice"
        );
    }
    let table = device
        .table(AllNames { space })
        .expect("the app may read all names");
    for (_, row) in table.rows(0..table.len()) {
        let names = found.get_mut("names").expect("it is there");
        let values = [("name", Value::Text(row.name().into()))];
        assert!(
            names.insert(row.person(), values.into()).is_none(),
            "a name is there twice"
        );
    }

    let load = device.read(Load { space }, |row| {
        (number(row.owner()), (row.n(), row.points()))
    });
    let load = load.expect("the app may read the load");
    let mut expected: BTreeMap<Value, (i64, Option<i64>)> = BTreeMap::new();
    for task in found["tasks"]
        .values()
        .filter(|task| task["done"] == Value::Bool(false))
    {
        let (count, sum) = expected.entry(task["owner"].clone()).or_default();
        *count += 1;
        if let Value::Number(points) = task["points"] {
            *sum = Some(sum.unwrap_or(0) + points);
        }
    }
    assert_eq!(load.len(), expected.len(), "an owner is there twice");
    assert_eq!(
        BTreeMap::from_iter(load),
        expected,
        "the sums do not fit to the tasks"
    );
    found
}

// ---------------------------------------------------------------------------------------------
// Changes
// ---------------------------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change(Vec<Step>);

#[derive(Debug, Clone, PartialEq, Eq)]
struct Step {
    table: &'static str,
    key: u64,
    op: Op,
    /// In the order of the columns.
    expect: Vec<(&'static str, Value)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Op {
    Insert(Row),
    Set(&'static str, Value),
    Add(&'static str, i64),
    Delete,
    /// The row only has to be there.
    Look,
}

/// Why a change does not apply, with the table that it is about.
pub type Refused = (Option<String>, Reason);

impl Change {
    /// The rows after it, or why nothing of it counts.
    pub fn apply(&self, rows: &Tables) -> Result<Tables, Refused> {
        let mut rows = rows.clone();
        for step in &self.0 {
            step.apply(rows.get_mut(step.table).expect("a known table"))
                .map_err(|reason| (Some(step.table.into()), reason))?;
        }
        let mut names: Vec<_> = rows["names"].values().map(|row| &row["name"]).collect();
        let count = names.len();
        names.sort();
        names.dedup();
        if names.len() < count {
            let columns = vec!["space".into(), "name".into()];
            return Err((Some("names".into()), Reason::Taken { columns }));
        }
        Ok(rows)
    }
}

impl Step {
    fn apply(&self, rows: &mut BTreeMap<u64, Row>) -> Result<(), Reason> {
        if let Op::Insert(row) = &self.op {
            if rows.contains_key(&self.key) {
                return Err(Reason::Exists);
            }
            rows.insert(self.key, row.clone());
            return Ok(());
        }
        let row = rows.get_mut(&self.key).ok_or(Reason::Missing)?;
        for (column, value) in &self.expect {
            if row[column] != *value {
                let column = column.to_string();
                return Err(Reason::Changed { column });
            }
        }
        match &self.op {
            Op::Set(column, value) => _ = row.insert(column, value.clone()),
            Op::Add(column, amount) => {
                let sum = match row[column] {
                    Value::Number(value) => i32::try_from(value + amount).ok(),
                    _ => None,
                };
                let column_name = || column.to_string();
                let sum = sum.ok_or_else(|| Reason::CannotAdd {
                    column: column_name(),
                })?;
                row.insert(column, Value::Number(sum.into()));
            }
            Op::Delete => _ = rows.remove(&self.key),
            Op::Look | Op::Insert(_) => {}
        }
        Ok(())
    }
}

/// Why a command has saved nothing on its own device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failed {
    /// A condition of `ensure!`.
    Ensure,
    /// The command has asked for a row that is not there.
    Missing,
    /// The store has refused it.
    Refused(Reason),
    /// The person can only read.
    Reader,
    Other(String),
}

impl Failed {
    pub fn new(err: &CommandError) -> Self {
        match err {
            CommandError::Ensure(_) => Self::Ensure,
            CommandError::Missing { .. } => Self::Missing,
            CommandError::Conflict(conflict) => Self::Refused(match &conflict.kind {
                ConflictKind::Missing => Reason::Missing,
                ConflictKind::Exists => Reason::Exists,
                ConflictKind::Changed { column } => Reason::Changed {
                    column: column.clone(),
                },
                ConflictKind::Taken { columns } => Reason::Taken {
                    columns: columns.clone(),
                },
            }),
            CommandError::Rejected(Rejected { reason, column, .. }) => match (reason, column) {
                (frt_app::Reason::CannotAdd, Some(column)) => Self::Refused(Reason::CannotAdd {
                    column: column.clone(),
                }),
                (frt_app::Reason::Denied, _) => Self::Reader,
                _ => Self::Other(err.to_string()),
            },
            CommandError::Store(StoreError::Denied) => Self::Reader,
            _ => Self::Other(err.to_string()),
        }
    }
}
