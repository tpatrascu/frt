//! What an app works with: its queries, their rows, and functions to change the tables.
//!
//! The macros check each query against `schema.sql` while the app is compiled, and write its types.
//! A live query sends [bundles](Bundle), and a [`LiveTable`] applies them. It finds rows by key and
//! by position. The rows stay where they arrived, usually in memory that the store shares with the
//! app, and are only borrowed.
//!
//! This crate protects nothing. A hostile app can leave it out, so the store checks everything
//! itself.

pub mod background;
pub mod btree;
pub mod bundle;
pub mod local;
pub mod overlay;
pub mod query;
pub mod row;
pub mod source;
pub mod staging;
pub mod table;
pub mod value;
pub mod views;
pub mod window;

mod check;
mod chunk;
mod macros;

#[cfg(test)]
mod table_tests;
#[cfg(test)]
mod test_rows;
#[cfg(test)]
mod window_tests;

pub use background::{Preparation, PreparedUpdate, Worker};
pub use btree::CountedBTree;
pub use bundle::{Batch, BatchId, Bundle, BundleError, Change, ChangeSummary, ChangedRow, Version};
pub use local::{DEFAULT_MEMORY_BYTES, LocalViewTable, ViewError, ViewState};
pub use macros::{live_query, local_view, queries, query, schema};
pub use overlay::{StageOverlay, StagedRow};
pub use query::{
    Condition, KeyPart, LiveQuery, Query, QueryInfo, QueryKind, SingleQuery, Source, StagedColumns,
    Test, ViewQuery, WindowedQuery,
};
pub use row::{Column, ColumnMask, OrdValue, Row};
pub use source::{SourceReport, ViewSource};
pub use staging::{Counter, NewValues, SavedRow, Staging, TableInfo, TableKey};
pub use table::LiveTable;
pub use value::{FromColumn, Timestamp, ToValue};
pub use views::{Input, LocalViewSet, Report, SourceId, Update, ViewId};
pub use window::{WindowRange, WindowRow, WindowValue, WindowedLiveTable};

/// Only for the code that the macros write.
#[doc(hidden)]
pub mod private {
    pub use arrow_array::{Array, RecordBatch};
    pub use fdb_query::types::{DataType, Value};

    pub use crate::check::{has_column, has_key_in};
    pub use crate::staging::read;
}
