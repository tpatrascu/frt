//! The devices, the queue between them, and the clock.
//!
//! Nothing happens at the same time: after each message and each command, the test waits until the
//! stores have nothing left to do. So the order of everything is known.

use std::any::Any;
use std::cell::{Cell, Ref, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use fdb::DbConfig;
use frt_app::store_backend::StoreBackend;
use frt_app::{Backend, Command, Result, Saved, execute};
use frt_app_schema::{AppSchema, schema_id};
use frt_store::app_schema::store_schema;
use frt_store::grant::AppId;
use frt_store::limits::Rate;
use frt_store::outside::Stage;
use frt_store::own::{Identity, Role, TestSpace};
use frt_store::schema::StoreSchema;
use frt_store::store::{Settings, Store};
use frt_store::sync::{Clock, Decision, Delivered, SpaceState, SyncEvent};
use frt_sync::crypto::{ConnectionKey, DeviceKey, DeviceSecret, EpochKey, PersonKey, PersonSecret};
use frt_sync::decide::Wish;
use frt_sync::identity::{DeviceCert, INVITATION_SECS, JoinRequest, SpaceDatabase};
use frt_sync::join::NewInvitation;
use frt_sync::message::{Message, WireMessage};
use frt_sync::snapshot::SnapshotReceiver;
use frt_sync::tx_fdb::FdbStore;

use crate::choice::{Choices, Kind};
use crate::conflict::Conflict;
use crate::rights::{Installed, grant};
use crate::story::{Story, name};

/// Unix time in milliseconds at the beginning of each test.
const BEGIN_MS: u64 = 1_800_000_000_000;
/// If so much has happened and nobody has come to rest, nobody will.
const MAX_STEPS: usize = 10_000;
/// A store that works for longer hangs. Nothing is optimized here, so this is much.
const HANGS: Duration = Duration::from_secs(120);

/// The `schema.sql` that a test is about.
#[derive(Debug, Clone, Copy)]
pub struct Database {
    /// As in `frt.toml`, or empty.
    pub name: &'static str,
    pub path: &'static str,
    pub text: &'static str,
}

pub(crate) struct World {
    database: Database,
    /// Stands for the database in the program.
    schema_id: String,
    schema: StoreSchema,
    home: Option<&'static str>,
    now: Cell<u64>,
    nodes: RefCell<Vec<Rc<Node>>>,
    spaces: RefCell<Vec<Space>>,
    /// Pairs that are connected now, the smaller one first.
    links: RefCell<BTreeSet<(usize, usize)>>,
    wire: RefCell<Vec<Letter>>,
    letters: Cell<u64>,
    letters_arrived: Cell<u64>,
    rules: RefCell<Vec<Rc<dyn Fn()>>>,
    /// Connections that are broken for a moment, and until when.
    broken: RefCell<BTreeMap<(usize, usize), u64>>,
    /// When the last message of a pair arrives. Those after it cannot be faster.
    last_due: RefCell<BTreeMap<(usize, usize), u64>>,
    choices: Rc<Choices>,
    story: Rc<Story>,
    /// The test has called `shuffle`.
    pub shuffled: Cell<bool>,
    /// A rule is running, so nothing may change.
    looking: Cell<bool>,
    pub compare_at_end: Cell<bool>,
}

struct Space {
    number: u64,
    name: String,
    home: usize,
    /// Also those that were removed.
    nodes: BTreeSet<usize>,
}

/// A message on its way.
struct Letter {
    from: usize,
    to: usize,
    /// When it arrives, and its number for those with the same time.
    due: (u64, u64),
    message: WireMessage,
    /// It has arrived once already.
    again: bool,
}

/// The device of a person.
struct Node {
    name: String,
    person: PersonSecret,
    seed: [u8; 32],
    identity: Identity,
    /// Unix time in milliseconds.
    clock: Arc<AtomicU64>,
    /// How much longer each message to it needs.
    slow_ms: Cell<u64>,
    events: Arc<Mutex<Vec<SyncEvent>>>,
    /// The test wants it to be connected.
    connected: Cell<bool>,
    /// The test has stopped it.
    stopped: Cell<bool>,
    installed: RefCell<Vec<Installed>>,
    /// How often its apps were started.
    starts: Cell<u64>,
    commands: RefCell<BTreeMap<(u64, u64), Sent>>,
    // The store closes before its folder is deleted.
    running: RefCell<Option<Running>>,
    folder: Folder,
}

/// A command that has become an own change.
type Sent = (Rc<dyn Any>, String);

struct Running {
    apps: Vec<Rc<App>>,
    store: Store,
}

pub(crate) struct App {
    pub name: &'static str,
    pub backend: Arc<StoreBackend>,
    /// See [`Installed::refused`].
    pub refused: Vec<String>,
}

/// Time between two lines of a test. The story also needs it if a rule fails meanwhile.
struct Passing<'a> {
    world: &'a World,
    ms: u64,
    /// So many messages had arrived before.
    before: u64,
}

impl Drop for Passing<'_> {
    fn drop(&mut self) {
        let count = self.world.letters_arrived.get() - self.before;
        // Otherwise nobody notices that time has passed.
        if count > 0 {
            let messages = match count {
                1 => "1 message arrives".into(),
                _ => format!("{count} messages arrive"),
            };
            let what = format!("{} pass", time(self.ms));
            self.world.story.add("", what, messages);
        }
    }
}

/// What happens next.
enum Next {
    /// The message at this place in the queue arrives.
    Letter(usize),
    /// Something is due in the store of this device.
    Timer(usize),
    /// This connection works again.
    Repaired((usize, usize)),
}

impl World {
    #[track_caller]
    pub fn new(
        database: &Database,
        home: Option<&'static str>,
        choices: Rc<Choices>,
        story: Rc<Story>,
    ) -> Self {
        let schema = AppSchema::parse(database.text).and_then(|schema| store_schema(&schema));
        let schema = schema.unwrap_or_else(|err| panic!("{}: {err}", database.path));
        Self {
            database: *database,
            schema_id: schema_id(database.text),
            schema,
            home,
            now: Cell::new(BEGIN_MS),
            nodes: RefCell::default(),
            spaces: RefCell::default(),
            links: RefCell::default(),
            wire: RefCell::default(),
            letters: Cell::new(0),
            letters_arrived: Cell::new(0),
            rules: RefCell::default(),
            broken: RefCell::default(),
            last_due: RefCell::default(),
            choices,
            story,
            shuffled: Cell::new(false),
            looking: Cell::new(false),
            compare_at_end: Cell::new(true),
        }
    }

    fn node(&self, at: usize) -> Rc<Node> {
        Rc::clone(&self.nodes.borrow()[at])
    }

    /// The number of a person's device.
    pub fn find(&self, person: &str) -> Option<usize> {
        let nodes = self.nodes.borrow();
        nodes.iter().position(|node| node.name == person)
    }

    pub fn name(&self, at: usize) -> String {
        self.node(at).name.clone()
    }

    pub fn person_key(&self, at: usize) -> PersonKey {
        self.node(at).person.public()
    }

    pub fn is_running(&self, at: usize) -> bool {
        self.node(at).running.borrow().is_some()
    }

    pub fn now_of(&self, at: usize) -> u64 {
        self.node(at).clock.load(Ordering::Acquire)
    }

    /// The device of a person, a new one if there is none yet.
    #[track_caller]
    pub fn person(&self, name: &str) -> usize {
        self.changes();
        if let Some(at) = self.find(name) {
            return at;
        }
        assert!(!name.trim().is_empty(), "a person needs a name");
        let at = self.nodes.borrow().len();
        let node = Node::new(name, at, self.now.get());
        let app = Installed::everything(&self.schema, &self.schema_id);
        node.installed.borrow_mut().push(app);
        self.nodes.borrow_mut().push(Rc::new(node));
        self.disturb_device(at);
        self.open(at);
        // Otherwise each start would repeat how all tables were created. That needs most of the time.
        let saved = self.with_store(at, |store| {
            store.run_unlimited(Box::new(|db| db.checkpoint()))
        });
        if let Some(Err(err)) = saved {
            panic!("cannot save the new store of {name}: {err}");
        }
        at
    }

    /// What is wrong with a device all the time.
    fn disturb_device(&self, at: usize) {
        let node = self.node(at);
        if let Some(amount) = self.choices.ask(Kind::Clock, (at, 0)) {
            let wrong = amount.clock_ms();
            let clock = node.clock.load(Ordering::Acquire);
            let clock = clock.saturating_add_signed(wrong);
            node.clock.store(clock, Ordering::Release);
            let minutes = wrong / 60_000;
            let how = if minutes < 0 { "behind" } else { "ahead" };
            let (hours, minutes) = (minutes.abs() / 60, minutes.abs() % 60);
            let note = format!("{hours} h {minutes} min {how}");
            self.story.add(&node.name, "has a wrong clock", note);
        }
        if let Some(amount) = self.choices.ask(Kind::Slow, (at, 0)) {
            node.slow_ms.set(amount.ms());
            let note = format!("{} later each time", time(amount.ms()));
            self.story.add(&node.name, "gets its messages", note);
        }
    }

    pub fn shuffle(&self) {
        self.shuffled.set(true);
        if !self.choices.active.replace(true) {
            (0..self.nodes.borrow().len()).for_each(|at| self.disturb_device(at));
        }
    }

    /// Between two lines of a test, time can pass or not.
    #[track_caller]
    fn next_line(&self) {
        self.changes();
        if let Some(amount) = self.choices.ask(Kind::Pass, (0, 0)) {
            let _passing = Passing {
                world: self,
                ms: amount.ms(),
                before: self.letters_arrived.get(),
            };
            self.play(Some(self.now.get() + amount.ms()));
        }
    }

    /// Begin a space that all of these already have. The first one is the home and the owner, unless
    /// the test says something else.
    #[track_caller]
    pub fn add_space(&self, name: &str, nodes: &[usize]) -> u64 {
        self.changes();
        let home = match self.home {
            Some(person) if nodes.len() > 1 => {
                let is_it = |&&at: &&usize| self.name(at).eq_ignore_ascii_case(person);
                *nodes.iter().find(is_it).unwrap_or_else(|| {
                    panic!("the test says `home = {person}`, who is not in {name:?}")
                })
            }
            _ => nodes[0],
        };
        let number = self.spaces.borrow().len() as u64 + 1;
        let role = |&at: &usize| match at == home {
            true => Role::Owner,
            false => Role::Writer,
        };
        let mut key = [7; 32];
        key[..8].copy_from_slice(&number.to_le_bytes());
        let new = TestSpace {
            home: self.node(home).identity.device(),
            members: (nodes.iter())
                .map(|at| (self.person_key(*at), role(at)))
                .collect(),
            devices: (nodes.iter())
                .map(|&at| self.node(at).identity.cert().clone())
                .collect(),
            key: EpochKey::from_bytes(key),
        };
        for &at in nodes {
            let created = self.with_store(at, |store| store.create_test_space(number, new.clone()));
            created.unwrap_or_else(|err| panic!("cannot create {name:?}: {err}"));
        }
        self.spaces.borrow_mut().push(Space {
            number,
            name: name.into(),
            home,
            nodes: nodes.iter().copied().collect(),
        });
        self.renew_links();
        number
    }

    fn space(&self, number: u64) -> Ref<'_, Space> {
        Ref::map(self.spaces.borrow(), |spaces| {
            let mut spaces = spaces.iter();
            let found = spaces.find(|space| space.number == number);
            found.unwrap_or_else(|| panic!("there is no space {number}"))
        })
    }

    // -----------------------------------------------------------------------------------------
    // Stores
    // -----------------------------------------------------------------------------------------

    #[track_caller]
    fn open(&self, at: usize) {
        let node = self.node(at);
        let events = Arc::clone(&node.events);
        let settings = Settings {
            clock: Clock::Manual(Arc::clone(&node.clock)),
            on_sync: Some(Arc::new(move |event| {
                let mut events = events.lock().unwrap_or_else(PoisonError::into_inner);
                events.push(event);
            })),
            // A run must not depend on how fast this computer is.
            batch_time: HANGS,
            batch_rate: Rate {
                per_second: 1_000_000,
                burst: 1_000_000,
            },
            // More would only take longer to start.
            query_threads: 2,
            ..Settings::default()
        };
        let store = Store::open_unsynced(
            &node.folder.0,
            self.schema.clone(),
            node.identity.clone(),
            settings,
        );
        let store =
            store.unwrap_or_else(|err| panic!("the store of {} does not open: {err}", node.name));
        let start = node.starts.get() + 1;
        node.starts.set(start);
        let mut apps = Vec::new();
        for (installed, number) in node.installed.borrow().iter().zip(1..) {
            let id = AppId(number);
            let app = match store.grant_of(id) {
                Ok(Some(_)) => store.open_app(id, installed.package.for_store()),
                _ => store.install(id, &installed.grant, installed.package.for_store()),
            };
            let app = app.unwrap_or_else(|err| panic!("the store refuses the app: {err}"));
            apps.push(Rc::new(App {
                name: installed.name,
                backend: Arc::new(StoreBackend::new(app, installed.package.clone(), start)),
                refused: installed.refused.clone(),
            }));
        }
        *node.running.borrow_mut() = Some(Running { apps, store });
        self.collect(at);
    }

    fn close(&self, at: usize) {
        let node = self.node(at);
        drop(node.running.take());
        // Nobody hears what it still wanted to say.
        drop(node.take_events());
    }

    #[track_caller]
    fn with_store<T>(&self, at: usize, run: impl FnOnce(&Store) -> T) -> T {
        let node = self.node(at);
        let running = node.running.borrow();
        match &*running {
            Some(running) => run(&running.store),
            None => panic!(
                "the store of {} is stopped. Begin with t.start(...)",
                node.name
            ),
        }
    }

    #[track_caller]
    pub fn add_app(&self, at: usize, name: &'static str, needs: &str) -> usize {
        self.changes();
        let grant = grant(needs, self.database.name);
        let grant = grant.unwrap_or_else(|err| panic!("the needs of {name} are wrong: {err}"));
        let node = self.node(at);
        let number = node.installed.borrow().len();
        let id = AppId(number as u64 + 1);
        let installed = self.with_store(at, |store| {
            let installed = Installed::other(store, (id, &self.schema_id), name, grant)?;
            let app = store.open_app(id, installed.package.for_store());
            Ok::<_, String>((app.map_err(|err| err.to_string())?, installed))
        });
        let (app, installed) =
            installed.unwrap_or_else(|err| panic!("the store refuses {name}: {err}"));
        let app = Rc::new(App {
            name,
            backend: Arc::new(StoreBackend::new(
                app,
                installed.package.clone(),
                node.starts.get(),
            )),
            refused: installed.refused.clone(),
        });
        if let Some(running) = &mut *node.running.borrow_mut() {
            running.apps.push(app);
        }
        node.installed.borrow_mut().push(installed);
        number
    }

    /// Wait until a store has nothing left to do, and take what it has to say to others.
    fn collect(&self, at: usize) {
        let node = self.node(at);
        self.with_store(at, |store| {
            let begin = Instant::now();
            while !store.sync_is_quiet() {
                assert!(begin.elapsed() < HANGS, "the store of {} hangs", node.name);
                std::thread::sleep(Duration::from_micros(20));
            }
        });
        for event in node.take_events() {
            match event {
                SyncEvent::Message { out, .. } => {
                    if let Some(to) = self.at(out.to) {
                        self.post(at, to, out.message);
                    }
                }
                SyncEvent::Failed { space, reason } => {
                    panic!(
                        "the store of {} has a problem in space {space}: {reason}",
                        node.name
                    )
                }
                // Whoever wants to know them asks for them.
                SyncEvent::Partners { .. }
                | SyncEvent::Spaces { .. }
                | SyncEvent::Members { .. }
                // Nobody has a server.
                | SyncEvent::Mail { .. }
                | SyncEvent::ListWanted { .. }
                | SyncEvent::SignersWanted { .. }
                | SyncEvent::State { .. } => {}
                // A device that was removed deletes its copy, and nobody else has to do anything.
                SyncEvent::SpaceGone { .. }
                | SyncEvent::Outside {
                    stage: Stage::Deleting | Stage::Gone,
                    ..
                } => {}
                // In these worlds, everybody is in the space from the beginning.
                SyncEvent::Outside { .. }
                | SyncEvent::Answer { .. }
                | SyncEvent::Asked { .. }
                | SyncEvent::LeaveAsked { .. } => panic!("nobody joins or leaves here"),
            }
        }
    }

    fn at(&self, device: DeviceKey) -> Option<usize> {
        let nodes = self.nodes.borrow();
        nodes
            .iter()
            .position(|node| node.identity.device() == device)
    }

    // -----------------------------------------------------------------------------------------
    // Connections
    // -----------------------------------------------------------------------------------------

    /// Connect everybody who can be connected now, and end all other connections.
    fn renew_links(&self) {
        let count = self.nodes.borrow().len();
        let pairs = (0..count).flat_map(|b| (0..b).map(move |a| (a, b)));
        let (meet, part): (Vec<_>, Vec<_>) = pairs.partition(|&(a, b)| self.can_meet(a, b));
        for (a, b) in part {
            if self.links.borrow_mut().remove(&(a, b)) {
                (self.wire.borrow_mut()).retain(|letter| pair(letter.from, letter.to) != (a, b));
                (self.last_due.borrow_mut()).retain(|&(from, to), _| pair(from, to) != (a, b));
                for (at, other) in [(a, b), (b, a)] {
                    if self.is_running(at) {
                        let other = self.node(other).identity.device();
                        self.with_store(at, |store| store.lost(other));
                        self.collect(at);
                    }
                }
            }
        }
        for (a, b) in meet {
            if self.links.borrow_mut().insert((a, b)) {
                for (at, other) in [(a, b), (b, a)] {
                    let other = self.node(other).identity.device();
                    self.with_store(at, |store| store.reached(other));
                    self.collect(at);
                }
            }
        }
    }

    fn can_meet(&self, a: usize, b: usize) -> bool {
        let is_there = |at| {
            let node = self.node(at);
            node.connected.get() && !node.stopped.get() && self.is_running(at)
        };
        let spaces = self.spaces.borrow();
        let mut spaces = spaces.iter();
        is_there(a)
            && is_there(b)
            && !self.broken.borrow().contains_key(&pair(a, b))
            && spaces.any(|space| space.nodes.contains(&a) && space.nodes.contains(&b))
    }

    #[track_caller]
    pub fn set_connected(&self, at: usize, connected: bool) {
        self.next_line();
        let node = self.node(at);
        if node.connected.replace(connected) != connected {
            let what = if connected { "connects" } else { "disconnects" };
            self.story.add(&node.name, what, "");
            self.renew_links();
        }
    }

    #[track_caller]
    pub fn stop(&self, at: usize) {
        self.next_line();
        let node = self.node(at);
        assert!(
            !node.stopped.replace(true),
            "the store of {} is stopped already",
            node.name
        );
        self.story.add(&node.name, "stops", "");
        self.renew_links();
        self.close(at);
    }

    #[track_caller]
    pub fn start(&self, at: usize) {
        self.changes();
        let node = self.node(at);
        assert!(
            node.stopped.replace(false),
            "the store of {} is running already",
            node.name
        );
        self.story.add(&node.name, "starts", "");
        self.open(at);
        self.renew_links();
    }

    /// End a store and start it again, as after a crash or a restart of the computer.
    fn restart(&self, at: usize) {
        let node = self.node(at);
        self.story.add(&node.name, "ends and starts again", "");
        node.stopped.set(true);
        self.renew_links();
        self.close(at);
        node.stopped.set(false);
        self.open(at);
        self.renew_links();
    }

    pub fn connect_everybody(&self) {
        for at in 0..self.nodes.borrow().len() {
            let node = self.node(at);
            node.connected.set(true);
            if node.stopped.replace(false) {
                self.open(at);
            }
        }
        self.renew_links();
    }

    /// A message to somebody who cannot be reached is lost.
    fn post(&self, from: usize, to: usize, message: WireMessage) {
        if !self.links.borrow().contains(&pair(from, to)) {
            return;
        }
        let number = self.letters.get();
        self.letters.set(number + 1);
        let mut due = self.now.get() + self.node(to).slow_ms.get();
        if let Some(amount) = self.choices.ask(Kind::Delay, (from, to)) {
            due += amount.ms();
            let what = name(&message.message);
            let note = format!("arrives {} later", time(amount.ms()));
            self.story.add(&self.names(from, to), what, note);
        }
        // Messages can be faster than those of others, but not than earlier ones of the same pair.
        let mut last_due = self.last_due.borrow_mut();
        let last = last_due.entry((from, to)).or_default();
        *last = due.max(*last);
        self.wire.borrow_mut().push(Letter {
            from,
            to,
            due: (*last, number),
            message,
            again: false,
        });
    }

    /// Of a message, for the story.
    fn names(&self, from: usize, to: usize) -> String {
        format!("{} -> {}", self.name(from), self.name(to))
    }

    // -----------------------------------------------------------------------------------------
    // Time
    // -----------------------------------------------------------------------------------------

    /// What comes first, and when. If a message and a timer have the same time, it is the message.
    fn next(&self) -> Option<(u64, Next)> {
        let now = self.now.get();
        let wire = self.wire.borrow();
        let letters = wire.iter().enumerate();
        let letter = letters.min_by_key(|(_, letter)| letter.due);
        let letter = letter.map(|(at, letter)| (letter.due.0, Next::Letter(at)));
        let nodes = self.nodes.borrow();
        let timers = nodes.iter().enumerate().filter_map(|(at, node)| {
            let running = node.running.borrow();
            let due = running.as_ref()?.store.next_sync_ms()?;
            // The clock of a device can be wrong.
            let left = due.saturating_sub(node.clock.load(Ordering::Acquire));
            Some((now + left, Next::Timer(at)))
        });
        let broken = self.broken.borrow();
        let repaired = broken.iter().min_by_key(|(_, due)| **due);
        let repaired = repaired.map(|(pair, due)| (*due, Next::Repaired(*pair)));
        let first = letter.into_iter().chain(repaired).chain(timers);
        first
            .min_by_key(|(due, _)| *due)
            .map(|(due, next)| (due.max(now), next))
    }

    /// Let everything happen until this time, or until nothing is left to happen.
    #[track_caller]
    fn play(&self, until: Option<u64>) {
        let mut sent: BTreeMap<(usize, usize), usize> = BTreeMap::new();
        for step in 0.. {
            let next = self.next();
            let next = next.filter(|(due, _)| until.is_none_or(|until| *due <= until));
            let Some((due, next)) = next else {
                break;
            };
            if step >= MAX_STEPS {
                let most = sent.iter().max_by_key(|(_, count)| **count);
                let who = most.map_or("no message is sent".into(), |((from, to), count)| {
                    let (from, to) = (self.name(*from), self.name(*to));
                    format!("{from} has sent {count} messages to {to}")
                });
                panic!("this does not come to rest: {who}");
            }
            self.set_now(due);
            match next {
                Next::Letter(at) => {
                    let letter = self.wire.borrow_mut().remove(at);
                    *sent.entry((letter.from, letter.to)).or_default() += 1;
                    self.arrive(letter);
                }
                Next::Repaired(pair) => {
                    self.broken.borrow_mut().remove(&pair);
                    self.renew_links();
                }
                Next::Timer(at) => {
                    self.with_store(at, Store::sync_now);
                    self.collect(at);
                }
            }
        }
        if let Some(until) = until {
            self.set_now(until);
        }
    }

    /// A message arrives, unless something happens to it.
    fn arrive(&self, letter: Letter) {
        let (from, to) = (letter.from, letter.to);
        if let Some(amount) = self.choices.ask(Kind::Break, (from, to)) {
            let what = name(&letter.message.message);
            let note = format!("the connection breaks for {}", time(amount.ms()));
            self.story.add(&self.names(from, to), what, note);
            let until = self.now.get() + amount.ms();
            self.broken.borrow_mut().insert(pair(from, to), until);
            // This also loses all others that are on their way.
            self.renew_links();
            return;
        }
        self.story.arrived(
            self.now.get(),
            (&self.name(from), &self.name(to)),
            &letter.message,
        );
        self.letters_arrived.set(self.letters_arrived.get() + 1);
        self.deliver(&letter);
        self.check_rules();
        if !letter.again
            && let Some(amount) = self.choices.ask(Kind::Repeat, (from, to))
            && self.links.borrow().contains(&pair(from, to))
        {
            let what = name(&letter.message.message);
            self.story.add(&self.names(from, to), what, "arrives twice");
            let number = self.letters.get();
            self.letters.set(number + 1);
            // Others can arrive before the second one.
            self.wire.borrow_mut().push(Letter {
                due: (self.now.get() + amount.ms(), number),
                again: true,
                ..letter
            });
        }
        if self.choices.ask(Kind::Restart, (to, 0)).is_some() {
            self.restart(to);
            self.check_rules();
        }
    }

    fn deliver(&self, letter: &Letter) {
        let bytes = letter.message.encode();
        self.with_store(letter.to, |store| {
            // It refuses what is about a space that it does not know. So does a real one.
            while store.deliver(&bytes) == Delivered::Busy {
                std::thread::sleep(Duration::from_micros(50));
            }
        });
        self.collect(letter.to);
    }

    fn set_now(&self, now: u64) {
        let passed = now - self.now.replace(now);
        for node in &*self.nodes.borrow() {
            node.clock.fetch_add(passed, Ordering::AcqRel);
        }
    }

    #[track_caller]
    pub fn wait(&self, time: Duration) {
        self.changes();
        let ms = u64::try_from(time.as_millis()).unwrap_or(u64::MAX);
        self.play(Some(self.now.get().saturating_add(ms)));
    }

    #[track_caller]
    pub fn settle(&self) {
        self.changes();
        self.play(None);
    }

    // -----------------------------------------------------------------------------------------
    // Rules
    // -----------------------------------------------------------------------------------------

    pub fn add_rule(&self, rule: Rc<dyn Fn()>) {
        self.rules.borrow_mut().push(rule);
    }

    pub fn forget_rules(&self) {
        drop(self.rules.take());
    }

    fn check_rules(&self) {
        let rules = self.rules.borrow().clone();
        for rule in rules {
            self.looking.set(true);
            rule();
            self.looking.set(false);
        }
    }

    /// Called before everything that changes something.
    #[track_caller]
    fn changes(&self) {
        assert!(
            !self.looking.get(),
            "a rule of t.always(...) can only read rows"
        );
    }

    // -----------------------------------------------------------------------------------------
    // Apps
    // -----------------------------------------------------------------------------------------

    #[track_caller]
    fn app(&self, at: usize, app: usize) -> Rc<App> {
        self.with_store(at, |_| ());
        let node = self.node(at);
        let running = node.running.borrow();
        let apps = running.as_ref().map(|running| &running.apps);
        Rc::clone(&apps.expect("it runs")[app])
    }

    /// An app that is about to read something.
    #[track_caller]
    pub fn reading(&self, at: usize, app: usize) -> Rc<App> {
        self.app(at, app)
    }

    #[track_caller]
    pub fn run<C: Command>(&self, at: usize, app: usize, command: C) -> Result<Saved> {
        self.next_line();
        let app = self.app(at, app);
        let before = self.own_changes(at);
        let text = describe(&command);
        let backend = Arc::clone(&app.backend) as Arc<dyn Backend>;
        let result = execute(&backend, &command);
        // The space where there is one more now is the one that the command has changed.
        let after = self.own_changes(at);
        let mut changes = after.difference(&before);
        let node = self.node(at);
        let mut note = match &result {
            Ok(_) => "changes nothing".into(),
            Err(err) => format!("fails: {err}"),
        };
        if result.is_ok()
            && let Some(&change) = changes.next()
        {
            note = format!("saved as {}", change.1);
            let sent: Sent = (Rc::new(command), text.clone());
            node.commands.borrow_mut().insert(change, sent);
        }
        if !node.connected.get() {
            note += ", not connected";
        }
        self.story.add(&node.name, text, note);
        self.collect(at);
        result.map_err(|err| app.explain(err))
    }

    /// Each space of a device, with the number of its last own change.
    fn own_changes(&self, at: usize) -> BTreeSet<(u64, u64)> {
        let spaces = self.spaces.borrow();
        let numbers = spaces.iter().map(|space| space.number);
        self.with_store(at, |store| {
            let last = |space| Some((space, store.space_state(space)?.own_last));
            numbers.filter_map(last).collect()
        })
    }

    #[track_caller]
    pub fn state(&self, at: usize, space: u64) -> SpaceState {
        let state = self.with_store(at, |store| store.space_state(space));
        state.unwrap_or_else(|| panic!("{} does not have space {space}", self.name(at)))
    }

    #[track_caller]
    pub fn conflicts(&self, at: usize) -> Vec<Conflict> {
        let node = self.node(at);
        let mut found = Vec::new();
        for (space, _) in self.own_changes(at) {
            let refusals = self.with_store(at, |store| store.refusals(space));
            let refusals = refusals.unwrap_or_else(|err| panic!("{}: {err}", node.name));
            for (number, refusal) in refusals {
                let id = (space, number);
                let command = node.commands.borrow().get(&id).cloned();
                found.push(Conflict::new(&self.schema, id, refusal, command));
            }
        }
        found
    }

    // -----------------------------------------------------------------------------------------
    // Members
    // -----------------------------------------------------------------------------------------

    /// `what` explains it in an error.
    #[track_caller]
    pub fn decide(&self, space: u64, wish: &Wish, what: &str) {
        self.next_line();
        self.story
            .add(&self.name(self.space(space).home), "decides", what);
        let home = self.space(space).home;
        let person = self.node(home).person.clone();
        let decided = self.with_store(home, |store| store.govern(space, wish, &person));
        match decided {
            Ok(Decision::Saved { .. }) => self.collect(home),
            Ok(_) => panic!("the rules do not allow this: {what}"),
            Err(err) => panic!("{what}: {err}"),
        }
    }

    /// Let a device join as over a real network, with a copy of all rows.
    #[track_caller]
    pub fn join(&self, space: u64, at: usize, role: Role) {
        self.changes();
        let (home, name, is_in) = {
            let space = self.space(space);
            (space.home, space.name.clone(), space.nodes.contains(&at))
        };
        let node = self.node(at);
        assert!(!is_in, "{} is or was in {name:?} already", node.name);
        assert!(!node.stopped.get(), "the store of {} is stopped", node.name);
        let new = NewInvitation {
            space_name: name.clone(),
            role: Some(role),
            expires: self.now_of(home) / 1_000 + INVITATION_SECS,
            database: SpaceDatabase {
                publisher: [1; 32],
                app: "Test".into(),
                database: self.database.name.into(),
                schema_hash: [2; 32],
                version: 1,
            },
            connection: ConnectionKey([3; 32]),
            addresses: Vec::new(),
        };
        let failed = |err: &dyn std::fmt::Display| -> ! {
            panic!("{} cannot join {name:?}: {err}", node.name)
        };
        let invited = self.with_store(home, |store| store.invite(space, new));
        let invited = invited.unwrap_or_else(|err| failed(&err));
        let secret = DeviceSecret::from_seed(node.seed);
        let request = JoinRequest::create(&invited, &secret, node.identity.cert().clone());
        let request = request.unwrap_or_else(|err| failed(&err));
        let person = self.node(home).person.clone();
        let response = self.with_store(home, |store| store.admit(&request, &person));
        let response = response.unwrap_or_else(|err| failed(&err));
        let Some(response) = response.filter(|response| response.accepted()) else {
            failed(&"the home refuses the invitation")
        };
        self.collect(home);
        self.story.add(&node.name, format!("joins {name:?}"), "");

        // An open store cannot fetch a copy yet. Its connections end meanwhile, as in real life.
        node.stopped.set(true);
        self.renew_links();
        self.close(at);
        let copied = self.copy(home, &node, &secret, response);
        copied.unwrap_or_else(|err| failed(&err));
        node.stopped.set(false);
        self.open(at);
        let mut spaces = self.spaces.borrow_mut();
        let joined = spaces.iter_mut().find(|other| other.number == space);
        joined.expect("it was there before").nodes.insert(at);
        drop(spaces);
        self.renew_links();
    }

    /// Fetch a copy of a space from its home into the files of a closed store.
    fn copy(
        &self,
        home: usize,
        node: &Node,
        secret: &DeviceSecret,
        response: frt_sync::message::JoinResponse,
    ) -> std::result::Result<(), frt_sync::errors::Error> {
        let config = DbConfig {
            sync_on_commit: false,
            ..DbConfig::default()
        };
        let db = Arc::new(fdb::Database::open(&node.folder.0, config)?);
        let tables = self.schema.tables().clone();
        let store = FdbStore::open_with_defaults(db, tables, self.schema.defaults())?;
        let mut receiver = SnapshotReceiver::open(&store, &node.folder.0, secret, response)?;
        loop {
            // The last request says that everything has arrived. Before that, nobody else gets a copy.
            let is_complete = receiver.is_complete();
            let request = Message::SnapshotRequest(receiver.request());
            let bytes = WireMessage::sign(secret, request).encode();
            self.with_store(home, |store| store.deliver(&bytes));
            self.with_store(home, |store| {
                while !store.sync_is_quiet() {
                    std::thread::sleep(Duration::from_micros(50));
                }
            });
            let mut has_part = false;
            for event in self.node(home).take_events() {
                match event {
                    SyncEvent::Message { out, .. } if out.to == secret.public() => {
                        if let Message::SnapshotPart(part) = &out.message.message {
                            receiver.take(part)?;
                            has_part = true;
                        }
                    }
                    SyncEvent::Message { out, .. } => {
                        if let Some(to) = self.at(out.to) {
                            self.post(home, to, out.message);
                        }
                    }
                    _ => {}
                }
            }
            if is_complete {
                break;
            }
            assert!(has_part, "the home does not give a copy");
        }
        receiver.finish(&store, None)?;
        Ok(())
    }

    // -----------------------------------------------------------------------------------------
    // Comparing
    // -----------------------------------------------------------------------------------------

    #[track_caller]
    pub fn compare(&self) {
        for space in &*self.spaces.borrow() {
            let members = self.with_store(space.home, |store| store.members(space.number));
            let members = members.unwrap_or_default();
            let is_member = |at: usize| {
                let device = self.node(at).identity.device();
                let mut devices = members.iter().flat_map(|member| &member.devices);
                devices.any(|other| *other == device)
            };
            let first = self.rows(space.home, space.number);
            let home = self.name(space.home);
            for &at in space.nodes.iter().filter(|&&at| is_member(at)) {
                let name = self.name(at);
                assert!(
                    at == space.home || self.can_meet(at, space.home),
                    "{name} is not connected with {home}, so both cannot have the same rows. \
                     Begin with t.connect(...)"
                );
                let state = self.state(at, space.number);
                assert!(
                    state.stopped.is_none(),
                    "{name} takes no changes in {:?} anymore: {:?}",
                    space.name,
                    state.stopped
                );
                assert_eq!(
                    state.confirmed_through, state.own_last,
                    "{name} has changes in {:?} that {home} has never confirmed",
                    space.name
                );
                compare(&first, &home, &self.rows(at, space.number), &name);
            }
        }
    }

    /// All rows of a space, by table.
    fn rows(&self, at: usize, space: u64) -> Tables {
        let tables = self.schema.tables().tables().map(|(_, table)| {
            let quoted = |name: &str| format!("\"{}\"", name.replace('"', "\"\""));
            let key = table.key.iter();
            let key: Vec<_> = key
                .map(|no| quoted(&table.columns[usize::from(no.0)].name))
                .collect();
            let sql = format!(
                "SELECT * FROM {} WHERE {} = {space} ORDER BY {}",
                quoted(&table.name),
                key[0],
                key.join(", ")
            );
            (table.name.clone(), key.len(), sql)
        });
        let tables: Vec<_> = tables.collect();
        let read = move |db: &Arc<fdb::Database>| {
            let mut session = fdb::SqlSession::new(Arc::clone(db));
            let mut found = Vec::new();
            for (table, key, sql) in tables {
                match session.execute(&sql)? {
                    fdb::SqlResult::Query { rows, .. } => found.push((table, key, rows)),
                    _ => unreachable!("it is a query"),
                }
            }
            Ok::<_, fdb::Error>(found)
        };
        let found = self.with_store(at, |store| store.run_unlimited(Box::new(read)));
        let found = found.unwrap_or_else(|| panic!("the store of {} has ended", self.name(at)));
        found.unwrap_or_else(|err| panic!("cannot read the rows of {}: {err}", self.name(at)))
    }
}

/// Name, number of columns in the key, and rows. The key comes first only in the order of the rows.
type Tables = Vec<(String, usize, Vec<Vec<fdb::Value>>)>;

#[track_caller]
fn compare(first: &Tables, first_name: &str, other: &Tables, other_name: &str) {
    for ((table, _, rows), (_, _, others)) in first.iter().zip(other) {
        if rows == others {
            continue;
        }
        let only = |rows: &[Vec<fdb::Value>], others: &[Vec<fdb::Value>]| {
            rows.iter().find(|row| !others.contains(row)).cloned()
        };
        panic!(
            "'{table}' is different: {first_name} has {:?}, and {other_name} has {:?}",
            only(rows, others),
            only(others, rows)
        );
    }
}

/// Two devices, in the order in which a connection is known.
fn pair(a: usize, b: usize) -> (usize, usize) {
    (a.min(b), a.max(b))
}

/// For the story.
fn time(ms: u64) -> String {
    match ms {
        0..1_000 => format!("{ms} ms"),
        _ => format!("{}.{} s", ms / 1_000, ms % 1_000 / 100),
    }
}

/// A command with its values, such as `claim_task(me: 2)`.
fn describe<C: Command>(command: &C) -> String {
    let text = format!("{command:?}");
    let values = text.split_once(" { ").map_or("", |(_, values)| values);
    let values = values.strip_suffix(" }").unwrap_or(values);
    format!("{}({values})", C::INFO.name)
}

impl Node {
    /// Real keys that everybody knows, others for each number.
    fn new(name: &str, at: usize, now: u64) -> Self {
        let mut seed = [0; 32];
        seed[..8].copy_from_slice(&(at as u64 + 1).to_le_bytes());
        let person = PersonSecret::from_seed(seed);
        let cert = DeviceCert::for_device(&person, &DeviceSecret::from_seed(seed));
        Self {
            name: name.into(),
            person,
            seed,
            identity: Identity::new(seed, cert).expect("the certificate of this device"),
            clock: Arc::new(AtomicU64::new(now)),
            slow_ms: Cell::new(0),
            events: Arc::default(),
            connected: Cell::new(true),
            stopped: Cell::new(false),
            installed: RefCell::default(),
            starts: Cell::new(0),
            commands: RefCell::default(),
            running: RefCell::new(None),
            folder: Folder::new(),
        }
    }

    fn take_events(&self) -> Vec<SyncEvent> {
        let mut events = self.events.lock().unwrap_or_else(PoisonError::into_inner);
        std::mem::take(&mut events)
    }
}

pub(crate) struct Folder(pub PathBuf);

impl Folder {
    pub fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let number = NEXT.fetch_add(1, Ordering::Relaxed);
        let name = format!("frt_test_{}_{number}", std::process::id());
        let path = std::env::temp_dir().join(name);
        std::fs::create_dir_all(&path).expect("a temporary folder");
        Self(path)
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        _ = std::fs::remove_dir_all(&self.0);
    }
}
