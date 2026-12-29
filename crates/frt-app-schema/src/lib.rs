//! Checks the SQL of an app while the app is compiled, against its `schema.sql`.
//!
//! [`AppSchema::parse`] reads the tables. [`Translated`] gives named parameters their numbers and
//! [binds](Translated::bind) a query, [`split`](split::split) finds out how the store follows a live
//! query, and [`dml::check`] refuses the same statements as the store. [`query`](mod@query) checks names
//! and types and adds the range of a `window:`, [`key::check`] refuses a key that is not unique, and
//! [`staged`](staged::staged) finds out which rows show changes before they are committed.
//!
//! [`needs()`] finds out which rights an app needs, from the [items](frt_items) in its program.
//!
//! This crate protects nothing. A hostile app can leave it out, so the store checks everything
//! itself. The store uses [`split`](split::split) too, and its tests compare the other checks.

pub mod dml;
pub mod error;
pub mod key;
pub mod needs;
pub mod params;
pub mod query;
pub mod schema;
pub mod split;
pub mod staged;
pub mod used;

mod parse;
mod scope;
mod sql;
#[cfg(test)]
mod test_schema;

pub use dml::{Dml, DmlKind};
pub use error::{Error, Result};
pub use key::Uniqueness;
pub use needs::{Needs, Right, TableNeeds, Unfit, needs};
pub use params::{Param, ParamType, Positional, Translated};
pub use query::{Rows, Source};
pub use schema::{AppSchema, ColumnDef, Merge, SyncMode, TableDef, schema_id};
pub use split::{Condition, Extraction, Followed, Split, Test};
pub use staged::{KeyPart, Staged};
