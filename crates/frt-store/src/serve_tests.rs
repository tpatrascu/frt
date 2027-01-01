//! What apps get over their channels, and that they can only harm themselves.

use std::collections::BTreeSet;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::Arc;
use std::time::{Duration, Instant};

use frt_ipc::{AppLoop, BatchId, ChannelMode, ClientTransport, HandleSet, Socket};
use frt_sync::change::Op;
use frt_sync::schema::ColumnType;
use frt_sync::value::{Row, Value};

use crate::answer::Answer;
use crate::app::{App, Package, Query};
use crate::batch::{BatchStep, ChangeBatch, Previewed, RowStep, Submitted};
use crate::bundle::{Bundle, Change, LiveId};
use crate::client::{Connection, Host, LiveGroup, Received, connect};
use crate::grant::{AppId, Grant};
use crate::live_tests::{APP, Seen, text};
use crate::own::Role;
use crate::proto::{self, LiveGroupAddReply, database, live_group};
use crate::regions::MAX_LIVE_BYTES;
use crate::serve::VERSION;
use crate::store::{Settings, Store};
use crate::test_store::{
    ME, TempDir, ask, fill, names, queries, reports, rows, schema_with_titles,
};

const PATIENCE: Duration = Duration::from_secs(20);

/// Everything stays in memory longer than its channel.
struct Test {
    database: Connection,
    group: LiveGroup,
    driver: AppLoop,
    host: Host,
    app: Arc<App>,
    store: Store,
    _dir: TempDir,
}

const TITLES: usize = 0;

fn begin(grant: &Grant, asked: &[&str], live: &[Query]) -> Test {
    let dir = TempDir::new();
    let settings = Settings {
        log: Arc::new(|_, text| eprintln!("log: {text}")),
        views_ms: 5_000,
        ..Settings::default()
    };
    let schema = schema_with_titles(1 << 20);
    let store = Store::open_unsynced(dir.path(), schema, ME.clone(), settings).unwrap();
    store.create_space(7).unwrap();
    store
        .pretend_role(7, ME.person(), Some(Role::Owner))
        .unwrap();
    fill(&store);
    let package = Package {
        queries: &queries(asked),
        live,
        ..Package::default()
    };
    let app = Arc::new(store.install(APP, grant, package).unwrap());
    let host = Host::start().unwrap();
    let driver = AppLoop::spawn(|| ()).unwrap();
    let (database, group) = connect(&driver, host.sockets(&app).unwrap());
    Test {
        database,
        group,
        driver,
        host,
        app,
        store,
        _dir: dir,
    }
}

fn patient() -> Grant {
    let mut grant = reports();
    grant.limits.query_ms = 20_000;
    grant
}

fn wait(what: &str, mut done: impl FnMut() -> bool) {
    let begin = Instant::now();
    while !done() {
        assert!(begin.elapsed() < PATIENCE, "{what}");
        std::thread::sleep(Duration::from_millis(1));
    }
}

impl Test {
    fn write(&self, sql: &str) {
        self.store.own().run(sql);
        self.store.follower().committed();
    }

    /// So many rows whose titles have so many bytes and are all different, in one commit.
    fn insert_long(&self, from: usize, count: usize, bytes: usize) {
        let (long, to) = ("x".repeat(bytes), from + count - 1);
        self.write(&format!(
            "INSERT INTO tasks (space, id, title) SELECT 7, n, '{long}' || CAST(n AS VARCHAR)
             FROM generate_series({from}, {to}) AS s (n)"
        ));
    }

    fn another_channel(&self) -> (Connection, LiveGroup) {
        connect(&self.driver, self.host.sockets(&self.app).unwrap())
    }

    /// Take bundles and release them at once, until this is there.
    fn until(&self, seen: &mut Seen, done: impl Fn(&Seen) -> bool) {
        let mut released = Vec::new();
        wait("it does not come", || {
            let bundle = self.group.take(&released).unwrap();
            released = batches(&bundle);
            seen.apply(plain(bundle));
            // The call that releases a batch can itself bring another snapshot.
            released.is_empty() && done(seen)
        });
    }
}

fn received(bundle: &Bundle<Received>) -> impl Iterator<Item = &Received> {
    bundle.parts.iter().flat_map(|part| match &part.change {
        Change::Snapshot(rows) => &rows[..],
        Change::Delta(rows) => std::slice::from_ref(rows),
        Change::Ended(_) => &[],
    })
}

fn batches(bundle: &Bundle<Received>) -> Vec<BatchId> {
    received(bundle).map(|rows| rows.id).collect()
}

fn checksum(received: &Received) -> u64 {
    let mut hasher = DefaultHasher::new();
    format!("{:?}", rows(std::slice::from_ref(&received.batch))).hash(&mut hasher);
    hasher.finish()
}

fn plain(bundle: Bundle<Received>) -> Bundle {
    bundle.map(|_, rows| rows.batch)
}

/// All rows of a query. Each batch is released once it is copied.
fn ask_there(database: &Connection, number: usize, params: &[Value]) -> Result<Vec<Row>, Answer> {
    let mut found = database.query(number, params)?;
    let mut all = Vec::new();
    while let Some(received) = found.next_batch()? {
        all.extend(rows(&[received.batch]));
        database.release(&[received.id])?;
    }
    assert!(found.version().is_some());
    Ok(all)
}

fn insert(id: u64, title: &str) -> ChangeBatch {
    let steps = vec![BatchStep::Row(RowStep {
        table: "tasks".into(),
        op: Op::Insert,
        key: vec![Value::UInt64(7), Value::UInt64(id)],
        set: vec![("title".into(), text(title))],
        add: vec![],
        expect: vec![],
    })];
    ChangeBatch { steps }
}

fn writer() -> Grant {
    let mut grant = patient();
    grant.tables[0].insert = names(&["space", "id", "title", "done", "due"]);
    grant.tables[0].condition = None;
    grant
}

#[test]
fn everything_arrives_as_in_the_same_process() {
    let asked = [
        "SELECT * FROM tasks ORDER BY space, id",
        "SELECT title FROM tasks WHERE id > 100",
        "SELECT 1 / (id - 2) AS n FROM tasks",
        "SELECT CAST(id AS DOUBLE) / 3 AS a, CAST(NULL AS TEXT) AS b, id > 2 AS c,
                CAST(id AS INTEGER) AS d, CAST(id AS REAL) AS e, due AS f
         FROM tasks ORDER BY id",
        "SELECT title FROM tasks ORDER BY id",
    ];
    let with_title = Query::new(
        "SELECT id, title FROM tasks WHERE title >= $1",
        &[ColumnType::Text { max_bytes: 100 }],
    );
    let test = begin(&writer(), &asked, &[with_title]);
    let database = &test.database;
    for number in [0, 1, 3] {
        let there = ask_there(database, number, &[]).unwrap();
        assert_eq!(there, ask(&test.app, number, &[]).unwrap());
    }
    assert_eq!(ask_there(database, 1, &[]).unwrap(), Vec::<Row>::new());
    for (number, params) in [(9, vec![]), (0, vec![Value::Null]), (2, vec![])] {
        let there = ask_there(database, number, &params).unwrap_err();
        assert_eq!(there, ask(&test.app, number, &params).unwrap_err());
    }

    // Changes, and what can be wrong with them.
    let live = test.group.add(0, &[text("P")]).unwrap();
    let mut seen = Seen::default();
    test.until(&mut seen, |seen| seen.rows.contains_key(&live));
    let previewed = database.preview(insert(20, "Post")).unwrap();
    let Previewed::Changes(changes) = previewed else {
        panic!("{previewed:?}");
    };
    assert_eq!(changes.len(), 1);
    let first = database.submit(1, 1, insert(20, "Post")).unwrap();
    let Submitted::Committed { version, .. } = first else {
        panic!("{first:?}");
    };
    assert!(version > 0);
    let again = database.submit(1, 1, insert(20, "Post"));
    assert_eq!(again, Ok(first));
    let conflict = database.submit(1, 2, insert(20, "Other"));
    assert!(
        matches!(&conflict, Ok(Submitted::Conflict(_))),
        "{conflict:?}"
    );
    let mut wrong = insert(21, "");
    let BatchStep::Row(row) = &mut wrong.steps[0] else {
        unreachable!()
    };
    row.table = "nothing".into();
    let wrong = database.submit(1, 3, wrong);
    assert!(matches!(&wrong, Ok(Submitted::Rejected(_))), "{wrong:?}");
    test.until(&mut seen, |seen| seen.rows[&live].len() == 2);
    let post = vec![Value::UInt64(20), text("Post")];
    assert!(seen.rows[&live].contains_key(&post));

    test.group.change(live, &[text("Pos")]).unwrap();
    test.until(&mut seen, |seen| seen.rows[&live].len() == 1);
    assert_eq!(test.group.change(live, &[]), Err(Answer::Invalid));
    assert_eq!(
        test.group.change(LiveId(99), &[text("")]),
        Err(Answer::NotFound)
    );
    assert_eq!(test.group.add(7, &[]), Err(Answer::NotFound));
    test.group.remove(live).unwrap();
    wait("the view is still there", || {
        test.store.own().views().is_empty()
    });
}

#[test]
fn large_results_come_in_regions_of_their_own_and_wait_for_room() {
    let asked = ["SELECT title FROM tasks ORDER BY id"];
    let test = begin(&patient(), &asked, &[]);
    // Together 30 MB, and an app can hold 16 MiB.
    test.insert_long(100, 300, 100_000);
    let expected = ask(&test.app, TITLES, &[]).unwrap();
    assert_eq!(ask_there(&test.database, TITLES, &[]).unwrap(), expected);

    // Whoever holds everything gets no more, until it releases something.
    let mut found = test.database.query(TITLES, &[]).unwrap();
    let mut held = Vec::new();
    let mut count = 0;
    let mut bytes = 0;
    while bytes < 11 << 20 {
        let received = found.next_batch().unwrap().unwrap();
        bytes += received.batch.num_rows() * 100_000;
        held.push(received);
    }
    wait("the query does not wait", || {
        test.store.reader().paused(APP) == 1
    });
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(test.store.reader().paused(APP), 1);
    loop {
        for received in held.drain(..) {
            let there = rows(&[received.batch]);
            assert_eq!(there[..], expected[count..count + there.len()]);
            count += there.len();
            test.database.release(&[received.id]).unwrap();
        }
        match found.next_batch().unwrap() {
            Some(received) => held.push(received),
            None => break,
        }
    }
    assert_eq!(count, expected.len());
}

#[test]
fn a_new_channel_does_not_forget_what_the_app_was_given() {
    let asked = ["SELECT title FROM tasks ORDER BY id"];
    let test = begin(&patient(), &asked, &[]);
    // 12 MB, which the app could keep although it has released them.
    test.insert_long(100, 120, 100_000);
    let mut before = 0;
    for round in 1..=3 {
        let (database, _group) = test.another_channel();
        for _ in 0..3 {
            ask_there(&database, TITLES, &[]).unwrap();
        }
        // As long as the channel is open, its regions are used again.
        assert_eq!(test.host.given_up(APP), before);
        database.close();
        wait("the channel stays open", || {
            test.host.given_up(APP) > before
        });
        before = test.host.given_up(APP);
        assert!(before <= round * (16 << 20), "{before} after {round}");
    }
}

#[test]
fn a_query_whose_rows_are_never_released_ends() {
    let mut grant = reports();
    grant.limits.query_ms = 20_000;
    let asked = ["SELECT title FROM tasks ORDER BY id"];
    let dir = TempDir::new();
    let settings = Settings {
        query_open_time: Duration::from_secs(3),
        ..Settings::default()
    };
    let schema = schema_with_titles(1 << 20);
    let store = Store::open_unsynced(dir.path(), schema, ME.clone(), settings).unwrap();
    let app = |id| {
        let app = store.install(AppId(id), &grant, &queries(&asked)[..]);
        Arc::new(app.unwrap())
    };
    let long = "x".repeat(100_000);
    store.own().run(&format!(
        "INSERT INTO tasks (space, id, title) SELECT 7, n, '{long}' || CAST(n AS VARCHAR)
         FROM generate_series(1, 300) AS s (n)"
    ));
    let host = Host::start().unwrap();
    let driver = AppLoop::spawn(|| ()).unwrap();
    let (greedy, _group) = connect(&driver, host.sockets(&app(1)).unwrap());
    let (other, _other_group) = connect(&driver, host.sockets(&app(2)).unwrap());
    let mut found = greedy.query(0, &[]).unwrap();
    let mut held = Vec::new();
    let error = loop {
        match found.next_batch() {
            Ok(received) => held.push(received.expect("not everything fits")),
            Err(err) => break err,
        }
        // Whoever releases nothing does not disturb others.
        if held.len() == 3 {
            assert_eq!(ask_there(&other, 0, &[]).unwrap().len(), 300);
        }
    };
    assert_eq!(error, Answer::Timeout);
    assert!(greedy.regions() * (1 << 20) <= 17 << 20);
    // The rows that it has stay as they are, and everything works again once it has released them.
    let first = rows(&[held[0].batch.clone()]);
    assert_eq!(first[0], vec![text(&format!("{long}1"))]);
    let ids: Vec<_> = held.iter().map(|received| received.id).collect();
    drop(held);
    greedy.release(&ids).unwrap();
    assert_eq!(ask_there(&greedy, 0, &[]).unwrap().len(), 300);
}

#[test]
fn a_bundle_can_need_several_messages() {
    // Each description needs a few hundred bytes.
    let columns: Vec<_> = (0..40).map(|n| format!("title || '{n}' AS c{n}")).collect();
    let sql = format!("SELECT {} FROM tasks WHERE title > $1", columns.join(", "));
    let live = [Query::new(&sql, &[ColumnType::Text { max_bytes: 100 }])];
    let test = begin(&patient(), &[], &live);
    let lives: Vec<_> = (0..100)
        .map(|n| test.group.add(0, &[text(&format!("A{n:02}"))]).unwrap())
        .collect();
    let mut seen = Seen::default();
    test.until(&mut seen, |seen| {
        lives.iter().all(|live| seen.rows.contains_key(live))
    });
    test.write("INSERT INTO tasks (space, id, title) VALUES (7, 30, 'Zebra')");
    let mut most = 0;
    let mut held = Vec::new();
    wait("the change does not come", || {
        let bundle = test.group.take(&held).unwrap();
        held = batches(&bundle);
        most = most.max(bundle.parts.len());
        seen.apply(plain(bundle));
        most > 0
    });
    // All of them in one bundle, which the simple client puts together.
    assert_eq!(most, lives.len());
    assert!(test.group.messages() > 1);
    let zebra: Vec<_> = (0..40).map(|n| text(&format!("Zebra{n}"))).collect();
    assert!(lives.iter().all(|live| seen.rows[live].len() == 2));
    assert!(lives.iter().all(|live| seen.rows[live][&zebra] == 1));
}

/// One part for each view, but the app can share nothing between them.
#[test]
fn equal_queries_are_released_separately() {
    let live = queries(&["SELECT title FROM tasks"]);
    let test = begin(&patient(), &[], &live);
    let (first, second) = (
        test.group.add(TITLES, &[]).unwrap(),
        test.group.add(TITLES, &[]).unwrap(),
    );
    let mut seen = Seen::default();
    let mut held = Vec::new();
    wait("the rows do not come", || {
        let bundle = test.group.take(&[]).unwrap();
        held.extend(batches(&bundle));
        seen.apply(plain(bundle));
        seen.rows.len() == 2
    });
    let numbers: BTreeSet<_> = held.iter().collect();
    assert_eq!(numbers.len(), held.len(), "each batch has its own number");
    assert_eq!(seen.rows[&first], seen.rows[&second]);
    test.group.take(&held[..1]).unwrap();
    test.group.take(&held[..1]).unwrap();
    test.write("UPDATE tasks SET title = 'Paper' WHERE id = 1 AND space = 7");
    test.until(&mut seen, |seen| {
        [first, second]
            .iter()
            .all(|live| seen.titles(*live) == ["Paper"])
    });
}

/// It has 64 MiB. Then the largest query begins again, and in the end it is over.
#[test]
fn whoever_releases_nothing_loses_its_own_queries() {
    let live = queries(&[
        "SELECT title FROM tasks",
        "SELECT id FROM tasks WHERE id < 50",
    ]);
    let test = begin(&patient(), &[], &live);
    let other = Arc::new(
        (test.store)
            .install(
                AppId(2),
                &patient(),
                Package {
                    live: &live,
                    ..Package::default()
                },
            )
            .unwrap(),
    );
    let (_other_database, other) = connect(&test.driver, test.host.sockets(&other).unwrap());
    let small = other.add(1, &[]).unwrap();
    let titles = test.group.add(TITLES, &[]).unwrap();
    let ids = test.group.add(1, &[]).unwrap();
    let mut seen = Seen::default();
    let mut held = Vec::new();
    let mut from = 100;
    let begin = Instant::now();
    while !seen.ended.contains_key(&titles) {
        assert!(begin.elapsed() < PATIENCE * 2, "it never ends");
        // 2 MB each time.
        test.insert_long(from, 20, 100_000);
        from += 20;
        let bundle = test.group.take(&[]).unwrap();
        held.extend(received(&bundle).map(|rows| (rows.clone(), checksum(rows))));
        seen.apply(plain(bundle));
        let mapped = test.group.regions();
        assert!(mapped <= MAX_LIVE_BYTES >> 20, "{mapped} regions");
    }
    assert_eq!(seen.ended[&titles], Answer::TooLarge);
    assert!(seen.snapshots[&titles] > 1, "it began again");
    // What it holds never changes.
    assert!(held.len() > 10, "{}", held.len());
    assert!(held.iter().all(|(rows, sum)| checksum(rows) == *sum));

    let mut others = Seen::default();
    wait("the other app gets nothing", || {
        others.apply(plain(other.take(&[]).unwrap()));
        others.rows.contains_key(&small)
    });
    assert_eq!(others.rows[&small], seen.rows[&ids]);

    // Afterwards, everything works again.
    let released: Vec<_> = held.drain(..).map(|(rows, _)| rows.id).collect();
    test.group.take(&released).unwrap();
    test.group.remove(titles).unwrap();
    test.write("DELETE FROM tasks WHERE id > 150");
    let again = test.group.add(TITLES, &[]).unwrap();
    test.until(&mut seen, |seen| {
        seen.rows.get(&again).is_some_and(|rows| rows.len() == 52)
    });
}

/// Each of them has a region of its own, and a channel can only have 64 handles on their way.
#[test]
fn many_large_snapshots_arrive_at_once() {
    let live = [Query::new(
        "SELECT title FROM tasks WHERE id >= 100 AND id < $1",
        &[ColumnType::UInt64],
    )];
    let test = begin(&patient(), &[], &live);
    // A little more than 1 MiB for each query.
    test.insert_long(100, 20, 55_000);
    let lives: Vec<_> = (0..55)
        .map(|n| test.group.add(0, &[Value::UInt64(1_000 + n)]).unwrap())
        .collect();
    // Nothing is released and nothing is sent before everything is ready.
    wait("the rows are not ready", || {
        test.store.reader().running(APP) == 0
    });
    std::thread::sleep(Duration::from_millis(500));
    let mut seen = Seen::default();
    wait("the rows do not come", || {
        seen.apply(plain(test.group.take(&[]).unwrap()));
        assert!(seen.ended.is_empty(), "{:?}", seen.ended);
        seen.rows.len() == lives.len()
    });
    assert!(seen.rows.values().all(|rows| rows.len() == 20));
    assert!(test.group.regions() >= lives.len());
}

/// The rows before are for other rights, so the new ones never come into the same regions.
#[test]
fn new_rights_mean_new_regions() {
    let live = queries(&["SELECT title FROM tasks"]);
    let test = begin(&patient(), &["SELECT title FROM tasks"], &live);
    let titles = test.group.add(TITLES, &[]).unwrap();
    // Keep the first snapshot. The next small snapshot would fit in the same region.
    wait("no first snapshot", || test.group.told() > 0);
    let held = test.group.take(&[]).unwrap();
    let old = batches(&held);
    assert_eq!(old.len(), 1);
    let sum = checksum(received(&held).next().unwrap());
    let mut seen = Seen::default();
    seen.apply(plain(held.clone()));
    assert_eq!(test.group.regions(), 1);
    ask_there(&test.database, TITLES, &[]).unwrap();
    assert_eq!(test.database.regions(), 1);

    let mut less = patient();
    less.tables[0].condition = Some("title <> 'Paint' AND not archived".into());
    test.store.change_grant(APP, &less).unwrap();
    test.write("INSERT INTO tasks (space, id, title) VALUES (7, 31, 'New')");
    test.until(&mut seen, |seen| seen.titles(titles) == ["New"]);
    assert_eq!(
        ask_there(&test.database, TITLES, &[]).unwrap(),
        vec![vec![text("New")]]
    );
    assert_eq!(test.group.regions(), 2);
    assert_eq!(checksum(received(&held).next().unwrap()), sum);
    test.group.take(&old).unwrap();
    assert_eq!(test.group.regions(), 1);
    assert_eq!(test.database.regions(), 1);
}

/// The ends of the app without anything that understands them.
fn raw(test: &Test) -> (frt_ipc::AppChannel, frt_ipc::AppChannel) {
    let sockets: [Socket; 2] = test.host.sockets(&test.app).unwrap();
    let [database, group] =
        sockets.map(|socket| (test.driver).add_channel(socket, VERSION, ChannelMode::AppToService));
    (database, group)
}

#[test]
fn nobody_can_write_to_a_region() {
    use std::os::fd::{AsFd, AsRawFd};
    let test = begin(&patient(), &["SELECT title FROM tasks"], &[]);
    let (channel, _group) = raw(&test);
    let client = database::Client::new(channel.clone());
    let mut stream = client.query(0, vec![], 1 << 16).unwrap();
    let rows = stream.next_item().unwrap().unwrap();
    assert!(rows.id != 0);
    let event = channel.recv_event().unwrap();
    let event = database::Event::decode(VERSION, event.event_id, &event.payload, event.handles);
    let Ok(database::Event::Region { handle, size, .. }) = event else {
        panic!("{event:?}");
    };
    let fd = handle.as_fd();
    let size = size as usize;
    let path = format!("/proc/self/fd/{}", fd.as_raw_fd());
    // Reading works, and nothing else, also after opening it again.
    // SAFETY: plain system calls. A mapping that should not exist is never used.
    unsafe {
        let map = |protection, fd: &dyn AsRawFd| {
            let (shared, fd) = (libc::MAP_SHARED, fd.as_raw_fd());
            libc::mmap(std::ptr::null_mut(), size, protection, shared, fd, 0)
        };
        let read = map(libc::PROT_READ, &fd);
        assert_ne!(read, libc::MAP_FAILED);
        assert_eq!(
            libc::mprotect(read, size, libc::PROT_READ | libc::PROT_WRITE),
            -1
        );
        libc::munmap(read, size);
        assert_eq!(
            map(libc::PROT_READ | libc::PROT_WRITE, &fd),
            libc::MAP_FAILED
        );
        assert_eq!(libc::pwrite(fd.as_raw_fd(), b"x".as_ptr().cast(), 1, 0), -1);
        assert_eq!(libc::ftruncate(fd.as_raw_fd(), 0), -1);
        let seals = libc::F_SEAL_SEAL;
        let known = libc::fcntl(fd.as_raw_fd(), libc::F_GET_SEALS);
        assert_ne!(known & libc::F_SEAL_FUTURE_WRITE, 0);
        assert_ne!(known & seals, 0, "nobody can add or remove seals");
        let options = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(path);
        if let Ok(file) = options {
            let both = libc::PROT_READ | libc::PROT_WRITE;
            assert_eq!(map(both, &file), libc::MAP_FAILED);
            assert_eq!(
                libc::pwrite(file.as_raw_fd(), b"x".as_ptr().cast(), 1, 0),
                -1
            );
        }
    }
    // The store still writes there.
    assert_eq!(ask_there(&test.database, 0, &[]).unwrap().len(), 1);
}

#[test]
fn wrong_messages_only_get_an_error() {
    let live = queries(&["SELECT title FROM tasks"]);
    let test = begin(&patient(), &["SELECT title FROM tasks"], &live);
    let (channel, group) = raw(&test);
    let client = database::Client::new(channel.clone());
    let lives = live_group::Client::new(group.clone());
    // No credit at all, so there could never be an answer.
    let mut stream = client.query(0, vec![], 0).unwrap();
    assert!(stream.next_item().is_err());
    for method in [0, 3, 99] {
        let answer = channel.call_unary(method, b"nonsense".to_vec(), HandleSet::new());
        assert!(answer.is_err(), "{method}");
        let answer = group.call_unary(method, vec![0xff; 4], HandleSet::new());
        assert!(answer.is_err(), "{method}");
    }
    // Numbers of others and of nobody.
    client.release((0..1_000).collect()).unwrap();
    assert_eq!(ask_there(&test.database, 0, &[]).unwrap().len(), 1);
    // Only one group for each app.
    test.group.add(TITLES, &[]).unwrap();
    let busy = lives.add(0, vec![]).unwrap();
    let is_busy = |added: &LiveGroupAddReply| {
        matches!(added, LiveGroupAddReply::Refused(proto::Answer::Busy))
    };
    assert!(is_busy(&busy), "{busy:?}");
    assert!(lives.take(vec![]).is_err());
    // It is free again with the database that it belongs to.
    test.database.close();
    wait("the first group is still there", || {
        !is_busy(&lives.add(0, vec![]).unwrap())
    });
}

/// The app would never know that its rows are not those of the last bundle.
#[test]
fn whoever_gives_up_a_bundle_gives_up_the_group() {
    let live = [Query::new(
        "SELECT count(*) AS n FROM generate_series(1, 200000000) AS a (n), tasks",
        &[],
    )];
    let test = begin(&patient(), &["SELECT title FROM tasks"], &live);
    let (_database, group) = raw(&test);
    let lives = live_group::Client::new(group.clone());
    let added = lives.add(0, vec![]).unwrap();
    assert!(
        matches!(added, LiveGroupAddReply::Added { .. }),
        "{added:?}"
    );
    let open = test.host.count();
    // Nobody can have two at once.
    let calls = std::thread::scope(|scope| {
        let first = scope.spawn(|| lives.take(vec![]).is_ok());
        let second = scope.spawn(|| lives.take(vec![]).is_ok());
        [first.join().unwrap(), second.join().unwrap()]
    });
    assert!(calls.iter().any(|ok| *ok), "{calls:?}");
    group.close();
    wait("the channel stays open", || test.host.count() < open);
    wait("the view stays", || test.store.own().views().is_empty());
    assert!(test.another_channel().1.add(0, &[]).is_ok());
}

#[test]
fn a_store_that_cannot_answer_closes_the_channel() {
    let test = begin(&writer(), &["SELECT title FROM tasks"], &[]);
    test.store.own().request_reopen("a test".into());
    let answer = test.database.submit(1, 1, insert(40, "x"));
    assert_eq!(answer, Err(Answer::Closed));
    wait("the channels stay open", || test.host.count() == 0);
}

/// The row of a conflict can be larger than a message. Then only what is wrong comes.
#[test]
fn a_reply_that_is_too_large_has_less() {
    let test = begin(&writer(), &[], &[]);
    test.insert_long(50, 1, 100);
    test.insert_long(51, 1, 100_000);
    for (id, rows) in [(50, 1), (51, 0)] {
        let here = test.app.submit(1, id, insert(id, "x")).unwrap().wait();
        let Ok(Submitted::Conflict(here)) = here else {
            panic!("{here:?}");
        };
        let there = test.database.submit(1, id, insert(id, "x"));
        let Ok(Submitted::Conflict(there)) = there else {
            panic!("{there:?}");
        };
        assert_eq!(there.kind, here.kind);
        assert_eq!((here.rows.len(), there.rows.len()), (1, rows));
    }
    // A preview has nothing without its rows.
    let answer = test.database.preview(insert(52, &"y".repeat(50_000)));
    assert!(matches!(answer, Ok(Previewed::Changes(_))), "{answer:?}");
    let mut grant = writer();
    grant.tables[0].delete = true;
    test.store.change_grant(APP, &grant).unwrap();
    let steps = vec![BatchStep::Row(RowStep {
        table: "tasks".into(),
        op: Op::Delete,
        key: vec![Value::UInt64(7), Value::UInt64(51)],
        set: vec![],
        add: vec![],
        expect: vec![],
    })];
    let answer = test.database.preview(ChangeBatch { steps });
    assert_eq!(answer, Err(Answer::TooLarge));
}
