//! Opening the database, and the apps that use it.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};

use fdb::DbConfig;

use crate::app::{App, Shared};
use crate::errors::{Error, Result};
use crate::grant::{AppId, Grant};
use crate::own::{Own, Person, Role};
use crate::schema::StoreSchema;

/// Gets the original errors of apps, which can name what is hidden from them.
pub type Log = Arc<dyn Fn(AppId, &str) + Send + Sync>;

pub struct Settings {
    /// For all queries together.
    pub memory_limit_bytes: usize,
    /// For all files of the database together. `None` for no limit.
    pub max_database_bytes: Option<u64>,
    pub log: Log,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            memory_limit_bytes: 256 << 20,
            max_database_bytes: None,
            log: Arc::new(|app, text| eprintln!("{app}: {text}")),
        }
    }
}

/// A database for several apps.
pub struct Store {
    own: Arc<Own>,
    apps: Mutex<BTreeMap<AppId, Arc<Shared>>>,
    log: Log,
}

impl Store {
    /// Create the tables that are missing, and finish what a crash has interrupted.
    pub fn open(path: &Path, schema: StoreSchema, settings: Settings) -> Result<Self> {
        Self::open_with(path, schema, settings, true)
    }

    /// The same without putting every commit safely on disk. Only for tests, which do not simulate
    /// a power failure.
    pub fn open_unsynced(path: &Path, schema: StoreSchema, settings: Settings) -> Result<Self> {
        Self::open_with(path, schema, settings, false)
    }

    fn open_with(
        path: &Path,
        schema: StoreSchema,
        settings: Settings,
        sync_on_commit: bool,
    ) -> Result<Self> {
        let mut config = DbConfig {
            sync_on_commit,
            max_database_bytes: settings.max_database_bytes,
            ..DbConfig::default()
        };
        config.exec.memory_limit_bytes = settings.memory_limit_bytes;
        config.exec.in_memory_view_user_budget_bytes = 64 << 20;
        // A durable view of an app could make the commits of everybody fail.
        config.exec.user_views_in_memory_only = true;
        Ok(Self {
            own: Arc::new(Own::open(path, config, schema)?),
            apps: Mutex::new(BTreeMap::new()),
            log: settings.log,
        })
    }

    fn apps(&self) -> MutexGuard<'_, BTreeMap<AppId, Arc<Shared>>> {
        self.apps.lock().unwrap_or_else(|err| err.into_inner())
    }

    /// Give a new app its rights and prepare its queries. If one of them is not allowed, the app
    /// is not installed.
    pub fn install(&self, app: AppId, grant: &Grant, queries: &[&str]) -> Result<App> {
        self.own.install(app, grant)?;
        let opened = self.open_app(app, queries);
        if let Err(Error::Query { .. }) = opened {
            self.remove(app)?;
        }
        opened
    }

    /// An app that was installed earlier.
    pub fn open_app(&self, app: AppId, queries: &[&str]) -> Result<App> {
        let shared = {
            // Locked first, so that no change of the grant is missed.
            let mut apps = self.apps();
            let grant = self.own.grant_of(app)?.ok_or(Error::NotInstalled(app))?;
            let new = || Arc::new(Shared::new(&grant.limits));
            Arc::clone(apps.entry(app).or_insert_with(new))
        };
        let (own, log) = (Arc::clone(&self.own), Arc::clone(&self.log));
        App::open(own, app, shared, queries, log)
    }

    /// Replace all rights and limits of an app in one step. It goes on running, and calls that are
    /// no longer allowed get [`Revoked`](crate::answer::Answer::Revoked).
    pub fn change_grant(&self, app: AppId, grant: &Grant) -> Result<()> {
        let apps = self.apps();
        self.own.change_grant(app, grant)?;
        if let Some(shared) = apps.get(&app) {
            shared.set_limits(&grant.limits);
        }
        Ok(())
    }

    /// Take all rights from an app. Its sessions that are still open can do nothing more.
    pub fn remove(&self, app: AppId) -> Result<()> {
        let mut apps = self.apps();
        self.own.remove(app)?;
        apps.remove(&app);
        Ok(())
    }

    /// The grant that an app has now.
    pub fn grant_of(&self, app: AppId) -> Result<Option<Grant>> {
        self.own.grant_of(app)
    }

    /// Set what a person may do in a space. `None` for somebody who is not a member.
    pub fn set_role(&self, space: u64, person: Person, role: Option<Role>) -> Result<()> {
        self.own.set_role(space, person, role)
    }

    pub fn role(&self, space: u64, person: Person) -> Result<Option<Role>> {
        self.own.role(space, person)
    }

    #[cfg(test)]
    pub(crate) fn own(&self) -> &Own {
        &self.own
    }
}
