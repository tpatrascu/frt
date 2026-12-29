//! Kill the broker at every step of package management and open everything again.
//!
//! A run without a crash counts the steps of each operation. For each step, a child process then
//! runs the operation on a fresh copy of the home and sends itself SIGKILL there. Nothing is cleaned
//! up. After opening the home again, the operation must have happened completely or not at all.
#![cfg(all(target_os = "linux", target_arch = "x86_64"))]

mod common;

use common::*;
use frt_broker::{
    Broker, Times, Update,
    grants::GrantId,
    proto::{AppGrant, AppLimits, GrantObject, GrantRecord, GrantUntil, InstalledApp},
    state::StateStore,
};
use frt_package::{self as pkg, format_hex_32};
use frt_sandbox::systemd::list_active_frt_scopes;
use std::{
    collections::{BTreeMap, BTreeSet},
    env, fs,
    io::Write,
    os::unix::process::ExitStatusExt,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    thread,
};

struct Scenario {
    name: &'static str,
    /// Make a home. Every run gets a copy of it.
    prepare: fn(&Home),
    /// After opening the broker, before the steps count.
    start: fn(&Home, &Broker),
    run: fn(&Home, &Broker),
}

const SCENARIOS: &[Scenario] = &[
    Scenario {
        name: "install",
        prepare: Home::with_app,
        start: |_, _| {},
        run: |home, b| assert_eq!(install(b, home.pack("Tasks", 1, DEFINE, QUERY)), 1),
    },
    Scenario {
        name: "limits",
        prepare: two_apps,
        start: start_both,
        run: |_, b| {
            b.set_limits(
                1,
                Some(AppLimits {
                    memory: 128 << 20,
                    threads: 24,
                    weight: 37,
                    unread_ms: 5_000,
                }),
            )
            .unwrap()
        },
    },
    Scenario {
        name: "background",
        prepare: two_apps,
        start: |_, _| {},
        run: |home, b| {
            let manifest = "[rights]\noptional = [\"background\"]\n";
            let offer = b.offer(home.pack("Player", 1, manifest, "")).unwrap();
            let choices = frt_broker::Choices {
                allow_background: true,
                ..Default::default()
            };
            b.accept(offer, choices).unwrap();
        },
    },
    // Fewer rights without asking. Tasks keeps running with its old version.
    Scenario {
        name: "narrow",
        prepare: two_apps,
        start: start_both,
        run: |home, b| {
            let package = home.pack("Tasks", 2, &narrow(), QUERY);
            assert!(matches!(b.update(package), Ok(Update::Installed(1))));
        },
    },
    // More rights in the first database and a second database, both accepted by the user.
    Scenario {
        name: "grow",
        prepare: |home| {
            two_apps(home);
            install(&home.open(), home.pack("Viewer", 1, &uses(), QUERY));
        },
        start: start_both,
        run: |home, b| {
            let wide = uses().replace("not archived", "true");
            let body = QUERY.split_once('\n').unwrap().1;
            let sql =
                format!("-- frt queries 1\n-- database local\n{body}\n-- database tasks\n{body}");
            let package = home.pack("Viewer", 2, &format!("{wide}\n{DEFINE}"), &sql);
            let Ok(Update::Offer(offer)) = b.update(package) else {
                panic!("expected an offer")
            };
            let choices = offer.choices().clone();
            assert_eq!(b.accept(*offer, choices).unwrap(), 3);
        },
    },
    // The package folder of the removed app stays until the next start.
    Scenario {
        name: "reinstall",
        prepare: two_apps,
        start: |home, b| {
            b.remove_app(1).unwrap();
            assert_eq!(fs::read_dir(home.0.join("apps")).unwrap().count(), 2);
        },
        run: |home, b| assert_eq!(install(b, home.pack("Tasks", 1, DEFINE, QUERY)), 1),
    },
    Scenario {
        name: "remove",
        prepare: two_apps,
        start: start_both,
        run: |_, b| b.remove_app(1).unwrap(),
    },
    Scenario {
        name: "revoke",
        prepare: two_apps,
        start: start_both,
        run: |_, b| assert_eq!(b.revoke(PARENT).unwrap().revoked_grants.len(), 2),
    },
];

const PARENT: GrantId = 1;

/// Tasks defines the database. Reports got a part of its grant.
fn two_apps(home: &Home) {
    home.with_app();
    let b = home.open();
    install(&b, home.pack("Tasks", 1, DEFINE, QUERY));
    install(&b, home.pack("Reports", 1, "", ""));
    drop(b);
    home.pass_on(PARENT, 2, "reports");
}

fn start_both(_: &Home, b: &Broker) {
    script(b, 1, &["open tasks", "open tasks", "event"]);
    script(b, 2, &["open reports", "event"]);
    until(|| b.open_channel_count() == 3);
}

/// The broker repairs the rights of a store when it starts.
fn start_all_stores(b: &Broker) {
    for db in b.state().unwrap().databases {
        b.store_apps(db.id).unwrap();
    }
}

/// Runs in a process of its own, with the scenario in the environment.
#[test]
#[ignore = "started by the other tests"]
fn child() {
    let Ok(name) = env::var("FRT_CRASH_SCENARIO") else {
        return;
    };
    let home = std::mem::ManuallyDrop::new(Home(env::var("FRT_CRASH_HOME").unwrap().into()));
    let stop: usize = env::var("FRT_CRASH_STOP").unwrap().parse().unwrap();
    let scenario = SCENARIOS.iter().find(|s| s.name == name);
    let counting = Arc::new(AtomicBool::new(scenario.is_none()));
    let next = AtomicUsize::new(0);
    let hook = {
        let counting = counting.clone();
        move |step: &'static str| {
            if counting.load(Ordering::Relaxed) && next.fetch_add(1, Ordering::Relaxed) == stop {
                println!("stopped at {step}");
                unsafe { libc::kill(libc::getpid(), libc::SIGKILL) };
                loop {
                    thread::park()
                }
            }
        }
    };
    let b = Broker::open_with(
        &home.0,
        Home::paths(),
        Times::default(),
        Some(Arc::new(hook)),
    )
    .unwrap();
    if name == "start" {
        start_all_stores(&b);
    } else if let Some(scenario) = scenario {
        (scenario.start)(&home, &b);
        counting.store(true, Ordering::Relaxed);
        (scenario.run)(&home, &b);
        counting.store(false, Ordering::Relaxed);
    } else if name == "unpack" {
        let _ = b.offer(home.0.join("pipe"));
    }
}

fn command(name: &str, home: &Home, stop: usize) -> Command {
    let mut command = Command::new(env::current_exe().unwrap());
    command
        .args(["--exact", "child", "--ignored", "--nocapture"])
        .env("FRT_CRASH_SCENARIO", name)
        .env("FRT_CRASH_HOME", &home.0)
        .env("FRT_CRASH_STOP", stop.to_string())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    command
}

/// Run a scenario up to a step. Returns the process that died there and the step's name.
fn crash(name: &str, home: &Home, stop: usize) -> (u32, String) {
    let child = command(name, home, stop).spawn().unwrap();
    let pid = child.id();
    let Output {
        status,
        stdout,
        stderr,
    } = child.wait_with_output().unwrap();
    let out = String::from_utf8_lossy(&stdout);
    let err = String::from_utf8_lossy(&stderr);
    assert_eq!(status.signal(), Some(libc::SIGKILL), "{out}{err}");
    let step = out.split_once("stopped at ").unwrap().1;
    (pid, step.trim().to_owned())
}

/// Everything a dead broker started ends without its help.
fn nothing_runs(broker: u32) {
    let started_by = format!("-{broker}-");
    until(|| {
        let scopes = list_active_frt_scopes().unwrap();
        !scopes.iter().any(|s| s.contains(&started_by))
    });
}

fn copy(base: &Home, tag: &str) -> Home {
    let path = PathBuf::from(format!("{}-{tag}", base.0.display()));
    let status = Command::new("cp")
        .arg("-a")
        .arg(&base.0)
        .arg(&path)
        .status();
    assert!(status.unwrap().success());
    Home(path)
}

/// What the user has: installed versions, grants, and the rights in every store.
#[derive(Debug, PartialEq)]
struct View {
    apps: Vec<(u64, InstalledApp)>,
    limits: BTreeMap<u64, AppLimits>,
    grants: Vec<GrantRecord>,
    rights: Vec<([u8; 32], Vec<AppGrant>)>,
}

fn view(b: &Broker) -> View {
    let state = b.state().unwrap();
    let mut rights = Vec::new();
    for db in &state.databases {
        let mut apps = b.store_apps(db.id).unwrap();
        apps.sort_by_key(|a| a.app_id);
        let holders: BTreeSet<_> = state
            .grants
            .iter()
            .filter(|g| g.object == GrantObject::Database(db.id))
            .map(|g| g.holder)
            .collect();
        assert_eq!(holders, apps.iter().map(|a| a.app_id).collect());
        if !apps.is_empty() {
            rights.push((db.id, apps));
        }
    }
    View {
        limits: state
            .apps
            .iter()
            .filter_map(|a| Some((a.id, a.limits.clone()?)))
            .collect(),
        apps: state
            .apps
            .into_iter()
            .filter_map(|a| Some((a.id, a.installed?)))
            .collect(),
        grants: state.grants,
        rights,
    }
}

fn names(dir: &Path) -> BTreeSet<String> {
    fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect()
}

/// After a start, the home holds only what the state names.
fn only_known_files(home: &Home, b: &Broker) {
    let state = b.state().unwrap();
    let packages = state.apps.iter().filter_map(|a| a.installed.as_ref());
    let packages = packages.map(|i| format_hex_32(&i.package_hash)).collect();
    assert_eq!(names(&home.0.join("apps")), packages);
    let databases = state.databases.iter().map(|d| format_hex_32(&d.id));
    assert_eq!(names(&home.0.join("databases")), databases.collect());
    let broker = names(&home.0.join("broker"));
    let known = ["lock", "person", "state"];
    assert!(broker.iter().all(|n| known.contains(&n.as_str())));
    assert!(broker.contains("person"));
    assert!(names(&home.0.join("sync")).iter().eq(["connection"]));
}

/// Every installed app gets exactly the databases for which it has a grant.
fn usable(home: &Home, b: &Broker, view: &View) {
    let mut runs = Vec::new();
    for (app, installed) in &view.apps {
        let dir = home
            .0
            .join("apps")
            .join(format_hex_32(&installed.package_hash));
        let manifest = pkg::parse_manifest_bytes(&fs::read(dir.join("manifest.toml")).unwrap());
        let mut commands = Vec::new();
        for db in &manifest.unwrap().databases {
            if b.has_active_grant(*app, db.target.id()) {
                commands.push(format!("open {}", db.name));
                commands.push("rows 0 0 7".into());
            } else {
                commands.push(format!("denied {}", db.name));
            }
        }
        for grant in view.grants.iter().filter(|g| g.holder == *app) {
            if let Some(name) = &grant.choices.passed_on_name {
                commands.push(format!("open {name}"));
            }
        }
        let commands: Vec<_> = commands.iter().map(String::as_str).collect();
        runs.push(script(b, *app, &commands));
    }
    for run in runs {
        success(b, run);
    }
}

/// All scenarios together keep this many brokers busy. With more of them, the stores miss the
/// broker's deadline of five seconds.
static FREE: (Mutex<usize>, Condvar) = (Mutex::new(8), Condvar::new());

fn limited<T>(run: impl FnOnce() -> T) -> T {
    struct Slot;
    impl Drop for Slot {
        fn drop(&mut self) {
            *FREE.0.lock().unwrap() += 1;
            FREE.1.notify_one();
        }
    }
    let mut free = FREE
        .1
        .wait_while(FREE.0.lock().unwrap(), |free| *free == 0)
        .unwrap();
    *free -= 1;
    drop(free);
    let _slot = Slot;
    run()
}

/// Open the broker with a hook that counts while `counting` is set.
fn open_counting(home: &Home, counting: &Arc<AtomicBool>) -> (Broker, Arc<AtomicUsize>) {
    let count = Arc::new(AtomicUsize::new(0));
    let (counting, counted) = (counting.clone(), count.clone());
    let hook = move |_: &'static str| {
        counted.fetch_add(counting.load(Ordering::Relaxed).into(), Ordering::Relaxed);
    };
    let b = Broker::open_with(
        &home.0,
        Home::paths(),
        Times::default(),
        Some(Arc::new(hook)),
    )
    .unwrap();
    (b, count)
}

/// Crash a copy of the home at every step. `check` gets the home and a description, and says
/// whether the operation had happened. Once it had, it must have at every later step.
fn at_every_step(
    name: &str,
    base: &Home,
    steps: usize,
    check: impl Fn(&Home, &Broker, &str) -> bool + Sync,
) {
    let results = Mutex::new(BTreeMap::new());
    thread::scope(|s| {
        for stop in 0..steps {
            let (check, results) = (&check, &results);
            s.spawn(move || {
                limited(|| {
                    let home = copy(base, &format!("step{stop}"));
                    let (died, step) = crash(name, &home, stop);
                    let at = format!("{name}, step {stop}: {step}");
                    // Start again at once, as a supervisor would.
                    let b = Broker::open(&home.0, Home::paths())
                        .unwrap_or_else(|e| panic!("{at}: {e}"));
                    nothing_runs(died);
                    only_known_files(&home, &b);
                    let happened = check(&home, &b, &at);
                    results.lock().unwrap().insert(stop, (happened, at));
                });
            });
        }
    });
    let results = results.into_inner().unwrap();
    println!("{results:#?}");
    assert_eq!(results.len(), steps);
    assert!(results.values().is_sorted_by_key(|(happened, _)| *happened));
    assert!(results[&(steps - 1)].0);
}

fn crash_everywhere(name: &str) {
    let scenario = SCENARIOS.iter().find(|s| s.name == name).unwrap();
    let base = Home::new(&format!("crash-{name}"));
    (scenario.prepare)(&base);
    // Without a crash. Looking at the rights starts stores, so it must not happen before the steps
    // count.
    let before = {
        let home = copy(&base, "before");
        let b = home.open();
        (scenario.start)(&home, &b);
        view(&b)
    };
    let (after, steps) = {
        let home = copy(&base, "whole");
        let counting = Arc::new(AtomicBool::new(false));
        let (b, steps) = open_counting(&home, &counting);
        (scenario.start)(&home, &b);
        counting.store(true, Ordering::Relaxed);
        (scenario.run)(&home, &b);
        counting.store(false, Ordering::Relaxed);
        (view(&b), steps.load(Ordering::Relaxed))
    };
    assert_ne!(before, after);
    at_every_step(name, &base, steps, |home, b, at| {
        let found = view(b);
        usable(home, b, &found);
        if found == after {
            return true;
        }
        assert_eq!(found, before, "{at}");
        // The leftovers must not be in the way of a second attempt.
        (scenario.run)(home, b);
        assert_eq!(view(b), after, "{at}: second attempt");
        usable(home, b, &after);
        false
    });
}

#[test]
fn install_happens_completely_or_not_at_all() {
    crash_everywhere("install");
}
#[test]
fn changing_limits_happens_completely_or_not_at_all() {
    crash_everywhere("limits");
}
#[test]
fn accepting_background_happens_completely_or_not_at_all() {
    crash_everywhere("background");
}
#[test]
fn a_narrower_update_happens_completely_or_not_at_all() {
    crash_everywhere("narrow");
}
#[test]
fn a_grown_update_with_a_second_database_happens_completely_or_not_at_all() {
    crash_everywhere("grow");
}
#[test]
fn reinstalling_an_existing_package_happens_completely_or_not_at_all() {
    crash_everywhere("reinstall");
}
#[test]
fn removing_happens_completely_or_not_at_all() {
    crash_everywhere("remove");
}
#[test]
fn revoking_happens_completely_or_not_at_all() {
    crash_everywhere("revoke");
}

#[test]
fn a_start_that_repairs_everything_can_crash_anywhere() {
    let base = Home::new("crash-start");
    two_apps(&base);
    install(&base.open(), base.pack("Viewer", 1, &uses(), QUERY));
    // Leftovers of several earlier crashes: an unpublished schema, a staging folder, a state that
    // was not renamed, rights that differ from the stores, and a grant that ended meanwhile.
    let (mut disk, mut state) = StateStore::open(&base.0).unwrap();
    let databases = base.0.join("databases");
    let folder = databases.join(format_hex_32(&state.databases[0].id));
    fs::rename(folder.join("schema.sql"), databases.join("schema.new")).unwrap();
    fs::create_dir_all(base.0.join("apps/.staging-1/bin")).unwrap();
    state.grants[0].choices.spaces = Some(vec![7]);
    let viewer = state.grants.iter_mut().find(|g| g.holder == 3).unwrap();
    viewer.until = GrantUntil::AppCloses;
    disk.save(&mut state).unwrap();
    drop(disk);
    fs::write(base.0.join("broker/state.new"), b"half").unwrap();

    let (after, steps) = {
        let home = copy(&base, "whole");
        let (b, steps) = open_counting(&home, &Arc::new(AtomicBool::new(true)));
        start_all_stores(&b);
        (view(&b), steps.load(Ordering::Relaxed))
    };
    assert_eq!(after.grants.len(), 2);
    at_every_step("start", &base, steps, |home, b, at| {
        assert_eq!(view(b), after, "{at}");
        usable(home, b, &after);
        true
    });
}

#[test]
fn a_crash_while_unpacking_leaves_nothing() {
    let home = Home::new("crash-unpack");
    home.with_app();
    let package = fs::read(home.pack("Tasks", 1, DEFINE, QUERY)).unwrap();
    let pipe = home.0.join("pipe");
    assert!(
        Command::new("mkfifo")
            .arg(&pipe)
            .status()
            .unwrap()
            .success()
    );
    let mut child = command("unpack", &home, usize::MAX).spawn().unwrap();
    // A pipe holds 64 KiB, so after this write the broker has unpacked a part of bin/app.
    let mut writer = fs::File::options().write(true).open(&pipe).unwrap();
    writer.write_all(&package[..package.len() / 2]).unwrap();
    child.kill().unwrap();
    child.wait().unwrap();
    let staging = names(&home.0.join("apps"));
    assert!(staging.iter().any(|n| n.starts_with(".staging-")));
    nothing_runs(child.id());
    let b = home.open();
    only_known_files(&home, &b);
    install(&b, home.pack("Tasks", 1, DEFINE, QUERY));
}

#[test]
fn a_damaged_state_stops_the_start_and_stays_as_it_is() {
    let home = Home::new("damaged");
    let b = home.open();
    install(&b, home.pack("Tasks", 1, DEFINE, QUERY));
    drop(b);
    let path = home.0.join("broker/state");
    let good = fs::read(&path).unwrap();
    let apps = names(&home.0.join("apps"));
    let mut flipped = good.clone();
    flipped[good.len() / 2] ^= 1;
    for bad in [&flipped[..], &[]] {
        fs::write(&path, bad).unwrap();
        assert!(Broker::open(&home.0, Home::paths()).is_err());
        assert_eq!(fs::read(&path).unwrap(), bad);
        assert_eq!(names(&home.0.join("apps")), apps);
    }
    fs::write(&path, &good).unwrap();
    assert_eq!(view(&home.open()).apps.len(), 1);
}
