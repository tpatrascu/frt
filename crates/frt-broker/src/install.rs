//! Package management. One worker owns the home lock, writes the state and changes rights.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::ffi::OsString;
use std::fs;
use std::io;
use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use frt_package::{self as pkg, DatabaseNeed};
use frt_sandbox::{
    Limits,
    bwrap::MountLayout,
    checks::{StartupCheckConfig, StartupChecks},
    systemd::StdioMode,
};

use frt_ipc::Secret32;
use frt_store::sync::Decision;
use frt_sync::crypto::{ConnectionKey, DeviceKey, DeviceSecret, PersonKey};
use frt_sync::decide::Wish;

use crate::{
    Broker, BrokerPaths,
    flow::{Access, Rights, SpaceKey},
    grants::*,
    names::Names,
    offer::{Offer, Offers, what_matters},
    pairing::Pairing,
    person::{Person, connection_key},
    pressure::Memory,
    process::{ExitReason, Process, ProcessTable, Times, spawn_app},
    proto::{store_control::Call, *},
    reconcile::{Start, directory, grant_rights, schema_hash, store_grant, table_text},
    serve::{
        BrokerLoop, InitialBrokerState, LOOP_TIMEOUT, Launch, LoopControl, Management, PairNews,
        StoreStatus, SyncSettings,
    },
    sharing::{WantedList, WantedSigners},
    shell::{Shows, Ui, UiThread},
    shell_proto::GrantInfo,
    spaces::{Directory, Spaces},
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
    pub allow_background: bool,
    /// Overrides by local database name. Omitted entries keep the offered defaults.
    pub databases: BTreeMap<String, DatabaseChoice>,
}

/// The device that a database of this computer is.
pub(crate) fn own_device(db: &DatabaseRecord) -> DeviceKey {
    DeviceSecret::from_seed(db.device_seed.0).public()
}

pub(crate) fn limits_of(app: &AppRecord) -> Limits {
    (app.limits.as_ref()).map_or(Limits::APP_DEFAULT, |l| Limits {
        memory_max_bytes: l.memory,
        tasks_max: l.threads,
        cpu_weight: l.weight,
    })
}

pub(crate) enum Work {
    Run(Box<dyn FnOnce(&mut Manager) + Send>),
    Expired(RevokeOutcome),
    Restart(u64),
    ForgetLaunch(u64),
    /// The loop has changed the weight of this process.
    KeepWeight(Arc<Process>),
    /// Start the store of this database, on a thread of its own.
    StartStore {
        db: DatabaseId,
        run: u64,
    },
    /// The same for the sync service.
    StartSync {
        run: u64,
    },
    /// The list of members is different from the one in the file.
    KeepSpaces,
    /// Somebody wants to join a space, with this request.
    Admit {
        db: DatabaseId,
        request: Vec<u8>,
    },
    /// Somebody wants to leave a space.
    LetGo {
        db: DatabaseId,
        request: Vec<u8>,
    },
    /// Say who may use the mailbox of a space.
    SignList(Box<WantedList>),
    /// See to it that exactly the owners of a space can do that.
    RenewSigners(Box<WantedSigners>),
    /// It is open. Now it needs its rights.
    StoreOpened {
        db: DatabaseId,
        run: u64,
    },
    /// Something about another device of the user, see [`crate::pairing`].
    Pair {
        number: u64,
        news: PairNews,
    },
    /// The other device gets the next space.
    PairNext {
        number: u64,
    },
    /// Another app is here, so spaces that have waited for it can come.
    JoinOffered,
    /// The answer to [`LoopControl::need`].
    Served {
        number: u64,
        result: io::Result<u64>,
    },
    Stop,
}
pub(crate) struct Worker {
    tx: mpsc::Sender<Work>,
    thread: JoinHandle<Stopped>,
}

/// What must outlive the worker.
pub(crate) struct Stopped {
    /// With the exclusive lock of the home.
    _disk: StateStore,
    starts: Vec<Start>,
}

impl Stopped {
    /// Call this after the loop and all processes have ended, because the threads wait for them. A
    /// store that starts meanwhile is cancelled and ends with its thread.
    pub fn join_starts(&mut self) {
        for start in self.starts.drain(..) {
            let _ = start.thread.join();
        }
    }
}

impl Worker {
    pub fn stop(self) -> Option<Stopped> {
        let _ = self.tx.send(Work::Stop);
        self.thread.join().ok()
    }
}

/// What the worker and offers share. Only the worker changes the folders outside staging.
pub(crate) struct Context {
    pub apps: PathBuf,
    pub databases: PathBuf,
    pub paths: BrokerPaths,
    pub control: LoopControl,
    pub times: Times,
    /// See [`Context::person`]. Only pairing ever replaces it.
    person: Mutex<Arc<Person>>,
    /// Whom others see when the sync service connects to them. It alone has the secret key.
    pub connection: ConnectionKey,
    /// The folder of the sync service.
    pub sync: PathBuf,
    /// Who is in which space.
    pub directory: Arc<Directory>,
    /// Identifies this broker in its offers.
    pub owner: Arc<()>,
    steps: Option<StepHook>,
    sequence: Arc<AtomicU64>,
}

impl Context {
    /// Who uses this computer.
    pub fn person(&self) -> Arc<Person> {
        let person = self.person.lock().unwrap_or_else(|err| err.into_inner());
        Arc::clone(&person)
    }

    /// From now on, this computer belongs to somebody else. Stores that run have to start again.
    pub fn set_person(&self, person: Person) {
        let mut before = self.person.lock().unwrap_or_else(|err| err.into_inner());
        *before = Arc::new(person);
    }

    pub fn next_id(&self) -> u64 {
        self.sequence.fetch_add(1, Ordering::Relaxed) + 1
    }

    pub fn step(&self, name: &'static str) {
        if let Some(hook) = &self.steps {
            hook(name);
        }
    }

    pub fn is_current(&self, offer: &Offer, state: &BrokerState) -> bool {
        Arc::ptr_eq(&offer.owner, &self.owner) && *offer.state == what_matters(state)
    }
}

struct AppStart {
    holder: AppId,
    args: Vec<OsString>,
    stdio: StdioMode,
}

pub(crate) struct Manager {
    pub(crate) disk: StateStore,
    pub state: BrokerState,
    /// Grants were taken away, but the file still has them.
    unsaved: bool,
    pub context: Arc<Context>,
    pub processes: Arc<Mutex<ProcessTable>>,
    launches: HashMap<u64, AppStart>,
    ui: Option<Ui>,
    pub tx: mpsc::Sender<Work>,
    rx: mpsc::Receiver<Work>,
    /// What arrived while the worker waited for a store.
    backlog: VecDeque<Work>,
    /// The last start of each database.
    pub starts: HashMap<DatabaseId, Start>,
    /// The same of the sync service.
    pub sync_start: Option<Start>,
    /// Another device of the user, while the two become a pair.
    pub pairing: Option<Pairing>,
    /// What each store has said last about its spaces.
    pub states: HashMap<SpaceKey, SpaceStateRecord>,
}

impl Deref for Manager {
    type Target = Context;
    fn deref(&self) -> &Context {
        &self.context
    }
}

/// Let the worker do something, and wait for it.
pub(crate) fn manage<T: Send + 'static>(
    worker: &mpsc::Sender<Work>,
    f: impl FnOnce(&mut Manager) -> io::Result<T> + Send + 'static,
) -> io::Result<T> {
    let (tx, rx) = mpsc::channel();
    let job = Box::new(move |manager: &mut Manager| _ = tx.send(f(manager)));
    let sent = worker.send(Work::Run(job));
    sent.map_err(|_| io::Error::other("management worker stopped"))?;
    rx.recv().map_err(io::Error::other)?
}

/// Take a grant away, with all that came from it.
pub(crate) fn revoke(
    control: &LoopControl,
    worker: &mpsc::Sender<Work>,
    grant: GrantId,
) -> io::Result<RevokeOutcome> {
    // Deny even while the worker is busy with an unrelated package.
    let outcome = control.revoke_grant(grant);
    manage(worker, move |manager| {
        manager.finish_revoke(Some(grant), &outcome)?;
        Ok(outcome)
    })
}

impl Broker {
    /// Repair what a crash has left. Stores start when somebody needs them.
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
        disk.set_step_hook(steps.clone());
        let person = Person::open(disk.broker_dir(), state.databases.is_empty())?;
        let sync = disk.home_dir().join("sync");
        directory(&sync)?;
        let connection = connection_key(&sync)?;
        let own: Vec<_> = (state.databases.iter())
            .map(|db| (db.id, own_device(db)))
            .collect();
        let directory = Directory::new(Spaces::load(disk.broker_dir(), &own));
        let report = StartupChecks::run(&StartupCheckConfig {
            bwrap_path: paths.bwrap_path.clone(),
            launch_bin: Some(paths.launch_bin.clone()),
            escape_bin: Some(paths.escape_bin.clone()),
            quick_escape_timeout: Duration::from_secs(10),
        })
        .map_err(io::Error::other)?;
        let processes = Arc::new(Mutex::new(ProcessTable::default()));
        let (tx, rx) = mpsc::channel();
        let sequence = Arc::new(AtomicU64::new(0));
        let event_loop = BrokerLoop::spawn_managed(
            InitialBrokerState {
                app_channels: vec![],
                store_channels: vec![],
                listeners: vec![],
                processes: processes.clone(),
                grants: GrantTable::new(),
                db_name_map: HashMap::new(),
            },
            Some(Management {
                worker: tx.clone(),
                steps: steps.clone(),
                numbers: sequence.clone(),
                memory: Memory::new(paths.pressure_file.clone(), paths.meminfo_file.clone()),
                sync: SyncSettings {
                    directory: Arc::clone(&directory),
                    network: state.network.clone(),
                },
            }),
            times,
        )?;
        let context = Arc::new(Context {
            apps: disk.home_dir().join("apps"),
            databases: disk.home_dir().join("databases"),
            paths,
            control: event_loop.control(),
            times,
            person: Mutex::new(Arc::new(person)),
            connection,
            sync,
            directory: Arc::clone(&directory),
            owner: Arc::new(()),
            steps,
            sequence,
        });
        let ui = context.paths.ui.clone();
        let ui = ui.map(|paths| {
            let changes = directory.log().subscribe();
            UiThread::start(paths, event_loop.control(), tx.clone(), changes)
        });
        let ui = ui.transpose()?;
        let mut manager = Manager {
            disk,
            state,
            unsaved: false,
            context: context.clone(),
            processes: processes.clone(),
            launches: HashMap::new(),
            ui: ui.as_ref().map(|thread| thread.ui.clone()),
            tx: tx.clone(),
            rx,
            backlog: VecDeque::new(),
            starts: HashMap::new(),
            sync_start: None,
            pairing: None,
            states: HashMap::new(),
        };
        let thread = thread::Builder::new()
            .name("frt-management".into())
            .spawn(move || {
                manager.work();
                let starts = manager.starts.into_values().chain(manager.sync_start);
                let starts: Vec<_> = starts.collect();
                for start in &starts {
                    start.cancelled.store(true, Ordering::SeqCst);
                }
                Stopped {
                    _disk: manager.disk,
                    starts,
                }
            })?;
        let broker = Self {
            worker: Some(Worker { tx, thread }),
            ui,
            offers: Some(Offers::new(context)),
            report,
            event_loop,
            processes,
            directory: Some(directory),
        };
        broker.manage(Manager::startup)?;
        Ok(broker)
    }

    pub(crate) fn manage<T: Send + 'static>(
        &self,
        f: impl FnOnce(&mut Manager) -> io::Result<T> + Send + 'static,
    ) -> io::Result<T> {
        let worker = self.worker.as_ref();
        let worker =
            worker.ok_or_else(|| io::Error::other("fixed broker has no package worker"))?;
        manage(&worker.tx, f)
    }

    pub fn state(&self) -> io::Result<BrokerState> {
        self.manage(|m| Ok(m.state.clone()))
    }
    pub fn store_apps(&self, id: DatabaseId) -> io::Result<Vec<AppGrant>> {
        self.manage(move |m| m.store_apps(id))
    }
    pub fn store_status(&self, id: DatabaseId) -> io::Result<StoreStatus> {
        self.event_loop.control().store_status(id)
    }
    /// The person who uses this computer. Members of spaces know them by this key.
    pub fn person(&self) -> io::Result<PersonKey> {
        self.manage(|m| Ok(m.person().key()))
    }
    /// Whom others see when this computer connects to them.
    pub fn connection_key(&self) -> io::Result<ConnectionKey> {
        self.manage(|m| Ok(m.connection))
    }
    /// Begin a new space and return its number. It is random, so that spaces from different
    /// computers never have the same one. If it exists nevertheless, the store refuses it.
    pub fn create_space(&self, id: DatabaseId) -> io::Result<u64> {
        let mut number = [0; 8];
        getrandom::fill(&mut number).map_err(|e| io::Error::other(e.to_string()))?;
        let space = u64::from_le_bytes(number);
        self.create_space_numbered(id, space)?;
        Ok(space)
    }
    /// The same with a chosen number, for tests whose apps know it in advance.
    #[doc(hidden)]
    pub fn create_space_numbered(&self, id: DatabaseId, space: u64) -> io::Result<()> {
        self.manage(move |m| {
            let run = m.need_store(id)?;
            m.command(run, Call::CreateSpace { space })
        })
    }
    /// Decide something about the members or devices of a space, as the person who uses this
    /// computer. If other changes are faster each time, the answer is [`Decision::Again`]. Everywhere
    /// but on the home of the space, the decision can still be refused later.
    pub fn govern(&self, id: DatabaseId, space: u64, wish: Wish) -> io::Result<Decision> {
        self.manage(move |m| m.govern(id, space, &wish))
    }
    /// Limits for all processes of an app, or `None` for the usual ones. The weight and the time for
    /// unread changes count at once, memory and threads from the next start.
    pub fn set_limits(&self, app: AppId, limits: Option<AppLimits>) -> io::Result<()> {
        self.manage(move |m| m.set_limits(app, limits))
    }
    pub fn remove_app(&self, app: AppId) -> io::Result<()> {
        self.manage(move |m| m.remove_app(app))
    }
    pub fn revoke(&self, grant: GrantId) -> io::Result<RevokeOutcome> {
        let worker = self.worker.as_ref();
        let worker = worker.ok_or_else(|| io::Error::other("fixed broker"))?;
        revoke(&self.event_loop.control(), &worker.tx, grant)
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
        self.manage(move |m| m.launch(app, args, stdio))
    }
}

impl Manager {
    pub fn launch(
        &mut self,
        holder: AppId,
        args: Vec<OsString>,
        stdio: StdioMode,
    ) -> io::Result<u64> {
        let id = self.next_id();
        let start = AppStart {
            holder,
            args,
            stdio,
        };
        self.start_app(id, id, &start)?;
        self.launches.insert(id, start);
        Ok(id)
    }

    /// The apps that have been started, with the last launch of each.
    pub fn running(&self) -> BTreeMap<AppId, u64> {
        let mut launches: Vec<_> = self.launches.iter().collect();
        launches.sort_by_key(|(launch, _)| **launch);
        let launches = launches.into_iter();
        launches
            .map(|(&launch, app)| (app.holder, launch))
            .collect()
    }

    /// A copy of all rights and members, for the map of data flows.
    pub fn rights(&self) -> io::Result<Rights> {
        let mut apps = BTreeMap::new();
        for app in self.state.apps.iter().filter(|app| app.installed.is_some()) {
            let manifest = self.manifest(app)?;
            let grants = self.state.grants.iter();
            let accesses = grants.filter(|grant| grant.holder == app.id).map(|grant| {
                let GrantObject::Database(database) = grant.object;
                let rights = grant_rights(&manifest, grant)?;
                Ok(Access::new(database, &rights))
            });
            apps.insert(app.id, accesses.collect::<io::Result<_>>()?);
        }
        let (spaces, is_complete) = self.directory.lock().audiences();
        Ok(Rights {
            apps,
            spaces,
            is_complete,
        })
    }

    /// What the apps, databases, spaces and people are called.
    pub fn names(&self) -> Names {
        let apps = self.state.apps.iter();
        let databases = self.state.databases.iter();
        Names {
            apps: apps.map(|app| (app.id, app.name.clone())).collect(),
            databases: databases.map(|db| (db.id, db.name.clone())).collect(),
            spaces: self.directory.lock().names(),
            people: (self.state.people.iter())
                .map(|given| (PersonKey(given.person), given.name.clone()))
                .collect(),
        }
    }

    /// What an app may do, for the settings.
    pub fn grant_infos(&self, app: AppId) -> io::Result<Vec<GrantInfo>> {
        let holder = find_app(&self.state, app).ok_or_else(|| io::Error::other("unknown app"))?;
        // Without a package, an app has no grants either.
        if holder.installed.is_none() {
            return Ok(vec![]);
        }
        let manifest = self.manifest(holder)?;
        let grants = self.state.grants.iter().filter(|grant| grant.holder == app);
        let names = self.names();
        let info = |grant: &GrantRecord| {
            let GrantObject::Database(id) = grant.object;
            let database = find_database(&self.state, &id);
            let name = database.map_or("?", |database| &database.name);
            let rights = grant_rights(&manifest, grant)?;
            let tables = rights.tables.iter().map(table_text);
            let spaces = grant.choices.spaces.as_ref();
            let spaces =
                spaces.map(|ids| ids.iter().map(|&space| names.space((id, space))).collect());
            Ok(GrantInfo {
                id: grant.id,
                app,
                needs: format!("{name}: {}", tables.collect::<Vec<_>>().join("; ")),
                spaces,
            })
        };
        grants.map(info).collect()
    }

    /// Until the user can choose, the first space that the app may see.
    fn shows(&self, app: AppId) -> Shows {
        let grants = self.state.grants.iter().filter(|grant| grant.holder == app);
        let mut spaces = grants.filter_map(|grant| grant.choices.spaces.as_ref()?.first());
        let number = self.person().key().0.first_chunk().copied();
        Shows {
            space: spaces.next().copied(),
            me: number.map_or(0, u64::from_le_bytes),
        }
    }

    /// Where windows, tabs and panes were. Only the UI service knows what it means.
    pub fn set_layout(&mut self, layout: Vec<u8>) -> io::Result<()> {
        if self.state.layout == layout {
            return Ok(());
        }
        let state = BrokerState {
            layout,
            ..self.state.clone()
        };
        self.save(state)
    }

    pub fn is_current(&self, offer: &Offer) -> bool {
        self.context.is_current(offer, &self.state)
    }

    fn work(&mut self) {
        loop {
            let work = match self.backlog.pop_front() {
                Some(work) => work,
                None => match self.rx.recv() {
                    Ok(work) => work,
                    Err(_) => return,
                },
            };
            match work {
                Work::Run(job) => job(self),
                Work::Restart(id) => {
                    if let Some(start) = self.launches.get(&id)
                        && let Err(e) = self.start_app(id, self.next_id(), start)
                    {
                        eprintln!("frt-broker: restarting launch {id}: {e}");
                        self.control.restart_failed(id);
                    }
                }
                Work::ForgetLaunch(id) => {
                    self.launches.remove(&id);
                    if let Some(ui) = &self.ui {
                        ui.gone(id);
                    }
                }
                Work::Expired(outcome) => {
                    if let Err(e) = self.finish_revoke(None, &outcome) {
                        eprintln!("frt-broker: grant expiry failed: {e}")
                    }
                }
                Work::StartStore { db, run } => self.start_store(db, run),
                Work::StoreOpened { db, run } => self.store_opened(db, run),
                Work::StartSync { run } => self.start_sync(run),
                Work::KeepSpaces => {
                    if let Err(e) = self.keep_spaces() {
                        eprintln!("frt-broker: the members of spaces: {e}");
                    }
                }
                Work::Admit { db, request } => {
                    if let Err(e) = self.admit(db, request) {
                        eprintln!("frt-broker: a request to join: {e}");
                    }
                }
                Work::LetGo { db, request } => {
                    if let Err(e) = self.let_go(db, &request) {
                        eprintln!("frt-broker: a request to leave: {e}");
                    }
                }
                Work::SignList(wanted) => {
                    if let Err(e) = self.sign_list(*wanted) {
                        eprintln!("frt-broker: the list for a server: {e}");
                    }
                }
                Work::RenewSigners(wanted) => {
                    if let Err(e) = self.renew_signers(&wanted) {
                        eprintln!("frt-broker: the key for a server: {e}");
                    }
                }
                Work::KeepWeight(process) => {
                    if let Err(e) = process.keep_weight() {
                        eprintln!("frt-broker: weight of {}: {e}", process.unit_name());
                    }
                }
                Work::Pair { number, news } => self.pair_news(number, news),
                Work::PairNext { number } => self.pair_next(number),
                Work::JoinOffered => self.join_offered(),
                // Nobody waits for this any more.
                Work::Served { .. } => {}
                Work::Stop => return,
            }
        }
    }

    /// The number of the running store. Starts it if necessary and waits for a short time.
    pub fn need_store(&mut self, db: DatabaseId) -> io::Result<u64> {
        if find_database(&self.state, &db).is_none() {
            return Err(io::Error::other("unknown database"));
        }
        let own = self.next_id();
        self.control.need(db, own);
        // The loop answers in time. This is only for a broken one.
        let limit = Instant::now() + self.times.command + LOOP_TIMEOUT;
        loop {
            let left = limit.saturating_duration_since(Instant::now());
            match self.rx.recv_timeout(left).map_err(io::Error::other)? {
                // Only the worker itself can do what it waits for.
                Work::StartStore { db, run } => self.start_store(db, run),
                Work::StoreOpened { db, run } => self.store_opened(db, run),
                Work::StartSync { run } => self.start_sync(run),
                Work::Served { number, result } if number == own => return result,
                Work::Served { .. } => {}
                other => self.backlog.push_back(other),
            }
        }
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
        for db in &self.state.databases {
            self.finish_schema(db)?;
        }
        self.discard_schema()?;
        self.keep_spaces()?;
        self.control.publish(grants)
    }

    pub fn keep_spaces(&self) -> io::Result<()> {
        self.directory.save(self.disk.broker_dir())
    }

    fn discard_schema(&self) -> io::Result<()> {
        match fs::remove_file(self.databases.join("schema.new")) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            result => result,
        }
    }

    pub fn save(&mut self, mut state: BrokerState) -> io::Result<()> {
        state.generation = self.state.generation;
        self.disk.save(&mut state).map_err(io::Error::other)?;
        self.state = state;
        self.unsaved = false;
        Ok(())
    }

    fn start_app(&self, id: u64, run: u64, start: &AppStart) -> io::Result<()> {
        // Close or shutdown may have cancelled this while the worker was busy.
        if run != id && !self.control.restarting(id)? {
            return Ok(());
        }
        let holder = start.holder;
        let app = find_app(&self.state, holder).ok_or_else(|| io::Error::other("unknown app"))?;
        let manifest = self.manifest(app)?;
        let installed = app.installed.as_ref().unwrap();
        let names = manifest
            .databases
            .iter()
            .map(|d| (d.name.clone(), d.target.id()))
            .collect();
        let limits = limits_of(app);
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
            limits,
            &start.args,
            &[],
            start.stdio,
        )?;
        let package_hash = installed.package_hash;
        let background = installed.allow_background;
        let process = Process::new(child);
        if run != id {
            self.step("app restarting");
        }
        if let Err(e) = self.control.attach_app(
            Launch {
                id,
                run,
                holder,
                names,
                package_hash,
                background,
                weight: limits.cpu_weight,
            },
            Arc::clone(&process),
            socket,
            listener,
        ) {
            let _ = process.stop(ExitReason::Closed);
            return Err(e);
        }
        if let Some(ui) = &self.ui {
            ui.open(id, holder, &app.name, self.shows(holder));
        }
        Ok(())
    }

    fn set_limits(&mut self, app: AppId, limits: Option<AppLimits>) -> io::Result<()> {
        let mut state = self.state.clone();
        let record =
            find_app_mut(&mut state, app).ok_or_else(|| io::Error::other("unknown app"))?;
        record.limits = limits;
        let weight = limits_of(record).cpu_weight;
        // This also refuses values that are not allowed.
        self.save(state)?;
        self.control.set_weight(app, weight)?;
        // A store that is not running learns it when it starts.
        let used: Vec<_> = (self.state.grants.iter())
            .filter(|grant| grant.holder == app)
            .map(|grant| match grant.object {
                GrantObject::Database(db) => db,
            })
            .collect();
        for db in used {
            if let Some(run) = self.control.serving(db)? {
                self.reconcile(run, db, &self.state, Some(app))?;
            }
        }
        Ok(())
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

    /// Save that grants are gone, and take the rights from the stores. The event loop knows only the
    /// grants that were still active there, so `asked` is looked up in the state too.
    pub fn finish_revoke(
        &mut self,
        asked: Option<GrantId>,
        outcome: &RevokeOutcome,
    ) -> io::Result<()> {
        // An update or removal already in progress may have retired these
        // IDs. Never remove the store rights of a later reinstall.
        let mut table = GrantTable::load(&self.state).map_err(io::Error::other)?;
        let ids = outcome.revoked_grants.iter().map(|g| g.id).chain(asked);
        let outcome = RevokeOutcome {
            closed_channels: outcome.closed_channels.clone(),
            ..table.revoke_many(ids)
        };
        if outcome.revoked_grants.is_empty() && !self.unsaved {
            return Ok(());
        }
        self.step("revoked in memory");
        let revoked: HashSet<_> = outcome.revoked_grants.iter().map(|g| g.id).collect();
        let mut state = self.state.clone();
        state.grants.retain(|g| !revoked.contains(&g.id));
        let save = self.save(state.clone());
        if save.is_err() {
            // Nobody gets the rights back in the meantime, and the next save writes this too.
            self.state = BrokerState {
                generation: self.state.generation,
                ..state
            };
            self.unsaved = true;
        }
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
        // The state is saved, so nothing may stop the rest. A second try finds no app.
        let mut stopped = self.control.publish(table);
        let launches: Vec<_> = self
            .launches
            .iter()
            .filter(|(_, a)| a.holder == app)
            .map(|(&id, _)| id)
            .collect();
        for id in launches {
            self.launches.remove(&id);
            if let Err(e) = self.control.stop_app(id, ExitReason::Revoked) {
                stopped = Err(e);
            }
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

    /// The offer must be current, and the choices checked for it.
    pub fn accept(&mut self, offer: Offer, choices: Choices, silent: bool) -> io::Result<AppId> {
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
            let mut device_seed = Secret32([0; 32]);
            getrandom::fill(&mut device_seed.0).map_err(|e| io::Error::other(e.to_string()))?;
            let record = DatabaseRecord {
                id: db.target.id(),
                defining_app: app,
                name: db.name.clone(),
                device_seed,
                schema_hash: schema_hash(offer.stage.staging_dir())?,
            };
            (self.directory.lock()).add_database(record.id, own_device(&record));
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
            allow_background: choices.allow_background,
        });
        let dropped = self.plan_grants(&mut after, app, &offer, &choices)?;
        encode_state_bytes(&after).map_err(io::Error::other)?;
        // This also starts the stores that it needs, before anything changes.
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
                self.need_store(db.id)?;
            }
            if silent {
                self.save(after.clone())?;
            }
            for db in &manifest.databases {
                let id = db.target.id();
                let run = self.need_store(id)?;
                self.reconcile(run, id, &after, Some(app))?;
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
                    // Any other store takes the rights from the state when it starts.
                    if find_database(&before, &id).is_some()
                        && let Some(run) = self.control.serving(id)?
                        && self.reconcile(run, id, &before, Some(app)).is_err()
                    {
                        self.discard_store(id, run)?;
                    }
                }
            }
            if let Some(db) = new_db {
                self.abandon_store(db.id)?;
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
        let published = GrantTable::load(&after)
            .map_err(io::Error::other)
            .and_then(|grants| self.control.publish(grants));
        self.revoke_stores(&dropped).and(published)?;
        let _ = self.tx.send(Work::JoinOffered);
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
            let before = store_grant(previous, &g.choices, None)?;
            if before != store_grant(Some(db), &choice.record(), None)? {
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
    pub(crate) fn record(&self) -> GrantChoices {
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
