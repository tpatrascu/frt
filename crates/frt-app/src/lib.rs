//! What an app works with: its queries, their rows, and functions to change the tables.
//!
//! The macros check each query against `schema.sql` while the app is compiled, and write its types.
//! A live query sends [bundles](Bundle), and a [`LiveTable`] applies them. It finds rows by key and
//! by position. The rows stay where they arrived, usually in memory that the store shares with the
//! app, and are only borrowed.
//!
//! This crate protects nothing. A hostile app can leave it out, so the store checks everything
//! itself.

pub mod backend;
pub mod background;
pub mod btree;
pub mod bundle;
pub mod channels;
pub mod command;
pub mod live;
pub mod local;
pub mod marks;
pub mod overlay;
pub mod query;
pub mod remote;
pub mod row;
pub mod rows;
pub mod source;
pub mod stage;
pub mod staging;
#[cfg(feature = "in-process-store")]
pub mod store_backend;
pub mod table;
pub mod value;
pub mod views;
pub mod window;

mod check;
mod chunk;
mod macros;
mod message;

#[cfg(test)]
mod table_tests;
#[cfg(test)]
mod test_rows;
#[cfg(test)]
mod window_tests;

pub use backend::{
    Backend, ChangeBatch, Conflict, ConflictKind, CurrentRow, Previewed, PreviewedRow, Reason,
    Rejected, RowStep, SqlStep, Statement, Step, StoreError, Submitted,
};
pub use background::{Preparation, PreparedUpdate, Worker};
pub use btree::CountedBTree;
pub use bundle::{Batch, BatchId, Bundle, BundleError, Change, ChangeSummary, ChangedRow, Version};
pub use channels::Channels;
pub use command::{
    Command, CommandError, CommandInfo, CommandRunner, DoneWhen, MAX_RETRIES, Result, Saved,
    execute,
};
pub use live::{EndedQuery, LiveBundle, LiveKey, LivePart, LiveQueries, Taken};
pub use local::{DEFAULT_MEMORY_BYTES, LocalViewTable, ViewError, ViewState};
pub use macros::{command, live_query, local_view, queries, query, schema};
pub use marks::Numbers;
pub use overlay::{StageOverlay, StagedRow};
pub use query::{
    Condition, KeyPart, LiveQuery, Query, QueryInfo, QueryKind, SingleQuery, Source, StagedColumns,
    Test, ViewQuery, WindowedQuery,
};
pub use remote::{Connector, NoStore, Remote};
pub use row::{Column, ColumnMask, OrdValue, Row, RowKeyId, ToRowKeyId};
pub use rows::{Rows, read};
pub use source::{SourceReport, ViewSource};
pub use stage::{BUSY_PAUSES, Stage, TrackedRow};
pub use staging::{Counter, NewRow, NewValues, SavedRow, Schema, Staging, TableInfo, TableKey};
pub use table::LiveTable;
pub use value::{FromColumn, Timestamp, ToValue};
pub use views::{Input, LocalViewSet, Report, SourceId, Update, ViewId};
pub use window::{WindowRange, WindowRow, WindowValue, WindowedLiveTable};

/// Only for the code that the macros write.
#[doc(hidden)]
pub mod private {
    pub use arrow_array::{Array, RecordBatch};
    pub use fdb_query::types::{DataType, OrdValue as OrdAny, Value};
    pub use frt_items::{Action, Item, Type};

    pub use crate::check::{has_column, has_key_in};
    pub use crate::marks::refer;
    pub use crate::staging::read;
}
