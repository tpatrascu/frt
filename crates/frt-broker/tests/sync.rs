//! Two brokers on this computer, each with its own store, app and sync service, all in their
//! sandboxes. They have the same space, as if one had joined the other, and talk over loopback.
#![cfg(all(target_os = "linux", target_arch = "x86_64"))]

mod common;

use common::*;
use frt_app_schema::AppSchema;
use frt_broker::life::{Phase, Rules};
use frt_broker::person::Person;
use frt_broker::state::StateStore;
use frt_broker::{Broker, BrokerPaths, SpaceEvent, Times};
use frt_sandbox::systemd::StdioMode;
use frt_store::app_schema::store_schema;
use frt_store::own::{Identity, Role, TestSpace};
use frt_store::store::{Settings, Store};
use frt_store::sync::{Decision, SyncEvent};
use frt_sync::contact::Address;
use frt_sync::crypto::{ConnectionSecret, DeviceSecret, PersonKey};
use frt_sync::identity::Invitation;
use frt_sync::message::{Have, Message};
use std::ffi::OsString;
use std::io::{BufRead, BufReader};
use std::net::UdpSocket;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use std::{env, fs, thread};

const SPACE: u64 = 7;
const KILLS: u32 = 20;

fn times() -> Times {
    Times {
        stores: Rules {
            idle: Duration::from_millis(600),
            healthy: Duration::from_millis(100),
            pause: Duration::from_millis(5),
            longest_pause: Duration::from_millis(50),
        },
        ..Times::default()
    }
}

/// Everything that a broker of one of the two needs.
struct Side {
    home: Home,
    args: Vec<OsString>,
    db: [u8; 32],
}

impl Side {
    fn paths(&self) -> BrokerPaths {
        BrokerPaths {
            sync_args: self.args.clone(),
            sync_stdio: StdioMode::Piped,
            ..Home::paths()
        }
    }

    fn open(&self) -> Broker {
        Broker::open_with(&self.home.0, self.paths(), times(), None).unwrap()
    }

    fn folder(&self) -> PathBuf {
        let name = frt_package::format_hex_32(&self.db);
        self.home.0.join("databases").join(name)
    }

    /// Only while no broker is open.
    fn identity(&self) -> Identity {
        let (_disk, state) = StateStore::open(&self.home.0).unwrap();
        let person = Person::open(&self.home.0.join("broker"), false).unwrap();
        let seed = state.databases[0].device_seed.0;
        let cert = person.device_cert(&DeviceSecret::from_seed(seed));
        Identity::new(seed, cert).unwrap()
    }

    fn store(&self, settings: Settings) -> Store {
        let schema = store_schema(&AppSchema::parse(SCHEMA).unwrap()).unwrap();
        Store::open(&self.folder(), schema, self.identity(), settings).unwrap()
    }

    /// What it has, straight from its files.
    fn have(&self) -> Have {
        let store = self.store(Settings::default());
        let haves = store.last_haves().unwrap();
        let Message::Have(have) = &haves[&SPACE].message else {
            panic!()
        };
        have.clone()
    }

    fn connection(&self) -> ConnectionSecret {
        let file = fs::read(self.home.0.join("sync/connection")).unwrap();
        ConnectionSecret::from_seed(file[8..40].try_into().unwrap())
    }
}

/// Two homes with the same app, and a space in both that everybody can write.
fn two_sides(tag: &str) -> [Side; 2] {
    // Both stay taken until both are chosen.
    let sockets = [0; 2].map(|_| UdpSocket::bind("127.0.0.1:0").unwrap());
    let ports = sockets.map(|socket| socket.local_addr().unwrap().port());
    let mut sides = [0, 1].map(|n| {
        let home = Home::new(&format!("{tag}{n}"));
        home.with_app();
        let b = home.open();
        let needs = "needs = [\"insert tasks(space, id, title)\", ";
        let define = DEFINE.replace("needs = [", needs);
        assert_eq!(install(&b, home.pack("Tasks", 1, &define, QUERY)), 1);
        // Nobody answers at this address. The option below replaces it.
        let nobody = format!("192.0.2.1:{}", ports[n]).parse().unwrap();
        b.set_network(false, Some(nobody)).unwrap();
        let db = b.state().unwrap().databases[0].id;
        fs::write(home.0.join("sync/port"), ports[n].to_string()).unwrap();
        // As in a backup without it: each store tells its broker who is there.
        drop(b);
        fs::remove_file(home.0.join("broker/spaces")).unwrap();
        Side {
            home,
            args: vec![],
            db,
        }
    });

    let identities = sides.each_ref().map(Side::identity);
    let mut space = TestSpace::at(&identities[0], &identities[1]);
    space.members.insert(identities[1].person(), Role::Writer);
    let said: [Arc<Mutex<Vec<SyncEvent>>>; 2] = Default::default();
    let stores = [0, 1].map(|n| {
        let said = Arc::clone(&said[n]);
        let settings = Settings {
            on_sync: Some(Arc::new(move |event| said.lock().unwrap().push(event))),
            ..Settings::default()
        };
        let store = sides[n].store(settings);
        store.create_test_space(SPACE, space.clone()).unwrap();
        let address = Address::new([192, 0, 2, 1].into(), ports[n]).unwrap();
        store.set_reachable(sides[n].connection().public(), vec![address]);
        store
    });
    for n in [0, 1] {
        stores[n].reached(identities[1 - n].device());
    }
    // They learn how to reach each other. Nothing has to happen for some time at the end.
    let mut last = Instant::now();
    while last.elapsed() < Duration::from_millis(100) || !stores.iter().all(Store::sync_is_quiet) {
        for n in [0, 1] {
            for event in std::mem::take(&mut *said[n].lock().unwrap()) {
                if let SyncEvent::Message { out, .. } = event {
                    stores[1 - n].deliver(&out.message.encode());
                    last = Instant::now();
                }
            }
        }
        thread::sleep(Duration::from_millis(1));
    }
    drop(stores);

    let mut args: Vec<OsString> = vec!["--this-computer".into(), "--short-pauses".into()];
    for n in [0, 1] {
        let key = frt_package::format_hex_32(&sides[n].connection().public().0);
        args.push("--instead".into());
        args.push(format!("{key}=127.0.0.1:{}", ports[n]).into());
    }
    for side in &mut sides {
        side.args = args.clone();
    }
    sides
}

fn save(b: &Broker, first: u64, count: u64) -> u64 {
    script(
        b,
        1,
        &[&format!("save tasks tasks {SPACE} {first} {count}")],
    )
}

fn rows(b: &Broker, count: u64) {
    let rows = format!("rows 0 {count} {SPACE}");
    let app = script(b, 1, &["open tasks", &rows]);
    success_within(b, app, Duration::from_secs(20));
}

fn phase(b: &Broker, side: &Side) -> Phase {
    b.store_status(side.db).unwrap().phase
}

/// Both stores end by themselves once nobody has anything new for the other.
fn settle(sides: &[Side; 2], brokers: &[Broker; 2]) {
    let end = Instant::now() + Duration::from_secs(20);
    let mut since = Instant::now();
    while since.elapsed() < Duration::from_millis(500) {
        assert!(Instant::now() < end, "the stores go on");
        if (0..2).any(|n| phase(&brokers[n], &sides[n]) != Phase::Stopped) {
            since = Instant::now();
        }
        thread::sleep(Duration::from_millis(10));
    }
}

fn nothing_refused(b: &Broker) {
    let stats = b.sync_stats().unwrap();
    assert_eq!(stats.total, 0, "{:?}", stats.counts);
}

fn same(sides: &[Side; 2]) -> Have {
    let [a, b] = sides.each_ref().map(Side::have);
    assert_eq!((a.term, a.log_number), (b.term, b.log_number));
    assert_eq!((a.log_hash, a.row_hash), (b.log_hash, b.row_hash));
    assert_eq!(a.seen, b.seen);
    a
}

/// The program itself, as if it had crashed. `false` if it was not running.
fn kill(pid: Option<u32>) -> bool {
    pid.is_some_and(|pid| {
        let scope = fs::read_to_string(format!("/proc/{pid}/cgroup"));
        let group = scope
            .ok()
            .and_then(|g| Some(g.trim().strip_prefix("0::")?.to_owned()));
        let procs =
            group.and_then(|g| fs::read_to_string(format!("/sys/fs/cgroup{g}/cgroup.procs")).ok());
        let last = procs.and_then(|p| p.lines().last()?.parse::<i32>().ok());
        last.is_some_and(|pid| unsafe { libc::kill(pid, libc::SIGKILL) } == 0)
    })
}

/// An app that inserts new rows all the time, a few hundred per launch.
struct Writer {
    first: u64,
    launch: u64,
    rows: u64,
}

const CHUNK: u64 = 300;

impl Writer {
    fn new(b: &Broker, first: u64) -> Self {
        let launch = save(b, first, CHUNK);
        Self {
            first,
            launch,
            rows: CHUNK,
        }
    }

    /// Begin with the next rows if the app is done.
    fn go_on(&mut self, b: &Broker) {
        if b.wait_app(self.launch, Duration::ZERO).unwrap().is_some() {
            success(b, self.launch);
            self.launch = save(b, self.first + self.rows, CHUNK);
            self.rows += CHUNK;
        }
    }
}

/// Kill something on both sides in turn while both write. Afterwards nothing is missing.
fn kill_during_writes(tag: &str, victim: impl Fn(&Broker, &Side) -> Option<u32>) {
    let sides = two_sides(tag);
    let brokers = sides.each_ref().map(Side::open);
    let mut writers = [0, 1].map(|n| Writer::new(&brokers[n], n as u64 * 1_000_000));
    let mut kills = [0; 2];
    let end = Instant::now() + Duration::from_secs(50);
    while kills.iter().any(|&n| n < KILLS) {
        assert!(Instant::now() < end, "{kills:?}");
        for n in [0, 1] {
            thread::sleep(Duration::from_millis(40 + 7 * u64::from(kills[n] % 5)));
            for (writer, b) in writers.iter_mut().zip(&brokers) {
                writer.go_on(b);
            }
            kills[n] += u32::from(kill(victim(&brokers[n], &sides[n])));
        }
    }
    for (writer, b) in writers.iter().zip(&brokers) {
        success_within(b, writer.launch, Duration::from_secs(20));
    }
    settle(&sides, &brokers);
    let all = writers.iter().map(|writer| writer.rows).sum();
    for b in brokers {
        rows(&b, all);
        b.shutdown();
    }
    same(&sides);
}

#[test]
fn stores_that_are_killed_lose_nothing() {
    kill_during_writes("stores", |b, side| {
        // One that cannot start would be reported to the app.
        let pid = b.store_pid(&frt_package::format_hex_32(&side.db));
        pid.filter(|_| phase(b, side) == Phase::Running)
    });
}

#[test]
fn services_that_are_killed_lose_nothing() {
    kill_during_writes("services", |b, _| b.sync_pid());
}

#[test]
fn apps_that_are_killed_leave_both_sides_equal() {
    let sides = two_sides("apps");
    let brokers = sides.each_ref().map(Side::open);
    for turn in 0..2 * KILLS {
        let n = (turn % 2) as usize;
        let app = save(&brokers[n], 1_000 * u64::from(turn), CHUNK);
        // At another place each time.
        thread::sleep(Duration::from_millis(20 + 5 * u64::from(turn % 9)));
        assert!(kill(brokers[n].app_pid(app)), "it was done too early");
        // Or it would insert the same rows again.
        let _ = brokers[n].close_app(app);
    }
    settle(&sides, &brokers);
    for b in brokers {
        b.shutdown();
    }
    let have = same(&sides);
    assert_eq!(have.seen.len(), 2);
    assert!(have.seen.values().all(|&number| number > 0), "{have:?}");
}

/// The first of two brokers, in a process of its own.
#[test]
#[ignore = "started by another test"]
fn child() {
    let Ok(home) = env::var("FRT_SYNC_HOME") else {
        return;
    };
    let text = |name| env::var(name).unwrap();
    let side = std::mem::ManuallyDrop::new(Side {
        home: Home(home.into()),
        args: text("FRT_SYNC_ARGS").split(' ').map(Into::into).collect(),
        db: [0; 32],
    });
    let b = side.open();
    save(&b, text("FRT_SYNC_FIRST").parse().unwrap(), 100_000);
    println!("writes");
    loop {
        thread::park();
    }
}

#[test]
fn a_broker_that_is_killed_leaves_both_sides_equal() {
    let sides = two_sides("brokers");
    let b = sides[1].open();
    let mut writer = Writer::new(&b, 100_000_000);
    let args: Vec<_> = sides[0]
        .args
        .iter()
        .map(|arg| arg.to_str().unwrap())
        .collect();
    for turn in 0..u64::from(KILLS) {
        let mut child = Command::new(env::current_exe().unwrap())
            .args(["--exact", "child", "--ignored", "--nocapture"])
            .env("FRT_SYNC_HOME", &sides[0].home.0)
            .env("FRT_SYNC_ARGS", args.join(" "))
            .env("FRT_SYNC_FIRST", (turn * 1_000_000).to_string())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let lines = BufReader::new(child.stdout.take().unwrap()).lines();
        assert!(
            lines
                .map_while(Result::ok)
                .any(|line| line.contains("writes"))
        );
        // In the first turns before it can do much, and later in the middle of everything.
        thread::sleep(Duration::from_millis(30 * (turn % 10 + 1)));
        writer.go_on(&b);
        child.kill().unwrap();
        child.wait().unwrap();
        nothing_runs(child.id());
    }
    success(&b, writer.launch);
    let brokers = [sides[0].open(), b];
    settle(&sides, &brokers);
    for b in brokers {
        b.shutdown();
    }
    let have = same(&sides);
    assert!(
        have.seen.len() == 2 && have.log_number > writer.rows,
        "{have:?}"
    );
}

#[test]
fn a_revoked_grant_and_a_removed_app_do_not_disturb_the_exchange() {
    let sides = two_sides("revoke");
    let brokers = sides.each_ref().map(Side::open);
    let b = &brokers[1];
    let app = hold(b, 1, "tasks", 2);
    until(|| b.open_channel_count() == 2);
    let grant = b.state().unwrap().grants[0].id;
    b.revoke(grant).unwrap();
    assert!(success(b, app).contains("revoked"));
    assert!(b.store_apps(sides[1].db).unwrap().is_empty());
    let app = save(&brokers[0], 1, 20);
    success(&brokers[0], app);
    settle(&sides, &brokers);

    // The database stays without its app.
    b.remove_app(1).unwrap();
    let app = save(&brokers[0], 100, 20);
    success(&brokers[0], app);
    settle(&sides, &brokers);
    for b in brokers {
        b.shutdown();
    }
    assert_eq!(same(&sides).log_number, 40);
}

#[test]
fn an_invitation_starts_the_service_also_after_a_restart() {
    let mut sides = two_sides("invite");
    let [side, _] = &mut sides;
    // As at the beginning, so that the service chooses a port.
    fs::remove_file(side.home.0.join("sync/port")).unwrap();
    let b = side.open();
    let own = b.create_space(side.db).unwrap();
    until(|| b.spaces(side.db).unwrap().len() == 2);
    // Until here because of the other space.
    b.remove_member(side.db, SPACE, sides_person(&b, side.db))
        .unwrap();
    until(|| b.sync_status().unwrap().phase == Phase::Stopped);

    let events = b.space_events().unwrap();
    let text = b.invite(side.db, own, "Family", Role::Writer).unwrap();
    let invitation = Invitation::from_text(&text.text).unwrap();
    assert_eq!(
        (invitation.space, invitation.space_name.as_str()),
        (own, "Family")
    );
    assert_eq!(invitation.expires, text.expires);
    assert_eq!(invitation.connection, b.connection_key().unwrap());
    assert_eq!(invitation.owner_person, b.person().unwrap());
    assert_eq!(
        (
            invitation.database.app.as_str(),
            invitation.database.database.as_str()
        ),
        ("Tasks", "tasks")
    );
    let changed = SpaceEvent::MembersChanged {
        database: side.db,
        space: own,
    };
    assert_eq!(events.next(Duration::from_secs(5)), Some(changed));
    assert!(b.invite(side.db, 1, "No such space", Role::Writer).is_err());
    until(|| b.sync_status().unwrap().phase == Phase::Running);
    until(|| side.home.0.join("sync/port").exists());
    nothing_refused(&b);
    b.shutdown();

    // Somebody can still come.
    let b = side.open();
    until(|| b.sync_status().unwrap().phase == Phase::Running);
    b.shutdown();
}

/// The person of the other side.
fn sides_person(b: &Broker, db: [u8; 32]) -> PersonKey {
    until(|| b.members(db, SPACE).unwrap().is_some());
    let own = b.person().unwrap();
    let members = b.members(db, SPACE).unwrap().unwrap();
    members
        .iter()
        .find(|member| member.person != own)
        .unwrap()
        .person
}

fn devices(b: &Broker, db: [u8; 32]) -> usize {
    let members = b.members(db, SPACE).unwrap().unwrap();
    members.iter().map(|member| member.devices.len()).sum()
}

#[test]
fn a_member_that_is_removed_hears_of_it_and_then_nobody_needs_the_service() {
    let sides = two_sides("removed");
    let brokers = sides.each_ref().map(Side::open);
    let db = sides[0].db;
    until(|| (brokers.iter()).all(|b| b.members(db, SPACE).unwrap().is_some()));
    settle(&sides, &brokers);
    // The broker answers alone.
    assert_eq!(brokers.each_ref().map(|b| devices(b, db)), [2, 2]);
    assert_eq!(phase(&brokers[0], &sides[0]), Phase::Stopped);
    // Only the owner may decide about others.
    let [owner, other] = brokers.each_ref().map(|b| b.person().unwrap());
    assert!(brokers[1].remove_member(db, SPACE, owner).is_err());
    assert!(brokers[1].invite(db, SPACE, "Mine", Role::Writer).is_err());

    let decision = brokers[0].remove_member(db, SPACE, other).unwrap();
    assert!(matches!(decision, Decision::Saved { .. }), "{decision:?}");
    until(|| brokers[0].members(db, SPACE).unwrap().unwrap().len() == 1);
    until(|| brokers[1].was_removed(db, SPACE).unwrap());
    let state = brokers[1].space_state(db, SPACE).unwrap();
    assert_eq!(state.removed_by, Some(owner.0));
    // Nobody is left to talk to.
    until(|| {
        let mut phases = brokers.iter().map(|b| b.sync_status().unwrap().phase);
        phases.all(|phase| phase == Phase::Stopped)
    });
    for b in brokers {
        assert_eq!(b.sync_status().unwrap().failures, 0);
        b.shutdown();
    }
}

#[test]
fn a_store_that_has_ended_starts_for_a_message_and_ends_again() {
    let sides = two_sides("wakes");
    let brokers = sides.each_ref().map(Side::open);
    let events = brokers[1].space_events().unwrap();
    // Without an app: the services hear from both stores and connect.
    until(|| {
        brokers
            .iter()
            .all(|b| b.members(sides[0].db, SPACE).unwrap().is_some())
    });
    settle(&sides, &brokers);
    let services = brokers.each_ref().map(|b| b.sync_pid().unwrap());

    let app = save(&brokers[0], 1, 10);
    success(&brokers[0], app);
    until(|| phase(&brokers[1], &sides[1]) == Phase::Running);
    settle(&sides, &brokers);
    rows(&brokers[1], 10);

    // And in the other direction.
    let app = save(&brokers[1], 100, 5);
    success(&brokers[1], app);
    settle(&sides, &brokers);
    rows(&brokers[0], 15);

    let state = brokers[0].space_state(sides[0].db, SPACE).unwrap();
    assert_eq!((state.own_last, state.confirmed_through), (10, 10));
    assert!(state.stopped.is_none() && state.removed_by.is_none());
    assert_eq!(state.devices.len(), 1);
    until(|| {
        let state = brokers[0].space_state(sides[0].db, SPACE).unwrap();
        state.devices[0].connected && state.devices[0].last_contact_ms.is_some()
    });
    let changed = SpaceEvent::StateChanged {
        database: sides[1].db,
        space: SPACE,
    };
    until(|| events.next(Duration::ZERO) == Some(changed));

    // The services were there all the time, and tried nothing that they may not.
    assert_eq!(brokers.each_ref().map(|b| b.sync_pid().unwrap()), services);
    brokers.iter().for_each(nothing_refused);
    for b in brokers {
        b.shutdown();
    }
    same(&sides);
}
