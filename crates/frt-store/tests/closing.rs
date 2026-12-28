//! Closing the channels of an app at any point leaves nothing behind. A test of its own, because it
//! counts the handles, threads and regions of the whole process.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use frt_ipc::{AppLoop, ChannelMode, ClientStream, ClientTransport, HandleSet};
use frt_store::app::{App, Package, Query};
use frt_store::client::{Host, connect};
use frt_store::grant::{AppId, Grant, Limits, TableGrant};
use frt_store::own::{Identity, Person};
use frt_store::proto::{Value, database, live_group};
use frt_store::schema::StoreSchema;
use frt_store::serve::VERSION;
use frt_store::store::{Settings, Store};
use frt_sync::crypto::DeviceKey;
use frt_sync::schema::{Column, ColumnNo, ColumnType, Schema, Table};
use frt_sync::tx_fdb::Defaults;

const ME: Identity = Identity {
    device: DeviceKey::from_u64_id(1),
    person: Person(1),
};
const APPS: usize = 8;
const PATIENCE: Duration = Duration::from_secs(30);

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

/// Handles, threads and mapped regions of this process.
fn used() -> [usize; 3] {
    let count = |path| std::fs::read_dir(path).unwrap().count();
    let maps = std::fs::read_to_string("/proc/self/maps").unwrap();
    let regions = maps.lines().filter(|line| line.contains("memfd:"));
    [
        count("/proc/self/fd"),
        count("/proc/self/task"),
        regions.count(),
    ]
}

/// Both ends close handles and regions on threads of their own, a little after nobody can use them
/// anymore. So wait until nothing has changed for a while.
fn settled() -> [usize; 3] {
    let (mut last, mut since) = (used(), Instant::now());
    wait("handles and threads come and go", || {
        let now = used();
        if now != last {
            (last, since) = (now, Instant::now());
        }
        since.elapsed() > Duration::from_millis(250)
    });
    last
}

fn wait(what: &str, mut done: impl FnMut() -> bool) {
    let begin = Instant::now();
    while !done() {
        assert!(begin.elapsed() < PATIENCE, "{what}");
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// The same numbers for the same `seed`.
struct Random(u64);

impl Random {
    fn below(&mut self, limit: u64) -> u64 {
        self.0 = self.0.wrapping_mul(0x5851_f42d_4c95_7f2d).wrapping_add(1);
        (self.0 >> 33) % limit
    }
}

/// Connect, ask for several things without waiting for them, and close.
fn come_and_go(host: &Host, driver: &AppLoop, app: &Arc<App>, random: &mut Random) {
    let sockets = host.sockets(app).unwrap();
    let [database, group] =
        sockets.map(|socket| driver.add_channel(socket, VERSION, ChannelMode::AppToService));
    // Calls whose answer nobody waits for.
    let ask = |channel: &frt_ipc::AppChannel, encoded: Result<(u16, Vec<u8>, HandleSet), _>| {
        let (method, payload, handles) = encoded.unwrap_or_else(|_: frt_ipc::EncodeError| panic!());
        channel.call_stream(method, 1 << 20, payload, handles)
    };
    let mut streams = Vec::new();
    for _ in 0..random.below(6) {
        let stream = match random.below(5) {
            0 | 1 => {
                let query = random.below(3) as u32;
                let call = database::Call::Query {
                    query,
                    params: vec![],
                };
                ask(&database, call.encode(VERSION))
            }
            2 | 3 => {
                let params = vec![Value::UInt64(random.below(4))];
                let call = live_group::Call::Add { query: 0, params };
                ask(&group, call.encode(VERSION))
            }
            _ => ask(
                &group,
                live_group::Call::Take { released: vec![] }.encode(VERSION),
            ),
        };
        // It fails if the store has closed the channel, after a call that was given up.
        let Ok(mut stream) = stream else { break };
        if random.below(4) == 0 {
            let _ = stream.cancel();
        }
        streams.push(stream);
    }
    if random.below(4) == 0 {
        let _ = streams.first_mut().map(ClientStream::next_raw);
    }
    std::thread::sleep(Duration::from_micros(random.below(1_500)));
    match random.below(3) {
        0 => database.close(),
        1 => {
            group.close();
            database.close();
        }
        _ => {
            // Only the queries that are not live go on.
            group.close();
            let _ = streams.last_mut().map(ClientStream::next_raw);
            database.close();
        }
    }
}

fn check(times: usize) {
    let dir = TempDir(std::env::temp_dir().join(format!("frt_closing_{}", std::process::id())));
    std::fs::create_dir_all(&dir.0).unwrap();
    let settings = Settings {
        housekeeping_pause: Duration::from_millis(300),
        ..Settings::default()
    };
    let store = Store::open_unsynced(&dir.0, schema(), ME, settings).unwrap();
    let run = |sql: String| {
        let done = store.run_unlimited(Box::new(move |db| {
            let mut session = fdb::SqlSession::new(Arc::clone(db));
            session.execute(&sql).map(|_| ())
        }));
        done.unwrap().unwrap();
    };
    let long = "x".repeat(5_000);
    run(format!(
        "INSERT INTO tasks (space, id, title) SELECT 7, n, '{long}' FROM generate_series(1, 500) AS s (n)"
    ));
    let grant = Grant {
        spaces: None,
        tables: vec![TableGrant {
            table: "tasks".into(),
            read: ["space", "id", "title"].map(String::from).to_vec(),
            ..TableGrant::default()
        }],
        limits: Limits::default(),
    };
    let package = Package {
        queries: &[
            Query::new("SELECT id FROM tasks", &[]),
            Query::new("SELECT id, title FROM tasks", &[]),
            Query::new(
                "SELECT count(*) AS n FROM tasks a, tasks b WHERE a.id < b.id",
                &[],
            ),
        ],
        live: &[Query::new(
            "SELECT id, title FROM tasks WHERE id % 4 = $1",
            &[ColumnType::UInt64],
        )],
        ..Package::default()
    };
    let apps: Vec<_> = (1..=APPS as u64)
        .map(|id| Arc::new(store.install(AppId(id), &grant, package).unwrap()))
        .collect();
    let host = Host::start().unwrap();
    let driver = AppLoop::spawn(|| ()).unwrap();
    // Everything that stays open is open after the first use.
    for app in &apps {
        let (database, group) = connect(&driver, host.sockets(app).unwrap());
        group.add(0, &[frt_sync::value::Value::UInt64(0)]).unwrap();
        group.take(&[]).unwrap();
        let mut rows = database.query(1, &[]).unwrap();
        while let Some(rows) = rows.next_batch().unwrap() {
            database.release(&[rows.id]).unwrap();
        }
        database.close();
    }
    let views = || (store.run_unlimited(Box::new(|db| db.list_views().len()))).unwrap();
    let settle = || {
        wait("a channel is still open", || host.count() == 0);
        wait("a view is still there", || views() == 0);
        // It can only clean everything if nobody reads an old version.
        wait("somebody still reads", || store.is_quiet());
    };
    settle();
    let before = settled();

    let (done, stop) = (AtomicUsize::new(0), AtomicBool::new(false));
    std::thread::scope(|scope| {
        let workers: Vec<_> = (apps.iter().enumerate())
            .map(|(no, app)| {
                let (host, driver, done) = (&host, &driver, &done);
                scope.spawn(move || {
                    let mut random = Random(no as u64 + 1);
                    while done.fetch_add(1, Ordering::Relaxed) < times {
                        come_and_go(host, driver, app, &mut random);
                    }
                })
            })
            .collect();
        scope.spawn(|| {
            while !stop.load(Ordering::Relaxed) {
                run("UPDATE tasks SET title = title || 'y' WHERE id % 50 = 1".into());
                std::thread::sleep(Duration::from_millis(2));
            }
        });
        let ended: Vec<_> = workers.into_iter().map(|worker| worker.join()).collect();
        stop.store(true, Ordering::Relaxed);
        ended.into_iter().for_each(|end| end.unwrap());
    });
    settle();
    let begin = Instant::now();
    while used() != before {
        let now = used();
        assert!(
            begin.elapsed() < PATIENCE,
            "handles, threads and regions: {now:?} instead of {before:?}"
        );
        std::thread::sleep(Duration::from_millis(1));
    }

    // Everybody can still have everything at once.
    for app in &apps {
        let (database, group) = connect(&driver, host.sockets(app).unwrap());
        group.add(0, &[frt_sync::value::Value::UInt64(1)]).unwrap();
        let mut all: Vec<_> = (0..4).map(|_| database.query(0, &[]).unwrap()).collect();
        for rows in &mut all {
            assert!(rows.next_batch().unwrap().is_some());
        }
        drop(all);
        database.close();
    }
    settle();
}

#[test]
fn closing_leaves_nothing_behind() {
    check(1_000);
}

#[test]
#[ignore = "slow"]
fn closing_leaves_nothing_behind_after_ten_thousand_times() {
    check(10_000);
}
