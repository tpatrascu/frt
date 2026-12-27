//! Sandboxed B1 test and benchmark app talking to `frt-broker` on FD 3 via `frt-ipc` and
//! directly to a sandboxed `frt-store` process over a granted channel.

#![cfg(all(target_os = "linux", target_arch = "x86_64"))]

use std::env;
use std::os::fd::{FromRawFd, OwnedFd};
use std::process;
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::time::{Duration, Instant};

use frt_ipc::handle::Handle;
use frt_ipc::{AppLoop, CallError, ChannelMode, Error as IpcError, Socket};

use frt_broker::proto::broker::{Client as BrokerClient, Event};
use frt_broker::proto::database::Client as DbClient;
use frt_broker::proto::{
    BrokerRequestDatabaseReply as RequestDatabaseReply, DatabaseQueryReply as QueryReply,
    DatabaseSubmitReply as SubmitReply, DbBatchStep, DbField, DbRowStep, DbValue,
};

fn connect_broker() -> (AppLoop, BrokerClient<frt_ipc::AppChannel>) {
    let fd = unsafe { OwnedFd::from_raw_fd(3) };
    let sock = Socket::from_owned_fd(fd, false).expect("wrap FD 3 failed");
    let app_loop = AppLoop::spawn(|| {}).expect("AppLoop::spawn failed");
    let ch = app_loop.add_channel(sock, 1, ChannelMode::AppToService);
    assert_eq!(ch.wait_handshake(), Ok(1), "broker handshake failed");
    (app_loop, BrokerClient::new(ch))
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
    let store_ch_fd = match reply {
        RequestDatabaseReply::Granted { channel } => channel,
        other => panic!("expected Granted for `{db_name}`, got {other:?}"),
    };

    if close_broker_first {
        // Prove the app keeps talking directly to the store even after closing/ignoring the broker.
        broker.into_inner().close();
    }

    let store_sock =
        Socket::from_owned_fd(store_ch_fd.into_owned_fd(), false).expect("wrap store FD failed");
    let store_ch = app_loop.add_channel(store_sock, 1, ChannelMode::AppToService);
    assert_eq!(store_ch.wait_handshake(), Ok(1), "store handshake failed");
    let db = DbClient::new(store_ch);

    // 1. Query all visible tasks (query 3): must see ONLY task 1 in space 7 (NOT archived task 2,
    //    NOT space-8 task 1, and ONLY 4 columns: space, id, title, done — NO price/archived!).
    let q_tasks = db.query(3, Vec::new()).expect("Query(tasks) IPC failed");
    let rows = match q_tasks {
        QueryReply::Rows(r) => r.rows,
        other => panic!("unexpected Query(tasks) reply: {other:?}"),
    };
    assert_eq!(
        rows.len(),
        1,
        "hidden archived/other-space tasks leaked! got {rows:?}"
    );
    assert_eq!(rows[0].values.len(), 4, "hidden columns leaked!");
    assert_eq!(rows[0].values[0], DbValue::UInt64(7));
    assert_eq!(rows[0].values[1], DbValue::UInt64(1));
    assert_eq!(rows[0].values[2], DbValue::Text("Visible task".into()));
    assert_eq!(rows[0].values[3], DbValue::Bool(false));

    // 2. Query all visible lists (query 2): must see ONLY list 1 in space 7 without `secret`!
    let q_lists = db.query(2, Vec::new()).expect("Query(lists) IPC failed");
    let list_rows = match q_lists {
        QueryReply::Rows(r) => r.rows,
        other => panic!("unexpected Query(lists) reply: {other:?}"),
    };
    assert_eq!(
        list_rows.len(),
        1,
        "hidden space-8 list leaked: {list_rows:?}"
    );
    assert_eq!(
        list_rows[0].values,
        vec![
            DbValue::UInt64(7),
            DbValue::UInt64(1),
            DbValue::Text("Home".into()),
        ]
    );

    // 3. Trying to write hidden column `price` must be rejected by `frt-store`.
    let bad_col = db
        .submit(
            42,
            1,
            vec![DbBatchStep::Row(DbRowStep {
                table: "tasks".into(),
                op: 1, // Update
                key: vec![DbValue::UInt64(7), DbValue::UInt64(1)],
                set: vec![DbField {
                    column: "price".into(),
                    value: DbValue::Int64(1),
                }],
            })],
        )
        .expect("Submit(bad col) IPC failed");
    assert!(
        matches!(bad_col, SubmitReply::Rejected { .. }),
        "updating hidden column `price` must be Rejected, got {bad_col:?}"
    );

    // 4. Trying to insert into hidden space 8 must be rejected by `frt-store`.
    let bad_space = db
        .submit(
            42,
            2,
            vec![DbBatchStep::Row(DbRowStep {
                table: "tasks".into(),
                op: 0, // Insert
                key: vec![DbValue::UInt64(8), DbValue::UInt64(99)],
                set: vec![DbField {
                    column: "title".into(),
                    value: DbValue::Text("Intrusion".into()),
                }],
            })],
        )
        .expect("Submit(bad space) IPC failed");
    assert!(
        matches!(bad_space, SubmitReply::Rejected { .. }),
        "writing hidden space 8 must be Rejected, got {bad_space:?}"
    );

    // 5. Trying to update hidden archived task (7, 2) must fail with Conflict (invisible to app).
    let bad_archived = db
        .submit(
            42,
            3,
            vec![DbBatchStep::Row(DbRowStep {
                table: "tasks".into(),
                op: 1, // Update
                key: vec![DbValue::UInt64(7), DbValue::UInt64(2)],
                set: vec![DbField {
                    column: "done".into(),
                    value: DbValue::Bool(true),
                }],
            })],
        )
        .expect("Submit(archived) IPC failed");
    assert!(
        matches!(bad_archived, SubmitReply::Conflict),
        "updating hidden archived row must return Conflict, got {bad_archived:?}"
    );

    // 6. Legitimate insert by key + update by registered SQL commit and are visible on re-query.
    let ins = db
        .submit(
            42,
            4,
            vec![DbBatchStep::Row(DbRowStep {
                table: "tasks".into(),
                op: 0, // Insert
                key: vec![DbValue::UInt64(7), DbValue::UInt64(10)],
                set: vec![
                    DbField {
                        column: "title".into(),
                        value: DbValue::Text("Created by sandboxed app".into()),
                    },
                    DbField {
                        column: "done".into(),
                        value: DbValue::Bool(false),
                    },
                ],
            })],
        )
        .expect("Submit(insert) IPC failed");
    assert!(
        matches!(ins, SubmitReply::Committed { .. }),
        "insert failed: {ins:?}"
    );

    let sql_upd = db
        .submit(
            42,
            5,
            vec![DbBatchStep::Sql {
                statement: 0,
                params: vec![DbValue::Bool(true), DbValue::UInt64(7), DbValue::UInt64(10)],
            }],
        )
        .expect("Submit(sql) IPC failed");
    assert!(
        matches!(sql_upd, SubmitReply::Committed { .. }),
        "sql update failed: {sql_upd:?}"
    );

    let q_after = db
        .query(0, vec![DbValue::UInt64(7)])
        .expect("Query(after) IPC failed");
    let after_rows = match q_after {
        QueryReply::Rows(r) => r.rows,
        other => panic!("unexpected Query(after) reply: {other:?}"),
    };
    assert_eq!(after_rows.len(), 2);
    assert_eq!(
        after_rows[1].values,
        vec![
            DbValue::UInt64(10),
            DbValue::Text("Created by sandboxed app".into()),
            DbValue::Bool(true),
        ]
    );

    db.into_inner().close();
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
    let store_ch_fd = match broker
        .request_database(db_name.to_owned())
        .expect("RequestDatabase failed")
    {
        RequestDatabaseReply::Granted { channel } => channel,
        other => panic!("{other:?}"),
    };
    let store_sock = Socket::from_owned_fd(store_ch_fd.into_owned_fd(), false).unwrap();
    let store_ch = app_loop.add_channel(store_sock, 1, ChannelMode::AppToService);
    assert_eq!(store_ch.wait_handshake(), Ok(1));
    let db = DbClient::new(store_ch);
    let reply = db.query(0, vec![DbValue::UInt64(7)]).expect("query failed");
    assert!(matches!(reply, QueryReply::Rows(_)));
    db.into_inner().close();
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

fn script_value(text: &str) -> DbValue {
    if let Ok(flag) = text.parse() {
        DbValue::Bool(flag)
    } else if let Ok(number) = text.parse() {
        DbValue::Int64(number)
    } else {
        DbValue::Text(text.replace('_', " "))
    }
}

/// Repeat the query until `done` accepts the reply. Other processes change the database meanwhile.
fn script_query(
    db: &DbClient<frt_ipc::AppChannel>,
    query: &str,
    params: &[&str],
    done: impl Fn(&QueryReply) -> bool,
) -> QueryReply {
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        let params = params
            .iter()
            .map(|p| DbValue::UInt64(p.parse().unwrap()))
            .collect();
        let reply = db.query(query.parse().unwrap(), params).unwrap();
        if done(&reply) {
            return reply;
        }
        assert!(Instant::now() < deadline, "last reply {reply:?}");
        std::thread::sleep(Duration::from_millis(5));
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
/// - `hold`: wait until the broker closes its channel
/// - `timeout NAME`: the request must get no answer in time
/// - `unavailable NAME`: the store must not start, although the app has the right
/// - `save NAME TABLE SPACE FIRST COUNT`: insert that many rows, each until it is committed. When the
///   channel ends, open the database again, send the same batch once more, and print the time when
///   it was committed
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
                let RequestDatabaseReply::Granted { channel } = reply else {
                    panic!("expected a grant for {name}")
                };
                let sock = Socket::from_owned_fd(channel.into_owned_fd(), false).unwrap();
                let db = driver.add_channel(sock, 1, ChannelMode::AppToService);
                assert_eq!(db.wait_handshake(), Ok(1));
                dbs.push(DbClient::new(db));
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
                    |r| matches!(r, QueryReply::Rows(r) if r.rows.len() == count),
                );
                println!("{reply:?}");
            }
            ["cut", query, params @ ..] => {
                script_query(dbs.last().unwrap(), query, params, |r| {
                    matches!(r, QueryReply::Revoked)
                });
                println!("cut {query}");
            }
            ["insert", table, space, id, fields @ ..] => {
                let key = [space, id].map(|k| DbValue::UInt64(k.parse().unwrap()));
                let row = DbRowStep {
                    table: (*table).to_owned(),
                    op: 0,
                    key: key.to_vec(),
                    set: fields
                        .iter()
                        .map(|f| f.split_once('=').unwrap())
                        .map(|(column, value)| DbField {
                            column: column.to_owned(),
                            value: script_value(value),
                        })
                        .collect(),
                };
                seq += 1;
                let db = dbs.last().unwrap();
                let reply = db
                    .submit(session, seq, vec![DbBatchStep::Row(row)])
                    .unwrap();
                assert!(matches!(reply, SubmitReply::Committed { .. }), "{reply:?}");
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
                    let ch = db.into_inner();
                    assert!(ch.recv_event().is_none());
                    assert!(DbClient::new(ch).query(0, vec![]).is_err());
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
            ["save", name, table, space, first, count] => {
                let first: u64 = first.parse().unwrap();
                let mut db = None;
                let (mut opened, mut committed) = (0, 1);
                for id in first..first + count.parse::<u64>().unwrap() {
                    seq += 1;
                    let row = DbRowStep {
                        table: (*table).to_owned(),
                        op: 0,
                        key: vec![DbValue::UInt64(space.parse().unwrap()), DbValue::UInt64(id)],
                        set: vec![DbField {
                            column: "title".into(),
                            value: DbValue::Text(format!("Row {id}")),
                        }],
                    };
                    loop {
                        let open = db.get_or_insert_with(|| {
                            opened += 1;
                            let reply = broker.request_database((*name).to_owned()).unwrap();
                            let RequestDatabaseReply::Granted { channel } = reply else {
                                panic!("{name}: {reply:?}")
                            };
                            let sock = Socket::from_owned_fd(channel.into_owned_fd(), false);
                            let ch =
                                driver.add_channel(sock.unwrap(), 1, ChannelMode::AppToService);
                            DbClient::new(ch)
                        });
                        // Only a lost channel leaves the result open. A second insert of the same
                        // row would be a conflict.
                        match open.submit(session, seq, vec![DbBatchStep::Row(row.clone())]) {
                            Ok(SubmitReply::Committed { .. }) => break,
                            Ok(reply) => panic!("row {id}: {reply:?}"),
                            Err(_) => db = None,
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
