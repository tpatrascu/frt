//! One small table for the unit tests of this crate.

use crate::change::{Op, Step};
use crate::schema::{Column, ColumnNo, ColumnType, Schema, Table, TableNo, UniqueIndex};
use crate::value::{Key, Row, Value};

pub const TASKS: TableNo = TableNo(0);
pub const TITLE: ColumnNo = ColumnNo(2);
pub const VOTES: ColumnNo = ColumnNo(3);
pub const NOTE: ColumnNo = ColumnNo(4);
pub const SMALL: ColumnNo = ColumnNo(5);
pub const LARGE: ColumnNo = ColumnNo(6);

/// `tasks (space, id, title UNIQUE, votes NOT NULL, note, small, large)`. A title has at most four
/// bytes.
pub fn schema() -> Schema {
    let column = |name: &str, ty, nullable, indexable| Column {
        name: name.into(),
        ty,
        nullable,
        indexable,
    };
    let title = ColumnType::Text { max_bytes: 4 };
    let note = ColumnType::Text {
        max_bytes: u32::MAX,
    };
    let tasks = Table {
        name: "tasks".into(),
        columns: vec![
            column("space", ColumnType::UInt64, false, true),
            column("id", ColumnType::UInt64, false, true),
            column("title", title, true, true),
            column("votes", ColumnType::Int64, false, true),
            column("note", note, true, false),
            column("small", ColumnType::Int32, true, true),
            column("large", ColumnType::UInt64, true, true),
        ],
        key: vec![ColumnNo(0), ColumnNo(1)],
    };
    let title = UniqueIndex {
        name: "tasks_title".into(),
        table: TASKS,
        columns: vec![ColumnNo(0), TITLE],
    };
    Schema::new(vec![tasks], vec![title]).unwrap()
}

pub fn text(text: &str) -> Value {
    Value::Text(text.into())
}

pub fn task_key(id: u64) -> Key {
    Key(vec![Value::UInt64(7), Value::UInt64(id)])
}

pub fn task(id: u64, title: &str, votes: i64) -> Row {
    vec![
        Value::UInt64(7),
        Value::UInt64(id),
        text(title),
        Value::Int64(votes),
        Value::Null,
        Value::Null,
        Value::Null,
    ]
}

fn step(id: u64, op: Op, set: &[(ColumnNo, Value)]) -> Step {
    Step {
        table: TASKS,
        key: task_key(id),
        op,
        set: set.to_vec(),
        add: vec![],
        expect: vec![],
    }
}

/// Insert a task without votes.
pub fn insert(id: u64, title: &str) -> Step {
    step(
        id,
        Op::Insert,
        &[(TITLE, text(title)), (VOTES, Value::Int64(0))],
    )
}

pub fn update(id: u64, set: &[(ColumnNo, Value)]) -> Step {
    step(id, Op::Update, set)
}

pub fn delete(id: u64) -> Step {
    step(id, Op::Delete, &[])
}
