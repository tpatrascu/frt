//! One database for several apps, each with its own rights and limits.
//!
//! An app is hostile. It gets an [`app::App`], whose sessions run as a user of fdb with the rights
//! from a [`grant::Grant`]. Everything that runs without a user is in [`own`].

pub mod answer;
pub mod app;
pub mod batch;
mod deep;
pub mod errors;
pub mod grant;
pub mod housekeeping;
pub mod index;
pub mod limits;
pub mod own;
pub mod reader;
pub mod schema;
mod seen;
mod statement;
pub mod store;
mod turns;
mod writer;

#[cfg(test)]
mod crash_tests;
#[cfg(test)]
mod housekeeping_tests;
#[cfg(test)]
mod query_tests;
#[cfg(test)]
mod reopen_tests;
#[cfg(test)]
mod rights_tests;
#[cfg(test)]
mod statement_tests;
#[cfg(test)]
mod test_store;
#[cfg(test)]
mod write_tests;
