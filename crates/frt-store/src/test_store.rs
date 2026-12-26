//! A database with the tables from the example of the runtime design.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use fdb::ExecBatch;
use frt_sync::crypto::DeviceKey;
use frt_sync::schema::{Column, ColumnNo, ColumnType, Schema, Table, TableNo};
use frt_sync::tx::RowChange;
use frt_sync::tx_fdb::{Defaults, row_from_fdb};
use frt_sync::value::{Row, Value};

use crate::answer::Answer;
use crate::app::{App, Query};
use crate::grant::{Grant, Limits, TableGrant};
use crate::own::{Identity, Person};
use crate::schema::StoreSchema;
use crate::store::{Settings, Store};

#[path = "../../frt-sim/src/crash_copy.rs"]
pub(crate) mod crash_copy;

pub(crate) const TASKS: TableNo = TableNo(0);
pub(crate) const LISTS: TableNo = TableNo(1);

pub(crate) const ME: Identity = Identity {
    device: DeviceKey::from_u64_id(100),
    person: Person(1),
};

/// A new directory that is deleted in the end.
pub(crate) struct TempDir(PathBuf);

impl TempDir {
    pub(crate) fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let number = NEXT.fetch_add(1, Ordering::Relaxed);
        let name = format!("frt_store_{}_{number}", std::process::id());
        let path = std::env::temp_dir().join(name);
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    pub(crate) fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub(crate) fn names(names: &[&str]) -> Vec<String> {
    names.iter().map(|name| (*name).into()).collect()
}

fn column(name: &str, ty: ColumnType, nullable: bool) -> Column {
    Column {
        name: name.into(),
        ty,
        nullable,
        indexable: true,
    }
}

fn table(name: &str, columns: Vec<Column>) -> Table {
    Table {
        name: name.into(),
        columns,
        key: vec![ColumnNo(0), ColumnNo(1)],
    }
}

/// `tasks (space, id, title NOT NULL, done DEFAULT FALSE, due, archived DEFAULT FALSE,
/// price DEFAULT 5)` and `lists (space, id, name NOT NULL, secret)`.
pub(crate) fn schema() -> StoreSchema {
    schema_with_titles(100)
}

pub(crate) fn schema_with_titles(max_bytes: u32) -> StoreSchema {
    let text = ColumnType::Text { max_bytes: 100 };
    let tasks = table(
        "tasks",
        vec![
            column("space", ColumnType::UInt64, false),
            column("id", ColumnType::UInt64, false),
            Column {
                indexable: max_bytes <= 100,
                ..column("title", ColumnType::Text { max_bytes }, false)
            },
            column("done", ColumnType::Bool, false),
            column("due", ColumnType::Timestamp, true),
            column("archived", ColumnType::Bool, false),
            column("price", ColumnType::Int64, false),
        ],
    );
    let lists = table(
        "lists",
        vec![
            column("space", ColumnType::UInt64, false),
            column("id", ColumnType::UInt64, false),
            column("name", text, false),
            column("secret", text, true),
        ],
    );
    let defaults = Defaults::from([
        ((TASKS, ColumnNo(3)), Value::Bool(false)),
        ((TASKS, ColumnNo(5)), Value::Bool(false)),
        ((TASKS, ColumnNo(6)), Value::Int64(5)),
    ]);
    let schema = Schema::new(vec![tasks, lists], vec![]).unwrap();
    StoreSchema::new(schema, defaults).unwrap()
}

/// The grant "Reports" from the runtime design.
pub(crate) fn reports() -> Grant {
    Grant {
        spaces: Some(vec![7]),
        tables: vec![
            TableGrant {
                table: "tasks".into(),
                read: names(&["space", "id", "title", "done", "due"]),
                update: names(&["done"]),
                condition: Some("not archived".into()),
                ..TableGrant::default()
            },
            TableGrant {
                table: "lists".into(),
                read: names(&["space", "id", "name"]),
                ..TableGrant::default()
            },
        ],
        limits: Limits::default(),
    }
}

/// Everything that the original errors said.
#[derive(Clone, Default)]
pub(crate) struct Logged(Arc<Mutex<Vec<String>>>);

impl Logged {
    pub(crate) fn take(&self) -> Vec<String> {
        std::mem::take(&mut self.0.lock().unwrap())
    }
}

pub(crate) fn open_logged(path: &Path, logged: &Logged) -> Store {
    open_with(path, logged, Settings::default())
}

pub(crate) fn open_with(path: &Path, logged: &Logged, settings: Settings) -> Store {
    let to = Arc::clone(&logged.0);
    let settings = Settings {
        log: Arc::new(move |app, text| to.lock().unwrap().push(format!("{app}: {text}"))),
        ..settings
    };
    Store::open_unsynced(path, schema(), ME, settings).unwrap()
}

pub(crate) fn open(path: &Path) -> Store {
    open_logged(path, &Logged::default())
}

/// Three tasks and two lists. The app "Reports" sees only task 1 and list 1.
pub(crate) fn fill(store: &Store) {
    store.own().run(
        "INSERT INTO tasks (space, id, title, archived, price)
         VALUES (7, 1, 'Paint', FALSE, 50), (7, 2, 'Old', TRUE, 60), (8, 1, 'Gift', FALSE, 777)",
    );
    store.own().run(
        "INSERT INTO lists (space, id, name, secret)
         VALUES (7, 1, 'Home', 'key'), (8, 1, 'Party', NULL)",
    );
}

pub(crate) fn task(space: u64, id: u64, title: &str, done: bool) -> Row {
    vec![
        Value::UInt64(space),
        Value::UInt64(id),
        Value::Text(title.into()),
        Value::Bool(done),
        Value::Null,
        Value::Bool(false),
        Value::Int64(5),
    ]
}

pub(crate) fn change(old: Option<Row>, new: Option<Row>) -> [RowChange; 1] {
    let row = old.as_ref().or(new.as_ref()).unwrap();
    let schema = schema();
    let key = schema.tables().table(TASKS).unwrap().key_of(row);
    [RowChange {
        table: TASKS,
        key,
        old,
        new,
    }]
}

pub(crate) fn rows(batches: &[ExecBatch]) -> Vec<Row> {
    let mut rows = Vec::new();
    for batch in batches {
        batch.append_rows(&mut rows).unwrap();
    }
    rows.into_iter()
        .map(|row| row_from_fdb(row).unwrap())
        .collect()
}

/// Queries without parameters.
pub(crate) fn queries(sql: &[&str]) -> Vec<Query> {
    sql.iter().map(|sql| Query::new(sql, &[])).collect()
}

/// All rows of a query, without a limit for its bytes.
pub(crate) fn ask(app: &App, number: usize, params: &[Value]) -> Result<Vec<Row>, Answer> {
    let mut found = app.query(number, params, u64::MAX)?;
    let batches: Result<Vec<_>, _> = std::iter::from_fn(|| found.next_batch()).collect();
    Ok(rows(&batches?))
}
