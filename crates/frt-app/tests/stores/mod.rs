//! A store for tests, near or far away. The same tests must have the same results with each.
//!
//! | `FRT_STORE` | The store runs |
//! | --- | --- |
//! | not set | in this process, and the library calls it directly |
//! | `channels` | in this process, behind the channels that a real app has |
//! | `process` | in another process, in its real sandbox. Needs the programs of the workspace |
#![allow(dead_code)]

use std::fs::File;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use frt_app::store_backend::{StoreBackend, StorePackage};
use frt_app::{
    Backend, Bundle, Change, Channels, Connector, LiveKey, LiveQueries, LiveQuery, LiveTable,
    NoStore, Remote, Taken, Version,
};
use frt_app_schema::AppSchema;
use frt_broker::BrokerPaths;
use frt_broker::process::{ManagedProcess, spawn_package_store};
use frt_broker::proto::store_control::Client as Control;
use frt_broker::proto::*;
use frt_broker::queries_file;
use frt_ipc::{
    AppChannel, AppLoop, ChannelFd, ChannelMode, ChannelPair, FileFd, Handle, Secret32, Socket,
};
use frt_sandbox::Limits as Memory;
use frt_sandbox::listener::SeccompListener;
use frt_sandbox::systemd::StdioMode;
use frt_store::app_schema::store_schema;
use frt_store::client::Host;
use frt_store::grant::{AppId, Grant};
use frt_store::limits::Rate;
use frt_store::own::{Identity, Role};
use frt_store::store::{Settings, Store};
use frt_sync::crypto::{DeviceSecret, PersonSecret};
use frt_sync::identity::DeviceCert;

pub const SPACE: u64 = 7;
/// Longer than anything here takes, also on a slow computer.
pub const LONG: Duration = Duration::from_secs(30);

pub fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

pub struct TempDir(pub PathBuf);

impl TempDir {
    pub fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let number = NEXT.fetch_add(1, Ordering::Relaxed);
        let name = format!("frt_app_{}_{number}", std::process::id());
        // The sandbox has a `/tmp` of its own. Measurements can choose a folder without a disk.
        let folder = std::env::var_os("FRT_TEST_FOLDER").unwrap_or("/var/tmp".into());
        let path = Path::new(&folder).join(name);
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        _ = std::fs::remove_dir_all(&self.0);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    Direct,
    Channels,
    Process,
}

impl Place {
    pub fn chosen() -> Self {
        match std::env::var("FRT_STORE").as_deref() {
            Err(_) => Self::Direct,
            Ok("channels") => Self::Channels,
            Ok("process") => Self::Process,
            Ok(other) => panic!("FRT_STORE={other} is neither `channels` nor `process`"),
        }
    }

    /// For tests that are about the channels.
    pub fn with_channels() -> Self {
        match Self::chosen() {
            Self::Direct => Self::Channels,
            chosen => chosen,
        }
    }
}

/// Everything that must survive the end of a store.
struct Setup {
    place: Place,
    schema: &'static str,
    apps: Mutex<Vec<(u64, Grant, StorePackage)>>,
    running: Mutex<Option<Running>>,
    /// What the next connections get instead of a store.
    refusals: Mutex<Vec<NoStore>>,
    connections: AtomicUsize,
    // Deleted at the end.
    folder: TempDir,
}

enum Running {
    Here { host: Host, store: Store },
    There(Box<There>),
}

struct There {
    control: Control<AppChannel>,
    process: ManagedProcess,
    monitor: Option<JoinHandle<()>>,
    numbers: u64,
    // Last, because the others still need it.
    _threads: AppLoop,
}

/// A store with one space, and any number of apps.
pub struct TestStore(Arc<Setup>);

/// An app at this store.
pub struct TestApp {
    pub backend: Arc<dyn Backend>,
    live: Followed,
}

enum Followed {
    /// Each table is a query of its own.
    Direct(Arc<StoreBackend>),
    Remote(Box<Mutex<LiveQueries>>),
}

impl TestStore {
    pub fn new(place: Place, schema: &'static str) -> Self {
        let store = Self(Arc::new(Setup {
            place,
            schema,
            apps: Mutex::default(),
            running: Mutex::new(None),
            refusals: Mutex::default(),
            connections: AtomicUsize::new(0),
            folder: TempDir::new(),
        }));
        store.0.with_running(|running| match running {
            Running::Here { store, .. } => {
                store.create_space(SPACE).unwrap();
                store
                    .pretend_role(SPACE, me().person(), Some(Role::Writer))
                    .unwrap();
            }
            Running::There(there) => {
                let made = there.control.create_space(SPACE).unwrap();
                assert!(matches!(made, StoreControlCreateSpaceReply::Ok), "{made:?}");
            }
        });
        store
    }

    /// Install an app and start it.
    pub fn install(&self, app: u64, grant: &Grant, package: StorePackage) -> TestApp {
        let setup = &self.0;
        let direct = setup.with_running(|running| setup.install(running, app, grant, &package));
        lock(&setup.apps).push((app, grant.clone(), package.clone()));
        match direct {
            Some(app) => {
                let app = Arc::new(StoreBackend::new(app, package, 1));
                TestApp {
                    backend: Arc::clone(&app) as _,
                    live: Followed::Direct(app),
                }
            }
            None => self.start(app, 1, |_| {}).0,
        }
    }

    /// Start an app again that was installed, over channels. `wake` gets the number of the wake.
    pub fn start(
        &self,
        app: u64,
        session: u64,
        wake: impl Fn(usize) + Send + Sync + 'static,
    ) -> (TestApp, Arc<Channels>) {
        let count = AtomicUsize::new(0);
        let wake = move || wake(count.fetch_add(1, Ordering::Relaxed) + 1);
        let channels = Arc::new(Channels::start(wake).unwrap());
        let connector = Broker {
            setup: Arc::clone(&self.0),
            app,
        };
        let numbers = {
            let apps = lock(&self.0.apps);
            let found = apps.iter().find(|(id, ..)| *id == app).unwrap();
            found.2.numbers().clone()
        };
        let (remote, live) = Remote::new(Arc::clone(&channels), connector, numbers, session);
        let app = TestApp {
            backend: Arc::new(remote),
            live: Followed::Remote(Box::new(Mutex::new(live))),
        };
        (app, channels)
    }

    /// End the store without any warning. The next connection starts another one.
    pub fn kill(&self) {
        match lock(&self.0.running).take() {
            None => {}
            Some(Running::Here { host, store }) => {
                drop(host);
                drop(store);
            }
            Some(Running::There(there)) => there.kill(),
        }
    }

    /// The next connections fail like this, the last one first.
    pub fn refuse(&self, reasons: impl IntoIterator<Item = NoStore>) {
        lock(&self.0.refusals).extend(reasons);
    }

    /// How many of these are left.
    pub fn refusals(&self) -> usize {
        lock(&self.0.refusals).len()
    }

    /// How often an app has connected.
    pub fn connections(&self) -> usize {
        self.0.connections.load(Ordering::Relaxed)
    }
}

fn me() -> Identity {
    Identity::for_tests(1)
}

/// Stands for the broker.
struct Broker {
    setup: Arc<Setup>,
    app: u64,
}

impl Connector for Broker {
    fn connect(&self) -> Result<[Socket; 2], NoStore> {
        if let Some(why) = lock(&self.setup.refusals).pop() {
            return Err(why);
        }
        self.setup.connections.fetch_add(1, Ordering::Relaxed);
        self.setup.with_running(|running| match running {
            Running::Here { host, store } => {
                let apps = lock(&self.setup.apps);
                let (_, _, package) = apps.iter().find(|(app, ..)| *app == self.app).unwrap();
                let app = store.open_app(AppId(self.app), package.for_store());
                let app =
                    app.unwrap_or_else(|err| panic!("the store does not open the app: {err:?}"));
                Ok(host.sockets(&Arc::new(app)).unwrap())
            }
            Running::There(there) => there.sockets(self.app),
        })
    }
}

impl Setup {
    /// Start a store if there is none. It can also have ended by itself.
    fn with_running<T>(&self, run: impl FnOnce(&mut Running) -> T) -> T {
        let mut running = lock(&self.running);
        run(running.get_or_insert_with(|| self.open()))
    }

    fn open(&self) -> Running {
        let folder = self.folder.0.join("db");
        let is_new = !folder.exists();
        std::fs::create_dir_all(&folder).unwrap();
        let mut running = match self.place {
            Place::Process => Running::There(Box::new(There::open(
                &folder,
                &self.file("schema", self.schema),
            ))),
            _ => {
                let schema = store_schema(&AppSchema::parse(self.schema).unwrap()).unwrap();
                let settings = Settings {
                    batch_rate: Rate {
                        per_second: 100_000,
                        burst: 100_000,
                    },
                    // Nothing is optimized here, and other tests run at the same time.
                    batch_time: LONG,
                    ..Settings::default()
                };
                let store = Store::open_unsynced(&folder, schema, me(), settings).unwrap();
                let host = Host::start().unwrap();
                Running::Here { host, store }
            }
        };
        if !is_new && let Running::There(there) = &mut running {
            for (app, _, package) in &*lock(&self.apps) {
                let opened = there.control.open_app(
                    *app,
                    PACKAGE,
                    false,
                    Some(open_file(&self.queries(*app, package))),
                    NAME.into(),
                    vec![NAME.into()],
                );
                let opened = opened.unwrap();
                assert!(matches!(opened, StoreControlOpenAppReply::Ok), "{opened:?}");
            }
        }
        running
    }

    fn install(
        &self,
        running: &mut Running,
        app: u64,
        grant: &Grant,
        package: &StorePackage,
    ) -> Option<frt_store::app::App> {
        match running {
            Running::Here { store, .. } => {
                let opened = store.install(AppId(app), grant, package.for_store());
                let opened = opened.unwrap();
                (self.place == Place::Direct).then_some(opened)
            }
            Running::There(there) => {
                let installed = there.control.install(
                    app,
                    PACKAGE,
                    grant.into(),
                    Some(open_file(&self.queries(app, package))),
                    NAME.into(),
                    vec![NAME.into()],
                );
                let installed = installed.unwrap();
                assert!(
                    matches!(installed, StoreControlInstallReply::Ok),
                    "{installed:?}"
                );
                None
            }
        }
    }

    fn queries(&self, app: u64, package: &StorePackage) -> PathBuf {
        let text = queries_file::write(&[(NAME, package.for_store())]).unwrap();
        self.file(&format!("queries_{app}"), &text)
    }

    fn file(&self, name: &str, text: &str) -> PathBuf {
        let path = self.folder.0.join(name);
        std::fs::write(&path, text).unwrap();
        path
    }
}

const NAME: &str = "tasks";
/// The hash of the package. The store only compares it.
const PACKAGE: [u8; 32] = [1; 32];

fn open_file(path: &Path) -> FileFd {
    let mut options = File::options();
    options.read(true);
    options.custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC);
    FileFd::from_received(options.open(path).unwrap().into()).unwrap()
}

impl There {
    fn open(folder: &Path, schema: &Path) -> Self {
        // This program is in `target/debug/build/...` or `target/debug/deps`.
        let program = |name: &str| {
            let here = std::env::current_exe().unwrap();
            let mut folders = here.ancestors().skip(1).map(|folder| folder.join(name));
            folders.find(|path| path.is_file()).unwrap_or_else(|| {
                panic!("build {name} first, for example with `cargo build --workspace`")
            })
        };
        let paths = BrokerPaths::with_defaults(
            program("frt-launch"),
            program("frt-escape"),
            program("frt-store-host"),
            // No space has a second device here.
            "frt-net",
        );
        let folder = folder.to_owned();
        let started = on_lasting_thread(move || {
            let memory = Memory::STORE_DEFAULT;
            spawn_package_store(&paths, NAME, &folder, memory, StdioMode::Piped)
        });
        let (mut process, socket, listener) = started.unwrap();
        let mut errors = process.scoped.child_mut().stderr.take().unwrap();
        thread::spawn(move || std::io::copy(&mut errors, &mut std::io::stderr()));
        let monitor = thread::spawn(move || refuse_calls(&listener));
        let threads = AppLoop::spawn(|| {}).unwrap();
        let channel = threads.add_channel(socket, 1, ChannelMode::ServiceToService);
        let control = Control::new(channel);
        let seed = [9; 32];
        let person = PersonSecret::from_seed([1; 32]);
        let cert = DeviceCert::for_device(&person, &DeviceSecret::from_seed(seed)).encode();
        let opened = control.open(open_file(schema), Secret32(seed), cert, None);
        let opened = opened.unwrap();
        assert!(matches!(opened, StoreControlOpenReply::Ok), "{opened:?}");
        Self {
            control,
            process,
            monitor: Some(monitor),
            numbers: 0,
            _threads: threads,
        }
    }

    fn sockets(&mut self, app: u64) -> Result<[Socket; 2], NoStore> {
        let pair = || ChannelPair::service_to_app().unwrap();
        let ((database, for_queries), (live, for_live)) = (pair(), pair());
        let handle = |socket: Socket| ChannelFd::from_received(socket.into_owned_fd()).unwrap();
        self.numbers += 1;
        let (database, live) = (handle(database), handle(live));
        let number = self.numbers;
        let added = (self.control).add_app(app, 1, PACKAGE, app + 10, number, database, live);
        match added {
            Ok(StoreControlAddAppReply::Ok) => Ok([for_queries, for_live]),
            Ok(StoreControlAddAppReply::Denied) => Err(NoStore::Denied),
            Err(err) => panic!("{err}: {:?}", self.process.scoped.wait()),
        }
    }

    fn kill(mut self) {
        self.process.scoped.kill().unwrap();
        self.process.scoped.wait().unwrap();
        self.monitor.take().unwrap().join().unwrap();
    }
}

/// A sandbox ends together with the thread that has started it. So this is not the thread of a
/// command, which may be over soon.
fn on_lasting_thread<T: Send + 'static>(run: impl FnOnce() -> T + Send + 'static) -> T {
    type Job = Box<dyn FnOnce() + Send>;
    static JOBS: LazyLock<Mutex<Sender<Job>>> = LazyLock::new(|| {
        let (jobs, waiting) = channel::<Job>();
        thread::spawn(move || waiting.into_iter().for_each(|job| job()));
        Mutex::new(jobs)
    });
    let (sender, result) = channel();
    let job = move || _ = sender.send(run());
    lock(&JOBS).send(Box::new(job)).unwrap();
    result.recv().unwrap()
}

/// The kernel asks about calls that the sandbox does not allow.
fn refuse_calls(listener: &SeccompListener) {
    loop {
        let mut fd = libc::pollfd {
            fd: listener.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: the kernel writes only to `fd`.
        unsafe { libc::poll(&mut fd, 1, -1) };
        match listener.try_recv() {
            Ok(Some(call)) => _ = listener.reply_eperm(call.id),
            _ if fd.revents & (libc::POLLHUP | libc::POLLERR) != 0 => return,
            _ => {}
        }
    }
}

impl Drop for Setup {
    fn drop(&mut self) {
        if let Some(Running::There(there)) = lock(&self.running).take() {
            there.kill();
        }
    }
}

impl TestApp {
    /// All rows of a query as they are now, for a table or a set of views.
    pub fn snapshot<Q: LiveQuery>(&self, query: &Q) -> (Version, Change) {
        let live = match &self.live {
            Followed::Direct(app) => return app.snapshot(query).unwrap(),
            Followed::Remote(live) => live,
        };
        let mut live = lock(live);
        let key = live.add(query).unwrap();
        let end = Instant::now() + LONG;
        let found = loop {
            assert!(
                Instant::now() < end,
                "no rows for {}: {live:?}",
                Q::INFO.name
            );
            if let Taken::Bundle(bundle) = live.next(&[], LONG) {
                let part = bundle.parts.into_iter().find(|part| part.key == key);
                if let Some(part) = part {
                    break (bundle.version, part.change);
                }
            }
            assert_eq!(live.take_ended(), []);
        };
        live.remove(key);
        found
    }

    pub fn table<Q: LiveQuery>(&self, query: Q) -> LiveTable<Q> {
        let (version, change) = self.snapshot(&query);
        let mut table = LiveTable::new();
        table.apply_bundle(Bundle { version, change }).unwrap();
        if let Followed::Remote(live) = &self.live {
            lock(live).take(&table.take_released(), Duration::ZERO);
        }
        table
    }

    /// The live queries for a pane, which owns them. The commands stay here.
    pub fn split(self) -> (Arc<dyn Backend>, LiveQueries) {
        match self.live {
            Followed::Direct(_) => panic!("this store has no channels"),
            Followed::Remote(live) => {
                let live = live.into_inner();
                (self.backend, live.unwrap_or_else(PoisonError::into_inner))
            }
        }
    }

    pub fn live(&self) -> MutexGuard<'_, LiveQueries> {
        match &self.live {
            Followed::Direct(_) => panic!("this store has no channels"),
            Followed::Remote(live) => lock(live),
        }
    }
}

/// A live query and its table, as a screen has them.
pub struct Shown<Q: LiveQuery> {
    pub key: LiveKey,
    pub table: LiveTable<Q>,
}

impl<Q: LiveQuery> Shown<Q> {
    pub fn new(live: &mut LiveQueries, query: &Q) -> Self {
        Self {
            key: live.add(query).unwrap(),
            table: LiveTable::new(),
        }
    }

    /// Apply the part of a bundle, if there is one.
    pub fn apply(&mut self, version: Version, parts: &mut Vec<frt_app::LivePart>) {
        if let Some(at) = parts.iter().position(|part| part.key == self.key) {
            let change = parts.swap_remove(at).change;
            let bundle = Bundle { version, change };
            self.table.apply_bundle(bundle).unwrap();
        }
    }
}
