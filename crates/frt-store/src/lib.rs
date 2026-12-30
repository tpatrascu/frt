//! One database for several apps, each with its own rights and limits.
//!
//! An app is hostile. It gets an [`app::App`], whose sessions run as a user of fdb with the rights
//! from a [`grant::Grant`]. Everything that runs without a user is in [`own`].

pub mod answer;
pub mod app;
pub mod app_schema;
pub mod batch;
pub mod bundle;
pub mod client;
mod copies;
mod deep;
pub mod errors;
mod follow;
pub mod grant;
pub mod housekeeping;
mod inbox;
pub mod index;
pub mod limits;
mod lists;
pub mod live;
mod lives;
mod message;
pub mod outside;
pub mod own;
pub mod proto;
pub mod reader;
mod regions;
pub mod schema;
mod seen;
pub mod serve;
mod shape;
mod source;
mod statement;
pub mod store;
pub mod sync;
mod turns;
mod waiting;
mod writer;

#[cfg(test)]
mod crash_tests;
#[cfg(test)]
mod follow_tests;
#[cfg(test)]
mod housekeeping_tests;
#[cfg(test)]
mod live_limit_tests;
#[cfg(test)]
mod live_tests;
#[cfg(test)]
mod query_tests;
#[cfg(test)]
mod reopen_tests;
#[cfg(test)]
mod rights_tests;
#[cfg(test)]
mod serve_tests;
#[cfg(test)]
mod statement_tests;
#[cfg(test)]
mod test_store;
#[cfg(test)]
mod write_tests;
