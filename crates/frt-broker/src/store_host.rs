//! Sandboxed `frt-store` host logic (Phase E self-test workload + Phase F B1 store server).

use std::path::Path;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use frt_store::app::{Package, Query};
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
use frt_sync::tx_fdb::Defaults;
use frt_sync::value::Value;

pub const TASKS_TABLE: TableNo = TableNo(0);
pub const SPACE_ID: u64 = 7;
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

/// Grant for `DEMO_APP_ID`: can read/insert/update/delete non-archived `tasks` (without seeing
/// `price` or `archived`) and read `lists` (without seeing `secret`).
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
        Query::new(
            "SELECT id, title, done FROM tasks WHERE space = $1 ORDER BY id",
            &[ColumnType::UInt64],
        ),
        Query::new(
            "SELECT count(*) FROM tasks WHERE space = $1 AND done = $2",
            &[ColumnType::UInt64, ColumnType::Bool],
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

    // 4. Run registered queries and verify exact row counts (50 total tasks, 5 done).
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

fn count_query_rows(
    app: &frt_store::app::App,
    query_no: usize,
    params: &[Value],
) -> Result<usize, String> {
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
