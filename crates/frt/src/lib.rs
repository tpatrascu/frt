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
/// A test with several devices, as an ordinary test of cargo. It needs the crate `frt-test`, which
/// explains what it can do.
///
/// ```ignore
/// #[frt::test]
/// fn both_see_the_task(t: &mut Test) -> frt::Result<()> {
///     let (ana, bob) = t.two_devices("Project X");
///     ana.run(CreateTask { id, title: "Paint".into() })?;
///     t.settle();
///     assert_eq!(bob.table(OpenTasks { space: bob.space })?.len(), 1);
///     Ok(())
/// }
/// ```
///
/// It runs 20 times, and each time after the first one, something else is disturbed: messages come
/// late, connections break, stores end and start again. `runs = 1000` or `FRT_RUNS=1000` tries more. A
/// run that fails tells its story, and how to repeat it.
///
/// `home = bob` lets Bob's device decide the order, instead of the first one. In an app with several
/// databases in `frt.toml`, `database = tasks` says which one the test is about. Without `frt.toml`,
/// `schema = "path"` names another file than `schema.sql`.
pub use frt_app_macros::test;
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
