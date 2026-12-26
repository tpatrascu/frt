//! What an app works with. So far, these are the rows of its queries.
//!
//! A live query sends [bundles](Bundle), and a [`LiveTable`] applies them. It finds rows by key and
//! by position. The rows stay where they arrived, usually in memory that the store shares with the
//! app, and are only borrowed.
//!
//! This crate protects nothing. A hostile app can leave it out, so the store checks everything
//! itself.

pub mod background;
pub mod btree;
pub mod bundle;
pub mod row;
pub mod table;
pub mod window;

mod chunk;

#[cfg(test)]
mod table_tests;
#[cfg(test)]
mod test_rows;
#[cfg(test)]
mod window_tests;

pub use background::{Preparation, PreparedUpdate, Worker};
pub use btree::CountedBTree;
pub use bundle::{Batch, BatchId, Bundle, BundleError, Change, ChangeSummary, ChangedRow, Version};
pub use row::{Column, ColumnMask, OrdValue, Row};
pub use table::LiveTable;
pub use window::{WindowRange, WindowRow, WindowValue, WindowedLiveTable};
