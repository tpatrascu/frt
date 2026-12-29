//! The macros with their documentation. Its examples are tested here, where the library exists.

/// Types for the tables of a `schema.sql`, with functions to change them.
///
/// The path starts at the folder with `Cargo.toml`. For a table `tasks`, there are:
///
/// - `TaskId`, the primary key, which can also be a parameter of a query,
/// - `NewTask`, a row to insert. `NewTask::new` asks only for columns without a default, and a
///   function for each other column sets it,
/// - `tasks()` in the trait `Tables`, with `get`, `insert`, `update`, `add` and `delete`. Whoever
///   changes rows needs this trait in scope.
///
/// ```
/// mod schema {
///     frt_app::schema!("tests/schema.sql");
/// }
/// use schema::{NewTask, Tables, TaskId};
///
/// fn copy_task<S: frt_app::Staging>(tx: &mut S, id: TaskId, copy: u64) -> Result<(), S::Error> {
///     let task = tx.tasks().get(id)?;
///     tx.tasks().insert(NewTask::new(id.space, copy, task.title()).list(task.list()))?;
///     tx.tasks().update(id, |t| t.done(true))?;
///     tx.tasks().add(id, |t| t.votes(), 1)
/// }
/// ```
///
/// **These functions are also what the app asks for.** `frt build` finds the ones that the app can
/// reach, and needs the right to read `list` and `title` here, but not `due`.
///
/// A key cannot be changed:
///
/// ```compile_fail,E0599
/// # mod schema { frt_app::schema!("tests/schema.sql"); }
/// # use schema::{Tables, TaskId};
/// fn move_task<S: frt_app::Staging>(tx: &mut S, id: TaskId) -> Result<(), S::Error> {
///     tx.tasks().update(id, |t| t.space(5))
/// }
/// ```
pub use frt_app_macros::schema;

/// A query that the store follows.
///
/// ```
/// # mod schema { frt_app::schema!("tests/schema.sql"); }
/// use schema::ListId;
///
/// frt_app::live_query! {
///     #![schema = "tests/schema.sql"] // only if it is not next to Cargo.toml
///     OpenTasks(list: ListId) -> TaskRow { key: (space, id), order: pos }
///     = "SELECT space, id, title, due, pos FROM tasks
///        WHERE space = $list.space AND list = $list.id AND NOT done"
/// }
///
/// fn first_title(tasks: &frt_app::LiveTable<OpenTasks>) -> Option<&str> {
///     tasks.at(0).map(|task| task.title())
/// }
/// ```
///
/// It makes these types:
///
/// - `OpenTasks` with the parameters. `LiveTable<OpenTasks>` has the rows,
/// - `TaskRow` with a function for each column. A column that can be `NULL` returns an `Option`,
/// - `OpenTasksKey` with the columns of `key:`.
///
/// **Parameters** can be `bool`, `i32`, `i64`, `u64`, `f32`, `f64`, `String`, `Vec<u8>` and
/// `Timestamp`, each also as `Option`, and the keys of tables that [`schema!`](crate::schema)
/// makes.
///
/// **`key:`** finds a row again after a change. It must be unique, as far as `schema.sql` shows it.
/// Columns that `WHERE` compares with one parameter can be left out, such as `space` above. If a join
/// has two rows with the same key, the query ends with an error. A total has only one row, so it can
/// have `key: ()`.
///
/// **`order:`** sorts the rows in the app. `NULL` comes last. `ORDER BY` in the SQL needs a `LIMIT`.
///
/// **`window:`** names a column for long lists, of which only a part is loaded. A query over a table
/// that is `large` in `schema.sql` needs it, unless it has a `LIMIT` or is a total:
///
/// ```
/// frt_app::live_query! {
///     #![schema = "tests/schema.sql"]
///     AllEvents() -> EventRow { key: (space, id), order: at, window: at }
///     = "SELECT space, id, at, what FROM events"
/// }
///
/// type Events = frt_app::WindowedLiveTable<AllEvents>;
/// ```
///
/// `SELECT *` is not possible, because the app has to ask for the right to read each column.
///
/// Everything else does not compile:
///
/// ```compile_fail
/// frt_app::live_query! {
///     #![schema = "tests/schema.sql"]
///     AllTasks() -> TaskRow { key: id }
///     = "SELECT space, id, title FROM tasks"
/// }
/// ```
pub use frt_app_macros::live_query;

/// A query that runs once, for example for an export. It has no options, and its SQL can sort without
/// `LIMIT`.
///
/// ```
/// frt_app::query! {
///     #![schema = "tests/schema.sql"]
///     Export(space: u64) -> ExportRow
///     = "SELECT title, done FROM tasks WHERE space = $space ORDER BY title"
/// }
/// ```
pub use frt_app_macros::query;

/// A query that the app computes itself, from the results of its live queries.
///
/// In [`queries!`](crate::queries), it can read all queries before it. Elsewhere, it has to say what
/// it knows about them, and the compiler compares that:
///
/// ```
/// mod queries {
///     frt_app::live_query! {
///         #![schema = "tests/schema.sql"]
///         OpenTasks(space: u64) -> TaskRow { key: id, order: pos }
///         = "SELECT id, title, pos FROM tasks WHERE space = $space AND NOT done"
///     }
/// }
///
/// frt_app::local_view! {
///     #![schema = "tests/schema.sql"]
///     Found(text: String) from queries::OpenTasks(id: u64, title: String, pos: f64)
///     -> FoundRow { key: id, order: pos }
///     = "SELECT id, title, pos FROM OpenTasks WHERE title ILIKE '%' || $text || '%'"
/// }
/// ```
///
/// Everything else is as in [`live_query!`](crate::live_query), but there is no `window:`. It cannot
/// read a table of `schema.sql`, because the app does not have the rows. A
/// [`LocalViewSet`](crate::LocalViewSet) computes the view.
pub use frt_app_macros::local_view;

/// All queries of an app. A `local_view!` can read the results of all queries before it.
///
/// ```
/// # mod schema { frt_app::schema!("tests/schema.sql"); }
/// use schema::ListId;
///
/// frt_app::queries! {
///     #![schema = "tests/schema.sql"]
///
///     live_query! {
///         OpenTasks(list: ListId) -> TaskRow { key: (space, id), order: pos }
///         = "SELECT space, id, title, pos FROM tasks
///            WHERE space = $list.space AND list = $list.id AND NOT done"
///     }
///
///     local_view! {
///         Found(text: String) -> FoundRow { key: (space, id), order: pos }
///         = "SELECT space, id, title, pos FROM OpenTasks WHERE title ILIKE '%' || $text || '%'"
///     }
///
///     local_view! {
///         FoundCount() -> FoundCountRow { key: () } = "SELECT count(*) AS n FROM Found"
///     }
/// }
/// ```
pub use frt_app_macros::queries;

/// A command: a function that collects the changes for one action of the user. They are saved
/// together, or not at all.
///
/// ```
/// # mod schema { frt_app::schema!("tests/schema.sql"); }
/// use frt_app::{Command, DoneWhen, Stage, command, ensure};
/// use schema::{Tables, TaskId};
///
/// #[command(done_when = Confirmed, retry, schema = "tests/schema.sql")]
/// fn postpone(tx: &mut Stage, id: TaskId, days: i64) -> frt_app::Result<()> {
///     let task = tx.tasks().get(id)?;
///     ensure!(!task.done(), "'{}' is done", task.title());
///     tx.tasks().add(id, |t| t.votes(), -1)?;
///     tx.sql("UPDATE tasks SET pos = pos + $days WHERE space = $id.space AND id = $id.id")
/// }
///
/// let command = Postpone { id: TaskId { space: 1, id: 2 }, days: 3 };
/// assert_eq!(Postpone::INFO.done_when, DoneWhen::Confirmed);
/// # _ = command;
/// ```
///
/// **The type** `Postpone` has the data. A [`CommandRunner`](crate::CommandRunner) runs it.
///
/// **What the function reads becomes a condition** for the rows that it changes, see
/// [`Stage`](crate::Stage). If somebody else was faster, the command fails with a conflict.
///
/// | Option | Meaning |
/// | --- | --- |
/// | `done_when = Confirmed` | When the user sees it as done, see [`DoneWhen`](crate::DoneWhen). Without it, once it is saved |
/// | `retry` | After a conflict, the function runs again with the new values, at most three times. So it must check everything that matters, and do nothing outside of `tx` |
/// | `schema = "path"` | Where `schema.sql` is, if not next to `Cargo.toml` |
///
/// **`tx.sql("...")`** adds one `INSERT`, `UPDATE` or `DELETE`, which is checked while the app is
/// compiled. It can name the parameters of the command, such as `$days` and `$id.space`, or have a
/// `?` for each value: `tx.sql("... VALUES (?, ?)", (id.space, days))`. The macro must see the type
/// of each value, so that is a parameter, `let value: i64 = ...` or `value as i64`.
///
/// A name that is not there does not compile:
///
/// ```compile_fail
/// # mod schema { frt_app::schema!("tests/schema.sql"); }
/// #[frt_app::command(schema = "tests/schema.sql")]
/// fn finish(tx: &mut frt_app::Stage) -> frt_app::Result<()> {
///     tx.sql("UPDATE tasks SET finished = TRUE")
/// }
/// ```
pub use frt_app_macros::command;
