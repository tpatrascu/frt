//! Checks the SQL of an app while the app is compiled, against its `schema.sql`.
//!
//! [`AppSchema::parse`] reads the tables. [`Translated`] gives named parameters their numbers and
//! [binds](Translated::bind) a query, [`split`](split::split) finds the conditions of a live query
//! that the store can check itself, and [`dml::check`] refuses the same statements as the store.
//!
//! This crate protects nothing. A hostile app can leave it out, so the store checks everything
//! itself. Its tests compare both.

pub mod dml;
pub mod error;
pub mod params;
pub mod schema;
pub mod split;

mod parse;
mod sql;
#[cfg(test)]
mod test_schema;

pub use dml::{Dml, DmlKind};
pub use error::{Error, Result};
pub use params::{Param, ParamType, Positional, Translated};
pub use schema::{AppSchema, ColumnDef, Merge, SyncMode, TableDef};
pub use split::{Condition, Extraction, Split, Test};
