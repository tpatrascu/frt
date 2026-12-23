//! What the rules need from a database.

use crate::errors::Result;
use crate::schema::{IndexNo, TableNo};
use crate::value::{Key, Row, Value};

/// One row before and after something. It was inserted if `old` is missing, and deleted if `new`
/// is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RowChange {
    pub table: TableNo,
    pub key: Key,
    pub old: Option<Row>,
    pub new: Option<Row>,
}

/// An open transaction. Outbox, log and numbers are added together with their tables.
pub trait Tx {
    fn get(&self, table: TableNo, key: &Key) -> Result<Option<Row>>;

    /// The key of the visible row that has these values in a unique index. None of them is `NULL`.
    fn unique_owner(&self, index: IndexNo, values: &[Value]) -> Result<Option<Key>>;

    /// Write each row at most once, everything or nothing. A row that is not as `old` says is a
    /// mistake in our code.
    fn write(&mut self, difference: &[RowChange]) -> Result<()>;
}
