//! What an app is written with.
//!
//! It passes on the [app library](frt_app) with its macros, and the elements for the screen as
//! [`ui`]. `frt new` writes an example.
//!
//! An app contains no code for storage, networks or rights. This crate protects nothing either: a
//! hostile app can leave it out, so the runtime checks everything itself.

mod action;
mod app;
mod connection;
mod database;
#[cfg(feature = "ui")]
mod pane;
#[cfg(feature = "ui")]
mod windows;

pub use action::Action;
pub use app::{App, run};
pub use database::{Database, DatabaseInfo, Running};
pub use frt_app::*;
/// The start of an app: a function that says which panes there are. It becomes `main`.
///
/// ```no_run
/// #[frt::app]
/// fn tasks(app: &mut frt::App) {
///     # _ = app;
///     // app.pane("tasks", screens::tasks::task_list);
/// }
/// ```
pub use frt_app_macros::app;
#[cfg(feature = "ui")]
pub use frt_ui as ui;
#[cfg(feature = "ui")]
pub use pane::{Cx, Live, Pane, PaneRows};

/// A new number for the key of a row. Two devices never choose the same, as far as anybody will
/// notice.
///
/// # Panics
///
/// If the system has no random numbers, which ends every other program too.
pub fn new_id() -> u64 {
    getrandom::u64().expect("the system has no random numbers")
}
