//! The stores of `--test net`: what a computer can ask of one, and the real one of `frt-store`.
//! [`crate::net_memory`] has a smaller one that is much faster.
//!
//! Both say the same [`SyncEvent`]s, so the runs do not know which one they have.

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use frt_store::app::{App, Package};
use frt_store::batch::{BatchStep, ChangeBatch, RowStep, Submitted};
use frt_store::grant::{AppId, Grant, Limits, TableGrant};
use frt_store::limits::Rate;
use frt_store::outside::Stage;
use frt_store::own::Identity;
use frt_store::schema::StoreSchema;
use frt_store::store::{Settings, Store};
use frt_store::sync::{Clock, Decision, Delivered, SyncEvent};
use frt_sync::change::Op;
use frt_sync::contact::Address;
use frt_sync::crypto::{ConnectionKey, DeviceKey, PersonKey, PersonSecret};
use frt_sync::decide::Wish;
use frt_sync::errors::Stop;
use frt_sync::governance::Role;
use frt_sync::identity::{Invitation, JoinRequest, SpaceDatabase};
use frt_sync::join::NewInvitation;
use frt_sync::message::{Have, LeaveRequest, Message, WireMessage};
use frt_sync::schema::{Column, ColumnNo, ColumnType, Schema, Table, TableNo, UniqueIndex};
use frt_sync::tx_fdb::{Defaults, Point};
use frt_sync::value::Value;

use crate::crash_copy::crash_copy;
use crate::store::TempDir;

pub type Result<T = ()> = std::result::Result<T, String>;
pub type Haves = BTreeMap<u64, Arc<WireMessage>>;

/// Unix time in milliseconds at the beginning of each run.
pub const BEGIN_MS: u64 = 1_800_000_000_000;
/// How long an invitation is valid here.
pub const INVITED_SECS: u64 = 15 * 60;
const APP: AppId = AppId(1);

/// `tasks (space, id, title, n)`, where no two rows of a space have the same `n`, and
/// `notes (space, id, text)` for long rows.
pub static SCHEMA: LazyLock<Arc<Schema>> = LazyLock::new(|| {
    let column = |name: &str, ty, nullable| Column {
        name: name.into(),
        ty,
        nullable,
        indexable: !matches!(ty, ColumnType::Text { max_bytes } if max_bytes > 1_000),
    };
    let table = |name: &str, rest: Vec<Column>| Table {
        name: name.into(),
        columns: ["space", "id"]
            .map(|name| column(name, ColumnType::UInt64, false))
            .into_iter()
            .chain(rest)
            .collect(),
        key: vec![ColumnNo(0), ColumnNo(1)],
    };
    let title = column("title", ColumnType::Text { max_bytes: 200 }, false);
    let text = column("text", ColumnType::Text { max_bytes: 1 << 20 }, false);
    let tables = vec![
        table("tasks", vec![title, column("n", ColumnType::UInt64, true)]),
        table("notes", vec![text]),
    ];
    let unique = UniqueIndex {
        name: "tasks_n".into(),
        table: TASKS,
        columns: vec![ColumnNo(0), ColumnNo(3)],
    };
    Arc::new(Schema::new(tables, vec![unique]).expect("the tables can be shared"))
});

pub const TASKS: TableNo = TableNo(0);
pub const NOTES: TableNo = TableNo(1);

/// What a user changes in one row.
#[derive(Debug, Clone)]
pub enum Write {
    Insert {
        id: u64,
        title: String,
        n: Option<u64>,
    },
    Rename {
        id: u64,
        title: String,
    },
    Delete {
        id: u64,
    },
    Note {
        id: u64,
        text: String,
    },
}

impl Write {
    /// The table, what happens, the key, and the new values.
    pub fn parts(&self) -> (TableNo, Op, u64, Vec<(ColumnNo, Value)>) {
        let title = |title: &String| (ColumnNo(2), Value::Text(title.clone()));
        match self {
            Write::Insert { id, title: new, n } => {
                let n = n.map(|n| (ColumnNo(3), Value::UInt64(n)));
                let set = [title(new)].into_iter().chain(n).collect();
                (TASKS, Op::Insert, *id, set)
            }
            Write::Rename { id, title: new } => (TASKS, Op::Update, *id, vec![title(new)]),
            Write::Delete { id } => (TASKS, Op::Delete, *id, vec![]),
            Write::Note { id, text } => {
                let set = vec![(ColumnNo(2), Value::Text(text.clone()))];
                (NOTES, Op::Insert, *id, set)
            }
        }
    }
}

/// Something that a store does, for the service, the broker or a user.
#[derive(Debug, Clone)]
pub enum Call {
    ConnectAnew,
    Reachable(ConnectionKey, Vec<Address>),
    /// With a space, only this one may ask the device something now.
    Reached(DeviceKey, Option<u64>),
    Lost(DeviceKey),
    Refused(u64),
    Deliver(Arc<Vec<u8>>),
    /// Do what is due.
    Tick,
    CreateSpace(u64),
    Write(u64, Vec<Write>),
    Invite(u64, Role, ConnectionKey, Vec<Address>),
    Look(Invitation),
    Join(Invitation),
    Leave(u64),
    /// The broker of an owner agrees to a request.
    Admit(Box<JoinRequest>),
    LetGo(Box<LeaveRequest>),
    Remove(u64, PersonKey),
}

#[derive(Debug, Clone)]
pub enum Answer {
    Done,
    /// Something is in the way, for example a rule. Nothing has changed.
    No,
    /// It takes the message later.
    Busy,
    Invitation(Box<Invitation>),
}

#[derive(Debug)]
pub struct Done {
    pub answer: Answer,
    pub events: Vec<SyncEvent>,
    /// The store has crashed during the call, and said only `events` before. It is closed.
    pub crashed: bool,
}

/// All that a store knows about a space.
#[derive(Debug, Clone, PartialEq)]
pub struct Content {
    /// `None` on the home while nobody else has its last changes.
    pub have: Option<Have>,
    pub rows: BTreeSet<String>,
    /// Of the tasks.
    pub ids: BTreeSet<u64>,
    pub stopped: Option<Stop>,
    pub own_last: u64,
    pub confirmed: u64,
    /// Own changes that wait for the home.
    pub waiting: u64,
}

/// What all stores of a run share.
#[derive(Debug, Clone, Default)]
pub struct Shared {
    /// Unix time in milliseconds.
    pub clock: Arc<AtomicU64>,
    pub copies: crate::net_memory::Copies,
}

impl Shared {
    pub fn now_ms(&self) -> u64 {
        self.clock.load(Ordering::Acquire)
    }
}

/// A store and its files. It is closed at first.
pub trait Database: Sized {
    fn new(shared: &Shared, number: usize) -> Self;

    fn open(&mut self) -> Result<Vec<SyncEvent>>;

    /// End in order, with the last words.
    fn close(&mut self) -> Result<(Vec<SyncEvent>, Haves)>;

    /// The process is gone.
    fn crash(&mut self) -> Result;

    /// With `crash_at`, the process ends during the call, at the write or commit with this number.
    /// If there are not as many, it ends when all is done.
    fn call(&mut self, call: Call, crash_at: Option<usize>) -> Result<Done>;

    /// When to call [`Call::Tick`], as Unix time in milliseconds.
    fn next_due(&self) -> Option<u64>;

    /// Joining, leaving, or looking at an invitation.
    fn outside(&self) -> BTreeMap<u64, Stage>;

    /// What it would tell others about its spaces.
    fn haves(&mut self) -> Result<BTreeMap<u64, Have>>;

    fn content(&mut self, space: u64) -> Result<Option<Content>>;

    /// Files and records of joins and copies. There must be none when nothing goes on.
    fn leftovers(&mut self) -> Result<Vec<String>>;
}

pub fn person(number: usize) -> PersonSecret {
    PersonSecret::from_seed([number as u8 + 1; 32])
}

/// Of the computer with this number, which belongs to the person with the same number.
pub fn identity(number: usize) -> Identity {
    Identity::for_tests(number as u8 + 1)
}

pub fn new_invitation(
    role: Role,
    connection: ConnectionKey,
    addresses: Vec<Address>,
    now_ms: u64,
) -> NewInvitation {
    NewInvitation {
        space_name: "Net".into(),
        role: Some(role),
        expires: now_ms / 1_000 + INVITED_SECS,
        database: SpaceDatabase {
            publisher: [1; 32],
            app: "Net".into(),
            database: "net".into(),
            schema_hash: [2; 32],
            version: 1,
        },
        connection,
        addresses,
    }
}

/// The only device of a person takes the person with it.
pub fn wish_to_let_go(request: &LeaveRequest, devices: usize) -> Wish {
    if devices == 1 {
        Wish::RemoveMember {
            person: request.person,
        }
    } else {
        Wish::RemoveDevice {
            person: request.person,
            device: request.device,
        }
    }
}

// The real one.

struct Open {
    app: App,
    // Behind the app, which needs it.
    store: Store,
}

pub struct Real {
    shared: Shared,
    number: usize,
    identity: Identity,
    open: Option<Open>,
    // Deleted after everything is closed.
    dir: TempDir,
    events: Arc<Mutex<Vec<SyncEvent>>>,
    /// The number of the last one.
    batch: Cell<u64>,
}

fn everything() -> Grant {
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

fn text(err: impl std::fmt::Display) -> String {
    err.to_string()
}

impl Real {
    fn store(&self) -> &Store {
        &self.open.as_ref().expect("the store is open").store
    }

    fn wait(&self) -> Result {
        let begin = Instant::now();
        while !self.store().sync_is_quiet() {
            if begin.elapsed() > Duration::from_secs(120) {
                return Err("the store is never quiet".into());
            }
            std::thread::sleep(Duration::from_micros(20));
        }
        Ok(())
    }

    fn heard(&self) -> Vec<SyncEvent> {
        let mut events = self.events.lock().unwrap_or_else(|err| err.into_inner());
        std::mem::take(&mut events)
    }

    fn write(&self, space: u64, writes: &[Write]) -> Answer {
        let steps = writes.iter().map(|write| {
            let (table, op, id, set) = write.parts();
            let table = SCHEMA.table(table).expect("it is in the schema");
            let name = |no: ColumnNo| table.columns[usize::from(no.0)].name.clone();
            BatchStep::Row(RowStep {
                table: table.name.clone(),
                op,
                key: vec![Value::UInt64(space), Value::UInt64(id)],
                set: set
                    .into_iter()
                    .map(|(no, value)| (name(no), value))
                    .collect(),
                add: vec![],
                expect: vec![],
            })
        });
        let steps = steps.collect();
        self.batch.set(self.batch.get() + 1);
        let app = &self.open.as_ref().expect("the store is open").app;
        let submitted = app.submit(1, self.batch.get(), ChangeBatch { steps });
        match submitted.and_then(|pending| pending.wait()) {
            Ok(Submitted::Committed { .. }) => Answer::Done,
            _ => Answer::No,
        }
    }

    fn perform(&self, call: Call) -> Result<Answer> {
        let person = person(self.number);
        if let Call::Write(space, writes) = &call {
            return Ok(self.write(*space, writes));
        }
        let store = self.store();
        let decided = |decision| match decision {
            Decision::Saved { .. } => Answer::Done,
            Decision::Again | Decision::Refused => Answer::No,
        };
        Ok(match call {
            Call::ConnectAnew => {
                store.connect_anew();
                Answer::Done
            }
            Call::Reachable(key, addresses) => {
                store.set_reachable(key, addresses);
                Answer::Done
            }
            Call::Reached(device, turn) => {
                match turn {
                    Some(space) => store.has_turn(device, space),
                    None => store.reached(device),
                }
                Answer::Done
            }
            Call::Lost(device) => {
                store.lost(device);
                Answer::Done
            }
            Call::Refused(space) => {
                store.refused(space);
                Answer::Done
            }
            Call::Deliver(bytes) => match store.deliver(&bytes) {
                Delivered::Taken => Answer::Done,
                Delivered::Busy => Answer::Busy,
                Delivered::Refused => Answer::No,
            },
            Call::Tick => {
                store.sync_now();
                Answer::Done
            }
            Call::CreateSpace(space) => {
                store.create_space(space).map_err(text)?;
                Answer::Done
            }
            Call::Invite(space, role, key, addresses) => {
                let new = new_invitation(role, key, addresses, self.shared.now_ms());
                match store.invite(space, new) {
                    Ok(invitation) => Answer::Invitation(Box::new(invitation)),
                    Err(_) => Answer::No,
                }
            }
            // They fail if the space is here, for example.
            Call::Look(invitation) => match store.look(invitation) {
                Ok(()) => Answer::Done,
                Err(_) => Answer::No,
            },
            Call::Join(invitation) => match store.join(invitation) {
                Ok(()) => Answer::Done,
                Err(_) => Answer::No,
            },
            Call::Leave(space) => {
                let device = self.identity.device();
                let request = LeaveRequest::sign(&person, space, device);
                match store.leave(request).map_err(text)? {
                    Ok(()) => Answer::Done,
                    Err(_) => Answer::No,
                }
            }
            Call::Admit(request) => match store.admit(&request, &person).map_err(text)? {
                Some(response) => {
                    store.answer(request.cert.device, response);
                    Answer::Done
                }
                None => Answer::No,
            },
            Call::LetGo(request) => {
                let members = store.members(request.space).unwrap_or_default();
                let member = members.iter().find(|m| m.person == request.person);
                let Some(member) = member else {
                    return Ok(Answer::No);
                };
                let wish = wish_to_let_go(&request, member.devices.len());
                decided(store.govern(request.space, &wish, &person).map_err(text)?)
            }
            Call::Remove(space, who) => {
                // The user has left it just before.
                if store.members(space).is_none() {
                    return Ok(Answer::No);
                }
                let wish = Wish::RemoveMember { person: who };
                decided(store.govern(space, &wish, &person).map_err(text)?)
            }
            Call::Write(..) => unreachable!("done above"),
        })
    }

    fn sql(&self, sql: &str) -> Result<Vec<Vec<fdb::Value>>> {
        let sql = sql.to_owned();
        let found = self.store().run_unlimited(Box::new(move |db| {
            fdb::SqlSession::new(Arc::clone(db)).execute(&sql)
        }));
        match found.ok_or("the store is broken")?.map_err(text)? {
            fdb::SqlResult::Query { rows, .. } => Ok(rows),
            _ => Err("not a query".into()),
        }
    }
}

impl Database for Real {
    fn new(shared: &Shared, number: usize) -> Self {
        Self {
            shared: shared.clone(),
            number,
            identity: identity(number),
            open: None,
            dir: TempDir::new(),
            events: Arc::default(),
            batch: Cell::new(0),
        }
    }

    fn open(&mut self) -> Result<Vec<SyncEvent>> {
        // Those of an earlier process are gone with it.
        let events = Arc::new(Mutex::new(Vec::new()));
        self.events = Arc::clone(&events);
        let settings = Settings {
            query_threads: 1,
            // On a busy computer, any batch could take too long.
            batch_time: Duration::from_secs(60),
            batch_rate: Rate {
                per_second: 1_000_000,
                burst: 1_000_000,
            },
            clock: Clock::Manual(Arc::clone(&self.shared.clock)),
            on_sync: Some(Arc::new(move |event| {
                events
                    .lock()
                    .unwrap_or_else(|err| err.into_inner())
                    .push(event);
            })),
            ..Settings::default()
        };
        let schema = StoreSchema::new(Schema::clone(&SCHEMA), Defaults::new()).map_err(text)?;
        let store = Store::open_unsynced(self.dir.path(), schema, self.identity.clone(), settings)
            .map_err(|err| format!("cannot open the store: {err}"))?;
        let app = match store.grant_of(APP).map_err(text)? {
            Some(_) => store.open_app(APP, Package::default()),
            None => store.install(APP, &everything(), Package::default()),
        };
        let app = app.map_err(text)?;
        self.open = Some(Open { app, store });
        self.wait()?;
        Ok(self.heard())
    }

    fn close(&mut self) -> Result<(Vec<SyncEvent>, Haves)> {
        self.store().hurry();
        self.wait()?;
        let haves = self.store().last_haves().map_err(text)?;
        let events = self.heard();
        self.open = None;
        let haves = haves
            .into_iter()
            .map(|(space, have)| (space, Arc::new(have)));
        Ok((events, haves.collect()))
    }

    fn crash(&mut self) -> Result {
        let copy = TempDir::new();
        {
            let _held = self.store().hold_housekeeping();
            crash_copy(self.dir.path(), copy.path());
        }
        // What the old one still does is in files that nobody opens again.
        self.open = None;
        self.dir = copy;
        Ok(())
    }

    fn call(&mut self, call: Call, crash_at: Option<usize>) -> Result<Done> {
        let Some(at) = crash_at else {
            let answer = self.perform(call)?;
            self.wait()?;
            return Ok(Done {
                answer,
                events: self.heard(),
                crashed: false,
            });
        };
        // What was said, and the files, at the moment of the crash.
        type Left = Option<(usize, TempDir)>;
        let left: Arc<Mutex<Left>> = Arc::default();
        let answer = {
            // A copy that is made during a checkpoint is not what a crash would leave.
            let _held = self.store().hold_housekeeping();
            let (from, to) = (self.dir.path().to_owned(), Arc::clone(&left));
            let events = Arc::clone(&self.events);
            let count = AtomicUsize::new(0);
            self.store().set_write_hook(Some(Arc::new(move |point| {
                if point != Point::Read && count.fetch_add(1, Ordering::AcqRel) == at {
                    let said = events.lock().unwrap_or_else(|err| err.into_inner()).len();
                    let copy = TempDir::new();
                    crash_copy(&from, copy.path());
                    *to.lock().unwrap_or_else(|err| err.into_inner()) = Some((said, copy));
                }
                Ok(())
            })));
            let answer = self.perform(call);
            self.wait()?;
            self.store().set_write_hook(None);
            answer
        };
        let mut events = self.heard();
        let left = left.lock().unwrap_or_else(|err| err.into_inner()).take();
        let Some((said, copy)) = left else {
            self.crash()?;
            return Ok(Done {
                answer: answer?,
                events,
                crashed: true,
            });
        };
        events.truncate(said);
        self.open = None;
        self.dir = copy;
        // Nobody got the answer.
        Ok(Done {
            answer: Answer::No,
            events,
            crashed: true,
        })
    }

    fn next_due(&self) -> Option<u64> {
        let store = self.store();
        // The thread for joining and leaving does not say when it wants to go on.
        let outside = (!store.outside().is_empty()).then(|| self.shared.now_ms() + 10_000);
        [store.next_sync_ms(), outside].into_iter().flatten().min()
    }

    fn outside(&self) -> BTreeMap<u64, Stage> {
        self.store().outside()
    }

    fn haves(&mut self) -> Result<BTreeMap<u64, Have>> {
        let haves = self.store().last_haves().map_err(text)?;
        let have = |(space, wire): (u64, WireMessage)| match wire.message {
            Message::Have(have) => Some((space, have)),
            _ => None,
        };
        Ok(haves.into_iter().filter_map(have).collect())
    }

    fn content(&mut self, space: u64) -> Result<Option<Content>> {
        self.wait()?;
        let Some(state) = self.store().space_state(space) else {
            return Ok(None);
        };
        let have = self.haves()?.remove(&space);
        let is_only_here =
            state.home == self.identity.device() && state.arrived_through < state.own_last;
        if have.is_none() && !is_only_here {
            return Err(format!("something still waits in space {space}: {state:?}"));
        }
        let tasks = format!("SELECT id, title, n FROM tasks WHERE space = {space}");
        let tasks = self.sql(&tasks)?;
        let notes = format!("SELECT id, text FROM notes WHERE space = {space}");
        let notes = self.sql(&notes)?;
        let ids = tasks.iter().filter_map(|row| match row[0] {
            fdb::Value::UInt64(id) => Some(id),
            _ => None,
        });
        let waiting = format!("SELECT number FROM frt_outbox WHERE space = {space}");
        Ok(Some(Content {
            have,
            ids: ids.collect(),
            rows: tasks
                .iter()
                .chain(&notes)
                .map(|row| format!("{row:?}"))
                .collect(),
            stopped: state.stopped,
            own_last: state.own_last,
            confirmed: state.confirmed_through,
            waiting: self.sql(&waiting)?.len() as u64,
        }))
    }

    fn leftovers(&mut self) -> Result<Vec<String>> {
        let mut found: Vec<String> = Vec::new();
        for entry in std::fs::read_dir(self.dir.path()).map_err(text)? {
            let name = entry
                .map_err(text)?
                .file_name()
                .to_string_lossy()
                .into_owned();
            if name.starts_with("frt_") {
                found.push(name);
            }
        }
        let records = self.sql("SELECT space FROM frt_outside")?;
        found.extend(records.iter().map(|row| format!("frt_outside: {row:?}")));
        Ok(found)
    }
}
