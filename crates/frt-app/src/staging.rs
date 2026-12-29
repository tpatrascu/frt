//! What the functions of `schema!` need from a staging area. They know the tables of the app, and
//! the area knows only positions of columns.

use fdb_query::types::Value;

use crate::overlay::change;
use crate::row::Column;
use crate::value::FromColumn;

/// A table of `schema.sql`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TableInfo {
    pub name: &'static str,
    pub columns: &'static [Column],
    /// Positions of the columns of the primary key.
    pub key: &'static [usize],
}

/// The tables of an app, from [`schema!`](crate::schema).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Schema {
    /// Where the file is in the folder of the app.
    pub path: &'static str,
    /// Stands for the database, see [`Numbers::of_program`](crate::Numbers::of_program).
    pub id: &'static str,
    /// The content of the file.
    pub text: &'static str,
    pub tables: &'static [TableInfo],
}

/// The primary key of a table, such as `TaskId`. `schema!` writes it.
pub trait TableKey {
    const TABLE: TableInfo;

    /// A value for each column of the key.
    fn values(&self) -> Vec<Value>;

    /// Says in the program that rows of the table are read by key, see [`marks`](crate::marks).
    #[doc(hidden)]
    fn mark_row();

    /// Says in the program that rows of the table are compared with what was read.
    #[doc(hidden)]
    fn mark_check();
}

/// Collects changes of rows. All positions are those of the columns in the table.
pub trait Staging {
    type Row: SavedRow;
    type Error;

    /// The saved row, with the changes from this area on top. Fails if there is none.
    fn get(&mut self, table: &'static TableInfo, key: Vec<Value>)
    -> Result<Self::Row, Self::Error>;

    fn insert(&mut self, table: &'static TableInfo, row: NewRow) -> Result<(), Self::Error>;

    /// Give some columns new values.
    fn update(
        &mut self,
        table: &'static TableInfo,
        key: Vec<Value>,
        set: NewValues,
    ) -> Result<(), Self::Error>;

    /// Add to a whole number, whatever it is by then.
    fn add(
        &mut self,
        table: &'static TableInfo,
        key: Vec<Value>,
        column: usize,
        amount: i64,
    ) -> Result<(), Self::Error>;

    fn delete(&mut self, table: &'static TableInfo, key: Vec<Value>) -> Result<(), Self::Error>;
}

/// A row that a command has asked for. It notes which columns are read.
pub trait SavedRow {
    fn read(&self, column: usize) -> &Value;
}

/// The value of a column, for the functions of `schema!`.
///
/// # Panics
///
/// If the staging area returns a row of another table.
#[track_caller]
pub fn read<'a, T: FromColumn<'a>>(row: &'a impl SavedRow, column: usize) -> T {
    let value = row.read(column);
    T::from_value(value)
        .unwrap_or_else(|| panic!("column {column} of the saved row has another type: {value:?}"))
}

/// A row to insert. It knows which values the app has given, because the store fills in the others
/// itself, and the app needs no right for them.
#[derive(Debug, Clone, PartialEq)]
pub struct NewRow {
    values: Vec<Value>,
    given: Vec<bool>,
}

impl NewRow {
    /// A row with the default of each column.
    pub fn new(defaults: Vec<Value>) -> Self {
        Self {
            given: vec![false; defaults.len()],
            values: defaults,
        }
    }

    /// A row of which every value is given.
    pub fn complete(values: Vec<Value>) -> Self {
        Self {
            given: vec![true; values.len()],
            values,
        }
    }

    pub fn set(&mut self, column: usize, value: Value) {
        self.values[column] = value;
        self.given[column] = true;
    }

    /// The values of all columns.
    pub fn values(&self) -> &[Value] {
        &self.values
    }

    /// The columns that the app has given a value.
    pub fn given(&self) -> impl Iterator<Item = (usize, &Value)> {
        let values = self.values.iter().enumerate();
        values.filter(|(column, _)| self.given[*column])
    }

    pub(crate) fn is_given(&self, column: usize) -> bool {
        self.given[column]
    }

    /// Change the row after it was inserted.
    pub(crate) fn change(&mut self, set: &[(usize, Value)], add: &[(usize, i64)]) {
        change(set, add, Some, &mut self.values);
    }
}

/// New values for some columns, sorted by their positions.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct NewValues(Vec<(usize, Value)>);

impl NewValues {
    /// The last value for a column counts.
    pub fn set(&mut self, column: usize, value: Value) {
        match self.0.binary_search_by_key(&column, |(column, _)| *column) {
            Ok(place) => self.0[place].1 = value,
            Err(place) => self.0.insert(place, (column, value)),
        }
    }

    pub fn into_vec(self) -> Vec<(usize, Value)> {
        self.0
    }
}

/// A column with whole numbers, which can be added to. `schema!` writes one for each.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Counter(pub usize);
