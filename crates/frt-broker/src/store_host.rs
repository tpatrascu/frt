//! Sandboxed package checker and multi-app store host.

use std::collections::HashMap;
use std::io::Read;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use frt_ipc::handle::Handle;
use frt_ipc::{
    ChannelId, ChannelMode, ChannelState, Error as IpcError, FileFd, IncomingCall, ProtocolEvent,
    RecvOutcome, ServiceConfig, ServiceContext, ServiceHandler, ServiceLoop, Socket,
};
use frt_store::answer::Answer;
use frt_store::app::{App, Package, Query};
use frt_store::app_schema::{check_package, store_schema};
use frt_store::batch::{BatchStep, ChangeBatch, RowStep, Submitted};
use frt_store::grant::{AppId, Grant, Limits as StoreLimits, TableGrant};
use frt_store::index::Index;
use frt_store::limits::Rate;
use frt_store::own::{Identity, Person, Role};
use frt_store::schema::StoreSchema;
use frt_store::store::{Settings, Store};
use frt_sync::change::Op;
use frt_sync::crypto::DeviceKey;
use frt_sync::schema::{Column, ColumnNo, ColumnType, Schema, Table, TableNo};
use frt_sync::tx_fdb::{Defaults, row_from_fdb};
use frt_sync::value::Value;

use crate::proto::database::{Call as DbCall, Reply as DbReply};
use crate::proto::store_control::{self, Call, Event, Reply};
use crate::proto::*;
use crate::queries_file::{self, Queries};
use frt_app_schema::AppSchema;

pub const TASKS_TABLE: TableNo = TableNo(0);
pub const SPACE_ID: u64 = 7;
pub const HIDDEN_SPACE_ID: u64 = 8;
pub const DEMO_APP_ID: AppId = AppId(1);
pub const HOST_IDENTITY: Identity = Identity {
    device: DeviceKey::from_u64_id(1),
    person: Person(1),
};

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
        .create_space(HIDDEN_SPACE_ID, HOST_IDENTITY.device)
        .map_err(|e| format!("create hidden space failed: {e}"))?;
    store
        .set_role(HIDDEN_SPACE_ID, HOST_IDENTITY.person, Some(Role::Owner))
        .map_err(|e| format!("set_role hidden space failed: {e}"))?;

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

fn from_db_value(v: &DbValue) -> Value {
    match v {
        DbValue::Null => Value::Null,
        DbValue::Bool(b) => Value::Bool(*b),
        DbValue::Int64(n) => Value::Int64(*n),
        DbValue::UInt64(n) => Value::UInt64(*n),
        DbValue::Text(s) => Value::Text(s.clone()),
        DbValue::Int32(n) => Value::Int32(*n),
        DbValue::Float32(n) => Value::Float32(*n),
        DbValue::Float64(n) => Value::Float64(*n),
        DbValue::Timestamp(n) => Value::Timestamp(*n),
        DbValue::Bytes(b) => Value::Bytes(b.clone()),
    }
}

fn to_db_value(v: &Value) -> DbValue {
    match v {
        Value::Null => DbValue::Null,
        Value::Bool(b) => DbValue::Bool(*b),
        Value::Int32(n) => DbValue::Int32(*n),
        Value::Int64(n) => DbValue::Int64(*n),
        Value::UInt64(n) => DbValue::UInt64(*n),
        Value::Text(s) => DbValue::Text(s.clone()),
        Value::Float32(f) => DbValue::Float32(*f),
        Value::Float64(f) => DbValue::Float64(*f),
        Value::Timestamp(t) => DbValue::Timestamp(*t),
        Value::Bytes(b) => DbValue::Bytes(b.clone()),
    }
}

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
    // Parsing and dropping a long, left-associative expression can need a deep stack.
    thread::scope(|scope| {
        thread::Builder::new()
            .stack_size(256 << 20)
            .spawn_scoped(scope, || queries_file::parse(&text, db_name, db_names))
            .map_err(|e| e.to_string())?
            .join()
            .map_err(|_| "queries.sql parser failed")?
    })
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

struct OpenStore {
    store: Store,
    identity: Identity,
}

struct AppChannel {
    app: Arc<App>,
    number: u64,
}

struct StoreService {
    dir: PathBuf,
    db: Option<OpenStore>,
    ctrl: Option<ChannelId>,
    current: HashMap<AppId, Arc<App>>,
    channels: HashMap<ChannelId, AppChannel>,
    end: EndSignal,
}

impl StoreService {
    fn db(&self) -> Result<&OpenStore, String> {
        self.db
            .as_ref()
            .ok_or_else(|| "Open must come first".into())
    }

    fn open(&mut self, file: FileFd, device_key: [u8; 32]) -> Result<(), String> {
        if self.db.is_some() {
            return Err("already open".into());
        }
        let identity = Identity {
            device: DeviceKey(device_key),
            person: Person(1),
        };
        let schema = store_schema(&schema(file)?).map_err(|e| e.to_string())?;
        let store = Store::open(&self.dir, schema, identity, serve_settings(&self.end))
            .map_err(|e| e.to_string())?;
        self.db = Some(OpenStore { store, identity });
        Ok(())
    }

    fn open_app(
        &mut self,
        app: AppId,
        grant: Option<StoreGrant>,
        sql: Option<FileFd>,
        db_name: &str,
        db_names: &[String],
    ) -> Result<(), String> {
        let store = &self.db()?.store;
        let items = queries(sql, db_name, db_names)?;
        let handle = match grant {
            Some(grant) => store.install(app, &grant.into(), items.package()),
            None => store.open_app(app, items.package()),
        }
        .map_err(|e| e.to_string())?;
        // Existing channels keep their old query numbers and share live rights through Store.
        self.current.insert(app, Arc::new(handle));
        Ok(())
    }

    fn set_role(&self, space: u64, role: Option<u8>) -> Result<(), String> {
        let db = self.db()?;
        let role = match role {
            None => None,
            Some(0) => Some(Role::Reader),
            Some(1) => Some(Role::Writer),
            Some(2) => Some(Role::Owner),
            Some(_) => return Err("unknown role".into()),
        };
        db.store
            .set_role(space, db.identity.person, role)
            .map_err(|e| e.to_string())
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
        if let Some(AppChannel { number, .. }) = self.channels.remove(&channel)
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
        self.current.remove(&app);
        let ids: Vec<_> = self
            .channels
            .iter()
            .filter(|(_, c)| c.app.id() == app)
            .map(|(&id, _)| id)
            .collect();
        for &id in &ids {
            ctx.close_channel(id);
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
            Call::Open { schema, device_key } => Reply::Open(status!(
                StoreControlOpenReply,
                self.open(schema, device_key)
            )),
            Call::CreateSpace { space } => Reply::CreateSpace(status!(
                StoreControlCreateSpaceReply,
                self.db().and_then(|db| db
                    .store
                    .create_space(space, db.identity.device)
                    .map_err(|e| e.to_string()))
            )),
            Call::SetRole { space, role } => Reply::SetRole(status!(
                StoreControlSetRoleReply,
                self.set_role(space, role)
            )),
            Call::Apps => Reply::Apps(match self.apps() {
                Ok(apps) => StoreControlAppsReply::Installed { apps },
                Err(reason) => StoreControlAppsReply::Refused {
                    reason: bounded(reason),
                },
            }),
            Call::Install {
                app_id,
                grant,
                queries,
                db_name,
                db_names,
            } => Reply::Install(status!(
                StoreControlInstallReply,
                self.open_app(AppId(app_id), Some(grant), queries, &db_name, &db_names)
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
                queries,
                db_name,
                db_names,
            } => Reply::OpenApp(status!(
                StoreControlOpenAppReply,
                self.open_app(AppId(app_id), None, queries, &db_name, &db_names)
            )),
            Call::AddApp {
                app_id,
                number,
                channel,
                ..
            } => {
                // In B2 there is exactly one grant per app in this database.
                let Some(app) = self.current.get(&AppId(app_id)) else {
                    return Reply::AddApp(StoreControlAddAppReply::Denied);
                };
                let Ok(socket) = Socket::from_channel_fd(channel, false) else {
                    return Reply::AddApp(StoreControlAddAppReply::Denied);
                };
                let id = ctx.add_channel(socket, ChannelMode::ServiceToApp);
                self.channels.insert(
                    id,
                    AppChannel {
                        app: Arc::clone(app),
                        number,
                    },
                );
                Reply::AddApp(StoreControlAddAppReply::Ok)
            }
            Call::Remove { app_id } => Reply::Remove(match self.remove(AppId(app_id), ctx) {
                Ok(channels) => StoreControlRemoveReply::Removed { channels },
                Err(reason) => StoreControlRemoveReply::Refused {
                    reason: bounded(reason),
                },
            }),
        }
    }

    /// `None` if the store can no longer answer.
    fn query(app: &App, number: u32, params: &[DbValue]) -> Option<DatabaseQueryReply> {
        let failed = |answer| match answer {
            Answer::Closed => None,
            Answer::Revoked => Some(DatabaseQueryReply::Revoked),
            Answer::Denied => Some(DatabaseQueryReply::Denied),
            other => Some(DatabaseQueryReply::Failed {
                reason: format!("{other:?}"),
            }),
        };
        let values: Vec<_> = params.iter().map(from_db_value).collect();
        let mut query = match app.query(number as usize, &values, u64::MAX) {
            Ok(query) => query,
            Err(answer) => return failed(answer),
        };
        // Database @1 has a single-frame reply. Stop the query as soon as the rows
        // alone exceed it, instead of accumulating an unbounded result on the host.
        let mut budget = frt_ipc::Encoder::new();
        let mut rows = Vec::new();
        while let Some(result) = query.next_batch() {
            let batch = match result {
                Ok(batch) => batch,
                Err(answer) => return failed(answer),
            };
            let mut raw = Vec::new();
            if batch.append_rows(&mut raw).is_err() {
                return failed(Answer::Invalid);
            }
            for values in raw {
                let Ok(values) = row_from_fdb(values) else {
                    return failed(Answer::Invalid);
                };
                let row = DbRow {
                    values: values.iter().map(to_db_value).collect(),
                };
                if row.encode_for(1, &mut budget).is_err() {
                    return failed(Answer::TooLarge);
                }
                rows.push(row);
            }
        }
        Some(DatabaseQueryReply::Rows(DbQueryReply {
            version: query.version().unwrap_or(0),
            rows,
        }))
    }

    /// Returns `false` if the store can no longer answer. The channel must then close, which tells
    /// the app that nobody knows whether its batch was saved. It sends it again with the same number.
    fn handle_database(
        channel: ChannelId,
        app: &App,
        call: IncomingCall,
        ctx: &mut ServiceContext<'_>,
    ) -> bool {
        let decoded = match DbCall::decode(1, call.method, &call.payload, call.handles) {
            Ok(c) => c,
            Err(_) => {
                let _ = ctx.reply_error(channel, call.call_id, IpcError::Invalid);
                return true;
            }
        };
        match decoded {
            DbCall::Query { query_id, params } => {
                let Some(reply) = Self::query(app, query_id, &params) else {
                    return false;
                };
                if let Ok((_method, bytes, handles)) = DbReply::Query(reply).encode(1) {
                    let _ = ctx.reply_final(channel, call.call_id, &bytes, handles);
                } else {
                    let _ = ctx.reply_error(channel, call.call_id, IpcError::TooLarge);
                }
            }
            DbCall::Submit {
                session,
                seq,
                steps,
            } => {
                let mut batch_steps = Vec::with_capacity(steps.len());
                let mut bad_op = false;
                for s in steps {
                    match s {
                        DbBatchStep::Row(r) => {
                            let op = match r.op {
                                0 => Op::Insert,
                                1 => Op::Update,
                                2 => Op::Delete,
                                _ => {
                                    bad_op = true;
                                    break;
                                }
                            };
                            batch_steps.push(BatchStep::Row(RowStep {
                                table: r.table,
                                op,
                                key: r.key.iter().map(from_db_value).collect(),
                                set: r
                                    .set
                                    .iter()
                                    .map(|f| (f.column.clone(), from_db_value(&f.value)))
                                    .collect(),
                                add: Vec::new(),
                                expect: Vec::new(),
                            }));
                        }
                        DbBatchStep::Sql { statement, params } => {
                            batch_steps.push(BatchStep::Sql {
                                statement: statement as usize,
                                params: params.iter().map(from_db_value).collect(),
                            });
                        }
                    }
                }
                let reply = if bad_op {
                    DatabaseSubmitReply::Rejected {
                        reason: "invalid op code".to_owned(),
                    }
                } else {
                    match app.submit(session, seq, ChangeBatch { steps: batch_steps }) {
                        Ok(pending) => match pending.wait() {
                            Ok(Submitted::Committed { version }) => {
                                DatabaseSubmitReply::Committed { version }
                            }
                            Ok(Submitted::Conflict(_)) => DatabaseSubmitReply::Conflict,
                            Ok(Submitted::Rejected(rej)) => DatabaseSubmitReply::Rejected {
                                reason: format!("{rej:?}"),
                            },
                            Err(Answer::Closed) => return false,
                            Err(Answer::Revoked) => DatabaseSubmitReply::Revoked,
                            Err(ans) => DatabaseSubmitReply::Rejected {
                                reason: format!("{ans:?}"),
                            },
                        },
                        Err(Answer::Closed) => return false,
                        Err(Answer::Revoked) => DatabaseSubmitReply::Revoked,
                        Err(ans) => DatabaseSubmitReply::Rejected {
                            reason: format!("{ans:?}"),
                        },
                    }
                };
                if let Ok((_method, bytes, handles)) = DbReply::Submit(reply).encode(1) {
                    let _ = ctx.reply_final(channel, call.call_id, &bytes, handles);
                } else {
                    let _ = ctx.reply_error(channel, call.call_id, IpcError::TooLarge);
                }
            }
        }
        true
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
                Ok((_, bytes, handles)) => {
                    let _ = ctx.reply_final(channel, call.call_id, &bytes, handles);
                }
                Err(_) => {
                    let _ = ctx.reply_error(channel, call.call_id, IpcError::TooLarge);
                }
            }
        } else if let Some(entry) = self.channels.get(&channel) {
            if !Self::handle_database(channel, &entry.app, call, ctx) {
                ctx.close_channel(channel);
                self.closed(channel, ctx);
            }
        } else {
            let _ = ctx.reply_error(channel, call.call_id, IpcError::Denied);
        }
    }

    fn on_closed(&mut self, channel: ChannelId, ctx: &mut ServiceContext<'_>) {
        self.closed(channel, ctx);
        if self.ctrl.is_none() || self.ctrl == Some(channel) {
            self.end.send(ServeEnd::Closed);
        }
    }
}

fn open_demo(db_dir: &Path, seed_demo: bool, end: &EndSignal) -> Result<(Store, App), String> {
    let store = Store::open(db_dir, demo_schema(), HOST_IDENTITY, serve_settings(end))
        .map_err(|e| format!("Store::open failed: {e}"))?;
    let role_exists = store
        .role(SPACE_ID, HOST_IDENTITY.person)
        .map_err(|e| format!("role check failed: {e}"))?
        .is_some();
    if !role_exists {
        store
            .create_space(SPACE_ID, HOST_IDENTITY.device)
            .map_err(|e| format!("create_space failed: {e}"))?;
        store
            .set_role(SPACE_ID, HOST_IDENTITY.person, Some(Role::Owner))
            .map_err(|e| format!("set_role failed: {e}"))?;
    }

    if seed_demo {
        seed_demo_rows(&store)?;
    }

    let queries = demo_queries();
    let statements = demo_statements();
    let indexes = demo_indexes();
    let pkg = Package {
        queries: &queries,
        statements: &statements,
        indexes: &indexes,
        ..Package::default()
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
        current: HashMap::new(),
        channels: HashMap::new(),
        end: end.clone(),
    };
    if let Some(seed) = demo {
        let (store, app) = open_demo(db_dir, seed, &end)?;
        handler.db = Some(OpenStore {
            store,
            identity: HOST_IDENTITY,
        });
        handler.current.insert(DEMO_APP_ID, Arc::new(app));
    }
    let service = ServiceLoop::spawn(ServiceConfig::new(1), handler)
        .map_err(|e| format!("ServiceLoop::spawn failed: {e}"))?;
    service.add_channel(socket, ChannelMode::ServiceToService);

    // Sleep with zero wakeups until the broker closes FD 3 or the store gives up.
    let end = end.wait();
    // Closes all channels and drops the store.
    service.shutdown();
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
    let store = Store::open(db_dir, demo_schema(), HOST_IDENTITY, eager_settings())
        .map_err(|e| format!("Store::open failed: {e}"))?;
    store
        .create_space(SPACE_ID, HOST_IDENTITY.device)
        .map_err(|e| format!("create_space failed: {e}"))?;
    store
        .set_role(SPACE_ID, HOST_IDENTITY.person, Some(Role::Owner))
        .map_err(|e| format!("set_role failed: {e}"))?;

    let queries = demo_queries();
    let statements = demo_statements();
    let indexes = demo_indexes();
    let pkg = Package {
        queries: &queries,
        statements: &statements,
        indexes: &indexes,
        ..Package::default()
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
    let store = Store::open(db_dir, demo_schema(), HOST_IDENTITY, eager_settings())
        .map_err(|e| format!("reopen Store::open failed: {e}"))?;
    let queries = demo_queries();
    let statements = demo_statements();
    let indexes = demo_indexes();
    let pkg = Package {
        queries: &queries,
        statements: &statements,
        indexes: &indexes,
        ..Package::default()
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
                store,
                identity: HOST_IDENTITY,
            }),
            ctrl: None,
            current: HashMap::from([(DEMO_APP_ID, Arc::clone(&app))]),
            channels: HashMap::new(),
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
            let (host, _app) = ChannelPair::service_to_app().unwrap();
            let channel = ChannelFd::from_received(host.into_owned_fd()).unwrap();
            control.add_app(DEMO_APP_ID.0, 11, number, channel)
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
