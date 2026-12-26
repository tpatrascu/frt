//! The checks of the compiler refuse the same statements as a real store, which gives the app all
//! rights. Otherwise an app would compile and could not be installed, or the other way around.

use std::path::PathBuf;

use fdb_query::types::{DataType, Value as FdbValue};
use frt_app_schema::{AppSchema, TableDef, Translated, dml};
use frt_store::answer::Answer;
use frt_store::app::{Package, Query};
use frt_store::batch::{BatchStep, ChangeBatch, RowStep, Submitted};
use frt_store::errors::Error;
use frt_store::grant::{AppId, Grant, Limits, TableGrant};
use frt_store::limits::Rate;
use frt_store::own::{Identity, Person, Role};
use frt_store::schema::StoreSchema;
use frt_store::store::{Settings, Store};
use frt_sync::change::Op;
use frt_sync::crypto::DeviceKey;
use frt_sync::schema::{Column, ColumnNo, ColumnType, Schema, Table, TableNo, UniqueIndex};
use frt_sync::tx_fdb::Defaults;
use frt_sync::value::Value;

struct TempDir(PathBuf);

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn column_type(ty: DataType, max_bytes: Option<u32>) -> ColumnType {
    let max_bytes = max_bytes.unwrap_or(1_000);
    match ty {
        DataType::Bool => ColumnType::Bool,
        DataType::Int32 => ColumnType::Int32,
        DataType::Int64 => ColumnType::Int64,
        DataType::UInt64 => ColumnType::UInt64,
        DataType::Float32 => ColumnType::Float32,
        DataType::Float64 => ColumnType::Float64,
        DataType::Timestamp => ColumnType::Timestamp,
        DataType::VarChar => ColumnType::Text { max_bytes },
        DataType::VarBytes => ColumnType::Bytes { max_bytes },
        DataType::List { .. } => panic!("no column is an array"),
    }
}

fn value(value: &FdbValue) -> Value {
    match value {
        FdbValue::Bool(value) => Value::Bool(*value),
        FdbValue::Int64(value) => Value::Int64(*value),
        FdbValue::Float64(value) => Value::Float64(*value),
        FdbValue::VarChar(value) => Value::Text(value.clone()),
        other => panic!("no default is {other:?}"),
    }
}

fn numbers(columns: &[usize]) -> Vec<ColumnNo> {
    let numbers = columns
        .iter()
        .map(|&no| ColumnNo(u16::try_from(no).unwrap()));
    numbers.collect()
}

fn shared(schema: &AppSchema) -> impl Iterator<Item = (TableNo, &TableDef)> {
    let shared = schema
        .tables()
        .iter()
        .filter(|table| table.sync.is_shared());
    (0..).map(TableNo).zip(shared)
}

/// The same tables for the store.
fn store_schema(schema: &AppSchema) -> StoreSchema {
    let mut defaults = Defaults::new();
    let (mut tables, mut unique) = (Vec::new(), Vec::new());
    for (no, table) in shared(schema) {
        let columns = table.columns.iter().map(|column| Column {
            name: column.name.clone(),
            ty: column_type(column.data_type, column.max_bytes),
            nullable: column.nullable,
            indexable: !column.data_type.is_varlen() || column.max_bytes.is_some(),
        });
        tables.push(Table {
            name: table.name.clone(),
            columns: columns.collect(),
            key: numbers(&table.key),
        });
        for (position, column) in table.columns.iter().enumerate() {
            if let Some(default) = &column.default {
                defaults.insert((no, numbers(&[position])[0]), value(default));
            }
        }
        for (position, columns) in table.unique.iter().enumerate() {
            unique.push(UniqueIndex {
                name: format!("{}_{position}", table.name),
                table: no,
                columns: numbers(columns),
            });
        }
    }
    StoreSchema::new(Schema::new(tables, unique).unwrap(), defaults).unwrap()
}

fn all_rights(schema: &AppSchema) -> Grant {
    let tables = shared(schema).map(|(_, table)| {
        let names: Vec<_> = table
            .columns
            .iter()
            .map(|column| column.name.clone())
            .collect();
        let others = (0..names.len()).filter(|no| !table.key.contains(no));
        TableGrant {
            table: table.name.clone(),
            update: others.map(|no| names[no].clone()).collect(),
            insert: names.clone(),
            read: names,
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

const U64: DataType = DataType::UInt64;
const I64: DataType = DataType::Int64;
const TEXT: DataType = DataType::VarChar;

/// Statements with a `?` for each value.
const STATEMENTS: &[(&str, &[DataType])] = &[
    (
        "UPDATE tasks SET votes = votes + ? WHERE space = ? AND id = ?",
        &[I64, U64, U64],
    ),
    ("UPDATE tasks SET done = NOT done, due = NULL", &[]),
    (
        "UPDATE tasks AS t SET t.title = t.title || ? WHERE t.list IS NULL",
        &[TEXT],
    ),
    ("UPDATE Tasks SET \"title\" = 'x'", &[]),
    (
        "UPDATE tasks SET votes = (SELECT count(*) FROM lists) WHERE id = ?",
        &[U64],
    ),
    (
        "UPDATE tasks SET votes = (SELECT max(votes) OVER () FROM tasks LIMIT 1)",
        &[],
    ),
    ("UPDATE tasks SET pos = random()", &[]),
    ("UPDATE tasks SET pos = 1.5, votes = 1.5, title = 5", &[]),
    ("UPDATE tasks SET done = ?", &[TEXT]),
    ("UPDATE tasks SET due = ?", &[TEXT]),
    ("DELETE FROM tasks", &[]),
    (
        "DELETE FROM tasks t WHERE t.space = ? AND t.id IN (SELECT id FROM lists)",
        &[U64],
    ),
    (
        "DELETE FROM tasks WHERE EXISTS (SELECT 1 FROM lists l WHERE l.id = tasks.list)",
        &[],
    ),
    (
        "DELETE FROM tasks WHERE title ILIKE '%' || ? || '%' AND votes BETWEEN 1 AND ?",
        &[TEXT, I64],
    ),
    (
        "INSERT INTO lists VALUES (?, ?, 'a', NULL), (1, 2, ?, 'b')",
        &[U64, U64, TEXT],
    ),
    (
        "INSERT INTO tasks (title, space, id) VALUES (?, 7, 1)",
        &[TEXT],
    ),
    (
        "INSERT INTO lists (space, id, name) SELECT space, id + ?, title FROM tasks LIMIT 3",
        &[U64],
    ),
    (
        "INSERT INTO lists (space, id, name) SELECT 1, 2, 'a' UNION ALL SELECT 1, 3, 'b'",
        &[],
    ),
    (
        "INSERT INTO events (space, id, at) VALUES (1, 2, TIMESTAMP '2026-01-01')",
        &[],
    ),
    // All others are wrong.
    (
        "INSERT INTO lists (space, id, name) VALUES (7, (SELECT max(id) + 1 FROM lists), 'a')",
        &[],
    ),
    ("", &[]),
    ("DELETE FROM tasks; DROP TABLE tasks", &[]),
    ("SELECT * FROM tasks", &[]),
    ("TRUNCATE tasks", &[]),
    ("COMMIT", &[]),
    (
        "MERGE INTO tasks USING lists ON tasks.id = lists.id WHEN MATCHED THEN DELETE",
        &[],
    ),
    ("WITH a AS (SELECT 1) UPDATE tasks SET done = TRUE", &[]),
    (
        "INSERT INTO lists (space, id, name) WITH a AS (SELECT 1) SELECT 1, 2, 'a' FROM a",
        &[],
    ),
    (
        "INSERT INTO lists (space, id, name) VALUES (7, 1, 'a') ON CONFLICT DO NOTHING",
        &[],
    ),
    (
        "INSERT INTO lists (space, id, name) VALUES (7, 1, 'a') RETURNING id",
        &[],
    ),
    ("UPDATE tasks SET done = TRUE RETURNING id", &[]),
    ("DELETE FROM tasks RETURNING *", &[]),
    ("UPDATE tasks SET done = TRUE FROM lists", &[]),
    ("DELETE FROM tasks USING lists", &[]),
    ("UPDATE tasks SET done = TRUE LIMIT 3", &[]),
    ("DELETE FROM tasks ORDER BY id", &[]),
    ("UPDATE ONLY tasks SET done = TRUE", &[]),
    ("UPDATE tasks JOIN lists ON TRUE SET done = TRUE", &[]),
    ("UPDATE tasks AS t (a) SET done = TRUE", &[]),
    ("UPDATE tasks SET id = 5", &[]),
    ("UPDATE tasks SET space = space", &[]),
    ("UPDATE tasks SET done = TRUE, done = FALSE", &[]),
    ("UPDATE tasks SET (done, title) = (TRUE, 'a')", &[]),
    ("UPDATE tasks AS t SET other.done = TRUE", &[]),
    ("UPDATE tasks AS t SET done = TRUE WHERE tasks.id = 1", &[]),
    ("UPDATE tasks SET nothing = 1", &[]),
    ("UPDATE tasks SET done = nothing", &[]),
    ("UPDATE nothing SET done = TRUE", &[]),
    ("UPDATE \"Tasks\" SET done = TRUE", &[]),
    ("UPDATE main.tasks SET done = TRUE", &[]),
    ("UPDATE tasks SET votes = row_number() OVER ()", &[]),
    ("UPDATE tasks SET votes = count(*)", &[]),
    ("UPDATE tasks SET votes = nothing(1)", &[]),
    (
        "DELETE FROM tasks WHERE id IN (SELECT id FROM nothing)",
        &[],
    ),
    ("INSERT INTO lists (space, name) VALUES (7, 'a')", &[]),
    ("INSERT INTO lists (space, id) VALUES (7, 1)", &[]),
    (
        "INSERT INTO lists (space, id, id, name) VALUES (7, 1, 1, 'a')",
        &[],
    ),
    (
        "INSERT INTO lists (space, id, name) VALUES (7, 1, 'a'), (7, 2)",
        &[],
    ),
    (
        "INSERT INTO lists (space, id, name) SELECT space, id FROM lists",
        &[],
    ),
    (
        "INSERT INTO lists (space, id, name) SELECT space, id, name, id FROM lists",
        &[],
    ),
    ("INSERT INTO lists DEFAULT VALUES", &[]),
];
/// So many of them are right.
const RIGHT: usize = 19;

/// The store accepts them, but they fail whenever they run. The compiler finds that out earlier.
const FAIL_LATER: [&str; 3] = [
    "UPDATE tasks SET due = done",
    "DELETE FROM tasks WHERE title = 5",
    "DELETE FROM tasks WHERE votes",
];

#[test]
fn the_same_statements_are_refused_as_by_the_store() {
    let schema = AppSchema::parse(include_str!("schema.sql")).unwrap();
    let dir = std::env::temp_dir().join(format!("frt_app_schema_{}", std::process::id()));
    let dir = TempDir(dir);
    std::fs::create_dir_all(&dir.0).unwrap();
    let me = Identity {
        device: DeviceKey::from_u64_id(1),
        person: Person(1),
    };
    // The refused ones are expected, so nothing is logged.
    let settings = Settings {
        log: std::sync::Arc::new(|_, _| {}),
        batch_rate: Rate {
            per_second: 1_000,
            burst: 1_000,
        },
        ..Settings::default()
    };
    let store = Store::open_unsynced(&dir.0, store_schema(&schema), me, settings).unwrap();
    let app = AppId(1);
    let nothing: [Query; 0] = [];
    let installed = store.install(app, &all_rights(&schema), &nothing).unwrap();
    store.create_space(7, me.device).unwrap();
    store.set_role(7, me.person, Some(Role::Writer)).unwrap();
    let task = RowStep {
        table: "tasks".into(),
        op: Op::Insert,
        key: vec![Value::UInt64(7), Value::UInt64(1)],
        set: vec![("title".into(), Value::Text("Paint".into()))],
        add: vec![],
        expect: vec![],
    };
    let steps = vec![task.into()];
    let saved = installed
        .submit(1, 1, ChangeBatch { steps })
        .unwrap()
        .wait();
    assert!(
        matches!(saved, Ok(Submitted::Committed { .. })),
        "{saved:?}"
    );

    // The parser, fdb and the store each have a limit for long texts.
    let long = |terms| format!("UPDATE tasks SET votes = 1{}", "+1".repeat(terms));
    let long = [
        (long(100), true),
        (long(8_100), false),
        (long(9_000), false),
    ];
    let long = long.iter().map(|(sql, right)| (&sql[..], &[][..], *right));
    let short = STATEMENTS.iter().enumerate();
    let short = short.map(|(number, (sql, types))| (*sql, *types, number < RIGHT));

    let late = FAIL_LATER.iter().map(|sql| (*sql, &[][..], true));

    let mut wrong = Vec::new();
    for (sql, types, right) in short.chain(long).chain(late) {
        let late = FAIL_LATER.contains(&sql);
        let statement = Translated::from_question_marks(sql, types).unwrap();
        let ours = dml::check(&schema, &statement);
        let params: Vec<_> = types.iter().map(|ty| column_type(*ty, None)).collect();
        let statements = [Query::new(&statement.sql, &params)];
        let package = Package {
            statements: &statements,
            ..Package::default()
        };
        let theirs = match store.open_app(app, package) {
            Ok(app) => Ok(app),
            Err(Error::Statement { reason, .. }) => Err(reason),
            Err(err) => panic!("{sql}: {err}"),
        };
        // Whether fdb can run it at all, whatever it does then.
        let runs = theirs.as_ref().is_ok_and(|app| {
            let params = vec![Value::Null; types.len()];
            let step = BatchStep::Sql {
                statement: 0,
                params,
            };
            let batch = ChangeBatch { steps: vec![step] };
            app.preview(batch).unwrap().wait() != Err(Answer::Invalid)
        });
        let theirs = theirs.map(|_| ());
        let expected = (right && !late, right, right && !late);
        if (ours.is_ok(), theirs.is_ok(), runs) != expected {
            let sql = sql.get(..200).unwrap_or(sql);
            wrong.push(format!(
                "{sql}\n  compiler: {ours:?}\n  store: {theirs:?}, runs: {runs}"
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
