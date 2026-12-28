//! An idle store and its apps use no processor time. A test of its own, because it looks at the whole process.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use frt_ipc::AppLoop;
use frt_store::app::{Package, Query};
use frt_store::batch::{BatchStep, ChangeBatch, RowStep, Submitted};
use frt_store::bundle::Change;
use frt_store::client::{Host, connect};
use frt_store::grant::{AppId, Grant, Limits, TableGrant};
use frt_store::index::Index;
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

struct TempDir(PathBuf);

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn schema() -> StoreSchema {
    let column = |name: &str| Column {
        name: name.into(),
        ty: ColumnType::UInt64,
        nullable: false,
        indexable: true,
    };
    let table = Table {
        name: "tasks".into(),
        columns: ["space", "id", "n"].map(column).to_vec(),
        key: vec![ColumnNo(0), ColumnNo(1)],
    };
    StoreSchema::new(Schema::new(vec![table], vec![]).unwrap(), Defaults::new()).unwrap()
}

/// Time on a processor and the number of times that a thread went to sleep, of all threads but this
/// one and the test harness main thread, which prints progress after 60 seconds.
fn used() -> (Duration, u64) {
    let (mut time, mut sleeps) = (0, 0);
    let me = std::fs::read_link("/proc/thread-self").unwrap();
    let main_thread = std::process::id().to_string();
    for thread in std::fs::read_dir("/proc/self/task").unwrap() {
        let path = thread.unwrap().path();
        let id = path.file_name().unwrap();
        if Some(id) == me.file_name() || id == main_thread.as_str() {
            continue;
        }
        let text = std::fs::read_to_string(path.join("schedstat")).unwrap();
        time += text.split(' ').next().unwrap().parse::<u64>().unwrap();
        let text = std::fs::read_to_string(path.join("status")).unwrap();
        let line = text.lines().find(|line| line.starts_with("voluntary_ctxt"));
        let count = line.unwrap().split_whitespace().last().unwrap();
        sleeps += count.parse::<u64>().unwrap();
    }
    (Duration::from_nanos(time), sleeps)
}

/// With `lives` live queries, which the app has taken once. The app is at the other end of channels,
/// so its threads count too.
fn check(time: Duration, lives: usize) {
    let name = format!("frt_idle_{}_{}_{lives}", std::process::id(), time.as_secs());
    let dir = TempDir(std::env::temp_dir().join(name));
    std::fs::create_dir_all(&dir.0).unwrap();
    let settings = Settings {
        housekeeping_pause: Duration::from_millis(300),
        // Its deadline still wakes a thread once when it is over, so that must be before `used`.
        batch_time: Duration::from_secs(2),
        ..Settings::default()
    };
    let store = Store::open_unsynced(&dir.0, schema(), ME, settings).unwrap();
    store.create_space(7, ME.device).unwrap();
    store.set_role(7, ME.person, Some(Role::Owner)).unwrap();
    let names = || ["space", "id", "n"].map(String::from).to_vec();
    let grant = Grant {
        spaces: None,
        tables: vec![TableGrant {
            table: "tasks".into(),
            read: names(),
            insert: names(),
            ..TableGrant::default()
        }],
        limits: Limits::default(),
    };
    let package = Package {
        queries: &[Query::new("SELECT id FROM tasks WHERE n > 5", &[])],
        live: &[Query::new(
            "SELECT id FROM tasks WHERE n > $1",
            &[ColumnType::UInt64],
        )],
        indexes: &[Index::new("tasks", &["n"])],
        ..Package::default()
    };
    let app = Arc::new(store.install(AppId(1), &grant, package).unwrap());
    let host = Host::start().unwrap();
    let driver = AppLoop::spawn(|| ()).unwrap();
    let (database, group) = connect(&driver, host.sockets(&app).unwrap());
    for number in 0..lives {
        group.add(0, &[Value::UInt64(number as u64)]).unwrap();
    }
    for number in 1..=20 {
        let steps = vec![BatchStep::Row(RowStep {
            table: "tasks".into(),
            op: Op::Insert,
            key: vec![Value::UInt64(7), Value::UInt64(number)],
            set: vec![("n".into(), Value::UInt64(number))],
            add: vec![],
            expect: vec![],
        })];
        let answer = database.submit(1, number, ChangeBatch { steps });
        assert!(
            matches!(answer, Ok(Submitted::Committed { .. })),
            "{answer:?}"
        );
        let mut rows = database.query(0, &[]).unwrap();
        while let Some(rows) = rows.next_batch().unwrap() {
            database.release(&[rows.id]).unwrap();
        }
    }
    let begin = Instant::now();
    let mut there = 0;
    while there < lives {
        let bundle = group.take(&[]).unwrap();
        let snapshots =
            (bundle.parts.iter()).filter(|part| matches!(part.change, Change::Snapshot(_)));
        there += snapshots.count();
        assert!(begin.elapsed() < Duration::from_secs(30));
        std::thread::sleep(Duration::from_millis(5));
    }
    while !store.is_quiet() {
        assert!(begin.elapsed() < Duration::from_secs(30));
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(store.housekeeping().vacuums > 0);
    // Threads of fdb that look once more after the last commit, and deadlines that nobody needs.
    std::thread::sleep(Duration::from_millis(2_500));
    let before = used();
    std::thread::sleep(time);
    let after = used();
    assert_eq!(after, before);
}

#[test]
fn an_idle_store_does_nothing() {
    check(Duration::from_secs(3), 0);
    check(Duration::from_secs(3), 100);
}

#[test]
#[ignore = "slow"]
fn an_idle_store_does_nothing_for_a_minute() {
    check(Duration::from_secs(60), 100);
}
