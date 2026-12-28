//! A list of tasks for several people.

pub mod commands;
pub mod queries;
pub mod screens;

/// The tables of `schema.sql`, with functions to change them.
pub mod schema {
    frt::schema!("schema.sql");
}
