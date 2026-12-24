//! The shared tables: columns, types, lengths and unique columns.
//!
//! A schema is the same on all devices of a space, so everything that decides about a change is in
//! here. The indexes that apps add on a single device are not.

use std::fmt;

use crate::value::{Key, Row, Value};

/// The most bytes that fdb accepts for one entry of an index at a page size of 16 KiB, including
/// the row ID. Smaller pages allow less, so the store does not open databases that have them.
pub const MAX_INDEX_ENTRY_BYTES: usize = 4_064;

/// The most bytes that the rows of one change may have together, before and after each step.
///
/// A short change can touch many long rows, and every device must have all of them in memory at
/// once, about eight times. Without a limit, one change could stop the space on all devices.
pub const MAX_CHANGE_ROW_BYTES: usize = 32_000_000;
/// The row ID at the end of each entry of an index.
const ROW_ID_BYTES: usize = 8;
/// The column that every key and every unique index begins with.
const SPACE: &str = "space";

/// Position of a table in the schema.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct TableNo(pub u16);

/// Position of a column in its table.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct ColumnNo(pub u16);

/// Position of a unique index in the schema.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct IndexNo(pub u16);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColumnType {
    Bool,
    Int32,
    Int64,
    UInt64,
    Float32,
    Float64,
    Timestamp,
    /// Lengths are in bytes, since fdb limits the bytes of a key.
    Text {
        max_bytes: u32,
    },
    Bytes {
        max_bytes: u32,
    },
}

impl ColumnType {
    /// The most bytes that a value of this type takes in an index of fdb.
    fn max_index_bytes(self) -> usize {
        // One byte in front says whether the value is `NULL`.
        1 + match self {
            ColumnType::Bool => 1,
            ColumnType::Int32 | ColumnType::Float32 => 4,
            ColumnType::Int64
            | ColumnType::UInt64
            | ColumnType::Float64
            | ColumnType::Timestamp => 8,
            // A zero byte becomes two, and two bytes mark the end.
            ColumnType::Text { max_bytes } | ColumnType::Bytes { max_bytes } => {
                2 * max_bytes as usize + 2
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Column {
    pub name: String,
    pub ty: ColumnType,
    pub nullable: bool,
    /// Whether the column can be in an index, including those that an app adds on one device.
    pub indexable: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Table {
    pub name: String,
    pub columns: Vec<Column>,
    pub key: Vec<ColumnNo>,
}

impl Table {
    pub fn column(&self, no: ColumnNo) -> Option<&Column> {
        self.columns.get(usize::from(no.0))
    }

    pub fn key_of(&self, row: &Row) -> Key {
        Key(values_of(row, &self.key))
    }
}

/// Columns whose values, taken together, belong to at most one row. As in fdb, this does not hold
/// for rows with a `NULL` in one of these columns.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UniqueIndex {
    pub name: String,
    pub table: TableNo,
    pub columns: Vec<ColumnNo>,
}

impl UniqueIndex {
    /// The values that no other row may have. `None` if one of them is `NULL`.
    pub fn values_of(&self, row: &Row) -> Option<Vec<Value>> {
        let values = values_of(row, &self.columns);
        (!values.iter().any(Value::is_null)).then_some(values)
    }
}

fn values_of(row: &Row, columns: &[ColumnNo]) -> Vec<Value> {
    columns
        .iter()
        .map(|column| row[usize::from(column.0)].clone())
        .collect()
}

/// Tables and unique indexes that were checked together. The key of a table is not in the list of
/// unique indexes.
///
/// All devices of a space must have the same one, since it decides whether a change applies.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Schema {
    tables: Vec<Table>,
    unique: Vec<UniqueIndex>,
    row_limit: usize,
}

/// Why tables cannot be shared.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SchemaError(pub String);

impl fmt::Display for SchemaError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for SchemaError {}

impl Schema {
    pub fn new(tables: Vec<Table>, unique: Vec<UniqueIndex>) -> Result<Self, SchemaError> {
        let too_many = tables.len() > usize::from(u16::MAX)
            || unique.len() > usize::from(u16::MAX)
            || (tables.iter()).any(|table| table.columns.len() > usize::from(u16::MAX));
        if too_many {
            return Err(SchemaError("too many tables, columns or indexes".into()));
        }
        for table in &tables {
            check_index_columns(table, "the key", &table.key)?;
            for &no in &table.key {
                if table.column(no).is_some_and(|column| column.nullable) {
                    return Err(SchemaError(format!(
                        "a key column of table '{}' can be NULL",
                        table.name
                    )));
                }
            }
            // Any combination of these columns fits into an index if all of them together do.
            // So no text is accepted on one device and refused on another with more indexes.
            let bytes = ROW_ID_BYTES
                + (table.columns.iter())
                    .filter(|column| column.indexable)
                    .map(|column| column.ty.max_index_bytes())
                    .sum::<usize>();
            if bytes > MAX_INDEX_ENTRY_BYTES {
                return Err(SchemaError(format!(
                    "the indexable columns of table '{}' can take {bytes} bytes, more than \
                     {MAX_INDEX_ENTRY_BYTES}",
                    table.name
                )));
            }
        }
        for index in &unique {
            let table = tables.get(usize::from(index.table.0)).ok_or_else(|| {
                SchemaError(format!("index '{}' is on an unknown table", index.name))
            })?;
            check_index_columns(table, &format!("index '{}'", index.name), &index.columns)?;
        }
        Ok(Self {
            tables,
            unique,
            row_limit: MAX_CHANGE_ROW_BYTES,
        })
    }

    /// Another limit than [`MAX_CHANGE_ROW_BYTES`]. For tests, which reach it with short rows.
    pub fn with_row_limit(self, row_limit: usize) -> Self {
        Self { row_limit, ..self }
    }

    pub fn row_limit(&self) -> usize {
        self.row_limit
    }

    pub fn table(&self, no: TableNo) -> Option<&Table> {
        self.tables.get(usize::from(no.0))
    }

    pub fn tables(&self) -> impl Iterator<Item = (TableNo, &Table)> {
        (0..).map(TableNo).zip(&self.tables)
    }

    pub fn index(&self, no: IndexNo) -> Option<&UniqueIndex> {
        self.unique.get(usize::from(no.0))
    }

    pub fn unique(&self) -> impl Iterator<Item = (IndexNo, &UniqueIndex)> {
        (0..).map(IndexNo).zip(&self.unique)
    }

    pub fn unique_of(&self, table: TableNo) -> impl Iterator<Item = (IndexNo, &UniqueIndex)> {
        self.unique().filter(move |(_, index)| index.table == table)
    }
}

/// Check the columns of a key or a unique index of `table`.
fn check_index_columns(table: &Table, what: &str, columns: &[ColumnNo]) -> Result<(), SchemaError> {
    let error = |text: &str| {
        Err(SchemaError(format!(
            "{what} of table '{}' {text}",
            table.name
        )))
    };
    // Otherwise a row that only one member can see could decide about a shared change.
    let first = columns.first().and_then(|&no| table.column(no));
    let is_space = |column: &Column| {
        column.name == SPACE && column.ty == ColumnType::UInt64 && !column.nullable
    };
    if !first.is_some_and(is_space) {
        return error("does not begin with the column 'space', a UInt64 that is NOT NULL");
    }
    for (position, no) in columns.iter().enumerate() {
        match table.column(*no) {
            None => return error("has an unknown column"),
            Some(column) if !column.indexable => {
                return error("has a column that cannot be in an index");
            }
            Some(_) if columns[..position].contains(no) => return error("has a column twice"),
            Some(_) => {}
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn column(name: &str, ty: ColumnType) -> Column {
        Column {
            name: name.into(),
            ty,
            nullable: false,
            indexable: true,
        }
    }

    fn table(columns: Vec<Column>, key: &[u16]) -> Table {
        Table {
            name: "t".into(),
            columns,
            key: key.iter().copied().map(ColumnNo).collect(),
        }
    }

    fn unique(columns: &[u16]) -> UniqueIndex {
        UniqueIndex {
            name: "u".into(),
            table: TableNo(0),
            columns: columns.iter().copied().map(ColumnNo).collect(),
        }
    }

    fn text(max_bytes: u32) -> Column {
        column("text", ColumnType::Text { max_bytes })
    }

    fn space() -> Column {
        column("space", ColumnType::UInt64)
    }

    #[test]
    fn indexable_columns_fit_into_an_index_together() {
        // 8 for the row ID, 9 for the space, 3 for the text besides its content.
        let longest = (4_064 - 8 - 9 - 3) / 2;
        assert!(Schema::new(vec![table(vec![space(), text(longest)], &[0])], vec![]).is_ok());
        let long = vec![space(), text(longest + 1)];
        assert!(Schema::new(vec![table(long, &[0])], vec![]).is_err());

        let two = vec![space(), text(longest / 2), text(longest / 2)];
        assert!(Schema::new(vec![table(two, &[0])], vec![]).is_err());

        let mut free = text(1_000_000);
        free.indexable = false;
        let tables = vec![table(vec![space(), free], &[0])];
        assert!(Schema::new(tables.clone(), vec![]).is_ok());
        assert!(Schema::new(tables, vec![unique(&[0, 1])]).is_err());
    }

    #[test]
    fn keys_and_unique_indexes_begin_with_the_space() {
        let columns = vec![space(), column("id", ColumnType::Int64)];
        let good = || vec![table(columns.clone(), &[0, 1])];
        assert!(Schema::new(good(), vec![unique(&[0, 1])]).is_ok());
        assert!(Schema::new(good(), vec![unique(&[1])]).is_err());
        assert!(Schema::new(good(), vec![unique(&[])]).is_err());
        assert!(Schema::new(vec![table(columns.clone(), &[1, 0])], vec![]).is_err());
        assert!(Schema::new(vec![table(columns.clone(), &[])], vec![]).is_err());
    }

    #[test]
    fn wrong_columns_are_refused() {
        let mut columns = vec![space(), column("id", ColumnType::Int64)];
        let good = vec![table(columns.clone(), &[0, 1])];
        assert!(Schema::new(good.clone(), vec![unique(&[0, 2])]).is_err());
        assert!(Schema::new(good.clone(), vec![unique(&[0, 1, 1])]).is_err());
        let mut elsewhere = unique(&[0]);
        elsewhere.table = TableNo(1);
        assert!(Schema::new(good, vec![elsewhere]).is_err());

        columns[1].nullable = true;
        assert!(Schema::new(vec![table(columns.clone(), &[0, 1])], vec![]).is_err());
        assert!(Schema::new(vec![table(columns, &[0])], vec![unique(&[0, 1])]).is_ok());
    }
}
