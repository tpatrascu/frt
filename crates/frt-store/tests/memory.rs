//! A query keeps its memory limit also with long rows. A test of its own, because it counts the
//! memory of the whole process.

use std::alloc::{GlobalAlloc, Layout, System};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use frt_store::app::{App, Query};
use frt_store::batch::{BatchStep, ChangeBatch, RowStep, Submitted};
use frt_store::grant::{AppId, Grant, Limits, TableGrant};
use frt_store::own::{Identity, Person, Role};
use frt_store::schema::StoreSchema;
use frt_store::store::{Settings, Store};
use frt_sync::change::Op;
use frt_sync::crypto::DeviceKey;
use frt_sync::schema::{Column, ColumnNo, ColumnType, Schema, Table};
use frt_sync::tx_fdb::Defaults;
use frt_sync::value::Value;

const ME: Identity = Identity {
    device: DeviceKey::from_u64_id(1),
    person: Person(1),
};
const ROWS: u64 = 400;
/// Together 400 MB, 25 times the limit of the query.
const TITLE: usize = 1_000_000;
const LIMIT: u64 = 16 << 20;

static LIVE: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

struct Counting;

// SAFETY: everything is passed on to the allocator of the system.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let live = LIVE.fetch_add(layout.size(), Ordering::Relaxed) + layout.size();
        PEAK.fetch_max(live, Ordering::Relaxed);
        // SAFETY: the caller keeps the promises.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        LIVE.fetch_sub(layout.size(), Ordering::Relaxed);
        // SAFETY: the caller keeps the promises.
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

struct TempDir(PathBuf);

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn schema() -> StoreSchema {
    let column = |name: &str, ty| Column {
        name: name.into(),
        ty,
        nullable: false,
        indexable: ty == ColumnType::UInt64,
    };
    let table = Table {
        name: "tasks".into(),
        columns: vec![
            column("space", ColumnType::UInt64),
            column("id", ColumnType::UInt64),
            column("title", ColumnType::Text { max_bytes: 1 << 20 }),
        ],
        key: vec![ColumnNo(0), ColumnNo(1)],
    };
    StoreSchema::new(Schema::new(vec![table], vec![]).unwrap(), Defaults::new()).unwrap()
}

fn fill(app: &App) {
    // A change has at most 4 MB.
    for number in 1..=ROWS / 2 {
        let row = |id: u64| {
            BatchStep::Row(RowStep {
                table: "tasks".into(),
                op: Op::Insert,
                key: vec![Value::UInt64(7), Value::UInt64(id)],
                set: vec![(
                    "title".into(),
                    Value::Text(format!("{id}{}", "x".repeat(TITLE))),
                )],
                add: vec![],
                expect: vec![],
            })
        };
        let steps = ((number - 1) * 2..number * 2).map(row).collect();
        let answer = app.submit(1, number, ChangeBatch { steps }).unwrap().wait();
        assert!(
            matches!(answer, Ok(Submitted::Committed { .. })),
            "{answer:?}"
        );
    }
}

/// Everything that is needed at once, from preparing the query to its last batch.
#[test]
fn memory_is_limited_for_long_rows() {
    let name = format!("frt_memory_{}", std::process::id());
    let dir = TempDir(std::env::temp_dir().join(name));
    std::fs::create_dir_all(&dir.0).unwrap();
    let settings = || Settings {
        batch_time: Duration::from_secs(60),
        ..Settings::default()
    };
    let names = || ["space", "id", "title"].map(String::from).to_vec();
    let grant = Grant {
        spaces: None,
        tables: vec![TableGrant {
            table: "tasks".into(),
            read: names(),
            insert: names(),
            ..TableGrant::default()
        }],
        limits: Limits {
            query_memory_bytes: LIMIT,
            query_ms: 30_000,
            ..Limits::default()
        },
    };
    {
        let store = Store::open_unsynced(&dir.0, schema(), ME, settings()).unwrap();
        store.create_space(7, ME.device).unwrap();
        store.set_role(7, ME.person, Some(Role::Owner)).unwrap();
        fill(&store.install(AppId(1), &grant, &[]).unwrap());
    }
    for sql in ["SELECT id FROM tasks", "SELECT id, title FROM tasks"] {
        // fdb collects its statistics again after opening.
        let store = Store::open_unsynced(&dir.0, schema(), ME, settings()).unwrap();
        let before = LIVE.load(Ordering::Relaxed);
        PEAK.store(before, Ordering::Relaxed);
        let app = store.open_app(AppId(1), &[Query::new(sql, &[])]).unwrap();
        let mut rows = app.query(0, &[], u64::MAX).unwrap();
        let mut count = 0;
        while let Some(batch) = rows.next_batch() {
            count += batch.unwrap().num_rows();
        }
        assert_eq!(count as u64, ROWS);
        let used = (PEAK.load(Ordering::Relaxed) - before) as u64;
        println!("{sql}: {used} bytes");
        assert!(used < 2 * LIMIT, "{sql}: {used}");
    }
}
