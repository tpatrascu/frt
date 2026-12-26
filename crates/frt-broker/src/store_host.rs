//! Sandboxed `frt-store` host logic (Phase E self-test workload + Phase F B1 IPC store server).

use std::collections::HashMap;
use std::os::fd::{FromRawFd, OwnedFd};
use std::path::Path;
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use frt_ipc::handle::Handle;
use frt_ipc::{
    ChannelId, ChannelMode, Error as IpcError, IncomingCall, ServiceConfig, ServiceContext,
    ServiceHandle, ServiceHandler, ServiceLoop, Socket,
};
use frt_store::app::{App, Package, Query};
use frt_store::batch::{BatchStep, ChangeBatch, RowStep, Submitted};
use frt_store::grant::{AppId, Grant, Limits as StoreLimits, TableGrant};
use frt_store::index::Index;
use frt_store::limits::Rate;
use frt_store::own::{Identity, Person, Role};
use frt_store::schema::StoreSchema;
use frt_store::store::{Settings, Store};
use frt_sync::change::Op;
use frt_sync::schema::{Column, ColumnNo, ColumnType, Schema, Table, TableNo};
use frt_sync::tx::DeviceId;
use frt_sync::tx_fdb::{Defaults, row_from_fdb};
use frt_sync::value::Value;

use crate::proto::database::{Call as DbCall, Reply as DbReply};
use crate::proto::store_control::{Call as StoreControlCall, Reply as StoreControlReply};
use crate::proto::{
    DatabaseQueryReply, DatabaseSubmitReply, DbBatchStep, DbQueryReply, DbRow, DbValue,
    StoreControlAddAppReply,
};

pub const TASKS_TABLE: TableNo = TableNo(0);
pub const SPACE_ID: u64 = 7;
pub const HIDDEN_SPACE_ID: u64 = 8;
pub const DEMO_APP_ID: AppId = AppId(1);
pub const HOST_IDENTITY: Identity = Identity {
    device: DeviceId(1),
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

fn serve_settings() -> Settings {
    Settings {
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
// Phase F: Live IPC Store Server (`--serve /db`)
// ============================================================================

fn from_db_value(v: &DbValue) -> Value {
    match v {
        DbValue::Null => Value::Null,
        DbValue::Bool(b) => Value::Bool(*b),
        DbValue::Int64(n) => Value::Int64(*n),
        DbValue::UInt64(n) => Value::UInt64(*n),
        DbValue::Text(s) => Value::Text(s.clone()),
    }
}

fn to_db_value(v: &Value) -> DbValue {
    match v {
        Value::Null => DbValue::Null,
        Value::Bool(b) => DbValue::Bool(*b),
        Value::Int32(n) => DbValue::Int64(i64::from(*n)),
        Value::Int64(n) => DbValue::Int64(*n),
        Value::UInt64(n) => DbValue::UInt64(*n),
        Value::Text(s) => DbValue::Text(s.clone()),
        Value::Float32(f) => DbValue::Text(f.to_string()),
        Value::Float64(f) => DbValue::Text(f.to_string()),
        Value::Timestamp(t) => DbValue::Int64(*t),
        Value::Bytes(b) => DbValue::Text(format!("bytes({})", b.len())),
    }
}

struct StoreService {
    ctrl_channel: Arc<OnceLock<ChannelId>>,
    svc_handle: Arc<OnceLock<ServiceHandle>>,
    installed_apps: HashMap<u64, Arc<App>>,
    app_channels: HashMap<ChannelId, u64>,
    ctrl_closed: Arc<(Mutex<bool>, Condvar)>,
}

impl StoreService {
    fn handle_control(
        &mut self,
        channel: ChannelId,
        call: IncomingCall,
        ctx: &mut ServiceContext<'_>,
    ) {
        let decoded = match StoreControlCall::decode(1, call.method, &call.payload, call.handles) {
            Ok(c) => c,
            Err(_) => {
                let _ = ctx.reply_error(channel, call.call_id, IpcError::Invalid);
                return;
            }
        };
        match decoded {
            StoreControlCall::AddApp {
                app_id,
                channel: ch_fd,
            } => {
                let reply = if self.installed_apps.contains_key(&app_id) {
                    match Socket::from_owned_fd(ch_fd.into_owned_fd(), true) {
                        Ok(sock) => {
                            if let Some(handle) = self.svc_handle.get() {
                                let ch_id = handle.add_channel(sock, ChannelMode::ServiceToApp);
                                self.app_channels.insert(ch_id, app_id);
                                StoreControlAddAppReply::Ok
                            } else {
                                StoreControlAddAppReply::Denied
                            }
                        }
                        Err(_) => StoreControlAddAppReply::Denied,
                    }
                } else {
                    StoreControlAddAppReply::Denied
                };
                if let Ok((_method, bytes, handles)) = StoreControlReply::AddApp(reply).encode(1) {
                    let _ = ctx.reply_final(channel, call.call_id, &bytes, handles);
                }
            }
        }
    }

    fn handle_database(
        &mut self,
        channel: ChannelId,
        app_id: u64,
        call: IncomingCall,
        ctx: &mut ServiceContext<'_>,
    ) {
        let decoded = match DbCall::decode(1, call.method, &call.payload, call.handles) {
            Ok(c) => c,
            Err(_) => {
                let _ = ctx.reply_error(channel, call.call_id, IpcError::Invalid);
                return;
            }
        };
        let Some(app) = self.installed_apps.get(&app_id) else {
            let _ = ctx.reply_error(channel, call.call_id, IpcError::Denied);
            return;
        };

        match decoded {
            DbCall::Query { query_id, params } => {
                let values: Vec<Value> = params.iter().map(from_db_value).collect();
                let reply = match app.query(query_id as usize, &values, u64::MAX) {
                    Ok(mut qr) => {
                        let mut out_rows = Vec::new();
                        let mut err_msg: Option<String> = None;
                        while let Some(res) = qr.next_batch() {
                            match res {
                                Ok(batch) => {
                                    let mut raw_rows = Vec::new();
                                    if let Err(e) = batch.append_rows(&mut raw_rows) {
                                        err_msg = Some(format!("append_rows failed: {e}"));
                                        break;
                                    }
                                    for raw in raw_rows {
                                        match row_from_fdb(raw) {
                                            Ok(row) => out_rows.push(DbRow {
                                                values: row.iter().map(to_db_value).collect(),
                                            }),
                                            Err(e) => {
                                                err_msg = Some(format!("row_from_fdb failed: {e}"));
                                                break;
                                            }
                                        }
                                    }
                                }
                                Err(ans) => {
                                    err_msg = Some(format!("{ans:?}"));
                                    break;
                                }
                            }
                        }
                        if let Some(reason) = err_msg {
                            DatabaseQueryReply::Failed { reason }
                        } else {
                            DatabaseQueryReply::Rows(DbQueryReply {
                                version: qr.version().unwrap_or(0),
                                rows: out_rows,
                            })
                        }
                    }
                    Err(frt_store::answer::Answer::Revoked) => DatabaseQueryReply::Denied,
                    Err(other) => DatabaseQueryReply::Failed {
                        reason: format!("{other:?}"),
                    },
                };
                if let Ok((_method, bytes, handles)) = DbReply::Query(reply).encode(1) {
                    let _ = ctx.reply_final(channel, call.call_id, &bytes, handles);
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
                            Err(frt_store::answer::Answer::Revoked) => DatabaseSubmitReply::Denied,
                            Err(ans) => DatabaseSubmitReply::Rejected {
                                reason: format!("{ans:?}"),
                            },
                        },
                        Err(frt_store::answer::Answer::Revoked) => DatabaseSubmitReply::Denied,
                        Err(ans) => DatabaseSubmitReply::Rejected {
                            reason: format!("{ans:?}"),
                        },
                    }
                };
                if let Ok((_method, bytes, handles)) = DbReply::Submit(reply).encode(1) {
                    let _ = ctx.reply_final(channel, call.call_id, &bytes, handles);
                }
            }
        }
    }
}

impl ServiceHandler for StoreService {
    fn on_call(&mut self, channel: ChannelId, call: IncomingCall, ctx: &mut ServiceContext<'_>) {
        if self.ctrl_channel.get() == Some(&channel) {
            self.handle_control(channel, call, ctx);
        } else if let Some(&app_id) = self.app_channels.get(&channel) {
            self.handle_database(channel, app_id, call, ctx);
        } else {
            let _ = ctx.reply_error(channel, call.call_id, IpcError::Denied);
        }
    }

    fn on_closed(&mut self, channel: ChannelId, _ctx: &mut ServiceContext<'_>) {
        self.app_channels.remove(&channel);
        if self.ctrl_channel.get() == Some(&channel) {
            let (lock, cv) = &*self.ctrl_closed;
            *lock.lock().unwrap() = true;
            cv.notify_all();
        }
    }
}

/// Run the live sandboxed B1 store service on `db_dir`, serving `StoreControl` on inherited FD 3
/// and accepting direct app `Database` channels passed by the broker.
pub fn run_serve(db_dir: &Path, seed_demo: bool) -> Result<(), String> {
    let store = Store::open(db_dir, demo_schema(), HOST_IDENTITY, serve_settings())
        .map_err(|e| format!("Store::open failed: {e}"))?;
    store
        .create_space(SPACE_ID, HOST_IDENTITY.device)
        .map_err(|e| format!("create_space failed: {e}"))?;
    store
        .set_role(SPACE_ID, HOST_IDENTITY.person, Some(Role::Owner))
        .map_err(|e| format!("set_role failed: {e}"))?;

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

    // Wait briefly for initial housekeeping (index build from install) to finish before entering
    // quiet idle state so idle wakeup tests measure pure quiescent behavior.
    let settle_deadline = Instant::now() + Duration::from_secs(5);
    while !store.is_quiet() && Instant::now() < settle_deadline {
        thread::sleep(Duration::from_millis(5));
    }

    let mut installed_apps = HashMap::new();
    installed_apps.insert(DEMO_APP_ID.0, Arc::new(app));

    let ctrl_channel = Arc::new(OnceLock::new());
    let svc_handle = Arc::new(OnceLock::new());
    let ctrl_closed = Arc::new((Mutex::new(false), Condvar::new()));

    let handler = StoreService {
        ctrl_channel: Arc::clone(&ctrl_channel),
        svc_handle: Arc::clone(&svc_handle),
        installed_apps,
        app_channels: HashMap::new(),
        ctrl_closed: Arc::clone(&ctrl_closed),
    };

    let service = ServiceLoop::spawn(ServiceConfig::new(1), handler)
        .map_err(|e| format!("ServiceLoop::spawn failed: {e}"))?;
    let _ = svc_handle.set(service.handle());

    let ctrl_fd = unsafe { OwnedFd::from_raw_fd(3) };
    let ctrl_sock = Socket::from_owned_fd(ctrl_fd, true)
        .map_err(|e| format!("wrap control FD 3 failed: {e}"))?;
    let ctrl_id = service.add_channel(ctrl_sock, ChannelMode::ServiceToService);
    let _ = ctrl_channel.set(ctrl_id);

    // Park main thread on condvar with zero wakeups until the broker closes FD 3.
    let (lock, cv) = &*ctrl_closed;
    let mut done = lock.lock().unwrap();
    while !*done {
        done = cv.wait(done).unwrap();
    }

    service.shutdown();
    drop(store);
    Ok(())
}

// ============================================================================
// Phase E: Self-test & Reopen durability check
// ============================================================================

/// Run the full Phase E store exercise on `db_dir` with `sync_on_commit = true`:
/// open -> create space -> install app -> insert/update/delete by key -> update by SQL ->
/// registered queries -> background index build + VACUUM + checkpoint -> clean close.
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

    // 5. Wait for background housekeeping to build the index, run VACUUM, and checkpoint.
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

    // 6. Query again after index build, VACUUM, and checkpoint.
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
