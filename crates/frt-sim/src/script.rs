//! Random changes that get in each other's way: few rows, few values, and values at the limits.

use frt_sync::change::{Change, Op, Step};
use frt_sync::schema::{Column, ColumnNo, ColumnType, Schema, Table, TableNo};
use frt_sync::tx::RowChange;
use frt_sync::value::{Key, Row, Value};

use crate::reference::Tables;
use crate::rng::Rng;
use crate::tables::{LISTS, SAMPLES, TASK_TITLE, TASKS};

/// One to four steps. `tables` are the rows that the author sees, so that many changes apply.
pub fn random_change(rng: &mut Rng, schema: &Schema, tables: &Tables) -> Change {
    let steps = match rng.below(100) {
        0..8 => swap_titles(rng, tables),
        8..14 => replace_row(rng, schema, tables),
        _ => None,
    };
    let steps = steps.unwrap_or_else(|| {
        (0..rng.pick(&[1, 1, 1, 2, 2, 3, 4]).to_owned())
            .map(|_| random_step(rng, schema, tables))
            .collect()
    });
    Change::new(schema, steps).expect("random steps have the right form")
}

/// The change that undoes what another one did.
pub fn take_back(schema: &Schema, effect: &[RowChange]) -> Change {
    let steps = effect.iter().map(|change| {
        let table = schema.table(change.table).expect("one of our tables");
        let values = |row: &Row, other: Option<&Row>| {
            other_columns(table)
                .map(|(no, _)| (no, row[usize::from(no.0)].clone()))
                .filter(|(no, value)| other.is_none_or(|row| row[usize::from(no.0)] != *value))
                .collect()
        };
        let (op, set) = match (&change.old, &change.new) {
            (Some(old), None) => (Op::Insert, values(old, None)),
            (Some(old), Some(new)) => (Op::Update, values(old, Some(new))),
            (None, _) => (Op::Delete, vec![]),
        };
        Step {
            table: change.table,
            key: change.key.clone(),
            op,
            set,
            add: vec![],
            expect: vec![],
        }
    });
    Change::new(schema, steps.collect()).expect("the steps have the right form")
}

/// Two tasks exchange their titles, so both titles are taken after the first step.
pub fn swap_titles(rng: &mut Rng, tables: &Tables) -> Option<Vec<Step>> {
    let (a, first) = existing(rng, tables, TASKS)?;
    let (b, second) = existing(rng, tables, TASKS)?;
    let step = |key: &Key, old: &Row, new: &Row| {
        let title = usize::from(TASK_TITLE.0);
        Step {
            table: TASKS,
            key: key.clone(),
            op: Op::Update,
            set: vec![(TASK_TITLE, new[title].clone())],
            add: vec![],
            expect: vec![(TASK_TITLE, old[title].clone())],
        }
    };
    (a != b).then(|| vec![step(a, first, second), step(b, second, first)])
}

/// Delete a row and insert another one with the same key.
fn replace_row(rng: &mut Rng, schema: &Schema, tables: &Tables) -> Option<Vec<Step>> {
    let table = random_table(rng);
    let (key, _) = existing(rng, tables, table)?;
    let delete = Step {
        table,
        key: key.clone(),
        op: Op::Delete,
        set: vec![],
        add: vec![],
        expect: vec![],
    };
    let mut insert = delete.clone();
    insert.op = Op::Insert;
    insert.set = random_row(rng, schema.table(table)?);
    Some(vec![delete, insert])
}

fn random_step(rng: &mut Rng, schema: &Schema, tables: &Tables) -> Step {
    let table_no = random_table(rng);
    let table = schema.table(table_no).expect("one of our tables");
    let known = rng.percent(70).then(|| existing(rng, tables, table_no));
    let key = match known.flatten() {
        Some((key, _)) => key.clone(),
        None => random_key(rng, table),
    };
    let row = tables[&table_no].get(&key);
    let op = match (row, rng.below(100)) {
        (Some(_), 0..75) => Op::Update,
        (Some(_), 75..93) => Op::Delete,
        (Some(_), _) => Op::Insert,
        (None, 0..90) => Op::Insert,
        (None, 90..96) => Op::Update,
        (None, _) => Op::Delete,
    };
    let mut step = Step {
        table: table_no,
        key,
        op,
        set: vec![],
        add: vec![],
        expect: vec![],
    };
    if op == Op::Insert {
        step.set = random_row(rng, table);
        return step;
    }
    for (no, column) in other_columns(table) {
        if rng.percent(20) {
            let current = row.map(|row| row[usize::from(no.0)].clone());
            let value = match current {
                Some(value) if rng.percent(90) => value,
                _ => random_value(rng, column),
            };
            step.expect.push((no, value));
        }
        if op == Op::Delete {
            continue;
        }
        let whole = matches!(
            column.ty,
            ColumnType::Int32 | ColumnType::Int64 | ColumnType::UInt64
        );
        if rng.percent(if whole { 35 } else { 1 }) {
            let amounts = [1, 1, 1, 1, 1, -1, -1, 2, 0, i64::MAX, i64::MIN];
            step.add.push((no, *rng.pick(&amounts)));
        } else if rng.percent(30) {
            step.set.push((no, random_value(rng, column)));
        }
    }
    step
}

fn random_table(rng: &mut Rng) -> TableNo {
    *rng.pick(&[LISTS, TASKS, TASKS, TASKS, TASKS, SAMPLES, SAMPLES])
}

fn existing<'a>(rng: &mut Rng, tables: &'a Tables, table: TableNo) -> Option<(&'a Key, &'a Row)> {
    let rows = &tables[&table];
    if rows.is_empty() {
        return None;
    }
    rows.iter().nth(rng.below(rows.len()))
}

/// The columns that are not part of the key.
fn other_columns(table: &Table) -> impl Iterator<Item = (ColumnNo, &Column)> {
    (0..)
        .map(ColumnNo)
        .zip(&table.columns)
        .filter(|(no, _)| !table.key.contains(no))
}

fn random_row(rng: &mut Rng, table: &Table) -> Vec<(ColumnNo, Value)> {
    let mut row = Vec::new();
    for (no, column) in other_columns(table) {
        // Leaving out a column that must have a value makes the insert fail.
        if !rng.percent(if column.nullable { 20 } else { 1 }) {
            row.push((no, random_value(rng, column)));
        }
    }
    row
}

fn random_key(rng: &mut Rng, table: &Table) -> Key {
    let mut key = Vec::new();
    for no in &table.key {
        let column = table.column(*no).expect("a key column");
        key.push(match column.ty {
            _ if rng.percent(1) => random_value(rng, column),
            ColumnType::UInt64 if column.name == "space" => Value::UInt64(*rng.pick(&[1, 1, 1, 2])),
            ColumnType::UInt64 => Value::UInt64(rng.below(5) as u64),
            _ => Value::Text(rng.pick(&["", "a", "b", "a\0", "\0"]).to_string()),
        });
    }
    Key(key)
}

/// Mostly a value that the column accepts.
pub fn random_value(rng: &mut Rng, column: &Column) -> Value {
    if rng.percent(if column.nullable { 25 } else { 1 }) {
        return Value::Null;
    }
    let ty = match rng.below(100) {
        0 => *rng.pick(&[
            ColumnType::Bool,
            ColumnType::Int32,
            ColumnType::Int64,
            ColumnType::UInt64,
            ColumnType::Float32,
            ColumnType::Float64,
            ColumnType::Timestamp,
            ColumnType::Text { max_bytes: 4 },
            ColumnType::Bytes { max_bytes: 4 },
        ]),
        _ => column.ty,
    };
    match ty {
        ColumnType::Bool => Value::Bool(rng.percent(50)),
        ColumnType::Int32 => Value::Int32(*rng.pick(&[0, 1, -1, i32::MAX, i32::MIN])),
        ColumnType::Int64 => Value::Int64(*rng.pick(&[0, 0, 1, 1, 2, i64::MAX, i64::MIN])),
        ColumnType::UInt64 => Value::UInt64(*rng.pick(&[0, 1, 2, u64::MAX])),
        ColumnType::Float32 => {
            Value::Float32(*rng.pick(&[0.0, -0.0, 1.5, f32::NAN, -f32::NAN, f32::INFINITY]))
        }
        ColumnType::Float64 => {
            Value::Float64(*rng.pick(&[0.0, -0.0, 1.5, f64::NAN, -f64::NAN, f64::INFINITY]))
        }
        ColumnType::Timestamp => Value::Timestamp(*rng.pick(&[0, 1, -1])),
        ColumnType::Text { max_bytes } => Value::Text(match rng.below(100) {
            0..2 => "x".repeat(max_bytes as usize + 1),
            2..4 => "\0".repeat(max_bytes as usize),
            _ => rng
                .pick(&["", "a", "b", "c", "d", "a\0", "\0", "ä"])
                .to_string(),
        }),
        ColumnType::Bytes { max_bytes } => Value::Bytes(match rng.below(100) {
            0..2 => vec![1; max_bytes as usize + 1],
            2..4 => vec![0; max_bytes as usize],
            _ => rng
                .pick(&[&b""[..], &[0], &[0, 0], &[0, 255], &[255]])
                .to_vec(),
        }),
    }
}
