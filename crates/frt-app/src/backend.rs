//! What the library asks of a store, and what comes back.
//!
//! Positions of columns are those in the table. Only a [`Backend`] knows how the store names things.

use std::fmt;

use fdb_query::types::{DataType, Value};

use crate::bundle::{Batch, Version};
use crate::command::DoneWhen;
use crate::overlay::StagedRow;
use crate::query::QueryInfo;
use crate::staging::TableInfo;

/// The connection to a store. Commands use it on their own thread, so it may wait.
pub trait Backend: Send + Sync {
    /// The saved row with a value for each column, or `None` if there is none. A column that no
    /// command of the app reads can be `NULL` instead.
    fn get(
        &self,
        table: &'static TableInfo,
        key: &[Value],
    ) -> Result<Option<Vec<Value>>, StoreError>;

    /// The rows of a `query!`, in batches that need no release. See [`read`](crate::read()).
    fn query(
        &self,
        query: &QueryInfo,
        values: Vec<Value>,
    ) -> Result<(Version, Vec<Batch>), StoreError> {
        // Those that only stand in for a store in a test often have no rows.
        _ = (query, values);
        Err(StoreError::NotFound)
    }

    /// Save everything or nothing.
    fn submit(&self, batch: &ChangeBatch) -> Result<Submitted, StoreError>;

    /// What [`submit`](Backend::submit) would do now.
    fn preview(&self, batch: &ChangeBatch) -> Result<Previewed, StoreError>;
}

/// Everything from a staging area. Later steps see what the earlier ones have done.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ChangeBatch {
    /// The name of the command, or `""` for an area without one.
    pub command: &'static str,
    pub done_when: DoneWhen,
    pub steps: Vec<Step>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Step {
    Row(RowStep),
    Sql(SqlStep),
}

/// What happens to one row.
#[derive(Debug, Clone, PartialEq)]
pub struct RowStep {
    pub table: &'static TableInfo,
    /// A value for each column of the primary key.
    pub key: Vec<Value>,
    /// An update without any value only checks what is expected. Of a new row, only the values
    /// [that the app has given](crate::NewRow::given) are for the store.
    pub change: StagedRow,
    /// Values that the row must have before this step. Never a column of the key.
    pub expect: Vec<(usize, Value)>,
}

/// One `INSERT`, `UPDATE` or `DELETE` of a command. `#[command]` has checked it.
#[derive(Debug, Clone, PartialEq)]
pub struct SqlStep {
    pub statement: &'static Statement,
    pub values: Vec<Value>,
}

/// A statement as the store gets it when the app is installed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Statement {
    /// With `$1`, `$2` and so on.
    pub sql: &'static str,
    pub params: &'static [DataType],
}

/// What became of a batch.
#[derive(Debug, Clone, PartialEq)]
pub enum Submitted {
    /// Each query with at least this version shows it.
    Saved(Version),
    Conflict(Conflict),
    Rejected(Rejected),
}

/// What a batch would do.
#[derive(Debug, Clone, PartialEq)]
pub enum Previewed {
    Changes(Vec<PreviewedRow>),
    Conflict(Conflict),
    Rejected(Rejected),
}

/// A row before and after a batch, with the columns that the app may read.
#[derive(Debug, Clone, PartialEq)]
pub struct PreviewedRow {
    pub table: String,
    pub key: Vec<Value>,
    pub old: Option<Vec<Value>>,
    pub new: Option<Vec<Value>>,
}

/// Something is not as the batch says. Nothing was saved.
#[derive(Debug, Clone, PartialEq)]
pub struct Conflict {
    pub kind: ConflictKind,
    /// The rows as they are now.
    pub rows: Vec<CurrentRow>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConflictKind {
    /// The row to change does not exist.
    Missing,
    /// The row to insert exists.
    Exists,
    /// The column has another value than the one that the command has read.
    Changed { column: String },
    /// Another row has the same values in these columns, which must be unique together.
    Taken { columns: Vec<String> },
}

#[derive(Debug, Clone, PartialEq)]
pub struct CurrentRow {
    pub table: String,
    pub key: Vec<Value>,
    pub row: Option<Vec<Value>>,
}

/// The batch cannot be saved, whatever the rows are.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rejected {
    pub reason: Reason,
    /// The column that it is about, if it is one.
    pub column: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    /// The app or the person has no right to do this.
    Denied,
    /// The app may not see a table or column, or it does not exist.
    Unknown,
    /// The batch is wrong in itself, for example with rows of two spaces.
    Invalid,
    WrongType,
    TooLong,
    NullNotAllowed,
    /// Adding to `NULL`, or the sum is too large.
    CannotAdd,
    /// Too many rows or bytes. The app can divide the batch.
    TooLarge,
    /// It would have held up everybody else for too long.
    Timeout,
    /// No room is left. Batches that only delete still work.
    Full,
    /// The space takes no changes until it is repaired.
    SpaceStopped,
    /// Nobody knows anymore whether the batch was saved before.
    Forgotten,
}

/// Why a call has no result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StoreError {
    /// The app has no right to do this, or has lost it.
    Denied,
    /// The app was installed without this table, query or statement.
    NotFound,
    /// The call is wrong, or computing its result failed.
    Invalid,
    /// Not now. The same call can work later.
    Busy,
    TooLarge,
    Timeout,
    /// The store has ended. Nobody knows whether a batch was saved.
    Closed,
    /// A problem of the store or the device.
    Internal,
}

impl TableInfo {
    /// The row in the result of the query that reads one by its key. `columns` says where each of
    /// its columns is in the table.
    pub(crate) fn row(
        &self,
        columns: &[usize],
        batches: &[Batch],
    ) -> Result<Option<Vec<Value>>, StoreError> {
        let mut rows = Vec::new();
        for batch in batches {
            let read = batch.rows.append_rows(&mut rows);
            read.map_err(|_| StoreError::Internal)?;
        }
        Ok(rows.pop().map(|values: Vec<Value>| {
            let mut row = vec![Value::Null; self.columns.len()];
            for (&column, value) in columns.iter().zip(values) {
                row[column] = value;
            }
            row
        }))
    }
}

impl fmt::Display for Conflict {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let table = self.rows.first().map_or("", |row| &row.table);
        match &self.kind {
            ConflictKind::Missing => write!(f, "the row in '{table}' is gone"),
            ConflictKind::Exists => write!(f, "the row in '{table}' exists already"),
            ConflictKind::Changed { column } => {
                write!(f, "'{column}' in '{table}' has changed meanwhile")
            }
            ConflictKind::Taken { columns } => {
                let columns = columns.join(", ");
                write!(f, "another row in '{table}' has the same {columns}")
            }
        }
    }
}

impl fmt::Display for Rejected {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let text = match self.reason {
            Reason::Denied => "this is not allowed",
            Reason::Unknown => "a table or column is not known",
            Reason::Invalid => "the change is wrong in itself",
            Reason::WrongType => "a value has the wrong type",
            Reason::TooLong => "a value is too long",
            Reason::NullNotAllowed => "a value is missing",
            Reason::CannotAdd => "the sum is not possible",
            Reason::TooLarge => "too much at once",
            Reason::Timeout => "it takes too long",
            Reason::Full => "no room is left",
            Reason::SpaceStopped => "the space takes no changes until it is repaired",
            Reason::Forgotten => "it is not known whether this was saved before",
        };
        match &self.column {
            Some(column) => write!(f, "{text} ('{column}')"),
            None => f.write_str(text),
        }
    }
}

impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Denied => "the store does not allow this",
            Self::NotFound => "the store does not know this query, table or statement",
            Self::Invalid => "the store could not compute this",
            Self::Busy => "the store is busy",
            Self::TooLarge => "this needs too much memory",
            Self::Timeout => "this takes too long",
            Self::Closed => "the store has ended",
            Self::Internal => "the store has a problem",
        })
    }
}

impl std::error::Error for StoreError {}
