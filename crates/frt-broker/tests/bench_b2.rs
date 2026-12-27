//! Release measurements of step B2 (`plans/broker_b2_plan.md`, section 12).
//!
//! Run on an idle computer, one after another:
//! ```sh
//! export CARGO_TARGET_DIR=/var/tmp/frt/target
//! cargo build --locked --release -p frt-launch -p frt-escape -p frt-broker
//! cargo test --locked --release -p frt-broker --test bench_b2 -- --ignored --nocapture --test-threads=1
//! ```
#![cfg(all(target_os = "linux", target_arch = "x86_64"))]

mod common;

use common::*;
use frt_broker::{
    Broker, Choices, Times,
    grants::now_unix_secs,
    proto::GrantUntil,
    state::{StateStore, StepHook},
};
use frt_package::{self as pkg, SigningKey, format_hex_32, format_publisher_key};
use std::{
    collections::BTreeMap,
    fs::{self, File},
    os::fd::AsRawFd,
    path::Path,
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant},
};

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1e3
}

fn report(label: &str, samples: &[Duration]) {
    let mut s = samples.to_vec();
    s.sort_unstable();
    println!(
        "{label:<52} n={:<3} min={:>8.2} median={:>8.2} max={:>8.2} ms",
        s.len(),
        ms(s[0]),
        ms(s[s.len() / 2]),
        ms(s[s.len() - 1])
    );
}

/// The steps of package management with their times.
#[derive(Clone, Default)]
struct Steps(Arc<Mutex<Vec<(&'static str, Instant)>>>);

impl Steps {
    fn open(&self, home: &Home) -> Broker {
        let steps = self.0.clone();
        let hook: StepHook =
            Arc::new(move |name| steps.lock().unwrap().push((name, Instant::now())));
        Broker::open_with(&home.0, Home::paths(), Times::default(), Some(hook)).unwrap()
    }
    fn take(&self) -> Vec<(&'static str, Instant)> {
        std::mem::take(&mut self.0.lock().unwrap())
    }
}

/// How long each step took, in the order in which they happen. Every run has the same steps.
#[derive(Default)]
struct Spans(Vec<(String, Vec<Duration>)>);

impl Spans {
    fn add(&mut self, start: Instant, steps: &[(&'static str, Instant)], end: Instant) {
        let mut last = start;
        let steps = steps.iter().copied().chain([("returned", end)]);
        for (i, (name, at)) in steps.enumerate() {
            if self.0.len() == i {
                self.0.push((name.to_owned(), vec![]));
            }
            assert_eq!(self.0[i].0, name);
            self.0[i].1.push(at - last);
            last = at;
        }
    }
    fn report(&self) {
        for (name, samples) in &self.0 {
            report(&format!("    until: {name}"), samples);
        }
    }
}

/// Bytes that no disk can compress.
fn noise(len: usize, seed: u64) -> Vec<u8> {
    let mut out = vec![0; len];
    blake3::Hasher::new()
        .update(&seed.to_le_bytes())
        .finalize_xof()
        .fill(&mut out);
    out
}

fn sync(path: &Path) -> File {
    let file = File::open(path).unwrap();
    file.sync_all().unwrap();
    file
}

/// A package with this many MB in one file.
fn large(home: &Home, name: &str, mb: usize) -> std::path::PathBuf {
    let assets = [("assets/model".to_owned(), noise(mb * 1_000_000, 1))];
    let path = home.with_assets(name, 1, DEFINE, QUERY, SCHEMA, 12, &assets);
    sync(&path);
    path
}

fn installing(label: &str, package: &Path) {
    let bytes = fs::read(package).unwrap();
    let mut plain = vec![];
    let mut verify = vec![];
    let mut cold = vec![];
    let mut write = vec![];
    let mut fsync = vec![];
    let mut unpack = vec![];
    let mut offers = (vec![], Spans::default());
    let mut accepts = (vec![], Spans::default());
    for _ in 0..10 {
        let home = Home::on_disk("bench-install");
        // What the disk needs for the same bytes, in the same minute.
        let copy = home.0.join("plain");
        let start = Instant::now();
        fs::write(&copy, &bytes).unwrap();
        sync(&copy);
        plain.push(start.elapsed());
        fs::remove_file(copy).unwrap();

        let start = Instant::now();
        pkg::verify_file(package).unwrap();
        verify.push(start.elapsed());

        let start = Instant::now();
        let stage = pkg::unpack_file(package, &home.0.join("apps")).unwrap();
        unpack.push(start.elapsed());
        write.push(stage.timings().verify_and_write + stage.timings().chmod_files);
        fsync.push(stage.timings().sync);
        stage.decline().unwrap();

        // Again without the package in the page cache.
        let file = sync(package);
        let rc = unsafe { libc::posix_fadvise(file.as_raw_fd(), 0, 0, libc::POSIX_FADV_DONTNEED) };
        assert_eq!(rc, 0);
        let start = Instant::now();
        let stage = pkg::unpack_file(package, &home.0.join("apps")).unwrap();
        cold.push(start.elapsed());
        stage.decline().unwrap();

        let steps = Steps::default();
        let b = steps.open(&home);
        steps.take();
        let start = Instant::now();
        let offer = b.offer(package).unwrap();
        let end = Instant::now();
        offers.0.push(end - start);
        offers.1.add(start, &steps.take(), end);
        let start = Instant::now();
        b.accept(offer, Choices::default()).unwrap();
        let end = Instant::now();
        accepts.0.push(end - start);
        accepts.1.add(start, &steps.take(), end);
    }
    println!("== installing {label}");
    report("  plain write and sync of the package, to compare", &plain);
    report("  verify only", &verify);
    report("  verify and unpack", &unpack);
    report("    verify and write", &write);
    report("    sync", &fsync);
    report("  verify and unpack, package not in the cache", &cold);
    report("  offer", &offers.0);
    offers.1.report();
    report("  accept, with a new database", &accepts.0);
    accepts.1.report();
}

#[test]
#[ignore = "release measurement"]
fn h1_installing() {
    let source = Home::on_disk("bench-source");
    for mb in [1, 10, 100] {
        installing(
            &format!("{mb} MB in one file"),
            &large(&source, "Large", mb),
        );
    }
    let assets: Vec<_> = (0..2_000)
        .map(|i| (format!("assets/{}/{i}", i % 20), noise(4_096, i)))
        .collect();
    let many = source.with_assets("Many", 1, DEFINE, QUERY, SCHEMA, 12, &assets);
    sync(&many);
    installing("2,000 files of 4 KiB", &many);
}

/// `uses()` for the database of another app of the same publisher.
fn uses_app(app: &str) -> String {
    let key = SigningKey::from_bytes(&[12; 32]);
    let publisher = format_publisher_key(&key.verifying_key().to_bytes());
    format!(
        "[database.tasks]\nuses = \"{publisher}/{app}/tasks\"\nneeds = [\"read tasks(space, id) where not archived\"]\n"
    )
}

/// Install apps. The first ones define the databases and the others share them.
fn populate(b: &Broker, home: &Home, apps: usize, databases: usize) {
    for i in 0..apps {
        let dbs = if i < databases {
            DEFINE.to_owned()
        } else {
            uses_app(&format!("App{}", i % databases))
        };
        install(b, home.pack(&format!("App{i}"), 1, &dbs, QUERY));
    }
}

fn monotonic() -> Duration {
    let mut ts: libc::timespec = unsafe { std::mem::zeroed() };
    assert_eq!(
        unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) },
        0
    );
    Duration::new(ts.tv_sec as u64, ts.tv_nsec as u32)
}

/// The time that an app printed with `time`.
fn printed_time(out: &str) -> Duration {
    let ns = out.split_once("time ").unwrap().1.trim();
    Duration::from_nanos(ns.parse().unwrap())
}

#[test]
#[ignore = "release measurement"]
fn h2_state_and_h5_start() {
    let home = Home::on_disk("bench-start");
    home.with_app();
    populate(&home.open(), &home, 50, 5);

    let mut opened = vec![];
    let mut answered = vec![];
    for _ in 0..10 {
        let start = monotonic();
        let b = home.open();
        opened.push(monotonic() - start);
        let app = script(&b, 50, &["open tasks", "time"]);
        answered.push(printed_time(&success(&b, app)) - start);
    }
    println!("== start with 50 apps and 5 databases");
    report("  Broker::open", &opened);
    report("  first request answered", &answered);

    let (mut disk, mut state) = StateStore::open(&home.0).unwrap();
    let writes: Vec<_> = (0..100)
        .map(|_| {
            let start = Instant::now();
            disk.save(&mut state).unwrap();
            start.elapsed()
        })
        .collect();
    let bytes = fs::metadata(home.0.join("broker/state")).unwrap().len();
    println!("== state write, {bytes} bytes");
    report("  save", &writes);
}

/// From `revoke` until the apps have seen the end of their last channel.
#[test]
#[ignore = "release measurement"]
fn h3_revoking() {
    let watch = ["event", "closed", "time"];
    let own = [&["open tasks", "open tasks", "open tasks"][..], &watch].concat();
    let passed = [&["open reports", "open reports"][..], &watch].concat();
    for passed_on in [false, true] {
        let home = Home::on_disk("bench-revoke");
        home.with_app();
        let steps = Steps::default();
        let mut b = steps.open(&home);
        let mut ended = vec![];
        let mut returned = (vec![], Spans::default());
        for _ in 0..40 {
            // A removed app gets its old number and a new grant.
            assert_eq!(install(&b, home.pack("Tasks", 1, DEFINE, QUERY)), 1);
            let parent = b.state().unwrap().grants[0].id;
            if passed_on {
                assert_eq!(install(&b, home.pack("Reports", 1, "", "")), 2);
                drop(b);
                home.pass_on(parent, 2, "reports");
                b = steps.open(&home);
            }
            let mut apps = vec![script(&b, 1, &own)];
            if passed_on {
                apps.push(script(&b, 2, &passed));
            }
            until(|| b.open_channel_count() == if passed_on { 5 } else { 3 });
            thread::sleep(Duration::from_millis(50));
            steps.take();
            let start = (monotonic(), Instant::now());
            let outcome = b.revoke(parent).unwrap();
            let end = Instant::now();
            assert_eq!(outcome.revoked_grants.len(), apps.len());
            returned.0.push(end - start.1);
            returned.1.add(start.1, &steps.take(), end);
            let last = apps.iter().map(|&a| printed_time(&success(&b, a))).max();
            ended.push(last.unwrap() - start.0);
            b.remove_app(1).unwrap();
            if passed_on {
                b.remove_app(2).unwrap();
            }
        }
        println!("== revoking a grant, passed on to another app: {passed_on}");
        report("  last channel ended", &ended);
        report("  revoke returned", &returned.0);
        returned.1.report();
    }
}

/// Unpacking and removing rights share the disk, but no thread.
#[test]
#[ignore = "release measurement"]
fn h3_revoking_while_unpacking() {
    let home = Home::on_disk("bench-wait");
    home.with_app();
    // `pack` always writes to the same file.
    let package = home.0.join("large");
    fs::rename(large(&home, "Large", 100), &package).unwrap();
    let b = home.open();
    let (mut denied, mut ended, mut offered) = (vec![], vec![], vec![]);
    for _ in 0..10 {
        let app = install(&b, home.pack("Tasks", 1, DEFINE, QUERY));
        let state = b.state().unwrap();
        let (grant, db) = (state.grants[0].id, state.databases[0].id);
        let launch = script(&b, app, &["open tasks", "event", "closed", "time"]);
        until(|| b.open_channel_count() == 1);
        thread::scope(|s| {
            let offer = s.spawn(|| {
                let start = Instant::now();
                let offer = b.offer(&package).unwrap();
                offered.push(start.elapsed());
                offer.decline().unwrap();
            });
            thread::sleep(Duration::from_millis(20));
            let start = (monotonic(), Instant::now());
            let revoked = s.spawn(|| b.revoke(grant).unwrap());
            while b.has_active_grant(app, db) {
                thread::yield_now();
            }
            denied.push(start.1.elapsed());
            revoked.join().unwrap();
            offer.join().unwrap();
            ended.push(printed_time(&success(&b, launch)) - start.0);
        });
        b.remove_app(app).unwrap();
    }
    println!("== revoking 20 ms after the offer of 100 MB began");
    report("  new requests denied", &denied);
    report("  last channel ended", &ended);
    report("  offer", &offered);
}

/// Start an app that asks the broker all the time, until its grant is revoked.
fn asking<T>(b: &Broker, app: u64, busy: impl FnOnce() -> T) -> (T, String) {
    let launch = script(b, app, &["open tasks", "latency"]);
    until(|| b.open_channel_count() == 1);
    let done = busy();
    let grants = b.state().unwrap().grants;
    let grant = grants.iter().find(|g| g.holder == app).unwrap().id;
    b.revoke(grant).unwrap();
    (done, success(b, launch))
}

#[test]
#[ignore = "release measurement"]
fn h4_honest_app() {
    let home = Home::on_disk("bench-honest");
    home.with_app();
    let b = home.open();
    println!("== answers of the broker to an honest app");
    let app = install(&b, home.pack("Asking0", 1, DEFINE, QUERY));
    let ((), out) = asking(&b, app, || thread::sleep(Duration::from_secs(5)));
    print!("  nothing else to do:           {out}");

    let app = install(&b, home.pack("Asking1", 1, DEFINE, QUERY));
    let package = large(&home, "Large", 100);
    let (took, out) = asking(&b, app, || {
        let start = Instant::now();
        for _ in 0..5 {
            let large = install(&b, package.clone());
            b.remove_app(large).unwrap();
        }
        start.elapsed()
    });
    print!("  5 x 100 MB in {:>5.0} ms:       {out}", ms(took));

    let app = install(&b, home.pack("Asking2", 1, DEFINE, QUERY));
    for i in 0..100 {
        install(
            &b,
            home.pack(&format!("App{i}"), 1, &uses_app("Asking2"), QUERY),
        );
    }
    let grants = b.state().unwrap().grants;
    let others: Vec<_> = grants.iter().filter(|g| g.holder != app).collect();
    assert_eq!(others.len(), 100);
    let (took, out) = asking(&b, app, || {
        let start = Instant::now();
        for g in others {
            b.revoke(g.id).unwrap();
        }
        start.elapsed()
    });
    print!("  100 revocations in {:>5.0} ms:  {out}", ms(took));
}

/// Name, processor time in ns and context switches of every thread of a process.
fn threads(pid: u32, out: &mut BTreeMap<u32, (String, u64, u64)>) {
    for entry in fs::read_dir(format!("/proc/{pid}/task")).unwrap() {
        let dir = entry.unwrap().path();
        let read = |name| fs::read_to_string(dir.join(name)).unwrap();
        let cpu = read("schedstat")
            .split(' ')
            .next()
            .unwrap()
            .parse()
            .unwrap();
        let status = read("status");
        let switches = status.lines().filter(|l| l.contains("ctxt_switches"));
        let switches = switches.map(|l| l.rsplit('\t').next().unwrap().parse::<u64>().unwrap());
        let tid = dir.file_name().unwrap().to_str().unwrap().parse().unwrap();
        out.insert(tid, (read("comm").trim().to_owned(), cpu, switches.sum()));
    }
}

#[test]
#[ignore = "release measurement"]
fn h6_idle() {
    let home = Home::on_disk("bench-idle");
    home.with_app();
    {
        let b = home.open();
        populate(&b, &home, 4, 2);
        let offer = b
            .offer(home.pack("App4", 1, &uses_app("App0"), QUERY))
            .unwrap();
        let mut choices = offer.choices().clone();
        choices.databases.get_mut("tasks").unwrap().until =
            GrantUntil::Date(now_unix_secs() + 3_600);
        assert_eq!(b.accept(offer, choices).unwrap(), 5);
    }
    let b = home.open();
    let launch = script(&b, 5, &["open tasks", "hold"]);
    until(|| b.open_channel_count() == 1);
    // The other store runs without a channel, so its two minutes begin before the measurement.
    for db in b.state().unwrap().databases {
        b.store_apps(db.id).unwrap();
    }
    thread::sleep(Duration::from_secs(15));

    // The kernel's own view of the timer for the grant.
    let armed = fs::read_dir("/proc/self/fdinfo").unwrap().any(|e| {
        let info = fs::read_to_string(e.unwrap().path()).unwrap_or_default();
        let left = info.lines().find_map(|l| l.strip_prefix("it_value: ("));
        left.is_some_and(|l| {
            (3_000..=3_600).contains(&l.split(',').next().unwrap().parse().unwrap())
        })
    });
    assert!(armed, "no timer for the grant");

    let mut pids = vec![std::process::id()];
    let state = b.state().unwrap();
    let running = [b.app_pid(launch)].into_iter().chain(
        state
            .databases
            .iter()
            .map(|db| b.store_pid(&format_hex_32(&db.id))),
    );
    for pid in running {
        // Every process in the scope, also those of the sandbox.
        let group = fs::read_to_string(format!("/proc/{}/cgroup", pid.unwrap())).unwrap();
        let group = group.trim().strip_prefix("0::").unwrap();
        assert!(group.ends_with(".scope"), "{group}");
        let procs = fs::read_to_string(format!("/sys/fs/cgroup{group}/cgroup.procs")).unwrap();
        pids.extend(procs.lines().map(|p| p.parse::<u32>().unwrap()));
    }
    let snapshot = || {
        let mut all = BTreeMap::new();
        pids.iter().for_each(|&pid| threads(pid, &mut all));
        // This thread and the one that runs the tests are not part of the broker.
        all.remove(&(unsafe { libc::gettid() } as u32));
        all.remove(&std::process::id());
        all
    };
    let before = snapshot();
    thread::sleep(Duration::from_secs(60));
    let after = snapshot();
    println!(
        "== idle for 60 s: {} processes, {} threads",
        pids.len(),
        before.len()
    );
    let names: Vec<_> = before.values().map(|t| t.0.as_str()).collect();
    println!("  {}", names.join(" "));
    assert!(names.iter().filter(|n| n.starts_with("frt-")).count() >= 2);
    let mut woke = 0;
    for (tid, (name, cpu, switches)) in &after {
        let (_, cpu0, switches0) = &before[tid];
        woke += switches - switches0;
        if switches != switches0 || cpu != cpu0 {
            println!(
                "  {name}: {} switches, {} ns",
                switches - switches0,
                cpu - cpu0
            );
        }
    }
    assert_eq!(before.len(), after.len());
    println!("  {woke} wakeups");
    assert_eq!(woke, 0);
    assert_eq!(before, after);
}
