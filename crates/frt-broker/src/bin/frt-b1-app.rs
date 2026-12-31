//! Sandboxed B1 test and benchmark app talking to `frt-broker` on FD 3 via `frt-ipc` and
//! directly to a sandboxed `frt-store` process over a granted channel.

#![cfg(all(target_os = "linux", target_arch = "x86_64"))]

use std::collections::HashSet;
use std::env;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::os::fd::{FromRawFd, OwnedFd};
use std::process;
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::time::{Duration, Instant};

use frt_ipc::handle::ChannelFd;
use frt_ipc::{AppLoop, CallError, ChannelMode, Error as IpcError, Socket};
use frt_store::answer::Answer;
use frt_store::batch::{BatchStep, ChangeBatch, RowStep, Submitted};
use frt_store::bundle::Change;
use frt_store::client::{Connection, LiveGroup, connect};
use frt_sync::change::Op;
use frt_sync::value::{Row, Value};

use frt_broker::proto::BrokerRequestDatabaseReply as RequestDatabaseReply;
use frt_broker::proto::broker::{Client as BrokerClient, Event};
use frt_broker::shell_proto::{Choice, shell};

/// The version and all rows of a query.
type Found = Result<(u64, Vec<Row>), Answer>;

/// A row, and how often it is there.
type Counted = (Row, i64);

fn connect_broker() -> (AppLoop, BrokerClient<frt_ipc::AppChannel>) {
    let fd = unsafe { OwnedFd::from_raw_fd(3) };
    let sock = Socket::from_owned_fd(fd, false).expect("wrap FD 3 failed");
    let app_loop = AppLoop::spawn(|| {}).expect("AppLoop::spawn failed");
    let ch = app_loop.add_channel(sock, 1, ChannelMode::AppToService);
    assert_eq!(ch.wait_handshake(), Ok(1), "broker handshake failed");
    (app_loop, BrokerClient::new(ch))
}

/// Talk to the store over the channels that the broker has given to the app.
fn connect_store(driver: &AppLoop, channel: ChannelFd, live: ChannelFd) -> (Connection, LiveGroup) {
    let sockets = [channel, live].map(|channel| Socket::from_channel_fd(channel, false).unwrap());
    connect(driver, sockets)
}

fn row(table: &str, op: Op, key: [u64; 2], set: Vec<(String, Value)>) -> ChangeBatch {
    let steps = vec![BatchStep::Row(RowStep {
        table: table.into(),
        op,
        key: key.map(Value::UInt64).to_vec(),
        set,
        add: vec![],
        expect: vec![],
    })];
    ChangeBatch { steps }
}

fn run_request_denied(db_name: &str) {
    let (app_loop, broker) = connect_broker();
    let reply = broker
        .request_database(db_name.to_owned())
        .expect("RequestDatabase IPC failed");
    assert!(
        matches!(reply, RequestDatabaseReply::Denied),
        "expected Denied for `{db_name}`, got {reply:?}"
    );
    broker.into_inner().close();
    app_loop.shutdown();
    println!("frt-b1-app [request-denied]: OK");
}

fn run_db_roundtrip(db_name: &str, close_broker_first: bool) {
    let (app_loop, broker) = connect_broker();
    let reply = broker
        .request_database(db_name.to_owned())
        .expect("RequestDatabase IPC failed");
    let (channel, live) = match reply {
        RequestDatabaseReply::Granted { channel, live } => (channel, live),
        other => panic!("expected Granted for `{db_name}`, got {other:?}"),
    };

    if close_broker_first {
        // Prove the app keeps talking directly to the store even after closing/ignoring the broker.
        broker.into_inner().close();
    }
    let (db, group) = connect_store(&app_loop, channel, live);
    let text = |text: &str| Value::Text(text.into());

    // 1. Query all visible tasks (query 3): must see ONLY task 1 in space 7 (NOT archived task 2,
    //    NOT space-8 task 1, and ONLY 4 columns: space, id, title, done — NO price/archived!).
    let (_, rows) = db.all(3, &[]).expect("Query(tasks) failed");
    let visible = vec![
        Value::UInt64(7),
        Value::UInt64(1),
        text("Visible task"),
        Value::Bool(false),
    ];
    assert_eq!(rows, [visible], "hidden tasks or columns leaked!");

    // 2. Query all visible lists (query 2): must see ONLY list 1 in space 7 without `secret`!
    let (_, lists) = db.all(2, &[]).expect("Query(lists) failed");
    let home = vec![Value::UInt64(7), Value::UInt64(1), text("Home")];
    assert_eq!(lists, [home], "hidden space-8 list leaked");

    // 3. Follow the same tasks. The app sees the rows in memory that it cannot write to.
    let live = group.add(0, &[]).expect("Add failed");
    let mut seen: Vec<Counted> = Vec::new();
    let mut held = Vec::new();
    // Everything that comes until `done`.
    let mut follow = |seen: &mut Vec<Counted>, done: &dyn Fn(&[Counted]) -> bool| {
        let deadline = Instant::now() + Duration::from_secs(8);
        while !done(seen) {
            assert!(Instant::now() < deadline, "live rows {seen:?}");
            let bundle = group.take(&std::mem::take(&mut held)).expect("Take failed");
            for part in bundle.parts {
                assert_eq!(part.live, live);
                let batches = match part.change {
                    Change::Snapshot(batches) => {
                        seen.clear();
                        batches
                    }
                    Change::Delta(batch) => vec![batch],
                    Change::Ended(answer) => panic!("the live query has ended: {answer:?}"),
                };
                for batch in batches {
                    let mut rows = Vec::new();
                    batch.batch.append_rows(&mut rows).unwrap();
                    let weights = batch.batch.weights_slice().map(<[i64]>::to_vec);
                    for (no, row) in rows.into_iter().enumerate() {
                        let row = frt_sync::tx_fdb::row_from_fdb(row).unwrap();
                        let weight = weights.as_ref().map_or(1, |weights| weights[no]);
                        match seen.iter_mut().find(|(known, _)| *known == row) {
                            Some((_, count)) => *count += weight,
                            None => seen.push((row, weight)),
                        }
                    }
                    held.push(batch.id);
                }
                seen.retain(|(_, count)| *count != 0);
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    };
    let task = |id, title: &str, done| (vec![Value::UInt64(id), text(title), Value::Bool(done)], 1);
    follow(&mut seen, &|seen| !seen.is_empty());
    assert_eq!(seen, [task(1, "Visible task", false)]);

    // 4. Trying to write hidden column `price` must be rejected by `frt-store`.
    let set = |column: &str, value| vec![(column.to_owned(), value)];
    let price = row("tasks", Op::Update, [7, 1], set("price", Value::Int64(1)));
    let bad_col = db.submit(42, 1, price).expect("Submit(bad col) failed");
    assert!(
        matches!(bad_col, Submitted::Rejected(_)),
        "updating hidden column `price` must be Rejected, got {bad_col:?}"
    );

    // 5. Trying to insert into hidden space 8 must be rejected by `frt-store`.
    let intrusion = row(
        "tasks",
        Op::Insert,
        [8, 99],
        set("title", text("Intrusion")),
    );
    let bad_space = db.submit(42, 2, intrusion);
    let bad_space = bad_space.expect("Submit(bad space) failed");
    assert!(
        matches!(bad_space, Submitted::Rejected(_)),
        "writing hidden space 8 must be Rejected, got {bad_space:?}"
    );

    // 6. Trying to update hidden archived task (7, 2) must fail with Conflict (invisible to app).
    let archived = row("tasks", Op::Update, [7, 2], set("done", Value::Bool(true)));
    let bad_archived = db.submit(42, 3, archived);
    let bad_archived = bad_archived.expect("Submit(archived) failed");
    assert!(
        matches!(bad_archived, Submitted::Conflict(_)),
        "updating hidden archived row must return Conflict, got {bad_archived:?}"
    );

    // 7. Legitimate insert by key + update by registered SQL commit and are visible on re-query,
    //    and in the live rows.
    let title = "Created by sandboxed app";
    let mut columns = set("title", text(title));
    columns.extend(set("done", Value::Bool(false)));
    let ins = db.submit(42, 4, row("tasks", Op::Insert, [7, 10], columns));
    let ins = ins.expect("Submit(insert) failed");
    assert!(
        matches!(ins, Submitted::Committed { .. }),
        "insert failed: {ins:?}"
    );
    let steps = vec![BatchStep::Sql {
        statement: 0,
        params: vec![Value::Bool(true), Value::UInt64(7), Value::UInt64(10)],
    }];
    let sql_upd = db.submit(42, 5, ChangeBatch { steps });
    let sql_upd = sql_upd.expect("Submit(sql) failed");
    assert!(
        matches!(sql_upd, Submitted::Committed { .. }),
        "sql update failed: {sql_upd:?}"
    );
    let (_, after) = db.all(0, &[Value::UInt64(7)]).expect("Query(after) failed");
    assert_eq!(after.len(), 2);
    let created = task(10, title, true);
    assert_eq!(after[1], created.0);
    follow(&mut seen, &|seen| seen.contains(&created));
    assert_eq!(seen.len(), 2);

    db.close();
    app_loop.shutdown();
    println!("frt-b1-app [db-roundtrip]: OK");
}

fn run_flood_syscalls() {
    // Tight infinite loop hammering a disallowed syscall (`socket`) to stress the broker's
    // `SECCOMP_RET_USER_NOTIF` flood guard.
    loop {
        let fd = unsafe { libc::socket(libc::AF_INET, libc::SOCK_STREAM, 0) };
        if fd >= 0 {
            unsafe { libc::close(fd) };
        }
    }
}

fn run_honest_latency(count: usize, delay_ms: u64) {
    let (app_loop, broker) = connect_broker();
    let mut latencies_us = Vec::with_capacity(count);
    for _ in 0..count {
        let t0 = Instant::now();
        let reply = broker
            .request_database("no-such-db".to_owned())
            .expect("honest Broker::RequestDatabase failed");
        let dt_us = t0.elapsed().as_micros() as u64;
        assert!(matches!(reply, RequestDatabaseReply::Denied));
        latencies_us.push(dt_us);
        if delay_ms > 0 {
            std::thread::sleep(Duration::from_millis(delay_ms));
        }
    }
    latencies_us.sort_unstable();
    let median = latencies_us[latencies_us.len() / 2];
    let p95 = latencies_us[(latencies_us.len() * 95) / 100];
    let max = *latencies_us.last().unwrap_or(&0);
    println!("honest_count={count} median_us={median} p95_us={p95} max_us={max}");
    broker.into_inner().close();
    app_loop.shutdown();
}

fn run_idle() {
    // Complete broker handshake, then sleep silently with zero wakeups until the channel closes.
    let closed = Arc::new((Mutex::new(false), Condvar::new()));
    let closed_cb = Arc::clone(&closed);
    let fd = unsafe { OwnedFd::from_raw_fd(3) };
    let sock = Socket::from_owned_fd(fd, false).expect("wrap FD 3 failed");
    let app_loop = AppLoop::spawn(move || {
        let (lock, cv) = &*closed_cb;
        *lock.lock().unwrap() = true;
        cv.notify_all();
    })
    .expect("AppLoop::spawn failed");
    let ch = app_loop.add_channel(sock, 1, ChannelMode::AppToService);
    assert_eq!(ch.wait_handshake(), Ok(1));

    // Wait silently on a condvar (futex wait without timeout -> 0 wakeups) until broker closes.
    let (lock, cv) = &*closed;
    let mut done = lock.lock().unwrap();
    while !*done {
        done = cv.wait(done).unwrap();
    }
    ch.close();
    app_loop.shutdown();
}

fn run_bench_noop() {
    // Minimal startup latency target: exit immediately.
}

fn run_bench_first_query(db_name: &str) {
    let (app_loop, broker) = connect_broker();
    let (channel, live) = match broker
        .request_database(db_name.to_owned())
        .expect("RequestDatabase failed")
    {
        RequestDatabaseReply::Granted { channel, live } => (channel, live),
        other => panic!("{other:?}"),
    };
    let (db, _live) = connect_store(&app_loop, channel, live);
    db.all(0, &[Value::UInt64(7)]).expect("query failed");
    db.close();
    broker.into_inner().close();
    app_loop.shutdown();
    println!("first-query-ok");
}

fn run_bench_cpu_ipc(iters: usize) {
    let (app_loop, broker) = connect_broker();
    let t0 = Instant::now();
    let mut acc = 0u64;
    for i in 0..iters {
        // Mix small CPU work + IPC round-trip.
        for j in 0..200u64 {
            acc = acc
                .wrapping_mul(6364136223846793005)
                .wrapping_add(j ^ (i as u64));
        }
        let reply = broker
            .request_database("bench".to_owned())
            .expect("IPC bench call failed");
        assert!(matches!(reply, RequestDatabaseReply::Denied));
    }
    let dt_us = t0.elapsed().as_micros() as u64;
    std::hint::black_box(acc);
    println!("cpu_ipc_iters={iters} total_us={dt_us}");
    broker.into_inner().close();
    app_loop.shutdown();
}

fn run_bench_refused_1000() {
    let t0 = Instant::now();
    for _ in 0..1000 {
        let rc = unsafe { libc::socket(libc::AF_INET, libc::SOCK_STREAM, 0) };
        assert_eq!(rc, -1);
    }
    let dt_us = t0.elapsed().as_micros() as u64;
    println!("refused_1000_us={dt_us}");
}

/// Nanoseconds of `CLOCK_MONOTONIC`, which every process on the computer shares.
fn monotonic_ns() -> u64 {
    let mut ts: libc::timespec = unsafe { std::mem::zeroed() };
    assert_eq!(
        unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) },
        0
    );
    ts.tv_sec as u64 * 1_000_000_000 + ts.tv_nsec as u64
}

fn print_latencies(mut us: Vec<u64>) {
    us.sort_unstable();
    let n = us.len();
    println!(
        "count={n} median_us={} p95_us={} p99_us={} max_us={} over_5ms={}",
        us[n / 2],
        us[n * 95 / 100],
        us[n * 99 / 100],
        us[n - 1],
        us.iter().filter(|&&us| us > 5_000).count()
    );
}

fn script_value(text: &str) -> Value {
    if let Ok(flag) = text.parse() {
        Value::Bool(flag)
    } else if let Ok(number) = text.parse() {
        Value::Int64(number)
    } else {
        Value::Text(text.replace('_', " "))
    }
}

/// Repeat the query until `done` accepts the result. Other processes change the database meanwhile.
fn script_query(
    db: &Connection,
    query: &str,
    params: &[&str],
    done: impl Fn(&Found) -> bool,
) -> Found {
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        let params = params.iter().map(|p| Value::UInt64(p.parse().unwrap()));
        let found = db.all(query.parse().unwrap(), &params.collect::<Vec<_>>());
        if done(&found) {
            return found;
        }
        assert_ne!(found, Err(Answer::Closed));
        assert!(Instant::now() < deadline, "last result {found:?}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn granted(broker: &BrokerClient<frt_ipc::AppChannel>, name: &str) -> (ChannelFd, ChannelFd) {
    match broker.request_database(name.to_owned()).unwrap() {
        RequestDatabaseReply::Granted { channel, live } => (channel, live),
        reply => panic!("{name}: {reply:?}"),
    }
}

/// The first column of the query has to be the number of the row.
fn watch(group: &LiveGroup, query: usize, space: Value, count: usize) {
    let live = group.add(query, &[space]).unwrap();
    let mut known: Option<HashSet<u64>> = None;
    let (mut held, mut seen) = (Vec::new(), Vec::new());
    while seen.len() < count {
        let bundle = group.take(&std::mem::take(&mut held)).unwrap();
        let now = monotonic_ns();
        for part in bundle.parts {
            assert_eq!(part.live, live);
            let batches = match part.change {
                Change::Snapshot(batches) => batches,
                Change::Delta(batch) => vec![batch],
                Change::Ended(answer) => panic!("the live query has ended: {answer:?}"),
            };
            let mut ids = Vec::new();
            for batch in batches {
                let mut rows = Vec::new();
                batch.batch.append_rows(&mut rows).unwrap();
                for row in rows {
                    let row = frt_sync::tx_fdb::row_from_fdb(row).unwrap();
                    let Value::UInt64(id) = row[0] else {
                        panic!("{row:?}")
                    };
                    ids.push(id);
                }
                held.push(batch.id);
            }
            match &mut known {
                Some(known) => seen.extend(
                    ids.into_iter()
                        .filter(|id| known.insert(*id))
                        .map(|id| (id, now)),
                ),
                // They were there before.
                None => known = Some(ids.into_iter().collect()),
            }
        }
        std::thread::sleep(Duration::from_micros(500));
    }
    // A pipe holds no more than 64 KiB, and the test reads it only after the end.
    if count > 1_000 {
        seen = vec![seen[0], seen[seen.len() - 1]];
    }
    for (id, at) in seen {
        println!("seen {id} {at}");
    }
}

/// Need more memory than a soft limit of the own scope allows. The kernel slows this down, which
/// counts as waiting for memory. Only while the file `on` exists. Outside the sandbox.
fn run_wait_for_memory(on: &str) {
    let group = std::fs::read_to_string("/proc/self/cgroup").unwrap();
    let group = group.trim().strip_prefix("0::").unwrap();
    assert!(group.ends_with(".scope"), "{group}");
    let limit = format!("/sys/fs/cgroup{group}/memory.high");
    let mut all = Vec::new();
    loop {
        while !std::path::Path::new(on).exists() {
            all.clear();
            std::thread::sleep(Duration::from_millis(10));
        }
        // Again and again, because systemd may remove it while it starts the scope.
        std::fs::write(&limit, (16u32 << 20).to_string()).unwrap();
        if all.len() == 40 {
            all.clear();
        }
        all.push(std::hint::black_box(vec![1u8; 1 << 20]));
    }
}

fn spin() -> ! {
    loop {
        std::hint::spin_loop();
    }
}

/// How the app answers `Suspend` and `Stop`.
#[derive(Clone, Copy)]
enum Saving {
    AtOnce,
    /// After so many milliseconds.
    Late(u64),
    Never,
    /// With the number of the request before.
    Wrong,
    /// Like `AtOnce`, but `Stop` ends the process.
    Exit,
    /// Like `AtOnce`, but `Stop` closes the channel, and the process goes on.
    Close,
}

impl Saving {
    /// The words of a command `saving`.
    fn parse(how: &[&str]) -> Self {
        match how {
            ["at-once"] => Self::AtOnce,
            ["late", ms] => Self::Late(ms.parse().unwrap()),
            ["never"] => Self::Never,
            ["wrong"] => Self::Wrong,
            ["exit"] => Self::Exit,
            ["close"] => Self::Close,
            _ => panic!("cannot save {how:?}"),
        }
    }
}

/// Answer requests to save on a thread of its own, while the script goes on, and pass all events on.
fn handle_events(
    ch: frt_ipc::AppChannel,
    saving: Arc<Mutex<Saving>>,
) -> mpsc::Receiver<(Event, u64)> {
    let (tx, events) = mpsc::channel();
    std::thread::spawn(move || {
        let broker = BrokerClient::new(ch.clone());
        while let Some(event) = ch.recv_event() {
            let now = monotonic_ns();
            let event = Event::decode(1, event.event_id, &event.payload, event.handles).unwrap();
            let number = match &event {
                Event::Suspend { number, .. } | Event::Stop { number, .. } => Some(*number),
                _ => None,
            };
            let stop = matches!(event, Event::Stop { .. });
            let _ = tx.send((event, now));
            let Some(number) = number else { continue };
            let saving = *saving.lock().unwrap();
            // The end of the channel may come before the answer.
            let _ = match saving {
                Saving::Exit if stop => process::exit(0),
                Saving::Close if stop => {
                    ch.close();
                    Ok(())
                }
                Saving::AtOnce | Saving::Exit | Saving::Close => broker.ready(number),
                Saving::Late(ms) => {
                    std::thread::sleep(Duration::from_millis(ms));
                    broker.ready(number)
                }
                Saving::Never => Ok(()),
                Saving::Wrong => broker.ready(number - 1),
            };
        }
    });
    events
}

/// Run one command per argument, so that a test can say what an installed app does:
/// - `open NAME`: request a database. The commands below use the one opened last
/// - `denied NAME`: the request must be denied
/// - `rows QUERY COUNT PARAM...`: repeat the query until it has that many rows, and print them
/// - `ids QUERY SPACE`: print how many rows there are, and a hash of their first column
/// - `cut QUERY PARAM...`: repeat the query until its rights are revoked
/// - `insert TABLE SPACE ID COLUMN=VALUE...`: must be committed. `_` in a text means a space
/// - `event`: wait for `Broker::Revoked` and print its grant
/// - `events COUNT`: print the next events of any kind
/// - `saving at-once|late MS|never|wrong|exit|close`: how to answer `Suspend` and `Stop` from
///   now on, or from the start if this is the first command
/// - `delay-connect MS`: as the first command, wait before Hello
/// - `ready COUNT`: send this many unsolicited answers with an invalid number
/// - `threads`: repeatedly start and join a thread
/// - `flood`: continuously make refused system calls
/// - `spin`: use as much processor time as possible, for ever
/// - `latency`: ask the broker about every 0.5 ms until a grant is revoked, and print how long the
///   answers took
/// - `time`: print the monotonic time
/// - `closed`: every open database channel must end, and calls on it must fail
/// - `shell`: try to be the UI service on the channel to the broker. Nothing of it may work
/// - `hold`: wait until the broker closes its channel
/// - `timeout NAME`: the request must get no answer in time
/// - `unavailable NAME`: the store must not start, although the app has the right
/// - `save NAME TABLE SPACE FIRST COUNT`: insert that many rows, each until it is committed. When the
///   channel ends, open the database again, send the same batch once more, and print the time when
///   it was committed
/// - `paced NAME TABLE SPACE FIRST COUNT MS`: insert a row every so many milliseconds, and print for
///   each one when it was sent and when it was committed
/// - `watch NAME QUERY SPACE COUNT`: follow a live query until so many new rows have come, and print
///   when the app saw each one, or only the first and the last one if there are many
/// - `exit CODE`, `segfault`, `eat-memory`: end in that way
/// - `sleep MS`: do nothing for so long
/// - `linger`: close the channel to the broker and go on
fn run_script(commands: &[String]) {
    let commands = match commands {
        [first, rest @ ..] if first.starts_with("delay-connect ") => {
            let ms = first
                .strip_prefix("delay-connect ")
                .unwrap()
                .parse()
                .unwrap();
            std::thread::sleep(Duration::from_millis(ms));
            rest
        }
        _ => commands,
    };
    let fd = unsafe { OwnedFd::from_raw_fd(3) };
    let driver = AppLoop::spawn(|| {}).unwrap();
    // Before the connection, because the first event can follow at once.
    let first = commands.first().and_then(|c| c.strip_prefix("saving "));
    let first = first.map(|how| Saving::parse(&how.split_whitespace().collect::<Vec<_>>()));
    let saving = Arc::new(Mutex::new(first.unwrap_or(Saving::AtOnce)));
    let ch = driver.add_channel(
        Socket::from_owned_fd(fd, false).unwrap(),
        1,
        ChannelMode::AppToService,
    );
    let events = handle_events(ch.clone(), Arc::clone(&saving));
    let revoked = |event| match event {
        Event::Revoked { grant } => Some(grant),
        _ => None,
    };
    assert_eq!(ch.wait_handshake(), Ok(1));
    let broker = BrokerClient::new(ch.clone());
    // The store recognizes a repeated batch by session and number, so each run needs its own.
    let session = std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos() as u64;
    let mut dbs = Vec::new();
    let mut seq = 0;
    for command in commands {
        let words: Vec<_> = command.split_whitespace().collect();
        match words.as_slice() {
            ["open", name] => {
                let reply = broker.request_database((*name).to_owned()).unwrap();
                let RequestDatabaseReply::Granted { channel, live } = reply else {
                    panic!("expected a grant for {name}")
                };
                dbs.push(connect_store(&driver, channel, live).0);
            }
            ["denied", name] => {
                let reply = broker.request_database((*name).to_owned());
                assert!(
                    matches!(reply, Ok(RequestDatabaseReply::Denied)),
                    "{name}: {reply:?}"
                );
            }
            ["rows", query, count, params @ ..] => {
                let count: usize = count.parse().unwrap();
                let reply = script_query(
                    dbs.last().unwrap(),
                    query,
                    params,
                    |found| matches!(found, Ok((_, rows)) if rows.len() == count),
                );
                // The test reads this only after the end, and a pipe holds no more than 64 KiB. The
                // app would wait forever.
                if count > 1_000 {
                    println!("{count} rows");
                } else {
                    println!("{reply:?}");
                }
            }
            ["ids", query, space] => {
                let found = script_query(dbs.last().unwrap(), query, &[space], Result::is_ok);
                let (_, rows) = found.unwrap();
                let mut hash = DefaultHasher::new();
                rows.iter().for_each(|row| match row[0] {
                    Value::UInt64(id) => id.hash(&mut hash),
                    _ => panic!("{row:?}"),
                });
                println!("{} {:016x}", rows.len(), hash.finish());
            }
            ["cut", query, params @ ..] => {
                // While the rights change, the answer can also be `Busy`.
                let revoked = |found: &Found| *found == Err(Answer::Revoked);
                let _ = script_query(dbs.last().unwrap(), query, params, revoked);
                println!("cut {query}");
            }
            ["insert", table, space, id, fields @ ..] => {
                let key = [space, id].map(|k| k.parse().unwrap());
                let fields = fields.iter().map(|f| f.split_once('=').unwrap());
                let set = fields.map(|(column, value)| (column.to_owned(), script_value(value)));
                let batch = row(table, Op::Insert, key, set.collect());
                seq += 1;
                let reply = dbs.last().unwrap().submit(session, seq, batch).unwrap();
                assert!(matches!(reply, Submitted::Committed { .. }), "{reply:?}");
            }
            ["event"] => {
                let grant = events.iter().find_map(|(event, _)| revoked(event));
                println!("revoked {}", grant.expect("expected a revocation"));
            }
            ["events", count] => {
                for _ in 0..count.parse().unwrap() {
                    println!("{:?}", events.recv().expect("expected an event").0);
                }
            }
            ["saving", how @ ..] => {
                *saving.lock().unwrap() = Saving::parse(how);
            }
            ["ready", count] => {
                for _ in 0..count.parse().unwrap() {
                    broker.ready(0).unwrap();
                }
                println!("ready {count}");
            }
            ["threads"] => {
                // Leave a visible footprint in pids.current, then keep creating
                // threads until the group freezes.
                for _ in 0..12 {
                    std::thread::spawn(std::thread::park);
                }
                loop {
                    std::thread::spawn(|| std::thread::sleep(Duration::from_millis(2)))
                        .join()
                        .unwrap();
                }
            }
            ["flood"] => run_flood_syscalls(),
            ["spin"] => spin(),
            ["latency"] => {
                let mut us = Vec::new();
                while !events.try_iter().any(|(event, _)| revoked(event).is_some()) {
                    let start = Instant::now();
                    let reply = broker.request_database("no-such-db".to_owned());
                    us.push(start.elapsed().as_micros() as u64);
                    assert!(matches!(reply, Ok(RequestDatabaseReply::Denied)));
                    std::thread::sleep(Duration::from_micros(500));
                }
                print_latencies(us);
            }
            ["time"] => println!("time {}", monotonic_ns()),
            ["closed"] => {
                for db in dbs.drain(..) {
                    db.wait_closed();
                    assert_eq!(db.all(0, &[]), Err(Answer::Closed));
                }
            }
            ["timeout", name] => {
                let reply = broker.request_database((*name).to_owned());
                assert!(
                    matches!(reply, Err(CallError::Service(IpcError::Timeout))),
                    "{name}: {reply:?}"
                );
                println!("timeout {name}");
            }
            ["unavailable", name] => {
                let reply = broker.request_database((*name).to_owned());
                assert!(
                    matches!(reply, Ok(RequestDatabaseReply::Unavailable)),
                    "{name}: {reply:?}"
                );
                println!("unavailable {name}");
            }
            // Many rows quickly, as many as fit into one message. The store must stay.
            ["fill", name, table, space, first, count] => {
                let (first, count): (u64, u64) = (first.parse().unwrap(), count.parse().unwrap());
                let space = space.parse().unwrap();
                let reply = broker.request_database((*name).to_owned()).unwrap();
                let RequestDatabaseReply::Granted { channel, live } = reply else {
                    panic!("{name}: {reply:?}")
                };
                let db = connect_store(&driver, channel, live).0;
                let mut ids = first..first + count;
                while !ids.is_empty() {
                    let mut steps = Vec::new();
                    for id in ids.by_ref().take(200) {
                        let title = Value::Text(format!("Row {id}"));
                        let set = vec![("title".into(), title)];
                        steps.extend(row(table, Op::Insert, [space, id], set).steps);
                    }
                    seq += 1;
                    let reply = db.submit(session, seq, ChangeBatch { steps });
                    assert!(
                        matches!(reply, Ok(Submitted::Committed { .. })),
                        "{reply:?}"
                    );
                }
                println!("filled {count}");
                dbs.push(db);
            }
            ["save", name, table, space, first, count] => {
                let first: u64 = first.parse().unwrap();
                let mut db = None;
                let (mut opened, mut committed) = (0, 1);
                for id in first..first + count.parse::<u64>().unwrap() {
                    seq += 1;
                    let title = Value::Text(format!("Row {id}"));
                    let key = [space.parse().unwrap(), id];
                    let batch = row(table, Op::Insert, key, vec![("title".into(), title)]);
                    loop {
                        let open = db.get_or_insert_with(|| {
                            opened += 1;
                            let reply = broker.request_database((*name).to_owned()).unwrap();
                            let RequestDatabaseReply::Granted { channel, live } = reply else {
                                panic!("{name}: {reply:?}")
                            };
                            connect_store(&driver, channel, live).0
                        });
                        // Only a lost channel leaves the result open. A second insert of the same
                        // row would be a conflict.
                        match open.submit(session, seq, batch.clone()) {
                            Ok(Submitted::Committed { .. }) => break,
                            Err(Answer::Closed) => db = None,
                            reply => panic!("row {id}: {reply:?}"),
                        }
                    }
                    if opened > committed {
                        println!("time {}", monotonic_ns());
                        committed = opened;
                    }
                }
                println!("saved {count}, opened {opened}");
                dbs.extend(db);
            }
            ["paced", name, table, space, first, count, ms] => {
                let numbers = [space, first, count, ms].map(|n| n.parse::<u64>().unwrap());
                let [space, first, count, ms] = numbers;
                let (channel, live) = granted(&broker, name);
                let db = connect_store(&driver, channel, live).0;
                let begin = Instant::now();
                for n in 0..count {
                    // Not later and later if one batch takes long.
                    let due = begin + Duration::from_millis(n * ms);
                    std::thread::sleep(due.saturating_duration_since(Instant::now()));
                    let set = vec![("title".into(), Value::Text(format!("Row {}", first + n)))];
                    let batch = row(table, Op::Insert, [space, first + n], set);
                    seq += 1;
                    let sent = monotonic_ns();
                    let reply = db.submit(session, seq, batch);
                    let committed = monotonic_ns();
                    let is_done = matches!(reply, Ok(Submitted::Committed { .. }));
                    assert!(is_done, "row {}: {reply:?}", first + n);
                    println!("sent {} {sent} {committed}", first + n);
                }
                dbs.push(db);
            }
            ["watch", name, query, space, count] => {
                let (channel, live) = granted(&broker, name);
                let (db, group) = connect_store(&driver, channel, live);
                let space = Value::UInt64(space.parse().unwrap());
                watch(
                    &group,
                    query.parse().unwrap(),
                    space,
                    count.parse().unwrap(),
                );
                dbs.push(db);
            }
            ["exit", code] => process::exit(code.parse().unwrap()),
            ["segfault"] => unsafe { std::ptr::null_mut::<u8>().write_volatile(1) },
            ["eat-memory"] => {
                let mut all = Vec::new();
                loop {
                    all.push(std::hint::black_box(vec![1u8; 1 << 20]));
                }
            }
            ["sleep", ms] => std::thread::sleep(Duration::from_millis(ms.parse().unwrap())),
            ["linger"] => {
                ch.close();
                std::thread::sleep(Duration::from_secs(60));
            }
            ["shell"] => {
                let shell = shell::Client::new(ch.clone());
                for number in 0..50 {
                    let allow = Choice::Allow { spaces: vec![] };
                    let answers = [
                        shell.prompt().map(drop),
                        shell.answer(number, allow).map(drop),
                        shell.set_visible(number, false),
                        shell.revoke(number),
                        shell.start(number).map(drop),
                        shell.stop(number),
                    ];
                    let refused = answers.iter().all(Result::is_err);
                    assert!(refused, "{number}: {answers:?}");
                }
                println!("no shell");
            }
            ["hold"] => {
                let grant = events.iter().find_map(|(event, _)| revoked(event));
                assert_eq!(grant, None, "expected the end of the channel");
            }
            _ => panic!("unknown command {command:?}"),
        }
    }
    driver.shutdown();
}

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    match args.as_slice() {
        [flag, commands @ ..] if flag == "--script" => run_script(commands),
        [flag, db] if flag == "--request-denied" => run_request_denied(db),
        [flag, db] if flag == "--db-roundtrip" => run_db_roundtrip(db, false),
        [flag, db] if flag == "--db-while-broker-idle" => run_db_roundtrip(db, true),
        [flag] if flag == "--flood-syscalls" => run_flood_syscalls(),
        [flag, count, delay] if flag == "--honest-latency" => {
            let n = count.parse().expect("count");
            let d = delay.parse().expect("delay_ms");
            run_honest_latency(n, d);
        }
        // The UI service starts apps without arguments.
        [] => run_script(&["hold".to_owned()]),
        [flag] if flag == "--idle" => run_idle(),
        // Never connects to the broker.
        [flag] if flag == "--spin" => spin(),
        [flag, on] if flag == "--wait-for-memory" => run_wait_for_memory(on),
        [flag] if flag == "--bench-noop" => run_bench_noop(),
        [flag, db] if flag == "--bench-first-query" => run_bench_first_query(db),
        [flag, iters] if flag == "--bench-cpu-ipc" => {
            run_bench_cpu_ipc(iters.parse().expect("iters"));
        }
        [flag] if flag == "--bench-refused-1000" => run_bench_refused_1000(),
        _ => {
            eprintln!("frt-b1-app: invalid arguments: {args:?}");
            process::exit(2);
        }
    }
}
