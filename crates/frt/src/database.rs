//! The databases of a running app.

use std::fmt;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use frt_app::{
    Backend, Command, CommandRunner, LiveQueries, Numbers, Remote, Result, Rows, Saved, Schema,
    SingleQuery, StoreError, read,
};

use crate::connection::Broker;

/// A database as `frt.toml` has it. `#[frt::app]` writes these.
#[doc(hidden)]
#[derive(Debug, Clone, Copy)]
pub struct DatabaseInfo {
    pub name: &'static str,
    /// The id of its [`Schema`].
    pub schema: &'static str,
}

/// An app that has been started. [`App::on_start`](crate::App::on_start) gets it.
#[derive(Debug)]
pub struct Running {
    databases: Vec<(DatabaseInfo, Database)>,
}

impl Running {
    pub(crate) fn new(broker: &Broker, databases: &[DatabaseInfo]) -> Self {
        let open = |&info: &DatabaseInfo| {
            let (remote, live) = Remote::new(
                Arc::clone(&broker.channels),
                broker.database(info.name),
                Numbers::of_program(info.schema),
                // A batch from an earlier start of the app must never look like one of these.
                crate::new_id(),
            );
            let database = Database {
                backend: Arc::new(remote),
                commands: OnceLock::new(),
                live: Mutex::new(Some(live)),
            };
            (info, database)
        };
        Self {
            databases: databases.iter().map(open).collect(),
        }
    }

    /// The database with these tables. `schema!` writes the constant `SCHEMA`.
    ///
    /// # Panics
    ///
    /// If no database in `frt.toml` has this schema.
    pub fn database(&self, schema: &Schema) -> &Database {
        let mut all = self.databases.iter();
        let found = all.find(|(info, _)| info.schema == schema.id);
        let (_, database) = found.unwrap_or_else(|| {
            panic!("no database in frt.toml has the schema {:?}", schema.path);
        });
        database
    }

    /// The database that a live query reads.
    #[cfg(feature = "ui")]
    pub(crate) fn with_query(&self, query: &frt_app::QueryInfo) -> Option<&Database> {
        let mut all = self.databases.iter();
        let (_, database) =
            all.find(|(info, _)| Numbers::of_program(info.schema).live(query).is_some())?;
        Some(database)
    }

    /// Wait until all commands that were started are saved, but at most for this time.
    pub(crate) fn finish(&self, time: Duration) {
        let end = Instant::now() + time;
        for (_, database) in &self.databases {
            if let Some(commands) = database.commands.get() {
                commands.finish(end.saturating_duration_since(Instant::now()));
            }
        }
    }
}

/// A database of the app. The library connects to it when it is first used, and again whenever the
/// store has started anew.
pub struct Database {
    backend: Arc<dyn Backend>,
    commands: OnceLock<CommandRunner>,
    live: Mutex<Option<LiveQueries>>,
}

impl Database {
    /// The thread that runs the commands, one after the other.
    ///
    /// # Panics
    ///
    /// If the system cannot start another thread.
    pub fn commands(&self) -> &CommandRunner {
        self.commands.get_or_init(|| {
            let runner = CommandRunner::new(Arc::clone(&self.backend));
            runner.unwrap_or_else(|err| panic!("the app cannot start its threads: {err}"))
        })
    }

    /// Run a command after all earlier ones, and wait until it is saved.
    pub fn run<C: Command>(&self, command: C) -> Result<Saved> {
        self.commands().run_and_wait(command)
    }

    /// The rows of a `query!`.
    pub fn read<Q: SingleQuery>(&self, query: &Q) -> Result<Rows<Q>, StoreError> {
        read(&*self.backend, query)
    }

    /// The live queries of this database. There is one group of them, so whoever asks first gets it.
    pub fn take_live(&self) -> Option<LiveQueries> {
        let mut live = self.live.lock().unwrap_or_else(PoisonError::into_inner);
        live.take()
    }
}

impl fmt::Debug for Database {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Database")
    }
}
