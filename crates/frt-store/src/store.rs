//! Opening the database, and the apps that use it.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use fdb::DbConfig;
use frt_sync::crypto::{DeviceKey, PersonKey};

use crate::app::{App, Package, Shared};
use crate::batch::MAX_ROW_BYTES;
use crate::errors::{Error, Result};
use crate::follow::Follower;
use crate::grant::{AppId, Grant};
use crate::housekeeping::{Held, Housekeeping, Housekept, Times};
use crate::limits::Rate;
use crate::own::{Identity, Own, Role, UnlimitedJob, WriteHook};
use crate::reader::Reader;
use crate::schema::StoreSchema;
use crate::turns::Source;
use crate::writer::{WriteLimits, Writer};

/// Gets the original errors of apps, which can name what is hidden from them.
pub type Log = Arc<dyn Fn(AppId, &str) + Send + Sync>;

pub struct Settings {
    /// For all queries together.
    pub memory_limit_bytes: usize,
    /// Shared by all in-memory views, separate from query memory.
    pub view_memory_limit_bytes: usize,
    /// For all files of the database together. `None` for no limit.
    pub max_database_bytes: Option<u64>,
    /// For the queries of all apps. If one app has long queries in all but one of them, the others
    /// share the last one.
    pub query_threads: usize,
    /// How long a query can hold back housekeeping, also while its receiver does not read.
    pub query_open_time: Duration,
    /// How long a batch may hold up all others until its commit.
    pub batch_time: Duration,
    /// See [`MAX_ROW_BYTES`].
    pub batch_row_bytes: usize,
    /// For the batches of each app.
    pub batch_rate: Rate,
    /// What the rows and changes of an app can take in the database.
    pub app_bytes: u64,
    /// How long nobody must have written before the store cleans its files.
    pub housekeeping_pause: Duration,
    /// After so many bytes in the log, the store does not wait for a pause to begin a new one.
    pub max_log_bytes: u64,
    /// Whether the host can add native functions to the database, and whether those in it can run.
    /// Off by default. fdb runs them in processes of its own, which the sandbox of the store does not
    /// allow. This is not stored, so it counts until the database is closed.
    pub udfs_enabled: bool,
    pub log: Log,
    /// Follow lists like all other live queries, with a view for each set of values that has all of
    /// its rows. Only for tests that compare both ways.
    pub lists_as_views: bool,
    #[cfg(test)]
    pub(crate) mutation_hook: Option<crate::own::MutationHook>,
    /// Without optimization, views are too slow for some tests.
    #[cfg(test)]
    pub(crate) views_ms: u32,
    /// Called once on the writer thread when this database needs reopening, after the
    /// current job has finished and waiting jobs have been released. Only signal the host.
    /// Do not wait, call the store or drop it here. See [`Store::reopen_reason`].
    pub on_reopen: Option<Arc<dyn Fn() + Send + Sync>>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            memory_limit_bytes: 256 << 20,
            view_memory_limit_bytes: 256 << 20,
            max_database_bytes: None,
            query_threads: 8,
            query_open_time: Duration::from_secs(30),
            batch_time: Duration::from_millis(500),
            batch_row_bytes: MAX_ROW_BYTES,
            batch_rate: Rate {
                per_second: 50,
                burst: 100,
            },
            app_bytes: 1 << 30,
            housekeeping_pause: Duration::from_secs(10),
            max_log_bytes: 64 << 20,
            udfs_enabled: false,
            log: Arc::new(|app, text| eprintln!("{app}: {text}")),
            on_reopen: None,
            lists_as_views: false,
            #[cfg(test)]
            mutation_hook: None,
            #[cfg(test)]
            views_ms: VIEWS_MS,
        }
    }
}

/// What the live queries of an app can have together.
const VIEWS_BYTES: usize = 64 << 20;
/// How long the live queries of an app can hold up a commit together.
const VIEWS_MS: u32 = 50;

/// A database for several apps.
pub struct Store {
    own: Arc<Own>,
    apps: Mutex<BTreeMap<AppId, Arc<Shared>>>,
    reader: Arc<Reader>,
    writer: Arc<Writer>,
    follower: Arc<Follower>,
    housekeeping: Arc<Housekeeping>,
    lists_as_views: bool,
    log: Log,
}

impl Store {
    /// Create the tables that are missing, and finish what a crash has interrupted.
    pub fn open(
        path: &Path,
        schema: StoreSchema,
        identity: Identity,
        settings: Settings,
    ) -> Result<Self> {
        Self::open_with(path, schema, identity, settings, true)
    }

    /// The same without putting every commit safely on disk. Only for tests, which do not simulate
    /// a power failure.
    pub fn open_unsynced(
        path: &Path,
        schema: StoreSchema,
        identity: Identity,
        settings: Settings,
    ) -> Result<Self> {
        Self::open_with(path, schema, identity, settings, false)
    }

    fn open_with(
        path: &Path,
        schema: StoreSchema,
        identity: Identity,
        settings: Settings,
        sync_on_commit: bool,
    ) -> Result<Self> {
        let mut config = DbConfig {
            sync_on_commit,
            // A transaction can write before the first live query opens on its table.
            always_buffer_logical_deltas: true,
            max_database_bytes: settings.max_database_bytes,
            ..DbConfig::default()
        };
        config.udf.enabled = settings.udfs_enabled;
        config.exec.memory_limit_bytes = settings.memory_limit_bytes;
        config.exec.in_memory_view_user_budget_bytes = VIEWS_BYTES;
        config.exec.in_memory_view_budget_bytes = settings.view_memory_limit_bytes;
        #[cfg(not(test))]
        let views_ms = VIEWS_MS;
        #[cfg(test)]
        let views_ms = settings.views_ms;
        config.exec.in_memory_view_user_limit_step_ms = views_ms;
        config.exec.in_memory_view_default_limit_step_ms = views_ms;
        // A durable view of an app could make the commits of everybody fail.
        config.exec.user_views_in_memory_only = true;
        let own = Arc::new(Own::open(
            path,
            config,
            schema,
            identity,
            #[cfg(test)]
            settings.mutation_hook,
        )?);
        let times = Times {
            pause: settings.housekeeping_pause,
            query_open_time: settings.query_open_time,
            max_log_bytes: settings.max_log_bytes,
        };
        let housekeeping = Housekeeping::new(Arc::clone(&own), times)?;
        let reader = Reader::new(
            settings.query_threads,
            settings.query_open_time,
            Arc::clone(&housekeeping),
        );
        let limits = WriteLimits {
            batch_time: settings.batch_time,
            batch_row_bytes: settings.batch_row_bytes,
            batch_rate: settings.batch_rate,
            app_bytes: settings.app_bytes,
        };
        let reader = reader.map_err(fdb::Error::from)?;
        let follower = Follower::start(Arc::clone(&own), Arc::clone(&reader));
        let follower = follower.inspect_err(|_| reader.close());
        let follower = follower.map_err(fdb::Error::from)?;
        own.attach_follower(follower.wake());
        let writer = Writer::new(
            Arc::clone(&own),
            limits,
            Arc::clone(&housekeeping),
            Arc::clone(&follower),
            settings.on_reopen,
        );
        let writer = writer.map_err(fdb::Error::from);
        // From here on, dropping the store ends the threads.
        let store = Self {
            writer: writer.inspect_err(|_| {
                follower.close();
                reader.close();
            })?,
            reader,
            follower,
            own,
            apps: Mutex::new(BTreeMap::new()),
            housekeeping,
            lists_as_views: settings.lists_as_views,
            log: settings.log,
        };
        Housekeeping::start(&store.housekeeping, Arc::clone(&store.writer))
            .map_err(fdb::Error::from)?;
        Ok(store)
    }

    fn apps(&self) -> MutexGuard<'_, BTreeMap<AppId, Arc<Shared>>> {
        self.apps.lock().unwrap_or_else(|err| err.into_inner())
    }

    /// Give a new app its rights and prepare its queries and statements. If one of them does not
    /// work, the app is not installed.
    pub fn install<'a>(
        &self,
        app: AppId,
        grant: &Grant,
        package: impl Into<Package<'a>>,
    ) -> Result<App> {
        self.own.install(app, grant)?;
        let opened = self.open_app(app, package);
        if let Err(
            Error::Query { .. }
            | Error::Live { .. }
            | Error::Statement { .. }
            | Error::Index { .. },
        ) = opened
        {
            self.remove(app)?;
        }
        opened
    }

    /// An app that was installed earlier.
    ///
    /// If it is opened with another package, the indexes of the last one count. They are created
    /// later, while everything else goes on.
    pub fn open_app<'a>(&self, app: AppId, package: impl Into<Package<'a>>) -> Result<App> {
        let shared = {
            // Locked first, so that no change of the grant is missed.
            let mut apps = self.apps();
            let grant = self.own.grant_of(app)?.ok_or(Error::NotInstalled(app))?;
            let new = || Arc::new(Shared::new(&grant.limits));
            Arc::clone(apps.entry(app).or_insert_with(new))
        };
        let (own, log) = (Arc::clone(&self.own), Arc::clone(&self.log));
        let threads = (
            Arc::clone(&self.reader),
            Arc::clone(&self.writer),
            Arc::clone(&self.follower),
        );
        let package = package.into();
        let opened = App::open(own, app, shared, package, threads, self.lists_as_views, log)?;
        self.own.request_indexes(app, package.indexes)?;
        self.housekeeping.update_indexes()?;
        Ok(opened)
    }

    /// Replace all rights and limits of an app in one step. It goes on running, and calls that are
    /// no longer allowed get [`Revoked`](crate::answer::Answer::Revoked). It also loses the indexes
    /// that it could not ask for anymore.
    pub fn change_grant(&self, app: AppId, grant: &Grant) -> Result<()> {
        let apps = self.apps();
        self.own.change_grant(app, grant)?;
        if let Some(shared) = apps.get(&app) {
            shared.set_limits(&grant.limits);
            // It may already wait for the end of the time that it had before.
            self.follower.wake().wake();
        }
        self.housekeeping.update_indexes()
    }

    /// Take all rights from an app. Its sessions that are still open can do nothing more.
    pub fn remove(&self, app: AppId) -> Result<()> {
        let mut apps = self.apps();
        self.own.remove(app)?;
        if let Some(shared) = apps.remove(&app) {
            shared.remove();
        }
        self.housekeeping.update_indexes()
    }

    /// All persisted apps in app number order, even before any app has been opened.
    pub fn installed_apps(&self) -> Result<Vec<(AppId, Grant)>> {
        self.own.installed_apps()
    }

    /// The grant that an app has now.
    pub fn grant_of(&self, app: AppId) -> Result<Option<Grant>> {
        self.own.grant_of(app)
    }

    /// Begin a space, or join one that is empty so far. `home` decides the order of its changes.
    pub fn create_space(&self, space: u64, home: DeviceKey) -> Result<()> {
        let created = (self.writer).run(Source::Sync, move |own| own.create_space(space, home));
        created.unwrap_or_else(|| {
            let text = "the store is closed, or must be opened again";
            Err(Error::Database(frt_sync::errors::Error::Unknown(
                text.into(),
            )))
        })
    }

    /// Once true, the store accepts no more batches until it is closed and opened again.
    /// A save in progress alone never sets this.
    pub fn needs_reopening(&self) -> bool {
        self.reopen_reason().is_some()
    }

    /// The first reason for reopening, for the host only. It can contain private data.
    pub fn reopen_reason(&self) -> Option<&str> {
        self.own.reopen_reason()
    }

    /// What was done to keep the database fast and small.
    pub fn housekeeping(&self) -> Housekept {
        self.housekeeping.done()
    }

    /// Whether all indexes are as the apps want them, everything is clean, and the store sleeps.
    pub fn is_quiet(&self) -> bool {
        self.housekeeping.is_quiet()
    }

    /// Let housekeeping finish what it is doing, and nothing more until the result is dropped. Only
    /// for tests, which copy the files.
    pub fn hold_housekeeping(&self) -> Held<'_> {
        self.housekeeping.hold()
    }

    /// Commit races and retries since open, for the simulator. The last failed
    /// attempt counts as a race even when the retry budget is exhausted.
    pub fn writer_races(&self) -> (u64, u64) {
        self.writer.races()
    }

    /// Only for tests.
    pub fn set_write_hook(&self, hook: Option<WriteHook>) {
        self.own.set_write_hook(hook);
    }

    /// Do something with the database that the store cannot do yet, while nobody else writes. `None`
    /// if the store can write nothing anymore. Only for measurements and demo setup. The caller
    /// must propagate failures since the store cannot inspect the result of an arbitrary job.
    pub fn run_unlimited<T: Send + 'static>(&self, job: UnlimitedJob<T>) -> Option<T> {
        (self.writer).run(Source::Sync, move |own| own.run_unlimited(job))
    }

    /// Set what a person may do in a space. `None` for somebody who is not a member.
    pub fn set_role(&self, space: u64, person: PersonKey, role: Option<Role>) -> Result<()> {
        self.own.set_role(space, person, role)?;
        self.housekeeping.has_written();
        Ok(())
    }

    pub fn role(&self, space: u64, person: PersonKey) -> Result<Option<Role>> {
        self.own.role(space, person)
    }

    #[cfg(test)]
    pub(crate) fn own(&self) -> &Own {
        &self.own
    }

    #[cfg(test)]
    pub(crate) fn shared_own(&self) -> &Arc<Own> {
        &self.own
    }

    #[cfg(test)]
    pub(crate) fn follower(&self) -> &Follower {
        &self.follower
    }

    #[cfg(test)]
    pub(crate) fn keeper(&self) -> &Housekeeping {
        &self.housekeeping
    }

    #[cfg(test)]
    pub(crate) fn writer(&self) -> &Writer {
        &self.writer
    }

    #[cfg(test)]
    pub(crate) fn reader(&self) -> &Reader {
        &self.reader
    }

    #[cfg(test)]
    pub(crate) fn shared_reader(&self) -> &Arc<Reader> {
        &self.reader
    }
}

/// Ends all queries and groups, and waits for the batch that is being saved. Apps that still exist get
/// `Closed`.
impl Drop for Store {
    fn drop(&mut self) {
        self.housekeeping.close();
        self.writer.close();
        // Before the threads for queries, because it gives them work.
        self.follower.close();
        // It also ends the deadlines, which the writer has used until now.
        self.reader.close();
    }
}

#[test]
fn native_functions_are_off_unless_enabled() {
    use crate::test_store::{TempDir, open_with};
    use fdb::{DataType, Error as Fdb, FunctionSpec};

    let dir = TempDir::new();
    let create = |settings| {
        let store = open_with(dir.path(), &Default::default(), settings);
        let function = FunctionSpec::new("twice", vec![DataType::Int64], DataType::Int64);
        // An empty file is refused before fdb starts a process, but only if functions are enabled.
        let created = store.run_unlimited(Box::new(move |db| db.create_function(&function, b"")));
        created.unwrap().unwrap_err()
    };
    let enabled = || Settings {
        udfs_enabled: true,
        ..Settings::default()
    };
    for _ in 0..2 {
        let err = create(Settings::default());
        assert!(matches!(err, Fdb::UdfUnavailable { .. }), "{err:?}");
        let err = create(enabled());
        assert!(matches!(err, Fdb::InvalidFunction { .. }), "{err:?}");
    }
}
