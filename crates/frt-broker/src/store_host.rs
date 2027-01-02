//! Sandboxed package checker and multi-app store host.

use std::collections::HashMap;
use std::io::Read;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, LazyLock, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use frt_ipc::handle::Handle;
use frt_ipc::{
    ChannelId, ChannelMode, ChannelState, Error as IpcError, FileFd, IncomingCall, ProtocolEvent,
    RecvOutcome, Secret32, ServiceConfig, ServiceContext, ServiceHandler, ServiceLoop, Socket,
};
use frt_store::app::{App, Package, Query};
use frt_store::app_schema::{check_package, store_schema};
use frt_store::batch::{BatchStep, ChangeBatch, RowStep, Submitted};
use frt_store::grant::{AppId, Grant, Limits as StoreLimits, TableGrant};
use frt_store::index::Index;
use frt_store::limits::Rate;
use frt_store::own::{Identity, Role};
use frt_store::schema::StoreSchema;
use frt_store::serve::Channels;
use frt_store::store::{Settings, Store};
use frt_store::sync::{Decision, Delivered, SpaceState};
use frt_sync::change::Op;
use frt_sync::crypto::{ConnectionKey, DeviceKey};

use frt_sync::decide::{self, Admission, Draft, KeyFor};
use frt_sync::envelope::EpochKeyPackage;
use frt_sync::identity::{DeviceCert, Invitation, JoinRequest, SpaceDatabase};
use frt_sync::join::NewInvitation;
use frt_sync::message::LeaveRequest;
use frt_sync::names::PersonCard;
use frt_sync::outside::CannotLeave;
use frt_sync::schema::{Column, ColumnNo, ColumnType, Schema, Table, TableNo};
use frt_sync::tx_fdb::Defaults;
use frt_sync::value::Value;

use crate::govern;
use crate::proto::store_control::{self, Call, Event, Reply};
use crate::proto::*;
use crate::queries_file::{self, Queries};
use crate::space_sync::{self, Link, Parts, Room};
use crate::sync_proto::space_sync as sync;
use crate::sync_proto::{SpaceSyncDeliverReply, SpaceSyncMailReply};
use frt_app_schema::AppSchema;

pub const TASKS_TABLE: TableNo = TableNo(0);
pub const SPACE_ID: u64 = 7;
pub const HIDDEN_SPACE_ID: u64 = 8;
pub const DEMO_APP_ID: AppId = AppId(1);
/// Of the demo database, which has no broker state.
static HOST_IDENTITY: LazyLock<Identity> = LazyLock::new(|| Identity::for_tests(1));

/// Build the standard B1 tasks/lists schema (`tasks` with hidden `price` & `archived` filter;
/// `lists` with hidden `secret` column).
pub fn demo_schema() -> StoreSchema {
    let text = ColumnType::Text { max_bytes: 200 };
    let col = |name: &str, ty: ColumnType, nullable: bool| Column {
        name: name.into(),
        ty,
        nullable,
        indexable: true,
    };
    let tasks = Table {
        name: "tasks".into(),
        columns: vec![
            col("space", ColumnType::UInt64, false),
            col("id", ColumnType::UInt64, false),
            col("title", text, false),
            col("done", ColumnType::Bool, false),
            col("archived", ColumnType::Bool, false),
            col("price", ColumnType::Int64, false),
        ],
        key: vec![ColumnNo(0), ColumnNo(1)],
    };
    let lists = Table {
        name: "lists".into(),
        columns: vec![
            col("space", ColumnType::UInt64, false),
            col("id", ColumnType::UInt64, false),
            col("name", text, false),
            col("secret", text, true),
        ],
        key: vec![ColumnNo(0), ColumnNo(1)],
    };
    let defaults = Defaults::from([
        ((TASKS_TABLE, ColumnNo(3)), Value::Bool(false)),
        ((TASKS_TABLE, ColumnNo(4)), Value::Bool(false)),
        ((TASKS_TABLE, ColumnNo(5)), Value::Int64(0)),
    ]);
    let schema = Schema::new(vec![tasks, lists], vec![]).expect("valid schema");
    StoreSchema::new(schema, defaults).expect("valid store schema")
}

/// Grant for `DEMO_APP_ID`: can read/insert/update/delete non-archived `tasks` in space 7
/// (without seeing `price` or `archived`) and read `lists` in space 7 (without seeing `secret`).
pub fn demo_app_grant() -> Grant {
    let names = |xs: &[&str]| xs.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
    Grant {
        spaces: Some(vec![SPACE_ID]),
        tables: vec![
            TableGrant {
                table: "tasks".into(),
                read: names(&["space", "id", "title", "done"]),
                insert: names(&["space", "id", "title", "done"]),
                update: names(&["title", "done"]),
                delete: true,
                condition: Some("not archived".into()),
            },
            TableGrant {
                table: "lists".into(),
                read: names(&["space", "id", "name"]),
                ..TableGrant::default()
            },
        ],
        limits: StoreLimits::default(),
    }
}

pub fn demo_queries() -> Vec<Query> {
    vec![
        // 0: visible tasks in a space
        Query::new(
            "SELECT id, title, done FROM tasks WHERE space = $1 ORDER BY id",
            &[ColumnType::UInt64],
        ),
        // 1: count tasks by done state
        Query::new(
            "SELECT count(*) FROM tasks WHERE space = $1 AND done = $2",
            &[ColumnType::UInt64, ColumnType::Bool],
        ),
        // 2: visible lists (without `secret`) across all visible spaces
        Query::new("SELECT space, id, name FROM lists ORDER BY space, id", &[]),
        // 3: all visible tasks across all visible spaces (proves archived & space-8 rows stay hidden)
        Query::new(
            "SELECT space, id, title, done FROM tasks ORDER BY space, id",
            &[],
        ),
    ]
}

pub fn demo_live() -> Vec<Query> {
    vec![Query::new("SELECT id, title, done FROM tasks", &[])]
}

pub fn demo_statements() -> Vec<Query> {
    vec![Query::new(
        "UPDATE tasks SET done = $1 WHERE space = $2 AND id = $3",
        &[ColumnType::Bool, ColumnType::UInt64, ColumnType::UInt64],
    )]
}

pub fn demo_indexes() -> Vec<Index> {
    vec![Index::new("tasks", &["title"])]
}

fn eager_settings() -> Settings {
    Settings {
        query_threads: 2,
        batch_time: Duration::from_secs(5),
        batch_rate: Rate {
            per_second: 10_000,
            burst: 10_000,
        },
        housekeeping_pause: Duration::from_millis(20),
        max_log_bytes: 8 * 1024,
        log: Arc::new(|app, text| eprintln!("frt-store [{app}]: {text}")),
        ..Settings::default()
    }
}

/// Exit code of a store that must be opened again before it can write.
pub const REOPEN_EXIT_CODE: i32 = 75;

/// Why serving ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServeEnd {
    /// The broker has closed the control channel.
    Closed,
    /// The store has asked to be opened again.
    Reopen,
}

/// Wakes the main thread. The first reason counts, also if it comes before anybody waits.
#[derive(Clone, Default)]
struct EndSignal(Arc<(Mutex<Option<ServeEnd>>, Condvar)>);

impl EndSignal {
    fn send(&self, end: ServeEnd) {
        self.0.0.lock().unwrap().get_or_insert(end);
        self.0.1.notify_all();
    }

    fn wait(&self) -> ServeEnd {
        let mut end = self.0.0.lock().unwrap();
        loop {
            match *end {
                Some(end) => return end,
                None => end = self.0.1.wait(end).unwrap(),
            }
        }
    }
}

fn serve_settings(end: &EndSignal) -> Settings {
    let end = end.clone();
    Settings {
        on_reopen: Some(Arc::new(move || end.send(ServeEnd::Reopen))),
        query_threads: 2,
        batch_rate: Rate {
            per_second: 10_000,
            burst: 10_000,
        },
        // Standard quiet pause so an idle store never wakes up.
        housekeeping_pause: Duration::from_secs(10),
        max_log_bytes: 64 << 20,
        log: Arc::new(|app, text| eprintln!("frt-store [{app}]: {text}")),
        ..Settings::default()
    }
}

/// Seed visible and hidden rows directly using `Store::run_unlimited` so B1 tests can verify
/// `frt-store` + `fdb` hide archived rows (`id=2`), other-space rows (`space=8`), and hidden
/// columns (`price`, `secret`).
fn seed_demo_rows(store: &Store) -> Result<(), String> {
    store
        .create_space(HIDDEN_SPACE_ID)
        .map_err(|e| format!("create hidden space failed: {e}"))?;

    let seeded = store.run_unlimited(Box::new(|db| -> fdb::Result<()> {
        let mut session = fdb::SqlSession::new(Arc::clone(db));
        session.execute(
            "INSERT INTO tasks (space, id, title, done, archived, price) \
             VALUES (7, 1, 'Visible task', FALSE, FALSE, 50), \
                    (7, 2, 'Archived secret task', FALSE, TRUE, 999), \
                    (8, 1, 'Other space task', FALSE, FALSE, 777)",
        )?;
        session.execute(
            "INSERT INTO lists (space, id, name, secret) \
             VALUES (7, 1, 'Home', 'top-secret-password'), \
                    (8, 1, 'Hidden list', 'other-secret')",
        )?;
        Ok(())
    }));
    match seeded {
        Some(Ok(())) => Ok(()),
        Some(Err(e)) => Err(format!("seed SQL failed: {e}")),
        None => Err("store closed during seeding".to_owned()),
    }
}

// ============================================================================
// Live IPC store and checker
// ============================================================================

impl From<&Grant> for StoreGrant {
    fn from(g: &Grant) -> Self {
        Self {
            spaces: g.spaces.clone(),
            tables: g
                .tables
                .iter()
                .map(crate::state::stored_table_grant_from_store)
                .collect(),
            query_ms: g.limits.query_ms,
            query_memory_bytes: g.limits.query_memory_bytes,
            indexes: g.limits.indexes,
            unread_ms: g.limits.unread_ms,
        }
    }
}

impl From<StoreGrant> for Grant {
    fn from(g: StoreGrant) -> Self {
        Self {
            spaces: g.spaces,
            tables: g
                .tables
                .iter()
                .map(crate::state::stored_table_grant_to_store)
                .collect(),
            limits: StoreLimits {
                query_ms: g.query_ms,
                query_memory_bytes: g.query_memory_bytes,
                indexes: g.indexes,
                unread_ms: g.unread_ms,
            },
        }
    }
}

fn read_sql(fd: FileFd) -> Result<String, String> {
    const LIMIT: u64 = 1 << 20;
    let size = fd.size();
    if size > LIMIT {
        return Err("SQL file exceeds 1 MiB".into());
    }
    let file = std::fs::File::from(fd.into_owned_fd());
    let mut text = String::new();
    file.take(LIMIT + 1)
        .read_to_string(&mut text)
        .map_err(|e| e.to_string())?;
    if text.len() as u64 != size {
        return Err("SQL file size changed or incomplete read".into());
    }
    Ok(text)
}

fn queries(fd: Option<FileFd>, db_name: &str, db_names: &[String]) -> Result<Queries, String> {
    let Some(fd) = fd else {
        return Ok(Queries::default());
    };
    let text = read_sql(fd)?;
    queries_file::on_deep_stack(|| queries_file::parse(&text, db_name, db_names))
}

fn schema(fd: FileFd) -> Result<AppSchema, String> {
    AppSchema::parse(&read_sql(fd)?).map_err(|e| e.to_string())
}

fn control_socket() -> Result<Socket, String> {
    // The launcher gives us ownership of FD 3. Only the broker can send handles.
    let fd = unsafe { OwnedFd::from_raw_fd(3) };
    Socket::from_owned_fd(fd, false).map_err(|e| e.to_string())
}

fn check(call: Call) -> Result<(), String> {
    let Call::Check {
        schema: file,
        queries: sql,
        db_name,
        db_names,
        grant,
    } = call
    else {
        return Err("expected Check".into());
    };
    let schema = schema(file)?;
    let items = queries(sql, &db_name, &db_names)?;
    check_package(&schema, &grant.into(), items.package()).map_err(|e| e.to_string())
}

/// One synchronous call. The checker has no /db mount and creates no service loop.
pub fn run_check() -> Result<(), String> {
    let socket = control_socket()?;
    let mut state = ChannelState::new(ChannelMode::ServiceToService, 1);
    let mut replied = false;
    loop {
        state
            .flush_to_socket(&socket)
            .map_err(|e| format!("{e:?}"))?;
        if replied && !state.has_pending_outbound() {
            return Ok(());
        }
        let mut poll = libc::pollfd {
            fd: socket.as_raw_fd(),
            events: if state.has_pending_outbound() {
                libc::POLLOUT
            } else {
                libc::POLLIN
            },
            revents: 0,
        };
        if unsafe { libc::poll(&mut poll, 1, -1) } < 0 {
            let e = std::io::Error::last_os_error();
            if e.kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            return Err(e.to_string());
        }
        if state.has_pending_outbound() {
            continue;
        }
        let frame = match socket.recv_frame().map_err(|e| format!("{e:?}"))? {
            RecvOutcome::Frame(frame) => frame,
            RecvOutcome::WouldBlock => continue,
            RecvOutcome::Closed => return Err("checker channel closed".into()),
        };
        let event = state
            .on_frame(frame.header, frame.payload, frame.handles, Instant::now())
            .map_err(|e| format!("{e:?}"))?;
        match event {
            ProtocolEvent::HandshakeComplete { .. } => continue,
            ProtocolEvent::IncomingCall {
                call_id,
                method,
                payload,
                handles,
                ..
            } if method == store_control::METHOD_CHECK => {
                let result = Call::decode(1, method, &payload, handles)
                    .map_err(|e| format!("{e:?}"))
                    .and_then(check);
                let reply = match result {
                    Ok(()) => StoreControlCheckReply::Ok,
                    Err(reason) => StoreControlCheckReply::Refused {
                        reason: bounded(reason),
                    },
                };
                let (_, bytes, handles) = Reply::Check(reply)
                    .encode(1)
                    .map_err(|e| format!("{e:?}"))?;
                state
                    .send_reply_final(call_id, &bytes, handles)
                    .map_err(|e| format!("{e:?}"))?;
                replied = true;
            }
            _ => return Err("expected Check".into()),
        }
    }
}

fn bounded(mut reason: String) -> String {
    reason.truncate(reason.floor_char_boundary(4096));
    reason
}

fn read_invitation(text: &str) -> Result<Invitation, String> {
    Invitation::from_text(text).map_err(|e| e.to_string())
}

struct OpenStore {
    store: Arc<Store>,
    /// What the broker has to sign or to answer now.
    asked: Option<Asked>,
}

enum Asked {
    Draft(Box<Draft>),
    /// For this device, which may join.
    Key(DeviceKey, Box<KeyFor>),
}

/// For the thread that waits for the end.
type Opened = Arc<OnceLock<(Arc<Store>, Arc<Link>)>>;

/// So long can the service listen to a store.
const FOREVER: Duration = Duration::from_secs(100 * 365 * 24 * 60 * 60);
/// Lists in answers are not longer. A message of a channel has 64 KiB.
const MAX_LISTED: usize = 500;

fn state_record(state: SpaceState) -> SpaceStateRecord {
    fn last<T>(mut list: Vec<T>) -> Vec<T> {
        list.split_off(list.len().saturating_sub(MAX_LISTED))
    }
    let devices = state.devices.into_iter().take(MAX_LISTED);
    let devices = devices.map(|device| DeviceRecord {
        device: device.device.0,
        connection: device.connection.map(|connection| connection.0),
        connected: device.connected,
        last_contact_ms: device.last_contact_ms,
    });
    SpaceStateRecord {
        name: state.name.map(|name| name.to_string()),
        own_last: state.own_last,
        confirmed_through: state.confirmed_through,
        arrived_through: state.arrived_through,
        blocked: last(state.blocked),
        refused: last(state.refused),
        stopped: state.stopped.map(|stop| format!("{stop:?}")),
        server: state.server.map(|used| ServerRecord {
            key: used.server.key.0,
            entry: used.server.encode(),
            addresses: used.server.addresses,
            leaving: used.is_leaving,
        }),
        home: state.home.0,
        removed_by: state.removed_by.map(|person| person.0),
        joining: last(state.joining).iter().map(|device| device.0).collect(),
        devices: devices.collect(),
    }
}

/// The packages of an app that may still run, by their hashes. The newest one is the last. An update does
/// not end the processes of the old one, and the same number is another query there.
#[derive(Default)]
struct Versions(Vec<([u8; 32], Arc<App>)>);

impl Versions {
    /// Nobody updates an app more often without starting it again.
    const MAX: usize = 4;

    fn add(&mut self, package: [u8; 32], app: Arc<App>) {
        self.0.retain(|(other, _)| *other != package);
        self.0.push((package, app));
        if self.0.len() > Self::MAX {
            self.0.remove(0);
        }
    }

    fn get(&self, package: [u8; 32]) -> Option<&Arc<App>> {
        let mut all = self.0.iter();
        all.find(|(it, _)| *it == package).map(|(_, app)| app)
    }
}

struct StoreService {
    dir: PathBuf,
    db: Option<OpenStore>,
    ctrl: Option<ChannelId>,
    versions: HashMap<AppId, Versions>,
    channels: Channels,
    /// The numbers that the broker knows the channels by. Those for live queries have none.
    numbers: HashMap<ChannelId, u64>,
    /// What the store says to the sync service.
    link: Option<Arc<Link>>,
    /// The message of the service that is not complete yet.
    parts: Parts,
    opened: Opened,
    end: EndSignal,
}

impl StoreService {
    fn db(&self) -> Result<&OpenStore, String> {
        self.db
            .as_ref()
            .ok_or_else(|| "Open must come first".into())
    }

    fn open(
        &mut self,
        file: FileFd,
        seed: Secret32,
        cert: &[u8],
        card: Option<&[u8]>,
        ctx: &mut ServiceContext<'_>,
    ) -> Result<(), String> {
        if self.db.is_some() {
            return Err("already open".into());
        }
        let cert = DeviceCert::decode(cert).map_err(|e| e.to_string())?;
        let identity = Identity::new(seed.0, cert).map_err(|e| e.to_string())?;
        let card = card.map(PersonCard::decode).transpose();
        let card = card.map_err(|e| e.to_string())?;
        let schema = store_schema(&schema(file)?).map_err(|e| e.to_string())?;
        let ctrl = self.ctrl.ok_or("no control channel")?;
        let link = Link::new(ctx.handle(), ctrl);
        let events = Arc::clone(&link);
        let settings = Settings {
            on_sync: Some(Arc::new(move |event| events.on_event(event))),
            ..serve_settings(&self.end)
        };
        let store = Store::open(&self.dir, schema, identity, settings);
        let store = Arc::new(store.map_err(|e| e.to_string())?);
        if let Some(card) = card {
            store.set_card(card).map_err(|e| e.to_string())?;
        }
        for event in link.opened() {
            let (id, bytes, handles) = event.encode(1).map_err(|e| format!("{e:?}"))?;
            let sent = ctx.send_event(ctrl, id, &bytes, handles, false);
            sent.map_err(|e| format!("{e:?}"))?;
        }
        let _ = (self.opened).set((Arc::clone(&store), Arc::clone(&link)));
        self.link = Some(link);
        self.db = Some(OpenStore { store, asked: None });
        Ok(())
    }

    /// The service gets a new channel. Whoever had the last one is gone.
    fn add_sync(&mut self, channel: Socket, ctx: &mut ServiceContext<'_>) -> bool {
        let Some(link) = &self.link else {
            return false;
        };
        let channel = ctx.add_channel(channel, ChannelMode::ServiceToApp);
        self.parts = Parts::default();
        if let Some(last) = link.open(channel) {
            ctx.close_channel(last);
        }
        true
    }

    fn invite(&self, space: u64, new: NewInvitation) -> Result<String, String> {
        let invitation = self.db()?.store.invite(space, new);
        let invitation = invitation.map_err(|e| e.to_string())?;
        invitation.to_text().map_err(|e| e.to_string())
    }

    fn space_state(&self, space: u64) -> Result<SpaceStateRecord, String> {
        let store = &self.db()?.store;
        // First, so that a change in between is not lost.
        if let Some(link) = &self.link {
            link.asked(space);
        }
        let state = store.space_state(space).ok_or("there is no such space")?;
        Ok(state_record(state))
    }

    /// The service says something.
    fn on_sync_call(
        &mut self,
        channel: ChannelId,
        call: IncomingCall,
        link: &Link,
        ctx: &mut ServiceContext<'_>,
    ) {
        let refuse = |ctx: &mut ServiceContext<'_>| {
            let _ = ctx.reply_error(channel, call.call_id, IpcError::Invalid);
        };
        let Ok(said) = sync::Call::decode(1, call.method, &call.payload, call.handles) else {
            return refuse(ctx);
        };
        let Some(db) = &self.db else {
            return refuse(ctx);
        };
        let store = &db.store;
        let reply = match said {
            sync::Call::Follow => {
                if !link.follow(call.call_id, call.initial_credit) {
                    return refuse(ctx);
                }
                let far = Instant::now() + FOREVER;
                ctx.set_call_deadline(channel, call.call_id, far);
                // It begins with all spaces.
                store.connect_anew();
                link.greeted();
                return;
            }
            sync::Call::SetReachable {
                connection,
                addresses,
            } => {
                let addresses = space_sync::addresses(&addresses);
                store.set_reachable(ConnectionKey(connection), addresses);
                sync::Reply::SetReachable
            }
            sync::Call::Reached { device, turn } => {
                match turn {
                    Some(space) => store.has_turn(DeviceKey(device), space),
                    None => store.reached(DeviceKey(device)),
                }
                sync::Reply::Reached
            }
            sync::Call::Lost { device } => {
                store.lost(DeviceKey(device));
                sync::Reply::Lost
            }
            sync::Call::Refused { space } => {
                store.refused(space);
                sync::Reply::Refused
            }
            sync::Call::Deliver { bytes, last } => {
                let delivered = match self.parts.add(&bytes, last) {
                    // Only the answer to the last part counts.
                    None => SpaceSyncDeliverReply::Ok,
                    Some(Err(())) => SpaceSyncDeliverReply::Refused,
                    Some(Ok(_)) if link.room() == Room::Ending => SpaceSyncDeliverReply::Busy,
                    Some(Ok(message)) => match store.deliver(&message) {
                        Delivered::Taken => {
                            link.taken();
                            SpaceSyncDeliverReply::Ok
                        }
                        Delivered::Busy => SpaceSyncDeliverReply::Busy,
                        Delivered::Refused => SpaceSyncDeliverReply::Refused,
                    },
                };
                sync::Reply::Deliver(delivered)
            }
            sync::Call::Mail { space, bytes, last } => {
                // The service sends one after the other, so the parts of two never mix.
                sync::Reply::Mail(match self.parts.add(&bytes, last) {
                    None => SpaceSyncMailReply::Ok,
                    Some(Err(())) => SpaceSyncMailReply::Refused,
                    Some(Ok(_)) if link.room() == Room::Ending => SpaceSyncMailReply::Busy,
                    Some(Ok(said)) => match store.mail(space, &said) {
                        Delivered::Taken => {
                            link.taken();
                            SpaceSyncMailReply::Ok
                        }
                        Delivered::Busy => SpaceSyncMailReply::Busy,
                        Delivered::Refused => SpaceSyncMailReply::Refused,
                    },
                })
            }
        };
        if let Ok((_, bytes, handles)) = reply.encode(1) {
            let _ = ctx.reply_final(channel, call.call_id, &bytes, handles);
        }
    }

    /// `None` if the channel is not the one of the sync service.
    fn link_of(&self, channel: ChannelId) -> Option<Arc<Link>> {
        self.link.clone().filter(|link| link.is(channel))
    }

    #[allow(clippy::too_many_arguments)]
    fn open_app(
        &mut self,
        app: AppId,
        package: [u8; 32],
        grant: Option<StoreGrant>,
        old: bool,
        sql: Option<FileFd>,
        db_name: &str,
        db_names: &[String],
    ) -> Result<(), String> {
        let store = &self.db()?.store;
        let items = queries(sql, db_name, db_names)?;
        let handle = match grant {
            Some(grant) => store.install(app, &grant.into(), items.package()),
            None if old => store.open_old_app(app, items.package()),
            None => store.open_app(app, items.package()),
        }
        .map_err(|e| e.to_string())?;
        // Existing channels keep their old query numbers and share live rights through Store.
        let versions = self.versions.entry(app).or_default();
        versions.add(package, Arc::new(handle));
        Ok(())
    }

    fn govern(&mut self, space: u64, wish: Wish) -> Result<StoreControlGovernReply, String> {
        let wish = decide::Wish::try_from(wish)?;
        let db = self.db.as_mut().ok_or("Open must come first")?;
        let draft = db.store.draft(space, wish).map_err(|e| e.to_string())?;
        let new_tag = draft.ops.first().and_then(|op| op.new_tag());
        let reply = StoreControlGovernReply::Sign {
            number: draft.number,
            new_tag: new_tag.map(|tag| tag.0.to_vec()),
            removed: draft.removed.iter().map(|gone| gone.0.to_vec()).collect(),
        };
        db.asked = Some(Asked::Draft(Box::new(draft)));
        Ok(reply)
    }

    fn decide(
        &mut self,
        ops: &[Vec<u8>],
        notices: &[Vec<u8>],
    ) -> Result<StoreControlDecideReply, String> {
        let db = self.db.as_mut().ok_or("Open must come first")?;
        let Some(Asked::Draft(draft)) = db.asked.take() else {
            return Err("Govern or Admit must come first".into());
        };
        let signed = govern::signed(ops, notices)?;
        match db.store.decide(*draft, signed).map_err(|e| e.to_string())? {
            Decision::Saved { number } => Ok(StoreControlDecideReply::Saved { number }),
            Decision::Again => Ok(StoreControlDecideReply::Again),
            Decision::Refused => Err("the rules do not allow it".into()),
        }
    }

    fn admit(&mut self, request: &[u8]) -> Result<StoreControlAdmitReply, String> {
        let request = JoinRequest::decode(request).map_err(|e| e.to_string())?;
        let device = request.cert.device;
        let db = self.db.as_mut().ok_or("Open must come first")?;
        let admission = db.store.admission(request).map_err(|e| e.to_string())?;
        let (asked, reply) = match admission {
            Some(Admission::Admit(draft)) => {
                let reply = StoreControlAdmitReply::Sign {
                    number: draft.number,
                    adds_member: draft.adds_member(),
                };
                (Asked::Draft(draft), reply)
            }
            Some(Admission::Key(key)) => {
                let (epoch, secret) = key.key();
                let reply = StoreControlAdmitReply::Wrap {
                    epoch,
                    key: Secret32(*secret.as_bytes()),
                };
                (Asked::Key(device, key), reply)
            }
            Some(Admission::Answer(response)) => {
                db.store.answer(device, *response);
                return Ok(StoreControlAdmitReply::Done);
            }
            // The store has answered this itself, or there is no such space anymore.
            Some(Admission::Look { .. }) | None => return Ok(StoreControlAdmitReply::Done),
        };
        db.asked = Some(asked);
        Ok(reply)
    }

    fn package(&mut self, package: &[u8]) -> Result<(), String> {
        let db = self.db.as_mut().ok_or("Open must come first")?;
        let Some(Asked::Key(device, key)) = db.asked.take() else {
            return Err("Admit must come first".into());
        };
        let package = EpochKeyPackage::decode(package).map_err(|e| e.to_string())?;
        db.store.answer(device, key.with(package));
        Ok(())
    }

    fn turn_away(&self, request: &[u8]) -> Result<(), String> {
        let request = JoinRequest::decode(request).map_err(|e| e.to_string())?;
        self.db()?.store.turn_away(&request);
        Ok(())
    }

    fn leave(&self, request: &[u8]) -> Result<StoreControlLeaveReply, String> {
        let request = LeaveRequest::decode(request).map_err(|e| e.to_string())?;
        let left = self.db()?.store.leave(request);
        Ok(match left.map_err(|e| e.to_string())? {
            Ok(()) => StoreControlLeaveReply::Ok,
            Err(CannotLeave::IsHome) => StoreControlLeaveReply::IsHome,
            Err(CannotLeave::NobodyCan) => StoreControlLeaveReply::NobodyCan,
            Err(CannotLeave::NobodyKnown) => StoreControlLeaveReply::NobodyKnown,
        })
    }

    fn apps(&self) -> Result<Vec<AppGrant>, String> {
        let apps = self
            .db()?
            .store
            .installed_apps()
            .map_err(|e| e.to_string())?;
        Ok(apps
            .into_iter()
            .map(|(app, grant)| AppGrant {
                app_id: app.0,
                grant: (&grant).into(),
            })
            .collect())
    }

    fn closed(&mut self, channel: ChannelId, ctx: &mut ServiceContext<'_>) {
        self.channels.on_closed(channel, ctx);
        if let Some(number) = self.numbers.remove(&channel)
            && let Some(ctrl) = self.ctrl
            && let Ok((id, bytes, handles)) = (Event::ChannelClosed { number }).encode(1)
        {
            let _ = ctx.send_event(ctrl, id, &bytes, handles, false);
        }
    }

    fn remove(&mut self, app: AppId, ctx: &mut ServiceContext<'_>) -> Result<u32, String> {
        // Dispatch is serialized on this thread. Close even on a storage error, and drop
        // every version before replying, without waiting for deferred on_closed callbacks.
        let result = self.db()?.store.remove(app);
        self.versions.remove(&app);
        let ids = self.channels.of_app(app);
        for &id in &ids {
            // Rows that still wait for the app would reach it after it has lost its rights.
            ctx.cut_channel(id);
            self.closed(id, ctx);
        }
        result.map(|()| ids.len() as u32).map_err(|e| e.to_string())
    }

    fn control(&mut self, call: Call, ctx: &mut ServiceContext<'_>) -> Reply {
        macro_rules! status {
            ($kind:ident, $op:expr) => {
                match $op {
                    Ok(()) => $kind::Ok,
                    Err(reason) => $kind::Refused {
                        reason: bounded(reason),
                    },
                }
            };
        }
        match call {
            Call::Check { .. } => Reply::Check(StoreControlCheckReply::Refused {
                reason: "use --check".into(),
            }),
            Call::Open {
                schema,
                device_seed,
                cert,
                card,
            } => Reply::Open(status!(
                StoreControlOpenReply,
                self.open(schema, device_seed, &cert, card.as_deref(), ctx)
            )),
            Call::SetCard { card } => Reply::SetCard(status!(
                StoreControlSetCardReply,
                self.db().and_then(|db| {
                    let card = PersonCard::decode(&card).map_err(|e| e.to_string())?;
                    db.store.set_card(card).map_err(|e| e.to_string())
                })
            )),
            Call::CreateSpace { space } => Reply::CreateSpace(status!(
                StoreControlCreateSpaceReply,
                self.db()
                    .and_then(|db| db.store.create_space(space).map_err(|e| e.to_string()))
            )),
            Call::Govern { space, wish } => {
                let reply = self.govern(space, wish);
                Reply::Govern(
                    reply.unwrap_or_else(|reason| StoreControlGovernReply::Refused {
                        reason: bounded(reason),
                    }),
                )
            }
            Call::Admit { request } => {
                let reply = self.admit(&request);
                Reply::Admit(
                    reply.unwrap_or_else(|reason| StoreControlAdmitReply::Refused {
                        reason: bounded(reason),
                    }),
                )
            }
            Call::Package { package } => {
                Reply::Package(status!(StoreControlPackageReply, self.package(&package)))
            }
            Call::TurnAway { request } => {
                Reply::TurnAway(status!(StoreControlTurnAwayReply, self.turn_away(&request)))
            }
            Call::Look { invitation } => Reply::Look(status!(
                StoreControlLookReply,
                read_invitation(&invitation).and_then(|i| self
                    .db()?
                    .store
                    .look(i)
                    .map_err(|e| e.to_string()))
            )),
            Call::Join { invitation } => Reply::Join(status!(
                StoreControlJoinReply,
                read_invitation(&invitation).and_then(|i| self
                    .db()?
                    .store
                    .join(i)
                    .map_err(|e| e.to_string()))
            )),
            Call::Leave { request } => {
                let reply = self.leave(&request);
                Reply::Leave(
                    reply.unwrap_or_else(|reason| StoreControlLeaveReply::Refused {
                        reason: bounded(reason),
                    }),
                )
            }
            Call::Decide { ops, notices } => {
                let reply = self.decide(&ops, &notices);
                Reply::Decide(
                    reply.unwrap_or_else(|reason| StoreControlDecideReply::Refused {
                        reason: bounded(reason),
                    }),
                )
            }
            Call::Apps => Reply::Apps(match self.apps() {
                Ok(apps) => StoreControlAppsReply::Installed { apps },
                Err(reason) => StoreControlAppsReply::Refused {
                    reason: bounded(reason),
                },
            }),
            Call::Install {
                app_id,
                package,
                grant,
                queries,
                db_name,
                db_names,
            } => Reply::Install(status!(
                StoreControlInstallReply,
                self.open_app(
                    AppId(app_id),
                    package,
                    Some(grant),
                    false,
                    queries,
                    &db_name,
                    &db_names
                )
            )),
            Call::ChangeGrant { app_id, grant } => Reply::ChangeGrant(status!(
                StoreControlChangeGrantReply,
                self.db().and_then(|db| db
                    .store
                    .change_grant(AppId(app_id), &grant.into())
                    .map_err(|e| e.to_string()))
            )),
            Call::OpenApp {
                app_id,
                package,
                old,
                queries,
                db_name,
                db_names,
            } => Reply::OpenApp(status!(
                StoreControlOpenAppReply,
                self.open_app(
                    AppId(app_id),
                    package,
                    None,
                    old,
                    queries,
                    &db_name,
                    &db_names
                )
            )),
            Call::AddApp {
                app_id,
                run,
                package,
                number,
                channel,
                live,
                ..
            } => {
                // In B2 there is exactly one grant per app in this database.
                let versions = self.versions.get(&AppId(app_id));
                let app = versions
                    .and_then(|versions| versions.get(package))
                    .filter(|app| self.channels.has_room(app.id()));
                let Some(app) = app else {
                    return Reply::AddApp(StoreControlAddAppReply::Denied);
                };
                let [Ok(channel), Ok(live)] =
                    [channel, live].map(|channel| Socket::from_channel_fd(channel, true))
                else {
                    return Reply::AddApp(StoreControlAddAppReply::Denied);
                };
                let [channel, live] = [channel, live]
                    .map(|socket| ctx.add_channel(socket, ChannelMode::ServiceToApp));
                self.channels.add(app, run, channel, live);
                self.numbers.insert(channel, number);
                Reply::AddApp(StoreControlAddAppReply::Ok)
            }
            Call::Remove { app_id } => Reply::Remove(match self.remove(AppId(app_id), ctx) {
                Ok(channels) => StoreControlRemoveReply::Removed { channels },
                Err(reason) => StoreControlRemoveReply::Refused {
                    reason: bounded(reason),
                },
            }),
            Call::AddSync { channel } => {
                let channel = Socket::from_channel_fd(channel, true);
                let added = channel.is_ok_and(|channel| self.add_sync(channel, ctx));
                Reply::AddSync(if added {
                    StoreControlAddSyncReply::Ok
                } else {
                    StoreControlAddSyncReply::Denied
                })
            }
            Call::Invite {
                space,
                name,
                role,
                expires,
                publisher,
                app,
                version,
                database,
                schema_hash,
                connection,
                addresses,
            } => {
                let role = role.map(|role| {
                    Role::from_u16(role.into()).ok_or_else(|| "no such role".to_owned())
                });
                let role = role.transpose();
                let invitation = role.and_then(|role| {
                    let new = NewInvitation {
                        space_name: name,
                        role,
                        expires,
                        database: SpaceDatabase {
                            publisher,
                            app,
                            version,
                            database,
                            schema_hash,
                        },
                        connection: ConnectionKey(connection),
                        addresses: space_sync::addresses(&addresses),
                    };
                    self.invite(space, new)
                });
                Reply::Invite(match invitation {
                    Ok(invitation) => StoreControlInviteReply::Invited { invitation },
                    Err(reason) => StoreControlInviteReply::Refused {
                        reason: bounded(reason),
                    },
                })
            }
            Call::SpaceState { space } => Reply::SpaceState(match self.space_state(space) {
                Ok(state) => StoreControlSpaceStateReply::State { state },
                Err(reason) => StoreControlSpaceStateReply::Refused {
                    reason: bounded(reason),
                },
            }),
            Call::ListSigned { space, id, list } => {
                if let Some(db) = &self.db {
                    db.store.list_signed(space, id, list);
                }
                Reply::ListSigned
            }
            Call::SetVisible { visible } => {
                if let Some(db) = &self.db {
                    db.store.set_visible(visible);
                }
                Reply::SetVisible
            }
        }
    }
}

impl ServiceHandler for StoreService {
    fn on_connected(&mut self, channel: ChannelId, _: u16, _: &mut ServiceContext<'_>) {
        // Only the inherited channel exists until the first AddApp.
        self.ctrl.get_or_insert(channel);
    }

    fn on_call(&mut self, channel: ChannelId, call: IncomingCall, ctx: &mut ServiceContext<'_>) {
        if self.ctrl == Some(channel) {
            let Ok(decoded) = Call::decode(1, call.method, &call.payload, call.handles) else {
                let _ = ctx.reply_error(channel, call.call_id, IpcError::Invalid);
                return;
            };
            // An app that has just lost its channel asks again at once, perhaps before the main
            // thread wakes up. Without an answer, the broker asks the next store.
            if matches!(decoded, Call::AddApp { .. })
                && self.db().is_ok_and(|db| db.store.needs_reopening())
            {
                return;
            }
            match self.control(decoded, ctx).encode(1) {
                // In one line with what other threads have told the broker during the call. Otherwise
                // it would hear old news after the answer.
                Ok((_, bytes, handles)) => {
                    (ctx.handle()).reply_final(channel, call.call_id, bytes, handles);
                }
                Err(_) => {
                    let _ = ctx.reply_error(channel, call.call_id, IpcError::TooLarge);
                }
            }
        } else if self.channels.has(channel) {
            self.channels.on_call(channel, call, ctx);
        } else if let Some(link) = self.link_of(channel) {
            self.on_sync_call(channel, call, &link, ctx);
        } else {
            let _ = ctx.reply_error(channel, call.call_id, IpcError::Denied);
        }
    }

    fn on_cancel(&mut self, channel: ChannelId, call: u32, ctx: &mut ServiceContext<'_>) {
        self.channels.on_cancel(channel, call, ctx);
    }

    fn on_credit(
        &mut self,
        channel: ChannelId,
        call: u32,
        bytes: u32,
        _: i64,
        _: &mut ServiceContext<'_>,
    ) {
        match self.link_of(channel) {
            Some(link) => link.credit(call, bytes),
            None => self.channels.on_credit(channel, call, bytes),
        }
    }

    fn on_timeout(&mut self, channel: ChannelId, call: u32, ctx: &mut ServiceContext<'_>) {
        self.channels.on_timeout(channel, call, ctx);
    }

    fn on_unsent(&mut self, channel: ChannelId, payload: Vec<u8>, _: &mut ServiceContext<'_>) {
        self.channels.on_unsent(channel, &payload);
    }

    fn on_closed(&mut self, channel: ChannelId, ctx: &mut ServiceContext<'_>) {
        if let Some(link) = self.link_of(channel) {
            link.closed(channel);
            self.parts = Parts::default();
            // Nobody is connected anymore.
            if let Some(db) = &self.db {
                db.store.connect_anew();
            }
            return;
        }
        self.closed(channel, ctx);
        if self.ctrl.is_none() || self.ctrl == Some(channel) {
            if let Some(link) = &self.link {
                link.ends();
            }
            self.end.send(ServeEnd::Closed);
        }
    }
}

fn open_demo(db_dir: &Path, seed_demo: bool, end: &EndSignal) -> Result<(Store, App), String> {
    let store = Store::open(
        db_dir,
        demo_schema(),
        HOST_IDENTITY.clone(),
        serve_settings(end),
    )
    .map_err(|e| format!("Store::open failed: {e}"))?;
    let role_exists = store
        .role(SPACE_ID, HOST_IDENTITY.person())
        .map_err(|e| format!("role check failed: {e}"))?
        .is_some();
    if !role_exists {
        store
            .create_space(SPACE_ID)
            .map_err(|e| format!("create_space failed: {e}"))?;
    }

    if seed_demo {
        seed_demo_rows(&store)?;
    }

    let queries = demo_queries();
    let live = demo_live();
    let statements = demo_statements();
    let indexes = demo_indexes();
    let pkg = Package {
        queries: &queries,
        live: &live,
        statements: &statements,
        indexes: &indexes,
    };

    // Install or open the fixed B1 granted app (AppId 1).
    let app = match store.grant_of(DEMO_APP_ID) {
        Ok(Some(_)) => store
            .open_app(DEMO_APP_ID, pkg)
            .map_err(|e| format!("open_app failed: {e}"))?,
        Ok(None) => store
            .install(DEMO_APP_ID, &demo_app_grant(), pkg)
            .map_err(|e| format!("install failed: {e}"))?,
        Err(e) => return Err(format!("grant_of failed: {e}")),
    };

    Ok((store, app))
}

/// Returns after the store is closed. Only the B1 fixed configuration opts into the demo fixture.
pub fn run_serve(db_dir: &Path, demo: Option<bool>) -> Result<ServeEnd, String> {
    let socket = control_socket()?;
    // Before the store opens, because it can ask for reopening at any time.
    let end = EndSignal::default();
    let mut handler = StoreService {
        dir: db_dir.to_owned(),
        db: None,
        ctrl: None,
        versions: HashMap::new(),
        channels: Channels::default(),
        numbers: HashMap::new(),
        link: None,
        parts: Parts::default(),
        opened: Opened::default(),
        end: end.clone(),
    };
    let opened = Arc::clone(&handler.opened);
    if let Some(seed) = demo {
        let (store, app) = open_demo(db_dir, seed, &end)?;
        handler.db = Some(OpenStore {
            store: Arc::new(store),
            asked: None,
        });
        let versions = handler.versions.entry(DEMO_APP_ID).or_default();
        versions.add([0; 32], Arc::new(app));
    }
    let service = ServiceLoop::spawn(ServiceConfig::new(1), handler)
        .map_err(|e| format!("ServiceLoop::spawn failed: {e}"))?;
    service.add_channel(socket, ChannelMode::ServiceToService);

    // Sleep with zero wakeups until the broker closes FD 3 or the store gives up.
    let end = end.wait();
    if let (ServeEnd::Closed, Some((store, link))) = (end, opened.get()) {
        link.say_goodbye(store);
    }
    // Closes all channels and drops the store, which is saved then.
    service.shutdown();
    drop(opened);
    Ok(end)
}

// ============================================================================
// Phase E: Self-test & Reopen durability check
// ============================================================================

/// 30,000 rows of about 200 bytes.
const LARGE_BATCHES: u64 = 15;
const LARGE_BATCH_ROWS: u64 = 2_000;

/// Run the full Phase E store exercise on `db_dir` with `sync_on_commit = true`:
/// open -> create space -> install app -> insert/update/delete by key -> update by SQL ->
/// registered queries -> many more rows -> background index build + VACUUM +
/// checkpoint -> clean close.
pub fn run_self_test(db_dir: &Path) -> Result<(), String> {
    let store = Store::open(
        db_dir,
        demo_schema(),
        HOST_IDENTITY.clone(),
        eager_settings(),
    )
    .map_err(|e| format!("Store::open failed: {e}"))?;
    store
        .create_space(SPACE_ID)
        .map_err(|e| format!("create_space failed: {e}"))?;

    let queries = demo_queries();
    let live = demo_live();
    let statements = demo_statements();
    let indexes = demo_indexes();
    let pkg = Package {
        queries: &queries,
        live: &live,
        statements: &statements,
        indexes: &indexes,
    };

    let app = store
        .install(DEMO_APP_ID, &demo_app_grant(), pkg)
        .map_err(|e| format!("install failed: {e}"))?;

    // 1. Insert 60 tasks by key.
    let mut insert_steps = Vec::with_capacity(60);
    for i in 1..=60u64 {
        insert_steps.push(BatchStep::Row(RowStep {
            table: "tasks".into(),
            op: Op::Insert,
            key: vec![Value::UInt64(SPACE_ID), Value::UInt64(i)],
            set: vec![
                ("title".into(), Value::Text(format!("Task number {i:03}"))),
                ("done".into(), Value::Bool(false)),
            ],
            add: Vec::new(),
            expect: Vec::new(),
        }));
    }
    let sub = app
        .submit(
            1,
            1,
            ChangeBatch {
                steps: insert_steps,
            },
        )
        .map_err(|a| format!("insert submit failed: {a:?}"))?
        .wait()
        .map_err(|a| format!("insert wait failed: {a:?}"))?;
    if !matches!(sub, Submitted::Committed { .. }) {
        return Err(format!("insert batch not committed: {sub:?}"));
    }

    // 2. Update 20 tasks by key and delete 10 tasks by key to create dead versions for VACUUM
    //    and exceed `max_log_bytes` for checkpointing.
    for round in 0..3u64 {
        let mut steps = Vec::new();
        for i in 1..=20u64 {
            steps.push(BatchStep::Row(RowStep {
                table: "tasks".into(),
                op: Op::Update,
                key: vec![Value::UInt64(SPACE_ID), Value::UInt64(i)],
                set: vec![(
                    "title".into(),
                    Value::Text(format!(
                        "Task {i:03} rev {round} padding-for-wal-checkpoint"
                    )),
                )],
                add: Vec::new(),
                expect: Vec::new(),
            }));
        }
        let sub = app
            .submit(1, 2 + round, ChangeBatch { steps })
            .map_err(|a| format!("update submit failed: {a:?}"))?
            .wait()
            .map_err(|a| format!("update wait failed: {a:?}"))?;
        if !matches!(sub, Submitted::Committed { .. }) {
            return Err(format!("update batch not committed: {sub:?}"));
        }
    }

    let delete_steps: Vec<BatchStep> = (51..=60u64)
        .map(|i| {
            BatchStep::Row(RowStep {
                table: "tasks".into(),
                op: Op::Delete,
                key: vec![Value::UInt64(SPACE_ID), Value::UInt64(i)],
                set: Vec::new(),
                add: Vec::new(),
                expect: Vec::new(),
            })
        })
        .collect();
    let sub = app
        .submit(
            1,
            5,
            ChangeBatch {
                steps: delete_steps,
            },
        )
        .map_err(|a| format!("delete submit failed: {a:?}"))?
        .wait()
        .map_err(|a| format!("delete wait failed: {a:?}"))?;
    if !matches!(sub, Submitted::Committed { .. }) {
        return Err(format!("delete batch not committed: {sub:?}"));
    }

    // 3. Commit a change batch by registered SQL statement (`UPDATE tasks SET done = true ...`).
    let sql_steps: Vec<BatchStep> = (1..=5u64)
        .map(|i| BatchStep::Sql {
            statement: 0,
            params: vec![Value::Bool(true), Value::UInt64(SPACE_ID), Value::UInt64(i)],
        })
        .collect();
    let sub = app
        .submit(1, 6, ChangeBatch { steps: sql_steps })
        .map_err(|a| format!("sql submit failed: {a:?}"))?
        .wait()
        .map_err(|a| format!("sql wait failed: {a:?}"))?;
    if !matches!(sub, Submitted::Committed { .. }) {
        return Err(format!("sql batch not committed: {sub:?}"));
    }

    // 4. Run registered queries and verify exact row counts (50 total tasks).
    let total_rows = count_query_rows(&app, 0, &[Value::UInt64(SPACE_ID)])?;
    if total_rows != 50 {
        return Err(format!("expected 50 rows from query 0, got {total_rows}"));
    }

    // 5. Insert and delete so many rows that a checkpoint finds more than 64 changed pages (2 MiB).
    //    fdb then asks the system to begin writing them to the disk. If the sandbox refuses that,
    //    fdb accepts no more writes.
    let title = |i: u64| Value::Text(format!("{i:08}").repeat(24));
    for (round, op) in [Op::Insert, Op::Delete].into_iter().enumerate() {
        for part in 0..LARGE_BATCHES {
            let first = 1_000 + part * LARGE_BATCH_ROWS;
            let steps = (first..first + LARGE_BATCH_ROWS).map(|i| {
                let set = match op {
                    Op::Insert => vec![
                        ("title".into(), title(i)),
                        ("done".into(), Value::Bool(false)),
                    ],
                    _ => Vec::new(),
                };
                BatchStep::Row(RowStep {
                    table: "tasks".into(),
                    op,
                    key: vec![Value::UInt64(SPACE_ID), Value::UInt64(i)],
                    set,
                    add: Vec::new(),
                    expect: Vec::new(),
                })
            });
            let steps = steps.collect();
            let number = 7 + round as u64 * LARGE_BATCHES + part;
            let sub = app
                .submit(1, number, ChangeBatch { steps })
                .map_err(|a| format!("large submit {number} failed: {a:?}"))?
                .wait()
                .map_err(|a| format!("large wait {number} failed: {a:?}"))?;
            if !matches!(sub, Submitted::Committed { .. }) {
                return Err(format!("large batch {number} not committed: {sub:?}"));
            }
        }
    }

    // 6. Wait for background housekeeping to build the index, run VACUUM, and checkpoint.
    let deadline = Instant::now() + Duration::from_secs(15);
    while !store.is_quiet() {
        if Instant::now() >= deadline {
            return Err(format!(
                "housekeeping did not become quiet: {:?}",
                store.housekeeping()
            ));
        }
        thread::sleep(Duration::from_millis(10));
    }
    let hk = store.housekeeping();
    if hk.last_error.is_some() {
        return Err(format!("housekeeping reported error: {:?}", hk.last_error));
    }
    if hk.indexes_created < 1 {
        return Err(format!("expected index build, got {hk:?}"));
    }
    if hk.vacuums < 1 {
        return Err(format!("expected VACUUM to run, got {hk:?}"));
    }
    if hk.checkpoints < 1 {
        return Err(format!("expected checkpoint to run, got {hk:?}"));
    }

    // 7. Query again after index build, VACUUM, and checkpoint.
    let total_after = count_query_rows(&app, 0, &[Value::UInt64(SPACE_ID)])?;
    if total_after != 50 {
        return Err(format!(
            "expected 50 rows after housekeeping, got {total_after}"
        ));
    }

    drop(app);
    drop(store);
    println!(
        "frt-store-host [self-test]: OK (rows=50, indexes={}, vacuums={}, checkpoints={})",
        hk.indexes_created, hk.vacuums, hk.checkpoints
    );
    Ok(())
}

/// Reopen an existing database after restart and verify durability of the committed rows.
pub fn run_reopen_check(db_dir: &Path) -> Result<(), String> {
    let store = Store::open(
        db_dir,
        demo_schema(),
        HOST_IDENTITY.clone(),
        eager_settings(),
    )
    .map_err(|e| format!("reopen Store::open failed: {e}"))?;
    let queries = demo_queries();
    let live = demo_live();
    let statements = demo_statements();
    let indexes = demo_indexes();
    let pkg = Package {
        queries: &queries,
        live: &live,
        statements: &statements,
        indexes: &indexes,
    };
    let app = store
        .open_app(DEMO_APP_ID, pkg)
        .map_err(|e| format!("reopen open_app failed: {e}"))?;
    let total = count_query_rows(&app, 0, &[Value::UInt64(SPACE_ID)])?;
    if total != 50 {
        return Err(format!(
            "expected 50 durable rows after reopen, got {total}"
        ));
    }
    drop(app);
    drop(store);
    println!("frt-store-host [reopen-check]: OK (rows={total})");
    Ok(())
}

fn count_query_rows(app: &App, query_no: usize, params: &[Value]) -> Result<usize, String> {
    let mut rows = app
        .query(query_no, params, 1 << 20)
        .map_err(|a| format!("query {query_no} failed: {a:?}"))?;
    let mut total = 0usize;
    while let Some(batch) = rows.next_batch() {
        let batch = batch.map_err(|a| format!("query {query_no} batch failed: {a:?}"))?;
        total += batch.num_rows();
    }
    Ok(total)
}

#[cfg(test)]
mod tests {
    use super::*;
    use frt_ipc::{AppLoop, ChannelFd, ChannelPair};
    use frt_store::answer::Answer;
    use std::fs::{self, File};
    use std::sync::mpsc;

    #[test]
    fn reopening_before_the_main_thread_waits_wins_over_close() {
        let end = EndSignal::default();
        serve_settings(&end).on_reopen.unwrap()();
        end.send(ServeEnd::Closed);
        assert_eq!(end.wait(), ServeEnd::Reopen);
    }

    /// From now on, writes to this file seem to work, but syncing it fails.
    fn break_syncs(path: &Path) {
        let null = File::options().write(true).open("/dev/null").unwrap();
        let mut found = 0;
        for entry in fs::read_dir("/proc/self/fd").unwrap() {
            let entry = entry.unwrap().path();
            if fs::read_link(&entry).is_ok_and(|target| target == path) {
                let fd = entry.file_name().unwrap().to_str().unwrap();
                let fd: i32 = fd.parse().unwrap();
                assert_eq!(unsafe { libc::dup2(null.as_raw_fd(), fd) }, fd);
                found += 1;
            }
        }
        assert!(found > 0, "{path:?} is not open");
    }

    /// Here nobody waits for the end, so the store stays in the state in which it is otherwise only
    /// until the main thread wakes up.
    #[test]
    fn a_store_that_must_be_opened_again_accepts_no_app() {
        let dir = PathBuf::from(format!("/var/tmp/frt-store-reopen-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir(&dir).unwrap();
        let end = EndSignal::default();
        let (store, app) = open_demo(&dir, false, &end).unwrap();
        let app = Arc::new(app);
        let handler = StoreService {
            dir: dir.clone(),
            db: Some(OpenStore {
                store: Arc::new(store),
                asked: None,
            }),
            ctrl: None,
            versions: HashMap::from([(DEMO_APP_ID, Versions(vec![([0; 32], Arc::clone(&app))]))]),
            channels: Channels::default(),
            numbers: HashMap::new(),
            link: None,
            parts: Parts::default(),
            opened: Opened::default(),
            end: end.clone(),
        };
        let service = ServiceLoop::spawn(ServiceConfig::new(1), handler).unwrap();
        let (host, broker) = ChannelPair::service_to_service().unwrap();
        service.add_channel(host, ChannelMode::ServiceToService);
        let driver = AppLoop::spawn(|| ()).unwrap();
        let control = driver.add_channel(broker, 1, ChannelMode::ServiceToService);
        assert_eq!(control.wait_handshake(), Ok(1));
        let control = store_control::Client::new(control);
        let add = move |number| {
            let [channel, live] = [(); 2].map(|()| {
                let (host, _app) = ChannelPair::service_to_app().unwrap();
                ChannelFd::from_received(host.into_owned_fd()).unwrap()
            });
            control.add_app(DEMO_APP_ID.0, 11, [0; 32], 1, number, channel, live)
        };
        let first = add(1);
        assert!(
            matches!(first, Ok(StoreControlAddAppReply::Ok)),
            "{first:?}"
        );

        break_syncs(&dir.join("wal.log"));
        let row = RowStep {
            table: "tasks".into(),
            op: Op::Insert,
            key: vec![Value::UInt64(SPACE_ID), Value::UInt64(1)],
            set: vec![("title".into(), Value::Text("Lost".into()))],
            add: Vec::new(),
            expect: Vec::new(),
        };
        let steps = vec![BatchStep::Row(row)];
        let saved = app.submit(1, 1, ChangeBatch { steps }).unwrap().wait();
        assert!(matches!(saved, Err(Answer::Closed)), "{saved:?}");

        let (send, answer) = mpsc::channel();
        let asking = thread::spawn(move || send.send(add(2)).unwrap());
        let early = answer.recv_timeout(Duration::from_millis(300));
        assert!(early.is_err(), "{early:?}");
        assert_eq!(end.wait(), ServeEnd::Reopen);
        service.shutdown();
        // The channel is gone, which is no answer of the store.
        assert!(answer.recv().unwrap().is_err());
        asking.join().unwrap();
        drop(app);
        fs::remove_dir_all(&dir).unwrap();
    }
}
