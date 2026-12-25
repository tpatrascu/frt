//! A simple version of the rules to compare with.
//!
//! It shares only the types with `frt_sync::apply` and is slow and obvious on purpose: each change
//! works on a copy of all tables, and unique values are found by comparing every row with every
//! other one. Do not use helpers of the library here, because both would then share a mistake.

use std::collections::BTreeMap;

use frt_sync::apply::{Problem, Reason};
use frt_sync::change::{Change, Op, Step};
use frt_sync::schema::{ColumnNo, ColumnType, IndexNo, Schema, Table, TableNo};
use frt_sync::value::{Key, Row, Value};

pub type Tables = BTreeMap<TableNo, BTreeMap<Key, Row>>;

#[derive(Debug, Clone)]
pub struct Reference<'a> {
    schema: &'a Schema,
    tables: Tables,
}

impl<'a> Reference<'a> {
    pub fn new(schema: &'a Schema) -> Self {
        Self {
            schema,
            tables: schema
                .tables()
                .map(|(no, _)| (no, BTreeMap::new()))
                .collect(),
        }
    }

    /// Go on from these rows.
    pub fn with_rows(schema: &'a Schema, tables: Tables) -> Self {
        Self { schema, tables }
    }

    pub fn schema(&self) -> &'a Schema {
        self.schema
    }

    pub fn tables(&self) -> &Tables {
        &self.tables
    }

    /// Apply the next change of the log, or say why it does not apply.
    pub fn apply(&mut self, change: &Change) -> Result<(), Reason> {
        let mut tables = self.tables.clone();
        let mut sizes = Vec::new();
        for (number, step) in change.steps().iter().enumerate() {
            let table = self.schema.table(step.table).unwrap();
            let rows = tables.get_mut(&step.table).unwrap();
            sizes.push(size(rows.get(&step.key)));
            apply_step(table, rows, step).map_err(|problem| Reason::Step {
                step: number,
                problem,
            })?;
            sizes.push(size(rows.get(&step.key)));
            if number >= 1 && sizes.iter().sum::<usize>() > self.schema.row_limit() {
                return Err(Reason::RowsTooLarge { step: number });
            }
        }
        if let Some(index) = duplicate(self.schema, &tables) {
            return Err(Reason::UniqueTaken(index));
        }
        self.tables = tables;
        Ok(())
    }
}

/// Eight bytes for each value, and whatever a text or bytes contain.
fn size(row: Option<&Row>) -> usize {
    let mut size = 0;
    for value in row.into_iter().flatten() {
        size += 8;
        if let Value::Text(text) = value {
            size += text.len();
        }
        if let Value::Bytes(bytes) = value {
            size += bytes.len();
        }
    }
    size
}

fn apply_step(table: &Table, rows: &mut BTreeMap<Key, Row>, step: &Step) -> Result<(), Problem> {
    for (position, column) in table.key.iter().enumerate() {
        fits(table, *column, &step.key.0[position])?;
    }
    if step.op == Op::Insert {
        if rows.contains_key(&step.key) {
            return Err(Problem::RowExists);
        }
        let mut row = Vec::new();
        for number in 0..table.columns.len() {
            let column = ColumnNo(number as u16);
            let mut value = Value::Null;
            if let Some(position) = table.key.iter().position(|key| *key == column) {
                value = step.key.0[position].clone();
            }
            for (set, new) in &step.set {
                if *set == column {
                    value = new.clone();
                }
            }
            fits(table, column, &value)?;
            row.push(value);
        }
        rows.insert(step.key.clone(), row);
        return Ok(());
    }

    let Some(row) = rows.get_mut(&step.key) else {
        return Err(Problem::RowMissing);
    };
    for (column, expected) in &step.expect {
        if !same(&row[column.0 as usize], expected) {
            return Err(Problem::NotExpected(*column));
        }
    }
    if step.op == Op::Delete {
        rows.remove(&step.key);
        return Ok(());
    }
    for (column, value) in &step.set {
        fits(table, *column, value)?;
        row[column.0 as usize] = value.clone();
    }
    for (column, amount) in &step.add {
        let (smallest, largest) = match table.columns[column.0 as usize].ty {
            ColumnType::Int32 => (i128::from(i32::MIN), i128::from(i32::MAX)),
            ColumnType::Int64 => (i128::from(i64::MIN), i128::from(i64::MAX)),
            ColumnType::UInt64 => (0, i128::from(u64::MAX)),
            _ => return Err(Problem::WrongType(*column)),
        };
        // Nothing overflows here.
        let sum = i128::from(*amount)
            + match row[column.0 as usize] {
                Value::Int32(value) => i128::from(value),
                Value::Int64(value) => i128::from(value),
                Value::UInt64(value) => i128::from(value),
                _ => return Err(Problem::AddToNull(*column)),
            };
        if sum < smallest || sum > largest {
            return Err(Problem::AddOverflow(*column));
        }
        row[column.0 as usize] = match table.columns[column.0 as usize].ty {
            ColumnType::Int32 => Value::Int32(sum as i32),
            ColumnType::Int64 => Value::Int64(sum as i64),
            _ => Value::UInt64(sum as u64),
        };
    }
    Ok(())
}

fn fits(table: &Table, no: ColumnNo, value: &Value) -> Result<(), Problem> {
    let column = &table.columns[no.0 as usize];
    if matches!(value, Value::Null) {
        if column.nullable {
            return Ok(());
        }
        return Err(Problem::NullNotAllowed(no));
    }
    let right_type = match column.ty {
        ColumnType::Bool => matches!(value, Value::Bool(_)),
        ColumnType::Int32 => matches!(value, Value::Int32(_)),
        ColumnType::Int64 => matches!(value, Value::Int64(_)),
        ColumnType::UInt64 => matches!(value, Value::UInt64(_)),
        ColumnType::Float32 => matches!(value, Value::Float32(_)),
        ColumnType::Float64 => matches!(value, Value::Float64(_)),
        ColumnType::Timestamp => matches!(value, Value::Timestamp(_)),
        ColumnType::Text { .. } => matches!(value, Value::Text(_)),
        ColumnType::Bytes { .. } => matches!(value, Value::Bytes(_)),
    };
    if !right_type {
        return Err(Problem::WrongType(no));
    }
    let (length, longest) = match (value, column.ty) {
        (Value::Text(text), ColumnType::Text { max_bytes }) => (text.len(), max_bytes),
        (Value::Bytes(bytes), ColumnType::Bytes { max_bytes }) => (bytes.len(), max_bytes),
        _ => (0, 0),
    };
    if length > longest as usize {
        return Err(Problem::TooLong(no));
    }
    Ok(())
}

/// Whether two values have the same type and content, floats bit by bit. `Value` compares itself in
/// another way.
fn same(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Null, Value::Null) => true,
        (Value::Bool(a), Value::Bool(b)) => a == b,
        (Value::Int32(a), Value::Int32(b)) => a == b,
        (Value::Int64(a), Value::Int64(b)) => a == b,
        (Value::UInt64(a), Value::UInt64(b)) => a == b,
        (Value::Float32(a), Value::Float32(b)) => a.to_bits() == b.to_bits(),
        (Value::Float64(a), Value::Float64(b)) => a.to_bits() == b.to_bits(),
        (Value::Timestamp(a), Value::Timestamp(b)) => a == b,
        (Value::Text(a), Value::Text(b)) => a == b,
        (Value::Bytes(a), Value::Bytes(b)) => a == b,
        _ => false,
    }
}

/// The first unique index in which two rows have the same values.
fn duplicate(schema: &Schema, tables: &Tables) -> Option<IndexNo> {
    for (no, index) in schema.unique() {
        let rows: Vec<&Row> = tables[&index.table].values().collect();
        for (position, a) in rows.iter().enumerate() {
            for b in &rows[position + 1..] {
                let equal = index.columns.iter().all(|column| {
                    let (a, b) = (&a[column.0 as usize], &b[column.0 as usize]);
                    !matches!(a, Value::Null) && same(a, b)
                });
                if equal {
                    return Some(no);
                }
            }
        }
    }
    None
}
