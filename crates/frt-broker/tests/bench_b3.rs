//! Release measurements of step B3 (`plans/broker_b3_plan.md`, section 12). Numbers 6 and 7 of the
//! plan are `h3_revoking_while_unpacking` and `h2_state_and_h5_start` in `bench_b2.rs`.
//!
//! Run on an idle computer, one after another:
//! ```sh
//! export CARGO_TARGET_DIR=/var/tmp/frt/target
//! cargo build --locked --release -p frt-launch -p frt-escape -p frt-broker
//! cargo test --locked --release -p frt-broker --test bench_b3 -- --ignored --nocapture --test-threads=1
//! ```
#![cfg(all(target_os = "linux", target_arch = "x86_64"))]

mod common;

use common::{bench::*, *};
use frt_broker::{Broker, Choices, Times, life::AppPhase, life::Phase, state::StepHook};
use frt_package::format_hex_32;
use frt_sandbox::Scope;
use std::{
    collections::BTreeMap,
    fs,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

/// `DEFINE` with the right to add rows.
fn writing() -> String {
    DEFINE.replace("needs = [", "needs = [\"insert tasks(space, id, title)\", ")
}

/// An app with a database of its own and space 7, which it may write.
fn writer(home: &Home, b: &Broker, name: &str) -> (u64, [u8; 32]) {
    let app = install(b, home.pack(name, 1, &writing(), QUERY));
    let grants = b.state().unwrap().grants;
    let grant = grants.into_iter().find(|g| g.holder == app).unwrap();
    let frt_broker::proto::GrantObject::Database(db) = grant.object;
    b.create_space_numbered(db, 7).unwrap();
    b.set_role(db, 7, Some(2)).unwrap();
    (app, db)
}

fn open_with(home: &Home, times: Times, hook: Option<StepHook>) -> Broker {
    Broker::open_with(&home.0, Home::paths(), times, hook).unwrap()
}

fn running(b: &Broker, launch: u64) {
    until(|| b.app_phase(launch).unwrap() == Some(AppPhase::Running));
}

fn scope_of_app(b: &Broker, launch: u64) -> Scope {
    Scope::open(scope(b.app_pid(launch).unwrap())).unwrap()
}

/// Every time that an app has printed.
fn printed_times(out: &str) -> Vec<Duration> {
    let ns = out.lines().filter_map(|l| l.strip_prefix("time "));
    ns.map(|ns| Duration::from_nanos(ns.parse().unwrap()))
        .collect()
}

/// Print whether a limit of the plan holds.
fn gate(label: &str, measured: Duration, limit_ms: u64) {
    let holds = measured <= Duration::from_millis(limit_ms);
    let verdict = if holds { "holds" } else { "EXCEEDED" };
    println!(
        "  LIMIT {label}: {:.2} of {limit_ms} ms, {verdict}",
        ms(measured)
    );
}

fn median(samples: &[Duration]) -> Duration {
    let mut s = samples.to_vec();
    s.sort_unstable();
    s[s.len() / 2]
}

/// The threads of processes, by the name of the case that they belong to.
#[derive(Default)]
struct Watched(Vec<(String, u32)>);

impl Watched {
    /// All processes in the scope of this one, also those of the sandbox.
    fn scope_of(&mut self, label: &str, pid: u32) {
        let procs = fs::read_to_string(scope(pid).join("cgroup.procs")).unwrap();
        let procs = procs
            .lines()
            .map(|p| (label.to_owned(), p.parse().unwrap()));
        self.0.extend(procs);
    }
    fn look(&self) -> BTreeMap<u32, (String, u64, u64)> {
        let mut all = BTreeMap::new();
        for (label, pid) in &self.0 {
            let mut some = BTreeMap::new();
            threads(*pid, &mut some);
            for (tid, (name, cpu, switches)) in some {
                all.insert(tid, (format!("{label}: {name}"), cpu, switches));
            }
        }
        // This thread and the one that runs the tests are not part of a broker.
        all.remove(&(unsafe { libc::gettid() } as u32));
        all.remove(&std::process::id());
        all
    }
}

/// Numbers 1 and 8 of the plan. Three brokers share the same minute, because nothing at all may
/// happen in any of them:
/// - 20 hidden apps on 5 databases, half of them busy loops that ignore `Suspend`,
/// - an app that needs no database, so that no store runs,
/// - an app whose database cannot be opened, after it has asked for it in vain.
#[test]
#[ignore = "release measurement"]
fn h1_hidden_and_h8_idle() {
    let mut watched = Watched(vec![("broker".to_owned(), std::process::id())]);

    let home = Home::on_disk("bench-hidden");
    home.with_app();
    let hidden = home.open();
    populate(&hidden, &home, 20, 5);
    let launches: Vec<_> = (1..=20)
        .map(|app| match app % 2 {
            0 => script(&hidden, app, &["saving never", "open tasks", "spin"]),
            _ => script(&hidden, app, &["open tasks", "hold"]),
        })
        .collect();
    until(|| hidden.open_channel_count() == 20);
    let scopes: Vec<_> = launches
        .iter()
        .map(|&launch| scope_of_app(&hidden, launch))
        .collect();
    let used = |scope: &Scope| {
        let stat = fs::read_to_string(scope.path().join("cpu.stat")).unwrap();
        let used = stat.lines().next().unwrap().strip_prefix("usage_usec ");
        used.unwrap().parse::<u64>().unwrap()
    };
    let before: Vec<_> = scopes.iter().map(used).collect();
    thread::sleep(Duration::from_millis(500));
    // Otherwise the busy ones prove nothing.
    let busy = (scopes.iter().zip(&before)).filter(|(s, before)| used(s) - *before > 50_000);
    assert_eq!(busy.count(), 10);
    for &launch in &launches {
        hidden.set_visible(launch, false).unwrap();
    }
    let all_frozen = || {
        let frozen = |s: &Scope| s.is_frozen().unwrap() == Some(true);
        scopes.iter().all(frozen)
    };
    until(all_frozen);
    let state = hidden.state().unwrap();
    assert_eq!(state.databases.len(), 5);
    for &launch in &launches {
        watched.scope_of("hidden app", hidden.app_pid(launch).unwrap());
    }
    for db in &state.databases {
        let store = hidden.store_pid(&format_hex_32(&db.id)).unwrap();
        watched.scope_of("store", store);
    }

    let none = Home::on_disk("bench-no-store");
    none.with_app();
    populate(&none.open(), &none, 4, 2);
    let no_store = none.open();
    let launch = script(&no_store, 1, &["hold"]);
    running(&no_store, launch);
    watched.scope_of("app without a store", no_store.app_pid(launch).unwrap());

    let bad = Home::on_disk("bench-damaged");
    bad.with_app();
    populate(&bad.open(), &bad, 1, 1);
    let damaged = bad.open();
    let db = damaged.state().unwrap().databases[0].id;
    for entry in fs::read_dir(bad.0.join("databases").join(format_hex_32(&db))).unwrap() {
        let path = entry.unwrap().path();
        if path.is_file() && !path.ends_with("schema.sql") {
            let len = fs::metadata(&path).unwrap().len() as usize;
            fs::write(&path, vec![0x5a; len]).unwrap();
        }
    }
    // The second request waits for the first pause, and the next pause is over before the minute.
    let ask = ["unavailable tasks", "unavailable tasks", "hold"];
    let asked = script(&damaged, 1, &ask);
    let failed = || {
        let status = damaged.store_status(db).unwrap();
        (status.phase, status.failures)
    };
    until(|| failed() == (Phase::Stopped, 2));
    watched.scope_of("app of a damaged database", damaged.app_pid(asked).unwrap());

    // Stores clean up 10 s after the last change.
    thread::sleep(Duration::from_secs(15));
    let store_runs = |b: &Broker, home: &Home| {
        let dbs = home.0.join("databases");
        let names = fs::read_dir(dbs).unwrap().map(|e| e.unwrap().file_name());
        names
            .filter(|n| b.store_pid(n.to_str().unwrap()).is_some())
            .count()
    };
    // The broker with hidden apps watches this for the whole computer.
    let waited = || {
        let text = fs::read_to_string("/proc/pressure/memory").unwrap();
        let total = text.split_once("total=").unwrap().1;
        total.lines().next().unwrap().parse::<u64>().unwrap()
    };
    let waited_before = waited();
    let before = (watched.look(), scopes.iter().map(used).collect::<Vec<_>>());
    thread::sleep(Duration::from_secs(60));
    let after = (watched.look(), scopes.iter().map(used).collect::<Vec<_>>());

    println!(
        "== 60 s: 20 hidden apps on 5 databases, a broker without a store, one with a damaged \
         database. {} processes, {} threads",
        watched.0.len(),
        before.0.len()
    );
    let mut woke = 0;
    for (tid, (name, cpu, switches)) in &after.0 {
        let (_, cpu0, switches0) = &before.0[tid];
        woke += switches - switches0;
        if (cpu, switches) != (cpu0, switches0) {
            println!(
                "  {name}: {} switches, {} ns",
                switches - switches0,
                cpu - cpu0
            );
        }
    }
    println!("  {woke} wakeups");
    println!(
        "  some process on the computer waited for memory for {} us",
        waited() - waited_before
    );
    assert!(all_frozen());
    assert_eq!(store_runs(&hidden, &home), 5);
    assert_eq!(store_runs(&no_store, &none), 0);
    assert_eq!(store_runs(&damaged, &bad), 0);
    assert_eq!(failed(), (Phase::Stopped, 2));
    assert!(before == after, "something ran");
}

#[test]
#[ignore = "release measurement"]
fn h2_freezing_and_showing() {
    let home = Home::on_disk("bench-freeze");
    home.with_app();
    let b = home.open();
    let (app, _) = writer(&home, &b, "Tasks");
    let reader = [
        &["open tasks"][..],
        &["events 2", "rows 0 0 7", "time"].repeat(100),
    ]
    .concat();
    let cases = [
        ("answers at once", &reader[..]),
        ("never answers", &["saving never", "hold"][..]),
        ("never answers and computes", &["saving never", "spin"]),
    ];
    println!("== hiding and showing");
    for (label, commands) in cases {
        let reads = label == "answers at once";
        let launch = script(&b, app, commands);
        running(&b, launch);
        if reads {
            until(|| b.open_channel_count() == 1);
        }
        thread::sleep(Duration::from_millis(100));
        let scope = scope_of_app(&b, launch);
        let (mut frozen, mut shown) = (vec![], vec![]);
        for _ in 0..100 {
            let start = Instant::now();
            b.set_visible(launch, false).unwrap();
            while scope.is_frozen().unwrap() != Some(true) {
                assert!(start.elapsed() < Duration::from_secs(5), "not frozen");
                thread::sleep(Duration::from_micros(50));
            }
            frozen.push(start.elapsed());
            thread::sleep(Duration::from_millis(10));
            shown.push(monotonic());
            b.set_visible(launch, true).unwrap();
            // Enough for the query, so that the next `Suspend` finds an app that waits.
            thread::sleep(Duration::from_millis(30));
        }
        report(&format!("  hidden until frozen, {label}"), &frozen);
        if reads {
            let answered = printed_times(&success(&b, launch));
            assert_eq!(answered.len(), shown.len());
            for (i, answer) in answered.iter().enumerate() {
                assert!(shown.get(i + 1).is_none_or(|next| answer < next));
            }
            let took: Vec<_> = answered.iter().zip(&shown).map(|(a, s)| *a - *s).collect();
            report("  shown until the first answer of the store", &took);
            gate("shown, median", median(&took), 16);
        } else {
            gate(
                "still runs after hiding, longest",
                *frozen.iter().max().unwrap(),
                120,
            );
            b.close_app(launch).unwrap();
        }
    }
}

#[test]
#[ignore = "release measurement"]
fn h3_first_request() {
    let home = Home::on_disk("bench-first");
    home.with_app();
    let steps: Arc<Mutex<Vec<(&'static str, Duration)>>> = Arc::default();
    let hook: StepHook = {
        let steps = steps.clone();
        Arc::new(move |name| steps.lock().unwrap().push((name, monotonic())))
    };
    let mut times = Times::default();
    times.stores.idle = Duration::from_millis(100);
    let b = open_with(&home, times, Some(hook));
    let (app, db) = writer(&home, &b, "Tasks");
    success(&b, script(&b, app, &["save tasks tasks 7 1 1000"]));

    let names = [
        "store starting",
        "store started",
        "store opened",
        "store reconciled",
    ];
    let labels = [
        "until the start begins",
        "sandbox",
        "opening",
        "reconciling",
        "channel, with its handshake",
        "first query",
    ];
    let mut spans = vec![vec![]; labels.len()];
    let mut whole = vec![];
    for _ in 0..40 {
        until(|| b.store_status(db).unwrap().phase == Phase::Stopped);
        steps.lock().unwrap().clear();
        // Space 8 has no rows, so printing them does not count.
        let commands = ["time", "open tasks", "time", "rows 0 0 8", "time"];
        let out = success(&b, script(&b, app, &commands));
        let [asked, granted, answered] = printed_times(&out)[..] else {
            panic!("{out}")
        };
        let steps = steps.lock().unwrap().clone();
        let at = names.map(|name| steps.iter().find(|s| s.0 == name).expect(name).1);
        let moments = [&[asked][..], &at, &[granted, answered]].concat();
        for (span, pair) in spans.iter_mut().zip(moments.windows(2)) {
            span.push(pair[1].checked_sub(pair[0]).expect("order of the steps"));
        }
        whole.push(answered - asked);
    }
    println!("== first request with a stopped store of 1,000 rows");
    report("  request until the first answer of the store", &whole);
    for (label, span) in labels.iter().zip(&spans) {
        report(&format!("    {label}"), span);
    }
    gate("first request, median", median(&whole), 150);
}

/// Like `until`, but a disk that stalls for some seconds is only a slow result.
fn patiently(mut f: impl FnMut() -> bool) {
    let start = Instant::now();
    while !f() {
        assert!(start.elapsed() < Duration::from_secs(60), "timed out");
        thread::sleep(Duration::from_millis(5));
    }
}

/// Kill the program of the store of `db` as soon as its app has a channel, and return when.
fn kill_store(b: &Broker, db: [u8; 32]) -> Duration {
    let pid = b.store_pid(&format_hex_32(&db)).unwrap();
    let inside = innermost(pid);
    let now = monotonic();
    assert_eq!(unsafe { libc::kill(inside, libc::SIGKILL) }, 0);
    patiently(|| {
        b.store_pid(&format_hex_32(&db))
            .is_some_and(|new| new != pid)
    });
    now
}

/// Every new store is healthy at once, so that each death is the first one, without a pause.
fn no_pauses() -> Times {
    let mut times = Times::default();
    times.stores.healthy = Duration::ZERO;
    times
}

#[test]
#[ignore = "release measurement"]
fn h4_saving_again() {
    let home = Home::on_disk("bench-kill");
    home.with_app();
    let b = open_with(&home, no_pauses(), None);
    let (app, db) = writer(&home, &b, "Tasks");
    let launch = script(&b, app, &["save tasks tasks 7 1 100000000"]);
    let mut kills = vec![];
    for i in 0..40 {
        patiently(|| b.open_channel_count() == 1);
        // At different moments of its work.
        thread::sleep(Duration::from_millis(150 + i * 7 % 40));
        kills.push(kill_store(&b, db));
    }
    patiently(|| b.open_channel_count() == 1);
    thread::sleep(Duration::from_secs(1));
    b.close_app(launch).unwrap();
    let (out, err) = b.take_app_output(launch);
    let saved = printed_times(&out);
    assert_eq!(saved.len(), kills.len(), "{err}");
    for (i, saved) in saved.iter().enumerate() {
        assert!(kills.get(i + 1).is_none_or(|next| saved < next));
    }
    let took: Vec<_> = saved.iter().zip(&kills).map(|(s, k)| *s - *k).collect();
    println!("== a store killed while its app saves");
    report("  killed until the app has saved again", &took);
    gate("saved again, median", median(&took), 300);
}

/// What happens while the honest app asks.
#[derive(Clone, Copy)]
struct Load {
    switch: bool,
    busy: bool,
    kill: bool,
    unpack: bool,
}

const NONE: Load = Load {
    switch: false,
    busy: false,
    kill: false,
    unpack: false,
};
const ALL: Load = Load {
    switch: true,
    busy: false,
    kill: true,
    unpack: true,
};

#[test]
#[ignore = "release measurement"]
fn h5_honest_app() {
    let switch = Load {
        switch: true,
        ..NONE
    };
    let kill = Load { kill: true, ..NONE };
    let unpack = Load {
        unpack: true,
        ..NONE
    };
    honest_app(&[
        ("nothing else", NONE, 5),
        ("20 apps switched", switch, 5),
        ("a store killed", kill, 5),
        ("100 MB unpacked", unpack, 5),
    ]);
}

#[test]
#[ignore = "release measurement"]
fn h5_honest_app_under_all_loads() {
    let busy = Load { busy: true, ..ALL };
    honest_app(&[
        ("all three", ALL, 15),
        ("all three, 10 of the 20 compute", busy, 5),
    ]);
}

/// Each case with its load and its seconds.
fn honest_app(cases: &[(&str, Load, u64)]) {
    let home = Home::on_disk("bench-honest3");
    home.with_app();
    let b = open_with(&home, no_pauses(), None);
    // `pack` always writes to the same file.
    let package = home.0.join("large");
    fs::rename(large(&home, "Large", 100), &package).unwrap();
    // Hiding every fourth one changes only its weight.
    let others: Vec<_> = (0..20)
        .map(|i| {
            let background = i % 4 == 0;
            let rights = if background {
                "[rights]\noptional = [\"background\"]\n"
            } else {
                ""
            };
            let offer = b.offer(home.pack(&format!("Other{i}"), 1, rights, ""));
            let choices = Choices {
                allow_background: background,
                ..Choices::default()
            };
            b.accept(offer.unwrap(), choices).unwrap()
        })
        .collect();
    println!("== answers of the broker to an honest app");
    for (n, &(label, load, seconds)) in cases.iter().enumerate() {
        let launches: Vec<_> = (others.iter().enumerate())
            .filter(|_| load.switch)
            .map(|(i, &app)| match (i % 2, load.busy) {
                (0, _) => script(&b, app, &["hold"]),
                (_, false) => script(&b, app, &["saving never", "hold"]),
                (_, true) => script(&b, app, &["saving never", "spin"]),
            })
            .collect();
        launches.iter().for_each(|&launch| running(&b, launch));
        // A database of its own, because opening takes longer the more has been saved.
        let (saving, db) = writer(&home, &b, &format!("Saving{n}"));
        let writes = load.kill.then(|| {
            let launch = script(&b, saving, &["save tasks tasks 7 1 100000000"]);
            until(|| b.open_channel_count() == 1);
            launch
        });
        let app = install(&b, home.pack(&format!("Honest{n}"), 1, DEFINE, QUERY));
        let honest = script(&b, app, &["latency"]);
        running(&b, honest);

        let stop = AtomicBool::new(false);
        let go_on = || !stop.load(Ordering::Relaxed);
        let (switched, killed, unpacked) = thread::scope(|s| {
            let switching = s.spawn(|| {
                let mut count = 0;
                while load.switch && go_on() {
                    // Long enough for the ones that never answer.
                    for (visible, wait) in [(false, 130), (true, 70)] {
                        for &launch in &launches {
                            b.set_visible(launch, visible).unwrap();
                            count += 1;
                        }
                        thread::sleep(Duration::from_millis(wait));
                    }
                }
                count
            });
            let killing = s.spawn(|| {
                let mut took = vec![];
                while load.kill && go_on() {
                    patiently(|| b.open_channel_count() == 1);
                    thread::sleep(Duration::from_millis(50));
                    let start = Instant::now();
                    kill_store(&b, db);
                    patiently(|| b.open_channel_count() == 1);
                    took.push(start.elapsed());
                }
                took
            });
            let unpacking = s.spawn(|| {
                let mut took = vec![];
                while load.unpack && go_on() {
                    let start = Instant::now();
                    b.offer(&package).unwrap().decline().unwrap();
                    took.push(start.elapsed());
                    thread::sleep(Duration::from_millis(300));
                }
                took
            });
            thread::sleep(Duration::from_secs(seconds));
            stop.store(true, Ordering::Relaxed);
            (
                switching.join().unwrap(),
                killing.join().unwrap(),
                unpacking.join().unwrap(),
            )
        });
        let grants = b.state().unwrap().grants;
        let grant = grants.iter().find(|g| g.holder == app).unwrap().id;
        b.revoke(grant).unwrap();
        println!("  {label}, {seconds} s, {switched} switches");
        let out = success(&b, honest);
        print!("    {out}");
        let max = out.split_once("max_us=").unwrap().1;
        let max = max.split_whitespace().next().unwrap().parse().unwrap();
        gate("longest answer", Duration::from_micros(max), 5);
        for (label, took) in [("killed until open again", killed), ("offer", unpacked)] {
            if !took.is_empty() {
                report(&format!("    {label}"), &took);
            }
        }
        for launch in launches.into_iter().chain(writes) {
            b.close_app(launch).unwrap();
        }
        until(|| b.open_channel_count() == 0);
    }
}
