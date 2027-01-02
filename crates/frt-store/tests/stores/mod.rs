//! Several real stores in one process, connected by a queue. There is no broker, sandbox or network.
//! The test decides about order, delay, loss, broken connections and the clock.

#![allow(dead_code, reason = "not every test uses all of it")]

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use frt_store::answer::Answer;
use frt_store::app::{App, Package, Query};
use frt_store::batch::{BatchStep, ChangeBatch, RowStep, Submitted};
use frt_store::grant::{AppId, Grant, Limits, TableGrant};
use frt_store::limits::Rate;
use frt_store::own::{Identity, Role, TestSpace};
use frt_store::schema::StoreSchema;
use frt_store::store::{Settings, Store};
use frt_store::sync::{Clock, Delivered, SpaceState, SyncEvent};
use frt_sync::change::Op;
use frt_sync::crypto::{DeviceKey, EpochKey, PersonKey, PersonSecret};
use frt_sync::decide::Wish;
use frt_sync::identity::JoinRequest;
use frt_sync::message::{LeaveRequest, Message, WireMessage};
use frt_sync::schema::{Column, ColumnNo, ColumnType, Schema, Table, TableNo, UniqueIndex};
use frt_sync::tx_fdb::Defaults;
use frt_sync::value::Value;

pub const SPACE: u64 = 7;
pub const APP: AppId = AppId(1);
/// Unix time in milliseconds at the beginning.
pub const BEGIN_MS: u64 = 1_800_000_000_000;

pub struct TempDir(pub PathBuf);

impl TempDir {
    pub fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let number = NEXT.fetch_add(1, Ordering::Relaxed);
        let name = format!("frt_stores_{}_{number}", std::process::id());
        let path = std::env::temp_dir().join(name);
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// `tasks (space, id, title, n)`, where no two rows of a space have the same `n`, and
/// `notes (space, id, text)` for long rows.
pub fn schema() -> StoreSchema {
    let column = |name: &str, ty, nullable| Column {
        name: name.into(),
        ty,
        nullable,
        indexable: !matches!(ty, ColumnType::Text { max_bytes } if max_bytes > 1_000),
    };
    let long = ColumnType::Text { max_bytes: 1 << 20 };
    let key = || vec![ColumnNo(0), ColumnNo(1)];
    let tasks = Table {
        name: "tasks".into(),
        columns: vec![
            column("space", ColumnType::UInt64, false),
            column("id", ColumnType::UInt64, false),
            column("title", ColumnType::Text { max_bytes: 200 }, false),
            column("n", ColumnType::UInt64, true),
        ],
        key: key(),
    };
    let notes = Table {
        name: "notes".into(),
        columns: vec![
            column("space", ColumnType::UInt64, false),
            column("id", ColumnType::UInt64, false),
            column("text", long, false),
        ],
        key: key(),
    };
    let unique = UniqueIndex {
        name: "tasks_n".into(),
        table: TableNo(0),
        columns: vec![ColumnNo(0), ColumnNo(3)],
    };
    let schema = Schema::new(vec![tasks, notes], vec![unique]).unwrap();
    StoreSchema::new(schema, Defaults::new()).unwrap()
}

pub fn person(at: usize) -> PersonSecret {
    PersonSecret::from_seed([at as u8 + 1; 32])
}

/// Of the device `at`, which belongs to the person with the same number.
pub fn identity(at: usize) -> Identity {
    Identity::for_tests(at as u8 + 1)
}

pub fn key_of(at: usize) -> PersonKey {
    person(at).public()
}

pub struct Letter {
    pub from: usize,
    pub to: usize,
    pub bytes: Vec<u8>,
}

impl Letter {
    pub fn message(&self) -> Message {
        WireMessage::decode(&self.bytes).unwrap().message
    }
}

pub struct Device {
    pub dir: TempDir,
    pub identity: Identity,
    pub store: Option<Store>,
    pub app: Option<App>,
    pub events: Arc<Mutex<Vec<SyncEvent>>>,
    /// Everything that is no message, since the test has looked last.
    pub news: Vec<SyncEvent>,
    number: u64,
}

impl Device {
    pub fn store(&self) -> &Store {
        self.store.as_ref().expect("the store is open")
    }

    pub fn app(&self) -> &App {
        self.app.as_ref().expect("the store is open")
    }
}

pub struct World {
    pub clock: Arc<AtomicU64>,
    pub devices: Vec<Device>,
    /// Pairs of devices that can reach each other now, the smaller one first.
    pub links: BTreeSet<(usize, usize)>,
    pub wire: VecDeque<Letter>,
    /// Those that have got a copy of the rows, without the log before it.
    pub joined: BTreeSet<usize>,
    /// Do not put every commit safely on disk.
    pub fast: bool,
    /// Do what the broker of an owner does with requests to join and to leave.
    pub owners_agree: bool,
    pub settings: fn() -> Settings,
}

pub fn everything() -> Grant {
    let names = |names: &[&str]| names.iter().map(|&name| name.into()).collect::<Vec<_>>();
    let table = |name: &str, columns: &[&str]| TableGrant {
        table: name.into(),
        read: names(columns),
        insert: names(columns),
        update: names(&columns[2..]),
        delete: true,
        condition: None,
    };
    Grant {
        spaces: None,
        tables: vec![
            table("tasks", &["space", "id", "title", "n"]),
            table("notes", &["space", "id", "text"]),
        ],
        limits: Limits::default(),
    }
}

fn step(table: &str, op: Op, space: u64, id: u64, set: Vec<(String, Value)>) -> BatchStep {
    BatchStep::Row(RowStep {
        table: table.into(),
        op,
        key: vec![Value::UInt64(space), Value::UInt64(id)],
        set,
        add: vec![],
        expect: vec![],
    })
}

pub fn insert(space: u64, id: u64, title: &str) -> BatchStep {
    let set = vec![("title".into(), Value::Text(title.into()))];
    step("tasks", Op::Insert, space, id, set)
}

pub fn insert_n(space: u64, id: u64, n: u64) -> BatchStep {
    let set = vec![
        ("title".into(), Value::Text(format!("n {n}"))),
        ("n".into(), Value::UInt64(n)),
    ];
    step("tasks", Op::Insert, space, id, set)
}

pub fn rename(space: u64, id: u64, title: &str) -> BatchStep {
    let set = vec![("title".into(), Value::Text(title.into()))];
    step("tasks", Op::Update, space, id, set)
}

pub fn delete(space: u64, id: u64) -> BatchStep {
    step("tasks", Op::Delete, space, id, vec![])
}

pub fn note(space: u64, id: u64, text: String) -> BatchStep {
    let set = vec![("text".into(), Value::Text(text))];
    step("notes", Op::Insert, space, id, set)
}

pub fn settings() -> Settings {
    Settings {
        query_threads: 2,
        // On a busy computer, any batch could take too long.
        batch_time: Duration::from_secs(60),
        batch_rate: Rate {
            per_second: 1_000_000,
            burst: 1_000_000,
        },
        ..Settings::default()
    }
}

/// How the letters of [`World::play`] arrive.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Order {
    /// Each pair in its order, as over real connections.
    First,
    LatestFirst,
    /// In any order. Some are lost and some come twice.
    Any,
}

impl World {
    /// The first device is the home, and belongs to an owner. The others have these roles.
    pub fn new(roles: &[Role]) -> Self {
        let world = Self::empty(roles.len() + 1);
        world.add_space(SPACE, roles);
        world
    }

    pub fn empty(count: usize) -> Self {
        let mut world = Self {
            clock: Arc::new(AtomicU64::new(BEGIN_MS)),
            devices: Vec::new(),
            links: BTreeSet::new(),
            wire: VecDeque::new(),
            joined: BTreeSet::new(),
            fast: true,
            owners_agree: true,
            settings,
        };
        for _ in 0..count {
            world.add_device();
        }
        world
    }

    pub fn add_device(&mut self) -> usize {
        let at = self.add_folder();
        self.open(at);
        at
    }

    /// A device whose store is not open yet.
    pub fn add_folder(&mut self) -> usize {
        let at = self.devices.len();
        self.devices.push(Device {
            dir: TempDir::new(),
            identity: identity(at),
            store: None,
            app: None,
            events: Arc::default(),
            news: Vec::new(),
            number: 0,
        });
        at
    }

    /// All devices already have it, as if everybody but the first one had joined.
    pub fn add_space(&self, space: u64, roles: &[Role]) {
        let mut members = BTreeMap::from([(key_of(0), Role::Owner)]);
        members.extend((1..).map(key_of).zip(roles.iter().copied()));
        let new = TestSpace {
            home: self.devices[0].identity.device(),
            members,
            devices: (0..=roles.len())
                .map(|at| identity(at).cert().clone())
                .collect(),
            key: EpochKey::from_bytes([space as u8; 32]),
        };
        for device in &self.devices[..=roles.len()] {
            (device.store().create_test_space(space, new.clone())).unwrap();
        }
    }

    pub fn open(&mut self, at: usize) {
        let clock = Clock::Manual(Arc::clone(&self.clock));
        let device = &mut self.devices[at];
        let events = Arc::clone(&device.events);
        let settings = Settings {
            clock,
            on_sync: Some(Arc::new(move |event| events.lock().unwrap().push(event))),
            ..(self.settings)()
        };
        let open = if self.fast {
            Store::open_unsynced
        } else {
            Store::open
        };
        let store = open(&device.dir.0, schema(), device.identity.clone(), settings).unwrap();
        let queries = [
            Query::new(
                "SELECT space, id, title, n FROM tasks ORDER BY space, id",
                &[],
            ),
            Query::new("SELECT space, id, text FROM notes ORDER BY space, id", &[]),
        ];
        let package = Package {
            queries: &queries,
            ..Package::default()
        };
        let app = match store.grant_of(APP).unwrap() {
            Some(_) => store.open_app(APP, package).unwrap(),
            None => store.install(APP, &everything(), package).unwrap(),
        };
        (device.app, device.store) = (Some(app), Some(store));
    }

    /// Without what it still wanted to say.
    pub fn close(&mut self, at: usize) {
        self.cut_all(at);
        let device = &mut self.devices[at];
        (device.app, device.store) = (None, None);
        device.events.lock().unwrap().clear();
        device.news.clear();
    }

    pub fn open_again(&mut self, at: usize) {
        self.close(at);
        self.open(at);
    }

    pub fn store(&self, at: usize) -> &Store {
        self.devices[at].store()
    }

    pub fn device(&self, at: usize) -> DeviceKey {
        self.devices[at].identity.device()
    }

    fn at(&self, key: DeviceKey) -> Option<usize> {
        let mut devices = self.devices.iter();
        devices.position(|device| device.identity.device() == key)
    }

    pub fn state(&self, at: usize, space: u64) -> SpaceState {
        self.wait(at);
        self.store(at).space_state(space).unwrap()
    }

    pub fn submit(&mut self, at: usize, steps: Vec<BatchStep>) -> Result<Submitted, Answer> {
        let device = &mut self.devices[at];
        device.number += 1;
        (device.app().submit(1, device.number, ChangeBatch { steps }))?.wait()
    }

    /// Returns the number of the own change.
    pub fn commit(&mut self, at: usize, steps: Vec<BatchStep>) -> u64 {
        match self.submit(at, steps) {
            Ok(Submitted::Committed {
                change: Some(change),
                ..
            }) => change,
            other => panic!("device {at}: {other:?}"),
        }
    }

    /// All rows that the app of a device sees.
    pub fn rows(&self, at: usize) -> Vec<Vec<fdb::Value>> {
        let mut rows = Vec::new();
        for query in 0..2 {
            let mut query = self.devices[at].app().query(query, &[], u64::MAX).unwrap();
            while let Some(batch) = query.next_batch() {
                batch.unwrap().append_rows(&mut rows).unwrap();
            }
        }
        rows
    }

    pub fn titles(&self, at: usize) -> Vec<(u64, u64, String)> {
        let rows = self.rows(at).into_iter();
        rows.filter(|row| row.len() == 4)
            .map(|row| match &row[..3] {
                [
                    fdb::Value::UInt64(space),
                    fdb::Value::UInt64(id),
                    fdb::Value::VarChar(title),
                ] => (*space, *id, title.to_string()),
                other => panic!("{other:?}"),
            })
            .collect()
    }

    /// How many rows a table of the store itself has.
    pub fn count(&self, at: usize, table: &str) -> u64 {
        let sql = format!("SELECT count(*) FROM {table}");
        let found = self.store(at).run_unlimited(Box::new(move |db| {
            fdb::SqlSession::new(Arc::clone(db)).execute(&sql)
        }));
        match found.unwrap().unwrap() {
            fdb::SqlResult::Query { rows, .. } => match rows[0][0] {
                fdb::Value::Int64(count) => count as u64,
                fdb::Value::UInt64(count) => count,
                ref other => panic!("{other:?}"),
            },
            _ => panic!("not a query"),
        }
    }

    pub fn wait(&self, at: usize) {
        let begin = Instant::now();
        while !self.store(at).sync_is_quiet() {
            assert!(begin.elapsed() < Duration::from_secs(120), "never quiet");
            std::thread::sleep(Duration::from_micros(50));
        }
    }

    /// Take what the stores have said. Messages to somebody who cannot be reached are lost.
    pub fn listen(&mut self) {
        for from in 0..self.devices.len() {
            if self.devices[from].store.is_none() {
                continue;
            }
            self.wait(from);
            let events = std::mem::take(&mut *self.devices[from].events.lock().unwrap());
            for event in events {
                let (to, message) = match event {
                    SyncEvent::Message { out, .. } => (out.to, out.message),
                    SyncEvent::Answer { to, message, .. } => (to, *message),
                    SyncEvent::Asked { request, .. } if self.owners_agree => {
                        self.admit(from, &request);
                        continue;
                    }
                    SyncEvent::LeaveAsked { request, .. } if self.owners_agree => {
                        self.let_go(from, &request);
                        continue;
                    }
                    event => {
                        self.devices[from].news.push(event);
                        continue;
                    }
                };
                let Some(to) = self.at(to) else {
                    continue;
                };
                if self.links.contains(&(from.min(to), from.max(to))) {
                    let bytes = message.encode();
                    self.wire.push_back(Letter { from, to, bytes });
                }
            }
        }
    }

    fn admit(&self, at: usize, request: &JoinRequest) {
        let store = self.store(at);
        if let Some(response) = store.admit(request, &person(at)).unwrap() {
            store.answer(request.cert.device, response);
        }
    }

    fn let_go(&self, at: usize, request: &LeaveRequest) {
        let members = self.store(at).members(request.space).unwrap();
        let member = members.iter().find(|m| m.person == request.person);
        let person_key = request.person;
        let wish = if member.is_some_and(|member| member.devices.len() == 1) {
            Wish::RemoveMember { person: person_key }
        } else {
            Wish::RemoveDevice {
                person: person_key,
                device: request.device,
            }
        };
        let _ = (self.store(at).govern(request.space, &wish, &person(at))).unwrap();
    }

    pub fn link(&mut self, a: usize, b: usize) {
        self.links.insert((a.min(b), a.max(b)));
        self.store(a).reached(self.device(b));
        self.store(b).reached(self.device(a));
        self.listen();
    }

    /// Letters that are on their way are lost.
    pub fn cut(&mut self, a: usize, b: usize) {
        if self.links.remove(&(a.min(b), a.max(b))) {
            for (from, to) in [(a, b), (b, a)] {
                if let Some(store) = &self.devices[from].store {
                    store.lost(self.device(to));
                }
            }
        }
        self.listen();
        self.wire.retain(|letter| {
            (letter.from, letter.to) != (a, b) && (letter.to, letter.from) != (a, b)
        });
    }

    pub fn cut_all(&mut self, at: usize) {
        for other in 0..self.devices.len() {
            if other != at {
                self.cut(at, other);
            }
        }
    }

    pub fn deliver(&mut self, letter: &Letter) {
        while self.store(letter.to).deliver(&letter.bytes) == Delivered::Busy {
            std::thread::sleep(Duration::from_micros(100));
        }
        self.listen();
    }

    /// The time goes on, and everybody does what was waiting for it.
    pub fn pass(&mut self, ms: u64) {
        self.clock.fetch_add(ms, Ordering::AcqRel);
        for device in &self.devices {
            if let Some(store) = &device.store {
                store.sync_now();
            }
        }
        self.listen();
    }

    /// Until nobody has anything to say, also not after a while. Returns the number of letters.
    pub fn settle(&mut self) -> usize {
        let mut count = 0;
        self.listen();
        loop {
            while let Some(letter) = self.wire.pop_front() {
                self.deliver(&letter);
                count += 1;
                assert!(count < 20_000, "the exchange does not come to rest");
            }
            self.pass(1_000);
            if self.wire.is_empty() {
                return count;
            }
        }
    }

    /// Deliver at most so many letters in some order.
    pub fn play(&mut self, order: Order, most: usize, mut random: impl FnMut(usize) -> usize) {
        self.listen();
        for _ in 0..most {
            let count = self.wire.len();
            let at = match order {
                _ if count == 0 => return,
                Order::First => 0,
                Order::LatestFirst => count - 1,
                Order::Any => random(count),
            };
            let letter = self.wire.remove(at).unwrap();
            let (lost, twice) = match order {
                Order::Any => (random(10) < 2, random(10) < 2),
                _ => (false, false),
            };
            if !lost {
                self.deliver(&letter);
            }
            if twice {
                self.wire.push_back(letter);
            }
        }
    }

    /// Break and repair all connections. This makes up for messages that were lost.
    pub fn link_again(&mut self) {
        for (a, b) in self.links.clone() {
            self.cut(a, b);
            self.link(a, b);
        }
    }

    /// Everybody has the same rows, log and members, and no change waits.
    pub fn assert_equal(&self) {
        let rows = self.rows(0);
        let spaces: Vec<_> = (0..=9)
            .filter(|&space| self.store(0).space_state(space).is_some())
            .collect();
        let entries = self.count(0, "frt_log");
        for at in 0..self.devices.len() {
            for &space in &spaces {
                let state = self.state(at, space);
                assert_eq!(state.stopped, None, "device {at}");
                assert_eq!(state.confirmed_through, state.own_last, "device {at}");
                assert_eq!(state.arrived_through, state.own_last, "device {at}");
                assert_eq!(state.blocked, [], "device {at}");
                let members = |at| self.store(at).members(space).unwrap();
                assert_eq!(members(at), members(0), "device {at}");
            }
            assert_eq!(self.rows(at), rows, "device {at}");
            assert_eq!(self.count(at, "frt_outbox"), 0, "device {at}");
            if !self.joined.contains(&at) {
                assert_eq!(self.count(at, "frt_log"), entries, "device {at}");
            }
        }
    }

    /// Take what the store of a device has told besides messages.
    pub fn news(&mut self, at: usize) -> Vec<SyncEvent> {
        self.listen();
        std::mem::take(&mut self.devices[at].news)
    }
}

/// xorshift64*
pub struct Random(pub u64);

impl Random {
    pub fn below(&mut self, end: usize) -> usize {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        (self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 33) as usize % end
    }
}

/// Copy the files of a closed store.
pub fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}
