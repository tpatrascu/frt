//! What the macros write for each query. An app names it, and this library reads the rest.

use arrow_array::RecordBatch;
use fdb_query::local::{LocalQuery, LocalTable};
use fdb_query::types::{ColumnDef, DataType, Value};

use crate::row::{Column, Row};
use crate::window::{WindowRange, WindowRow};

/// A query of the app. The type itself has the parameters, such as `OpenTasks { list }`.
pub trait Query: 'static {
    /// What the app sees of a row. It borrows from the batch.
    type Item<'a>;

    const INFO: QueryInfo;

    /// The batch must have exactly the columns of the query.
    fn item(batch: &RecordBatch, row: usize) -> Self::Item<'_>;

    /// The values of `$1`, `$2` and so on. For a query with `window:`, the last two are missing. See
    /// [`WindowedQuery::values_in`].
    fn values(&self) -> Vec<Value>;
}

/// `live_query!` without `window:`. The store follows it.
pub trait LiveQuery: Query + Row {}

/// `live_query!` with `window:`. The store follows the rows of a range.
pub trait WindowedQuery: Query + WindowRow {
    /// The values of all parameters.
    fn values_in(&self, range: WindowRange<Self::Window>) -> Vec<Value>;
}

/// `query!`. The store runs it once.
pub trait SingleQuery: Query {}

/// `local_view!`. The app computes it from the results of other queries.
pub trait ViewQuery: Query + Row {}

/// What the macros know about a query.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QueryInfo {
    pub name: &'static str,
    pub kind: QueryKind,
    /// With numbers in the places of the parameters.
    pub sql: &'static str,
    /// The types of `$1`, `$2` and so on. For a query with `window:`, the last two are the ends of
    /// the range.
    pub params: &'static [DataType],
    /// Everything that the query names: tables of `schema.sql`, or for a view the results of other
    /// queries.
    pub sources: &'static [Source],
    pub columns: &'static [Column],
    /// Positions of the columns of `key:`. Empty for a query that is not followed.
    pub key: &'static [usize],
    /// Positions of the columns of `order:`.
    pub order: &'static [usize],
    /// Position of the column of `window:`.
    pub window: Option<usize>,
    /// For a list, the conditions that the store takes out, so that it follows many lists at once.
    /// `None` for any other query, which gets a view for each set of values.
    pub conditions: Option<&'static [Condition]>,
    /// How staged changes show in the rows. `None` if they cannot, as in a total or a join. Then only
    /// a view over lists shows them.
    pub staged: Option<StagedColumns>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueryKind {
    /// `live_query!`
    Live,
    /// `query!`
    Single,
    /// `local_view!`
    View,
}

/// A table or the result of a query, as a view names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Source {
    pub name: &'static str,
    pub columns: &'static [Column],
}

/// Where the values of a table are in the rows of a list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StagedColumns {
    pub table: &'static str,
    /// For each column of the query, the position of the column of the table that it contains
    /// unchanged. `None` if it is computed.
    pub columns: &'static [Option<usize>],
    /// Where the values of the primary key of the table are, in its order.
    pub key: &'static [KeyPart],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyPart {
    /// In this column of the query, which is a part of `key:`.
    Column(usize),
    /// In this parameter, because `WHERE` compares both. 0 stands for `$1`.
    Param(usize),
}

/// A condition that compares a column with parameters of the same type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Condition {
    pub column: &'static str,
    pub test: Test,
}

/// Numbers are positions in [`QueryInfo::params`], so 0 stands for `$1`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Test {
    Equals(usize),
    In(&'static [usize]),
    Between(usize, usize),
    Less(usize),
    LessOrEqual(usize),
    Greater(usize),
    GreaterOrEqual(usize),
}

impl QueryInfo {
    /// Its result, for a view that reads it. As in SQL, the name is in lower case.
    pub fn table(&self) -> LocalTable {
        table(&self.name.to_lowercase(), self.columns)
    }

    /// The query for a [`LocalView`](fdb_query::local::LocalView). The macro has checked it, except
    /// that `query!` can have an `ORDER BY` without `LIMIT`, which fails here.
    pub fn bind(&self) -> fdb_query::error::Result<LocalQuery> {
        LocalQuery::new(&self.source_tables(), self.params, self.sql, None)
    }

    /// Everything that the query names.
    pub(crate) fn source_tables(&self) -> Vec<LocalTable> {
        let sources = self.sources.iter();
        sources
            .map(|source| table(source.name, source.columns))
            .collect()
    }
}

fn table(name: &str, columns: &[Column]) -> LocalTable {
    let columns = columns
        .iter()
        .map(|column| ColumnDef::new(column.name, column.data_type, column.nullable));
    LocalTable::new(name, columns.collect())
}
