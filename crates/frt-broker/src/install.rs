//! Package management. One worker owns the home lock and writes the state.
//! Offers own their staging directories and cannot be replayed across brokers.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use frt_package::{
    self as pkg, DatabaseNeed, DatabaseSource, Manifest, NeedsChange, NeedsDiff, Right,
    StagedPackage, UnsupportedItem,
};
use frt_sandbox::{
    Limits,
    bwrap::MountLayout,
    checks::{StartupCheckConfig, StartupChecks},
    systemd::StdioMode,
};

use crate::{
    Broker, BrokerPaths,
    grants::*,
    process::{ExitReason, ProcessTable, Times, spawn_app},
    proto::{store_control::Call, *},
    reconcile::{directory, schema_hash, store_grant},
    serve::{BrokerLoop, InitialBrokerState, Launch, LoopControl},
    state::*,
};

#[derive(Debug, Clone, PartialEq)]
pub struct DatabaseChoice {
    pub spaces: Option<Vec<u64>>,
    pub accepted_optional: Vec<DatabaseNeed>,
    pub until: GrantUntil,
}

impl Default for DatabaseChoice {
    fn default() -> Self {
        Self {
            spaces: None,
            accepted_optional: vec![],
            until: GrantUntil::Revoked,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Choices {
    pub allow_jit: bool,
    /// Overrides by local database name. Omitted entries keep the offered defaults.
    pub databases: BTreeMap<String, DatabaseChoice>,
}

/// A successful offer means every declared database passed the sandboxed checker.
/// Dropping it or calling decline removes its staging tree.
#[derive(Debug)]
pub struct Offer {
    stage: StagedPackage,
    owner: Arc<()>,
    generation: u64,
    manifest: Manifest,
    new_publisher: bool,
    previous_version: Option<u64>,
    diff: Option<NeedsDiff>,
    unavailable: Vec<UnsupportedItem>,
    choices: Choices,
}

impl Offer {
    pub fn manifest(&self) -> &Manifest {
        &self.manifest
    }
    pub fn new_publisher(&self) -> bool {
        self.new_publisher
    }
    pub fn previous_version(&self) -> Option<u64> {
        self.previous_version
    }
    pub fn needs_diff(&self) -> Option<&NeedsDiff> {
        self.diff.as_ref()
    }
    pub fn unavailable(&self) -> &[UnsupportedItem] {
        &self.unavailable
    }
    pub fn choices(&self) -> &Choices {
        &self.choices
    }
    pub fn decline(self) -> io::Result<()> {
        self.stage.decline().map_err(io::Error::other)
    }
}

#[derive(Debug)]
pub enum Update {
    Installed(AppId),
    Offer(Box<Offer>),
}

pub(crate) enum Work {
    Run(Box<dyn FnOnce(&mut Manager) + Send>),
    Expired(RevokeOutcome),
    Stop,
}
pub(crate) struct Worker {
    tx: mpsc::Sender<Work>,
    thread: JoinHandle<StateStore>,
}

impl Worker {
    pub fn stop(self) -> Option<StateStore> {
        let _ = self.tx.send(Work::Stop);
        self.thread.join().ok()
    }
}

pub(crate) struct Manager {
    disk: StateStore,
    state: BrokerState,
    pub apps: PathBuf,
    pub databases: PathBuf,
    pub paths: BrokerPaths,
    pub control: LoopControl,
    pub processes: Arc<Mutex<ProcessTable>>,
    pub stores: HashMap<DatabaseId, u64>,
    launches: HashMap<u64, AppId>,
    sequence: u64,
    owner: Arc<()>,
}

impl Broker {
    /// Start every persisted database and reconcile rights before returning.
    pub fn open(home: impl AsRef<Path>, paths: BrokerPaths) -> io::Result<Self> {
        Self::open_with(home, paths, Times::default(), None)
    }

    /// Like [`Broker::open`], with shorter times and a hook for tests.
    #[doc(hidden)]
    pub fn open_with(
        home: impl AsRef<Path>,
        paths: BrokerPaths,
        times: Times,
        steps: Option<StepHook>,
    ) -> io::Result<Self> {
        let (mut disk, state) = StateStore::open(home).map_err(io::Error::other)?;
        disk.set_step_hook(steps);
        let report = StartupChecks::run(&StartupCheckConfig {
            bwrap_path: paths.bwrap_path.clone(),
            launch_bin: Some(paths.launch_bin.clone()),
            escape_bin: Some(paths.escape_bin.clone()),
            quick_escape_timeout: Duration::from_secs(10),
        })
        .map_err(io::Error::other)?;
        let processes = Arc::new(Mutex::new(ProcessTable::default()));
        let (tx, rx) = mpsc::channel();
        let event_loop = BrokerLoop::spawn_managed(
            InitialBrokerState {
                app_channels: vec![],
                store_channels: vec![],
                listeners: vec![],
                processes: processes.clone(),
                grants: GrantTable::new(),
                db_name_map: HashMap::new(),
            },
            Some(tx.clone()),
            times,
        )?;
        let mut manager = Manager {
            apps: disk.home_dir().join("apps"),
            databases: disk.home_dir().join("databases"),
            disk,
            state,
            paths,
            control: event_loop.control(),
            processes: processes.clone(),
            stores: HashMap::new(),
            launches: HashMap::new(),
            sequence: 0,
            owner: Arc::new(()),
        };
        let thread = thread::Builder::new()
            .name("frt-management".into())
            .spawn(move || {
                while let Ok(work) = rx.recv() {
                    match work {
                        Work::Run(job) => job(&mut manager),
                        Work::Expired(outcome) => {
                            if let Err(e) = manager.finish_revoke(outcome) {
                                eprintln!("frt-broker: grant expiry failed: {e}")
                            }
                        }
                        Work::Stop => break,
                    }
                }
                manager.disk
            })?;
        let broker = Self {
            worker: Some(Worker { tx, thread }),
            report,
            event_loop,
            processes,
        };
        broker.manage(Manager::startup)?;
        Ok(broker)
    }

    fn manage<T: Send + 'static>(
        &self,
        f: impl FnOnce(&mut Manager) -> io::Result<T> + Send + 'static,
    ) -> io::Result<T> {
        let worker = self
            .worker
            .as_ref()
            .ok_or_else(|| io::Error::other("fixed broker has no package worker"))?;
        let (tx, rx) = mpsc::channel();
        worker
            .tx
            .send(Work::Run(Box::new(move |manager| {
                let _ = tx.send(f(manager));
            })))
            .map_err(|_| io::Error::other("management worker stopped"))?;
        rx.recv().map_err(io::Error::other)?
    }

    pub fn state(&self) -> io::Result<BrokerState> {
        self.manage(|m| Ok(m.state.clone()))
    }
    pub fn store_apps(&self, id: DatabaseId) -> io::Result<Vec<AppGrant>> {
        self.manage(move |m| m.store_apps(id))
    }
    pub fn create_space(&self, id: DatabaseId, space: u64) -> io::Result<()> {
        self.manage(move |m| m.command(id, Call::CreateSpace { space }))
    }
    pub fn set_role(&self, id: DatabaseId, space: u64, role: Option<u8>) -> io::Result<()> {
        self.manage(move |m| m.command(id, Call::SetRole { space, role }))
    }
    pub fn offer(&self, path: impl AsRef<Path>) -> io::Result<Offer> {
        let path = path.as_ref().to_owned();
        self.manage(move |m| m.offer(&path))
    }
    pub fn accept(&self, offer: Offer, choices: Choices) -> io::Result<AppId> {
        self.manage(move |m| m.accept(offer, choices, false))
    }
    /// Install a non-growing update immediately. New identities and grown needs
    /// return an offer and leave the installed version untouched.
    pub fn update(&self, path: impl AsRef<Path>) -> io::Result<Update> {
        let path = path.as_ref().to_owned();
        self.manage(move |m| {
            let offer = m.offer(&path)?;
            if offer
                .diff
                .as_ref()
                .is_some_and(|d| d.change != NeedsChange::Grew)
            {
                let choices = offer.choices.clone();
                m.accept(offer, choices, true).map(Update::Installed)
            } else {
                Ok(Update::Offer(Box::new(offer)))
            }
        })
    }

    pub fn remove_app(&self, app: AppId) -> io::Result<()> {
        self.manage(move |m| m.remove_app(app))
    }
    pub fn revoke(&self, grant: GrantId) -> io::Result<RevokeOutcome> {
        if self.worker.is_none() {
            return Err(io::Error::other("fixed broker"));
        }
        // Deny even while the worker is busy with an unrelated package.
        let outcome = self.event_loop.revoke_grant(grant);
        self.manage(move |m| {
            m.finish_revoke(outcome.clone())?;
            Ok(outcome)
        })
    }
    /// Package bound to this live broker connection, even across updates.
    pub fn launched_package(&self, launch: u64) -> io::Result<Option<[u8; 32]>> {
        self.event_loop.control().package_hash(launch)
    }
    pub fn open_channel_count(&self) -> usize {
        self.event_loop.open_channel_count()
    }
    pub fn has_active_grant(&self, app: AppId, db: DatabaseId) -> bool {
        self.event_loop.has_active_grant(app, db)
    }

    /// Returns a launch number for wait_app, app_pid, app_stats and take_app_output.
    pub fn start_app(&self, app: AppId) -> io::Result<u64> {
        self.start_app_with(app, vec![], StdioMode::Null)
    }
    pub fn start_app_with(
        &self,
        app: AppId,
        args: Vec<OsString>,
        stdio: StdioMode,
    ) -> io::Result<u64> {
        self.manage(move |m| m.start_app(app, &args, stdio))
    }
}

impl Manager {
    pub fn next_id(&mut self) -> u64 {
        self.sequence += 1;
        self.sequence
    }

    pub fn step(&self, name: &'static str) {
        self.disk.step(name);
    }

    fn startup(&mut self) -> io::Result<()> {
        let (grants, expired) =
            GrantTable::from_state(&self.state, now_unix_secs()).map_err(io::Error::other)?;
        if !expired.is_empty() {
            grants.sync_to_state(&mut self.state);
            self.disk.save(&mut self.state).map_err(io::Error::other)?;
        }
        pkg::ensure_apps_dir(&self.apps).map_err(io::Error::other)?;
        pkg::cleanup_apps_dir(&self.apps, &referenced_package_hashes(&self.state))
            .map_err(io::Error::other)?;
        self.step("packages cleaned");
        directory(&self.databases)?;
        let state = self.state.clone();
        for db in &state.databases {
            self.finish_schema(db)?;
            self.start_store(db)?;
            self.reconcile(db.id, &state, None)?;
        }
        self.discard_schema()?;
        self.control.publish(grants)
    }

    fn discard_schema(&self) -> io::Result<()> {
        match fs::remove_file(self.databases.join("schema.new")) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            result => result,
        }
    }

    fn save(&mut self, mut state: BrokerState) -> io::Result<()> {
        state.generation = self.state.generation;
        self.disk.save(&mut state).map_err(io::Error::other)?;
        self.state = state;
        Ok(())
    }

    fn start_app(&mut self, holder: AppId, args: &[OsString], stdio: StdioMode) -> io::Result<u64> {
        let app = find_app(&self.state, holder).ok_or_else(|| io::Error::other("unknown app"))?;
        let manifest = self.manifest(app)?;
        let installed = app.installed.as_ref().unwrap();
        let names = manifest
            .databases
            .iter()
            .map(|d| (d.name.clone(), d.target.id()))
            .collect();
        let layout = MountLayout::AppPackage {
            package_dir: self.package(installed),
            target_in_sandbox: "/app/bin/app".into(),
        };
        let (child, socket, listener) = spawn_app(
            &self.paths.bwrap_path,
            &self.paths.launch_bin,
            holder,
            layout,
            installed.allow_jit,
            Limits::APP_DEFAULT,
            args,
            &[],
            stdio,
        )?;
        let package_hash = installed.package_hash;
        let id = self.next_id();
        let process = self.processes.lock().unwrap().insert_app(id, child);
        if let Err(e) = self.control.attach_app(
            Launch {
                id,
                holder,
                names,
                package_hash,
            },
            Arc::clone(&process),
            socket,
            listener,
        ) {
            self.processes.lock().unwrap().take_app(id);
            let _ = process.stop(ExitReason::Closed);
            return Err(e);
        }
        self.launches.insert(id, holder);
        Ok(id)
    }

    fn revoke_stores(&mut self, outcome: &RevokeOutcome) -> io::Result<()> {
        let mut result = Ok(());
        for g in &outcome.revoked_grants {
            let GrantObject::Database(db) = g.object;
            if let Err(e) = self.remove_rights(db, g.holder) {
                result = Err(e)
            }
        }
        result
    }

    fn finish_revoke(&mut self, mut outcome: RevokeOutcome) -> io::Result<()> {
        // An update or removal already in progress may have retired these
        // IDs. Never remove the store rights of a later reinstall.
        let active: HashSet<_> = self.state.grants.iter().map(|g| g.id).collect();
        outcome.revoked_grants.retain(|g| active.contains(&g.id));
        if outcome.revoked_grants.is_empty() {
            return Ok(());
        }
        self.step("revoked in memory");
        let mut state = self.state.clone();
        let revoked: HashSet<_> = outcome.revoked_grants.iter().map(|g| g.id).collect();
        state.grants.retain(|g| !revoked.contains(&g.id));
        let save = self.save(state);
        // Even a persistence error must not leave the live channels usable.
        let removed = self.revoke_stores(&outcome);
        self.control.notify(outcome);
        save.and(removed)
    }

    fn remove_app(&mut self, app: AppId) -> io::Result<()> {
        let mut state = self.state.clone();
        let record =
            find_app_mut(&mut state, app).ok_or_else(|| io::Error::other("unknown app"))?;
        if record.installed.take().is_none() {
            return Err(io::Error::other("app not installed"));
        }
        record.removed = true;
        let mut table = GrantTable::load(&state).map_err(io::Error::other)?;
        let outcome = table.revoke_all_for_holder(app);
        table.sync_to_state(&mut state);
        self.save(state)?;
        self.control.publish(table)?;
        let mut stopped = Ok(());
        let launches: Vec<_> = self
            .launches
            .iter()
            .filter(|(_, a)| **a == app)
            .map(|(&id, _)| id)
            .collect();
        for id in launches {
            self.launches.remove(&id);
            let process = self.processes.lock().unwrap().app(id);
            if let Some(process) = process
                && let Err(e) = process.stop(ExitReason::Revoked)
            {
                stopped = Err(e)
            }
            self.step("app stopped");
        }
        self.revoke_stores(&outcome).and(stopped)
    }

    fn offer(&mut self, path: &Path) -> io::Result<Offer> {
        let stage = pkg::unpack_file(path, &self.apps).map_err(io::Error::other)?;
        self.step("package unpacked");
        let manifest = stage.header().parse_manifest().map_err(io::Error::other)?;
        let support = manifest.check_runtime_support();
        support.ensure_installable().map_err(io::Error::other)?;
        let key = &manifest.app.publisher;
        let old = find_app_by_identity(&self.state, key, &manifest.app.name)
            .filter(|a| a.installed.is_some());
        let installed = old.and_then(|a| a.installed.as_ref());
        if installed.is_some_and(|i| i.version >= manifest.app.version) {
            return Err(io::Error::other("update version must increase"));
        }
        let diff = old
            .map(|a| self.manifest(a).map(|m| m.compare_needs(&manifest)))
            .transpose()?;
        let mut choices = Choices {
            allow_jit: manifest.rights.needs.contains(&Right::Jit)
                || (manifest.rights.optional.contains(&Right::Jit)
                    && installed.is_some_and(|i| i.allow_jit)),
            ..Choices::default()
        };
        let mut targets = HashSet::new();
        for db in &manifest.databases {
            let id = db.target.id();
            if !targets.insert(id) {
                return Err(io::Error::other("duplicate database target"));
            }
            let mut choice = DatabaseChoice::default();
            if let Some(app) = old
                && let Some(g) = self
                    .state
                    .grants
                    .iter()
                    .find(|g| g.holder == app.id && g.object == GrantObject::Database(id))
            {
                if matches!(g.from, GrantSource::PassedOnBy(_)) {
                    return Err(io::Error::other("database already granted by another app"));
                }
                choice.spaces = g.choices.spaces.clone();
                choice.until = g.until.clone();
                let previous = g
                    .choices
                    .accepted_optional
                    .iter()
                    .map(|s| pkg::parse_database_need(s, 1))
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(io::Error::other)?;
                choice.accepted_optional = db.preserve_accepted_optional(&previous);
            }
            choices.databases.insert(db.name.clone(), choice);
        }
        let offer = Offer {
            owner: self.owner.clone(),
            generation: self.state.generation,
            new_publisher: !is_known_publisher(&self.state, key),
            previous_version: installed.map(|i| i.version),
            diff,
            manifest,
            stage,
            unavailable: support.unavailable_optional,
            choices,
        };
        self.check_choices(&offer, &offer.choices)?;
        Ok(offer)
    }

    fn check_choices(&mut self, offer: &Offer, choices: &Choices) -> io::Result<()> {
        let m = &offer.manifest;
        if choices.allow_jit
            && !m.rights.needs.contains(&Right::Jit)
            && !m.rights.optional.contains(&Right::Jit)
        {
            return Err(io::Error::other("jit not declared"));
        }
        if !choices.allow_jit && m.rights.needs.contains(&Right::Jit) {
            return Err(io::Error::other("jit required"));
        }
        if choices
            .databases
            .keys()
            .any(|name| m.database_by_name(name).is_none())
        {
            return Err(io::Error::other("unknown database choice"));
        }
        let dir = offer.stage.staging_dir();
        for db in &m.databases {
            let id = db.target.id();
            let existing = find_database(&self.state, &id);
            let schema = match db.source {
                DatabaseSource::Defines { .. } => {
                    if let Some(saved) = existing
                        && (saved.schema_hash != schema_hash(dir)?
                            || saved.schema_hash != schema_hash(&self.database(&id))?)
                    {
                        return Err(io::Error::other("schema changes are not supported"));
                    }
                    dir.to_owned()
                }
                DatabaseSource::Uses(_) => {
                    if existing.is_none() {
                        return Err(io::Error::other(format!("unknown database {}", db.target)));
                    }
                    self.database(&id)
                }
            };
            let choice = &choices.databases[&db.name];
            let grant = store_grant(Some(db), &choice.record())?;
            self.check(&schema, dir, m, db, grant)?;
        }
        Ok(())
    }

    fn accept(&mut self, offer: Offer, mut choices: Choices, silent: bool) -> io::Result<AppId> {
        if !Arc::ptr_eq(&offer.owner, &self.owner) || offer.generation != self.state.generation {
            return Err(io::Error::other("stale offer"));
        }
        for (name, default) in &offer.choices.databases {
            choices
                .databases
                .entry(name.clone())
                .or_insert_with(|| default.clone());
        }
        if choices != offer.choices {
            self.check_choices(&offer, &choices)?
        }
        let manifest = &offer.manifest;
        let meta = &manifest.app;
        let before = self.state.clone();
        let mut reserved = before.clone();
        let app = allocate_app(&mut reserved, meta.publisher, meta.name.clone())
            .map_err(io::Error::other)?;
        record_publisher(&mut reserved, meta.publisher, now_unix_secs());
        let mut new_db = None;
        if let Some(db) = manifest.defining_database()
            && find_database(&reserved, &db.target.id()).is_none()
        {
            // Only a directory created by this installation may be removed on rollback.
            if self.database(&db.target.id()).try_exists()? {
                return Err(io::Error::other("unregistered database directory exists"));
            }
            let mut device_key = [0; 32];
            getrandom::fill(&mut device_key).map_err(|e| io::Error::other(e.to_string()))?;
            let record = DatabaseRecord {
                id: db.target.id(),
                defining_app: app,
                name: db.name.clone(),
                device_key,
                schema_hash: schema_hash(offer.stage.staging_dir())?,
            };
            reserved.databases.push(record.clone());
            new_db = Some(record);
        }
        let mut after = reserved.clone();
        let record = find_app_mut(&mut after, app).unwrap();
        record.removed = false;
        record.installed = Some(InstalledApp {
            package_hash: offer.stage.header().index_hash,
            version: meta.version,
            allow_jit: choices.allow_jit,
        });
        let dropped = self.plan_grants(&mut after, app, &offer, &choices)?;
        encode_state_bytes(&after).map_err(io::Error::other)?;
        self.check_capacity(app, manifest, &after)?;
        let target = offer.stage.target_dir();
        let existed = target.try_exists()?;
        let result = (|| {
            if new_db.is_some() {
                self.stage_schema(offer.stage.staging_dir())?
            }
            if !silent {
                self.save(reserved)?;
            }
            if let Some(db) = &new_db {
                self.finish_schema(db)?;
            }
            offer.stage.commit().map_err(io::Error::other)?;
            self.step("package renamed");
            if let Some(db) = &new_db {
                self.start_store(db)?;
            }
            if silent {
                self.save(after.clone())?;
            }
            for db in &manifest.databases {
                self.reconcile(db.target.id(), &after, Some(app))?;
            }
            if !silent {
                self.save(after.clone())?;
            }
            Ok::<_, io::Error>(())
        })();
        if let Err(e) = result {
            // The old package is retained even during silent replacement. Restore
            // both the durable version and any stores already changed in this call.
            if self.state.generation != before.generation {
                self.save(before.clone())?;
                for db in &manifest.databases {
                    let id = db.target.id();
                    if find_database(&before, &id).is_some()
                        && self.reconcile(id, &before, Some(app)).is_err()
                    {
                        self.stop_store(id)?;
                    }
                }
            }
            if let Some(db) = new_db {
                self.stop_store(db.id)?;
                let dir = self.database(&db.id);
                if dir.try_exists()? {
                    pkg::remove_readonly_tree(&dir)?;
                }
            }
            self.discard_schema()?;
            if !existed && target.try_exists()? {
                pkg::remove_readonly_tree(&target)?;
            }
            return Err(e);
        }
        self.control
            .publish(GrantTable::load(&after).map_err(io::Error::other)?)?;
        self.revoke_stores(&dropped)?;
        Ok(app)
    }

    fn plan_grants(
        &self,
        state: &mut BrokerState,
        holder: AppId,
        offer: &Offer,
        choices: &Choices,
    ) -> io::Result<RevokeOutcome> {
        let mut grants = GrantTable::load(state).map_err(io::Error::other)?;
        let mut dropped = RevokeOutcome::default();
        let old = offer
            .previous_version
            .map(|_| self.manifest(find_app(&self.state, holder).unwrap()))
            .transpose()?;
        let mut revoke = vec![];
        for g in grants.grants_for_holder(holder) {
            let GrantObject::Database(id) = g.object;
            if matches!(g.from, GrantSource::PassedOnBy(_)) {
                continue;
            }
            let Some(db) = offer
                .manifest
                .databases
                .iter()
                .find(|d| d.target.id() == id)
            else {
                revoke.push(g.id);
                continue;
            };
            let choice = &choices.databases[&db.name];
            let previous = old.as_ref().and_then(|m| m.database_by_target(&db.target));
            // A derived grant cannot outlive the rights from which it was made.
            if store_grant(previous, &g.choices)? != store_grant(Some(db), &choice.record())? {
                revoke.extend(
                    grants
                        .iter()
                        .filter(|child| child.from == GrantSource::PassedOnBy(g.id))
                        .map(|child| child.id),
                );
            }
        }
        for id in revoke {
            dropped
                .revoked_grants
                .extend(grants.revoke(id).revoked_grants);
        }
        let now = now_unix_secs();
        for db in &offer.manifest.databases {
            let id = db.target.id();
            let choice = &choices.databases[&db.name];
            if matches!(choice.until, GrantUntil::Date(t) if t <= now)
                || choice.until == GrantUntil::Once
            {
                return Err(io::Error::other("invalid grant lifetime"));
            }
            if let Some(g) = grants.grant_for_holder_and_db(holder, &id) {
                if g.until != choice.until {
                    return Err(io::Error::other("updates preserve grant lifetime"));
                }
                grants
                    .update_choices(g.id, choice.record())
                    .map_err(io::Error::other)?;
            } else if old
                .as_ref()
                .is_none_or(|m| m.database_by_target(&db.target).is_none())
            {
                // A version change must never silently recreate a revoked grant.
                grants
                    .issue(
                        holder,
                        GrantObject::Database(id),
                        GrantSource::Install,
                        choice.until.clone(),
                        choice.record(),
                        now,
                    )
                    .map_err(io::Error::other)?;
            }
        }
        grants.sync_to_state(state);
        Ok(dropped)
    }
}

impl DatabaseChoice {
    fn record(&self) -> GrantChoices {
        GrantChoices {
            spaces: self.spaces.clone(),
            accepted_optional: self
                .accepted_optional
                .iter()
                .map(ToString::to_string)
                .collect(),
            explicit_tables: vec![],
            passed_on_name: None,
        }
    }
}
