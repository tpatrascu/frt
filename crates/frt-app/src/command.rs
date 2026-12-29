//! Commands: actions of the user with a name and plain data.

use std::fmt;
use std::io;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::mpsc::{Sender, channel};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use crate::backend::{Backend, Conflict, Rejected, Statement, StoreError};
use crate::bundle::Version;
use crate::stage::Stage;

/// How often a command with `#[command(retry)]` is repeated after conflicts.
pub const MAX_RETRIES: usize = 3;

/// The result of a command, and of everything in it.
pub type Result<T = (), E = CommandError> = std::result::Result<T, E>;

/// When a command counts as done.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub enum DoneWhen {
    /// Saved on this device.
    #[default]
    Saved,
    /// The home of the space has given it its place in the order.
    Confirmed,
    /// Every member has it.
    Received,
    /// Everybody who was asked has agreed.
    Agreed,
}

/// What `#[command]` knows about a command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CommandInfo {
    pub name: &'static str,
    pub done_when: DoneWhen,
    /// Whether it runs again after a conflict.
    pub retry: bool,
    /// For the installation of the app.
    pub statements: &'static [Statement],
}

/// One action of the user. `#[command]` writes this for a function.
pub trait Command: fmt::Debug + Clone + Send + 'static {
    const INFO: CommandInfo;

    /// Collect the changes. The runner saves them afterwards.
    fn run(&self, tx: &mut Stage) -> Result;
}

/// A command that was saved.
///
/// This is all that the store reports so far. A command with another [`DoneWhen`] than `Saved` is not
/// done yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Saved {
    /// Each query with at least this version shows it. `None` if the command has changed nothing.
    pub version: Option<Version>,
    pub done_when: DoneWhen,
    /// How often it was repeated.
    pub retries: usize,
}

/// Why a command was not saved. Nothing of it was.
#[derive(Debug, Clone, PartialEq)]
pub enum CommandError {
    /// A condition in [`ensure!`](crate::ensure) was not true. The text is for the user.
    Ensure(String),
    /// The row that the command wants to read or change does not exist.
    Missing {
        table: &'static str,
    },
    /// The command inserts a row twice.
    Exists {
        table: &'static str,
    },
    /// Adding to a value that the command has set to `NULL`, or the sum is too large.
    CannotAdd {
        table: &'static str,
        column: &'static str,
    },
    /// The command inserts a row and then changes a column that the row has only by default. The
    /// store sees one new row with this value, so the app needs the right to insert it. The list of
    /// needs has that only if the value is set on the new row.
    NotGiven {
        table: &'static str,
        column: &'static str,
    },
    /// Somebody has changed what the command has read or wants to change.
    Conflict(Conflict),
    Rejected(Rejected),
    Store(StoreError),
    /// The function of the command has panicked.
    Panicked(String),
}

impl fmt::Display for CommandError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Ensure(text) => f.write_str(text),
            Self::Missing { table } => write!(f, "there is no such row in '{table}'"),
            Self::Exists { table } => write!(f, "the row in '{table}' exists already"),
            Self::CannotAdd { table, column } => {
                write!(f, "cannot add to '{column}' in '{table}'")
            }
            Self::NotGiven { table, column } => write!(
                f,
                "a new row in '{table}' gets its '{column}' before `insert`, and not with `update` \
                 or `add`"
            ),
            Self::Conflict(conflict) => conflict.fmt(f),
            Self::Rejected(rejected) => rejected.fmt(f),
            Self::Store(error) => error.fmt(f),
            Self::Panicked(text) => write!(f, "the command has failed: {text}"),
        }
    }
}

impl std::error::Error for CommandError {}

impl From<StoreError> for CommandError {
    fn from(error: StoreError) -> Self {
        Self::Store(error)
    }
}

/// End a command if something is not as it must be. Nothing is saved then.
///
/// ```
/// fn check(count: u64) -> frt_app::Result {
///     frt_app::ensure!(count > 0, "nothing is selected");
///     frt_app::ensure!(count < 100, "{count} are too many");
///     Ok(())
/// }
/// assert_eq!(check(200).unwrap_err().to_string(), "200 are too many");
/// ```
#[macro_export]
macro_rules! ensure {
    ($condition:expr, $($text:tt)+) => {
        if !$condition {
            return ::core::result::Result::Err($crate::CommandError::Ensure(
                ::std::format!($($text)+),
            ));
        }
    };
}

/// Run a command now, on this thread. The user interface uses a [`CommandRunner`] instead.
///
/// After a conflict, a command with `#[command(retry)]` runs again with the new values, at most
/// [`MAX_RETRIES`] times.
pub fn execute<C: Command>(backend: &Arc<dyn Backend>, command: &C) -> Result<Saved> {
    let CommandInfo {
        name, done_when, ..
    } = C::INFO;
    let mut retries = 0;
    loop {
        let mut stage = Stage::for_command(Arc::clone(backend), name, done_when);
        command.run(&mut stage)?;
        match stage.commit() {
            Ok(version) => {
                return Ok(Saved {
                    version,
                    done_when,
                    retries,
                });
            }
            Err(CommandError::Conflict(_)) if C::INFO.retry && retries < MAX_RETRIES => {
                retries += 1;
            }
            Err(error) => return Err(error),
        }
    }
}

type Job = Box<dyn FnOnce(&Arc<dyn Backend>) + Send>;

/// Runs commands on a thread of its own, one after the other. The thread sleeps while there is
/// nothing to do.
///
/// Dropping it waits for the commands that were already given to it, because the user has seen them
/// start.
pub struct CommandRunner {
    /// `None` only while it is dropped.
    jobs: Option<Sender<Job>>,
    thread: Option<JoinHandle<()>>,
}

impl CommandRunner {
    pub fn new(backend: Arc<dyn Backend>) -> io::Result<Self> {
        let (jobs, waiting) = channel::<Job>();
        let run = move || {
            for job in waiting {
                // A command reports its own panic. This one comes from the function for the result.
                _ = catch_unwind(AssertUnwindSafe(|| job(&backend)));
            }
        };
        let thread = thread::Builder::new()
            .name("frt-app-commands".into())
            .spawn(run)?;
        Ok(Self {
            jobs: Some(jobs),
            thread: Some(thread),
        })
    }

    /// Run a command after all earlier ones. `done` gets the result on the thread of the commands.
    pub fn run<C: Command>(&self, command: C, done: impl FnOnce(Result<Saved>) + Send + 'static) {
        let job = move |backend: &Arc<dyn Backend>| {
            let result = catch_unwind(AssertUnwindSafe(|| execute(backend, &command)));
            done(result.unwrap_or_else(|panic| {
                let text = panic.downcast_ref::<&str>().map(|text| text.to_string());
                let text = text.or_else(|| panic.downcast_ref().cloned());
                Err(CommandError::Panicked(text.unwrap_or_default()))
            }));
        };
        let jobs = self.jobs.as_ref().expect("only dropping takes it");
        // The thread ends only after this.
        _ = jobs.send(Box::new(job));
    }

    /// Wait until all commands that were given to it so far are done, but at most for this time.
    /// Returns whether they are.
    pub fn finish(&self, time: Duration) -> bool {
        let (sender, done) = channel();
        let jobs = self.jobs.as_ref().expect("only dropping takes it");
        _ = jobs.send(Box::new(move |_| _ = sender.send(())));
        done.recv_timeout(time).is_ok()
    }

    /// Run a command and wait for its result. The user interface uses [`run`](CommandRunner::run).
    pub fn run_and_wait<C: Command>(&self, command: C) -> Result<Saved> {
        let (sender, result) = channel();
        self.run(command, move |result| _ = sender.send(result));
        result.recv().unwrap_or(Err(StoreError::Closed.into()))
    }
}

impl Drop for CommandRunner {
    fn drop(&mut self) {
        self.jobs = None;
        // Dropped by a command itself, it cannot wait for the end of that.
        if let Some(thread) = self.thread.take()
            && thread.thread().id() != thread::current().id()
        {
            _ = thread.join();
        }
    }
}

impl fmt::Debug for CommandRunner {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("CommandRunner")
    }
}
