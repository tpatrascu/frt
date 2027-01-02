//! Two brokers on this computer, each with its own store, app and sync service, all in their
//! sandboxes. They have the same space, as if one had joined the other, and talk over loopback.
#![cfg(all(target_os = "linux", target_arch = "x86_64"))]

mod common;

use common::*;
use frt_app_schema::AppSchema;
use frt_broker::life::{Phase, Rules};
use frt_broker::person::Person;
use frt_broker::shell_proto::NamedBy;
use frt_broker::state::StateStore;
use frt_broker::{
    Broker, BrokerPaths, Kept, Looked, Obstacle, PairingState, Preview, SpaceEvent, Times,
};
use frt_sandbox::systemd::StdioMode;
use frt_store::app_schema::store_schema;
use frt_store::outside::Stage;
use frt_store::own::{Identity, Role, TestSpace};
use frt_store::store::{Settings, Store};
use frt_store::sync::{Decision, SyncEvent};
use frt_sync::contact::Address;
use frt_sync::crypto::{ConnectionSecret, DeviceSecret, InviteSecret, PersonKey};
use frt_sync::identity::Invitation;
use frt_sync::message::{Have, Message};
use frt_sync::outside::CannotLeave;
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
/// So many that a copy is not done before the last break. Without optimization, each start of a store
/// with all of them would take seconds.
const MANY: u64 = if cfg!(debug_assertions) {
    20_000
} else {
    300_000
};

fn times() -> Times {
    Times {
        stores: Rules {
            // Longer than a store takes to start on a busy computer. Otherwise, two stores that have
            // to talk can miss each other again and again.
            idle: Duration::from_millis(1_500),
            healthy: Duration::from_millis(100),
            pause: Duration::from_millis(5),
            longest_pause: Duration::from_millis(50),
        },
        // A store with many rows opens slowly without optimization.
        command: Duration::from_secs(20),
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

/// Two homes with the same app, which do not know each other.
fn two_homes(tag: &str) -> [Side; 2] {
    homes(tag, [true; 2])
}

/// So many, and which ones have the app.
fn homes<const N: usize>(tag: &str, have_app: [bool; N]) -> [Side; N] {
    // All stay taken until all are chosen.
    let sockets = [0; N].map(|_| UdpSocket::bind("127.0.0.1:0").unwrap());
    let ports = sockets.map(|socket| socket.local_addr().unwrap().port());
    let mut sides = std::array::from_fn(|n| {
        let home = Home::new(&format!("{tag}{n}"));
        home.with_app();
        let b = home.open();
        if have_app[n] {
            assert_eq!(install(&b, home.pack("Tasks", 1, &define(), QUERY)), 1);
        }
        // Nobody answers at this address. The option below replaces it.
        let nobody = format!("192.0.2.1:{}", ports[n]).parse().unwrap();
        b.set_network(false, Some(nobody)).unwrap();
        let db = (b.state().unwrap().databases.first()).map_or([0; 32], |db| db.id);
        fs::write(home.0.join("sync/port"), ports[n].to_string()).unwrap();
        Side {
            home,
            args: vec![],
            db,
        }
    });
    let mut args: Vec<OsString> = vec!["--this-computer".into(), "--short-pauses".into()];
    for n in 0..N {
        let key = frt_package::format_hex_32(&sides[n].connection().public().0);
        args.push("--instead".into());
        args.push(format!("{key}=127.0.0.1:{}", ports[n]).into());
    }
    for side in &mut sides {
        side.args = args.clone();
    }
    sides
}

fn define() -> String {
    DEFINE.replace("needs = [", "needs = [\"insert tasks(space, id, title)\", ")
}

/// The same with a space in both that everybody can write, without the network.
fn two_sides(tag: &str) -> [Side; 2] {
    let sides = two_homes(tag);
    for side in &sides {
        // As in a backup without it: each store tells its broker who is there.
        fs::remove_file(side.home.0.join("broker/spaces")).unwrap();
    }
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
        let port = fs::read_to_string(sides[n].home.0.join("sync/port")).unwrap();
        let address = Address::new([192, 0, 2, 1].into(), port.parse().unwrap()).unwrap();
        store.set_reachable(sides[n].connection().public(), vec![address]);
        store
    });
    for n in [0, 1] {
        stores[n].reached(identities[1 - n].device());
    }
    // They learn how to reach each other. Nothing has to happen for some time at the end. That alone
    // is not enough: a store waits before it sends the next message, and on a busy computer that can
    // take longer. Without the contact of the other side, nobody could ever call.
    let begin = Instant::now();
    let mut last = begin;
    let mut known = [0; 2];
    while known != [2; 2]
        || last.elapsed() < Duration::from_millis(100)
        || !stores.iter().all(Store::sync_is_quiet)
    {
        assert!(
            begin.elapsed() < Duration::from_secs(30),
            "contacts: {known:?}"
        );
        for n in [0, 1] {
            for event in std::mem::take(&mut *said[n].lock().unwrap()) {
                match event {
                    SyncEvent::Message { out, .. } => {
                        stores[1 - n].deliver(&out.message.encode());
                        last = Instant::now();
                    }
                    SyncEvent::Partners { contacts, .. } => known[n] = contacts.len(),
                    _ => {}
                }
            }
        }
        thread::sleep(Duration::from_millis(1));
    }
    drop(stores);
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

fn is_connected(b: &Broker, side: &Side) -> bool {
    let state = b.space_state(side.db, SPACE).unwrap();
    state.devices.iter().any(|device| device.connected)
}

/// Both stores end by themselves once nobody has anything new for the other. First they have to be
/// connected, because after many crashes the service begins again only after a pause.
fn settle(sides: &[Side; 2], brokers: &[Broker; 2]) {
    let end = Instant::now() + Duration::from_secs(60);
    for n in 0..2 {
        while !is_connected(&brokers[n], &sides[n]) {
            assert!(Instant::now() < end, "{n} is alone");
            thread::sleep(Duration::from_millis(50));
        }
    }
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

/// The program itself, and not what holds its sandbox.
fn program(pid: Option<u32>) -> Option<i32> {
    let scope = fs::read_to_string(format!("/proc/{}/cgroup", pid?)).ok()?;
    let group = scope.trim().strip_prefix("0::")?;
    let procs = fs::read_to_string(format!("/sys/fs/cgroup{group}/cgroup.procs")).ok()?;
    procs.lines().last()?.parse().ok()
}

/// As if it had crashed. `false` if it was not running.
fn kill(pid: Option<u32>) -> bool {
    program(pid).is_some_and(|pid| unsafe { libc::kill(pid, libc::SIGKILL) } == 0)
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
        // With slow starts, none of them would write anything before its end.
        if turn < 2 {
            let end = Instant::now() + Duration::from_secs(30);
            let state = || brokers[n].space_state(sides[n].db, SPACE);
            while !state().is_ok_and(|state| state.own_last > 0) {
                assert!(Instant::now() < end, "{n} saves nothing");
                thread::sleep(Duration::from_millis(2));
            }
        }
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
    // On a busy computer, it may never have come so far before.
    success(&brokers[0], save(&brokers[0], 900_000_000, 1));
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
fn on_battery_the_connection_rests_until_somebody_sees_an_app() {
    let sides = two_sides("power");
    let brokers = sides.each_ref().map(Side::open);
    settle(&sides, &brokers);
    for b in &brokers {
        b.set_power(true, false);
    }
    until(|| !is_connected(&brokers[0], &sides[0]) && !is_connected(&brokers[1], &sides[1]));
    let app = save(&brokers[0], 1, 20);
    success(&brokers[0], app);
    thread::sleep(Duration::from_millis(500));
    assert!(!is_connected(&brokers[0], &sides[0]));
    // A service that starts again learns it too.
    assert!(kill(brokers[1].sync_pid()));
    until(|| brokers[1].sync_status().unwrap().phase == Phase::Running);
    brokers[1].set_power(true, true);
    settle(&sides, &brokers);
    rows(&brokers[1], 20);
    for b in brokers {
        b.shutdown();
    }
    assert_eq!(same(&sides).log_number, 20);
}

/// How often the program of the sync service has begun to run, in all its threads.
fn wakeups(b: &Broker) -> u64 {
    let pid = program(b.sync_pid()).unwrap();
    let mut count = 0;
    for thread in fs::read_dir(format!("/proc/{pid}/task")).unwrap() {
        let status = fs::read_to_string(thread.unwrap().path().join("status")).unwrap();
        let line = status
            .lines()
            .find_map(|line| line.strip_prefix("voluntary_ctxt_switches:"));
        count += line.unwrap().trim().parse::<u64>().unwrap();
    }
    count
}

/// The exit check of phase G: less than once in 2 s over 10 minutes. With the real pauses, and with
/// announcements, but only within this computer.
#[test]
#[ignore = "takes 12 minutes"]
fn an_idle_partner_on_battery_costs_few_wakeups() {
    let mut sides = two_sides("energy");
    for side in &mut sides {
        side.args.retain(|arg| arg != "--short-pauses");
        assert!(side.args.iter().any(|arg| arg == "--this-computer"));
    }
    let brokers = sides.each_ref().map(Side::open);
    for b in &brokers {
        b.set_network(true, None).unwrap();
    }
    settle(&sides, &brokers);
    let measure = |name: &str, time: Duration| {
        let before = brokers.each_ref().map(wakeups);
        thread::sleep(time);
        let after = brokers.each_ref().map(wakeups);
        let rates = [0, 1].map(|n| (after[n] - before[n]) as f64 / time.as_secs_f64());
        println!("{name}: {rates:.3?} wakeups per second");
        rates
    };
    measure("connected", Duration::from_secs(60));
    for b in &brokers {
        b.set_power(true, false);
    }
    // The first 30 s are still connected.
    let rates = measure("on battery", Duration::from_secs(600));
    assert!(rates.iter().all(|&rate| rate < 0.5), "{rates:?}");
    for b in brokers {
        b.shutdown();
    }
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
    // Its copy goes without a word of the user, who still sees why.
    wait_for(&brokers[1], &sides[1], REACHED, |stage| {
        stage == Some(Stage::Gone)
    });
    assert!(brokers[1].space_state(db, SPACE).is_err());
    assert!(brokers[1].was_removed(db, SPACE).unwrap());
    assert_eq!(brokers[1].spaces(db).unwrap(), [SPACE]);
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
    assert_eq!(state.arrived_through, 10);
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

/// The service sees messages of strangers, so it is the first one that could be taken over. It may
/// ask for stores all the time, but a store that crashes still gets its pauses, and nobody else has
/// to wait for the broker.
#[test]
fn a_service_that_was_taken_over_cannot_start_stores_all_the_time() {
    // A broker that is busy with nothing but requests does not answer this test either.
    let test = thread::spawn(ask_all_the_time);
    let end = Instant::now() + Duration::from_secs(60);
    while !test.is_finished() {
        assert!(Instant::now() < end, "the broker has no time for anybody");
        thread::sleep(Duration::from_millis(10));
    }
    test.join().unwrap();
}

fn ask_all_the_time() {
    let [side, _other] = two_sides("hostile");
    let paths = BrokerPaths {
        sync_bin: env!("CARGO_BIN_EXE_frt-hostile-sync").into(),
        sync_stdio: StdioMode::Piped,
        ..Home::paths()
    };
    let times = Times {
        stores: Rules {
            idle: Duration::from_millis(500),
            pause: Duration::from_secs(1),
            ..Rules::default()
        },
        ..times()
    };
    let b = Broker::open_with(&side.home.0, paths, times, None).unwrap();
    // Without the service, it would have ended after half a second, and stayed so. It can still end for
    // a moment, but is needed again at once.
    until(|| phase(&b, &side) == Phase::Running);
    thread::sleep(Duration::from_secs(1));
    until(|| phase(&b, &side) == Phase::Running);

    let name = frt_package::format_hex_32(&side.db);
    let (mut kills, mut slowest) = (0, Duration::ZERO);
    let begin = Instant::now();
    while begin.elapsed() < Duration::from_secs(12) {
        let asked = Instant::now();
        let status = b.store_status(side.db).unwrap();
        slowest = slowest.max(asked.elapsed());
        if status.phase == Phase::Running && kill(b.store_pid(&name)) {
            kills += 1;
            until(|| phase(&b, &side) != Phase::Running);
        }
        thread::sleep(Duration::from_millis(5));
    }
    // At once, and then after 1, 2, 4 and 8 seconds.
    assert!((3..=5).contains(&kills), "{kills} starts");
    // If it was busy with the requests, it would not answer within 5 s.
    assert!(slowest < Duration::from_secs(2), "{slowest:?}");
    // It was there all the time.
    assert!(b.sync_pid().is_some());
    b.shutdown();
}

/// The store closes its channel if too much waits in it, and the service does so after a mistake. The
/// store runs on for its app, and nobody starts it again. So the service has to get another channel,
/// but not all the time, because both sides begin again with each one.
#[test]
fn a_running_store_gets_another_channel_if_the_service_has_lost_it() {
    let [side, _other] = two_sides("lost");
    let paths = BrokerPaths {
        sync_bin: env!("CARGO_BIN_EXE_frt-hostile-sync").into(),
        sync_args: vec!["--loses-channels".into()],
        sync_stdio: StdioMode::Piped,
        ..Home::paths()
    };
    let b = Broker::open_with(&side.home.0, paths, times(), None).unwrap();
    let app = hold(&b, 1, "tasks", 1);
    until(|| phase(&b, &side) == Phase::Running);
    let name = frt_package::format_hex_32(&side.db);
    let pid = b.store_pid(&name);
    let attached = || {
        let count = fs::read_to_string(side.home.0.join("sync/attached")).unwrap_or_default();
        count.trim().parse().unwrap_or(0)
    };
    let begin = Instant::now();
    until(|| attached() >= 4);
    // At once, and then after one second each.
    assert!(
        begin.elapsed() > Duration::from_millis(1_900),
        "{:?}",
        begin.elapsed()
    );
    let most = 2 + begin.elapsed().as_secs() as u32;
    let count: u32 = attached();
    assert!(count <= most + 1, "{count} channels");
    // It is still the same one.
    assert!(pid.is_some() && b.store_pid(&name) == pid);
    b.close_app(app).unwrap();
    b.shutdown();
}

// Joining and leaving over the network.

const REACHED: Duration = Duration::from_secs(20);

/// The first one has a space with so many rows, and invites the other one.
fn invited(sides: &[Side; 2], brokers: &[Broker; 2], count: u64) -> String {
    let b = &brokers[0];
    b.create_space_numbered(sides[0].db, SPACE).unwrap();
    if count > 0 {
        let fill = format!("fill tasks tasks {SPACE} 0 {count}");
        success_within(b, script(b, 1, &[&fill]), Duration::from_secs(60));
    }
    let text = b.invite(sides[0].db, SPACE, "Family", Role::Writer);
    text.unwrap().text
}

fn stage(b: &Broker, side: &Side) -> Option<Stage> {
    b.away(side.db).unwrap().get(&SPACE).copied()
}

fn wait_for(b: &Broker, side: &Side, time: Duration, wanted: impl Fn(Option<Stage>) -> bool) {
    let events = b.space_events().unwrap();
    let end = Instant::now() + time;
    loop {
        let now = stage(b, side);
        if wanted(now) {
            return;
        }
        assert!(Instant::now() < end, "still {now:?}");
        events.next(Duration::from_millis(200));
    }
}

fn join(sides: &[Side; 2], brokers: &[Broker; 2], count: u64) {
    let text = invited(sides, brokers, count);
    let joining = brokers[1].join(&text).unwrap().unwrap();
    assert_eq!((joining.database, joining.space), (sides[1].db, SPACE));
    wait_for(&brokers[1], &sides[1], REACHED, |stage| {
        stage == Some(Stage::Joined)
    });
}

#[test]
fn a_person_looks_at_an_invitation_and_joins() {
    let sides = two_homes("join");
    let brokers = sides.each_ref().map(Side::open);
    let [a, b] = &brokers;
    let text = invited(&sides, &brokers, 50);
    let looked = b.look(&text, REACHED).unwrap();
    let preview = Preview {
        database: sides[1].db,
        space: SPACE,
        name: "Family".into(),
        app: "Tasks".into(),
        members: 1,
        rows: 50,
    };
    assert_eq!(looked, Looked::Preview(preview));
    // That was not joining.
    assert!(b.away(sides[1].db).unwrap().is_empty());
    assert_eq!(b.spaces(sides[1].db).unwrap(), []);
    assert_eq!(devices(a, sides[0].db), 1);
    assert_eq!(
        a.look(&text, REACHED).unwrap(),
        Looked::Cannot(Obstacle::IsHere)
    );

    b.join(&text).unwrap().unwrap();
    assert_eq!(b.join(&text).unwrap(), Err(Obstacle::IsHere));
    wait_for(b, &sides[1], REACHED, |stage| stage == Some(Stage::Joined));
    until(|| b.members(sides[1].db, SPACE).unwrap().is_some());
    rows(b, 50);
    // Both write, and hear from each other.
    for (n, b) in brokers.iter().enumerate() {
        let app = save(b, 1_000 * (n as u64 + 1), 10);
        success(b, app);
    }
    settle(&sides, &brokers);
    for b in brokers {
        rows(&b, 70);
        assert_eq!(devices(&b, sides[0].db), 2);
        nothing_refused(&b);
        b.shutdown();
    }
    same(&sides);
}

#[test]
fn invitations_that_are_not_valid_get_the_same_answer() {
    let sides = two_homes("invalid");
    let brokers = sides.each_ref().map(Side::open);
    let [a, b] = &brokers;
    let good = invited(&sides, &brokers, 0);
    let mut invitation = Invitation::from_text(&good).unwrap();
    // Somebody has made one up.
    invitation.secret = InviteSecret::from_bytes([1; 32]);
    let wrong = invitation.to_text().unwrap();
    assert_eq!(b.look(&wrong, REACHED).unwrap(), Looked::Refused);
    // And one for another space of the same device.
    let mut invitation = Invitation::from_text(&good).unwrap();
    invitation.space += 1;
    let other = invitation.to_text().unwrap();
    assert_eq!(b.look(&other, REACHED).unwrap(), Looked::Refused);
    b.join(&wrong).unwrap().unwrap();
    wait_for(b, &sides[1], REACHED, |stage| stage == Some(Stage::Refused));
    assert!(b.look("frt", REACHED).is_err());

    // The right one still works after that, but only once.
    b.join(&good).unwrap().unwrap();
    wait_for(b, &sides[1], REACHED, |stage| stage == Some(Stage::Joined));
    let person = b.person().unwrap();
    a.remove_member(sides[0].db, SPACE, person).unwrap();
    until(|| b.was_removed(sides[1].db, SPACE).unwrap());
    // Nobody is asked about this one.
    assert_eq!(b.join(&good).unwrap(), Err(Obstacle::WasRemoved));
    assert_eq!(b.leave(sides[1].db, SPACE).unwrap(), Ok(()));
    wait_for(b, &sides[1], REACHED, |stage| stage == Some(Stage::Gone));
    assert_eq!(b.spaces(sides[1].db).unwrap(), []);
    assert_eq!(b.join(&good).unwrap(), Err(Obstacle::WasRemoved));
    for b in brokers {
        b.shutdown();
    }
}

#[test]
fn another_schema_stops_a_join_before_anybody_is_asked() {
    let sides = two_homes("schema");
    let a = sides[0].open();
    a.create_space_numbered(sides[0].db, SPACE).unwrap();
    let text = a
        .invite(sides[0].db, SPACE, "Family", Role::Writer)
        .unwrap();
    // Nobody could answer now.
    a.shutdown();

    let home = Home::new("schema2");
    let b = home.open();
    let app = || "Tasks".to_owned();
    let needs = Obstacle::NeedsApp {
        app: app(),
        version: 1,
    };
    assert_eq!(b.join(&text.text).unwrap(), Err(needs));
    let schema = SCHEMA.replace("title VARCHAR(200)", "title VARCHAR(300)");
    let package = home.signed("Tasks", 2, &define(), QUERY, &schema, 12);
    install(&b, package);
    let needs = Obstacle::NeedsVersion {
        app: app(),
        version: 1,
    };
    assert_eq!(needs.to_string(), "needs version 1 of Tasks");
    let looked = b.look(&text.text, REACHED).unwrap();
    assert_eq!(looked, Looked::Cannot(needs.clone()));
    assert_eq!(b.join(&text.text).unwrap(), Err(needs));
    assert_eq!(b.sync_status().unwrap().phase, Phase::Stopped);
    b.shutdown();
}

#[test]
fn whoever_does_not_answer_is_not_reached_and_a_join_waits_for_them() {
    let sides = two_homes("away");
    let brokers = sides.each_ref().map(Side::open);
    let text = invited(&sides, &brokers, 20);
    let [a, b] = brokers;
    a.shutdown();
    let short = Duration::from_millis(1_500);
    assert_eq!(b.look(&text, short).unwrap(), Looked::NotReached);
    until(|| b.sync_status().unwrap().phase == Phase::Stopped);
    // Somebody who joins meanwhile is not disturbed by the end of looking.
    thread::scope(|scope| {
        let looks = scope.spawn(|| b.look(&text, short).unwrap());
        thread::sleep(short / 2);
        b.join(&text).unwrap().unwrap();
        assert_eq!(looks.join().unwrap(), Looked::NotReached);
    });
    assert_eq!(stage(&b, &sides[1]), Some(Stage::Asking));
    assert_eq!(b.leave(sides[1].db, SPACE).unwrap(), Ok(()));

    // One that was given up can begin again, and then it goes on after a restart.
    b.join(&text).unwrap().unwrap();
    assert_eq!(b.leave(sides[1].db, SPACE).unwrap(), Ok(()));
    until(|| stage(&b, &sides[1]).is_none());
    b.join(&text).unwrap().unwrap();
    b.shutdown();
    let b = sides[1].open();
    assert_eq!(stage(&b, &sides[1]), Some(Stage::Asking));
    until(|| phase(&b, &sides[1]) == Phase::Running);
    until(|| phase(&b, &sides[1]) == Phase::Stopped);
    let a = sides[0].open();
    wait_for(&b, &sides[1], REACHED, |stage| stage == Some(Stage::Joined));
    rows(&b, 20);
    for b in [a, b] {
        b.shutdown();
    }
}

#[test]
fn whoever_leaves_while_no_owner_is_there_is_removed_later() {
    let sides = two_homes("leave");
    let brokers = leaves_and_is_removed_later(&sides, Duration::from_secs(3));
    // Nobody is left to talk to.
    until(|| {
        let mut phases = brokers.iter().map(|b| b.sync_status().unwrap().phase);
        phases.all(|phase| phase == Phase::Stopped)
    });
    let [a, b] = brokers;
    b.shutdown();
    let b = sides[1].open();
    assert_eq!(stage(&b, &sides[1]), Some(Stage::Gone));
    for b in [a, b] {
        b.shutdown();
    }
}

/// The owner has not learned yet how to recognize the other one, which is a stranger there.
#[test]
fn whoever_leaves_directly_after_joining_is_removed_too() {
    let sides = two_homes("soon");
    let [a, b] = leaves_and_is_removed_later(&sides, Duration::ZERO);
    until(|| {
        let mut phases = [&a, &b].map(|b| b.sync_status().unwrap().phase).into_iter();
        phases.all(|phase| phase == Phase::Stopped)
    });
    for b in [a, b] {
        b.shutdown();
    }
}

fn leaves_and_is_removed_later(sides: &[Side; 2], stays: Duration) -> [Broker; 2] {
    let brokers = sides.each_ref().map(Side::open);
    join(sides, &brokers, 30);
    thread::sleep(stays);
    settle(sides, &brokers);
    let [a, b] = brokers;
    let db = sides[0].db;
    // The home cannot leave.
    assert_eq!(a.leave(db, SPACE).unwrap(), Err(CannotLeave::IsHome));
    a.shutdown();

    assert_eq!(b.leave(db, SPACE).unwrap(), Ok(()));
    let left = Stage::Leaving { is_deleted: true };
    wait_for(&b, &sides[1], REACHED, |stage| stage == Some(left));
    assert_eq!(b.spaces(db).unwrap(), []);
    rows(&b, 0);
    // The store does not have to run for that, and it goes on after a restart.
    until(|| phase(&b, &sides[1]) == Phase::Stopped);
    b.shutdown();
    let b = sides[1].open();
    until(|| phase(&b, &sides[1]) == Phase::Running);
    until(|| phase(&b, &sides[1]) == Phase::Stopped);

    let a = sides[0].open();
    wait_for(&b, &sides[1], REACHED, |stage| stage == Some(Stage::Gone));
    until(|| devices(&a, db) == 1);
    assert_eq!(a.members(db, SPACE).unwrap().unwrap().len(), 1);
    [a, b]
}

/// The exit check of phase G. The services and stores of both sides are killed in turn, and with them
/// the connection between them.
#[test]
fn a_join_with_many_rows_survives_twenty_breaks_while_the_other_side_writes() {
    let sides = two_homes("many");
    let brokers = sides.each_ref().map(Side::open);
    let text = invited(&sides, &brokers, MANY);
    let mut writer = Writer::new(&brokers[0], 1_000_000);
    let begun = Instant::now();
    brokers[1].join(&text).unwrap().unwrap();
    let (mut breaks, mut last, mut begins) = (0, 0, 0);
    let mut while_copying = 0;
    while breaks < KILLS {
        assert!(begun.elapsed() < Duration::from_secs(100), "{breaks}");
        writer.go_on(&brokers[0]);
        match stage(&brokers[1], &sides[1]) {
            Some(Stage::Copying { done, .. }) => {
                // Whatever has arrived is never copied again.
                begins += u32::from(done < last);
                if done != last {
                    let n = (breaks % 2) as usize;
                    let pid = if breaks % 4 < 2 {
                        brokers[n].sync_pid()
                    } else {
                        brokers[n].store_pid(&frt_package::format_hex_32(&sides[n].db))
                    };
                    let is_killed = u32::from(kill(pid));
                    (breaks, while_copying) = (breaks + is_killed, while_copying + is_killed);
                }
                last = done;
            }
            Some(Stage::Joined) => {
                breaks += u32::from(kill(brokers[1].sync_pid()));
            }
            _ => {}
        }
        thread::sleep(Duration::from_millis(5));
    }
    println!("{breaks} breaks, {while_copying} of them while copying, {begins} from the beginning");
    // Without optimization, there are too few rows for all of them.
    let enough = if cfg!(debug_assertions) { 1 } else { KILLS };
    assert!(while_copying >= enough);
    let time = Duration::from_secs(60);
    wait_for(&brokers[1], &sides[1], time, |stage| {
        stage == Some(Stage::Joined)
    });
    println!("joined after {:?}", begun.elapsed());
    success_within(&brokers[0], writer.launch, REACHED);
    settle(&sides, &brokers);
    for b in brokers {
        b.shutdown();
    }
    let have = same(&sides);
    println!("{have:?}");
}

/// Bob is off when Ana renames herself. What he calls her himself counts more, and only for him.
#[test]
fn a_person_renames_herself_while_the_other_one_is_off() {
    let sides = two_sides("names");
    let [bob, ana] = &sides;
    let db = bob.db;
    let b = bob.open();
    assert_eq!(b.my_name().unwrap(), None);
    b.set_my_name("Bob").unwrap();
    until(|| b.members(db, SPACE).unwrap().is_some());
    let decision = b.set_space_name(db, SPACE, "Kitchen").unwrap();
    assert!(matches!(decision, Decision::Saved { .. }), "{decision:?}");
    for wrong in ["", " Bob", "a\nb", "Bob\u{202e}", &"x".repeat(65)] {
        let err = b.set_my_name(wrong).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidInput);
        assert!(b.set_space_name(db, SPACE, wrong).is_err());
    }
    b.shutdown();

    let a = ana.open();
    for name in ["Ana", "Anna"] {
        a.set_my_name(name).unwrap();
        assert_eq!(a.my_name().unwrap().as_deref(), Some(name));
    }
    a.shutdown();

    let brokers = sides.each_ref().map(Side::open);
    let names = |b: &Broker| {
        let all = b.member_names(db, SPACE).unwrap().into_iter();
        let mut all: Vec<_> = all.map(|one| (one.text, one.by, one.same)).collect();
        all.sort_by(|a, b| a.0.cmp(&b.0));
        all
    };
    let itself = |text: &str| (text.to_string(), NamedBy::Itself, false);
    for b in &brokers {
        until(|| names(b) == [itself("Anna"), itself("Bob")]);
        until(|| b.space_name(db, SPACE).unwrap().text == "Kitchen");
        assert_eq!(b.space_name(db, SPACE).unwrap().by, NamedBy::Owner);
    }
    // Only an owner names the space.
    assert!(brokers[1].set_space_name(db, SPACE, "Mine").is_err());

    let her = brokers[1].person().unwrap();
    brokers[0].set_name_of(her, Some("Sister")).unwrap();
    let sister = ("Sister".to_string(), NamedBy::User, false);
    assert_eq!(names(&brokers[0]), [itself("Bob"), sister.clone()]);
    // A name of a running computer arrives, too.
    brokers[1].set_my_name("Bob").unwrap();
    let bob_twice = ("Bob".to_string(), NamedBy::Itself, true);
    until(|| names(&brokers[1]) == [bob_twice.clone(), bob_twice.clone()]);
    brokers[0].set_name_of(her, None).unwrap();
    until(|| names(&brokers[0]) == [bob_twice.clone(), bob_twice.clone()]);
    brokers[0].set_name_of(her, Some("Sister")).unwrap();
    for b in brokers {
        nothing_refused(&b);
        b.shutdown();
    }
    // All of it is still there, and no store has to start for it.
    let b = bob.open();
    assert_eq!(names(&b), [itself("Bob"), sister]);
    assert_eq!(b.space_name(db, SPACE).unwrap().text, "Kitchen");
    b.shutdown();
}

// Another device of the same person.

/// Like `until`, for what takes longer than a few seconds.
#[track_caller]
fn until_later(mut f: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(40);
    while !f() {
        assert!(Instant::now() < end, "timed out");
        thread::sleep(Duration::from_millis(50));
    }
}

/// The digits on a device, and whether it is the old one.
#[track_caller]
fn digits(b: &Broker) -> (String, bool) {
    until(|| !matches!(b.pairing().unwrap(), Some(PairingState::Connecting)));
    until(|| !matches!(b.pairing().unwrap(), Some(PairingState::Waiting { .. })));
    match b.pairing().unwrap() {
        Some(PairingState::Compare { digits, is_old }) => (digits, is_old),
        other => panic!("{other:?}"),
    }
}

/// Until the user has to compare the digits.
#[track_caller]
fn begin_pair(old: &Broker, new: &Broker) {
    let code = new.pairing_code().unwrap();
    old.pair_with(&format!(" {code}\n")).unwrap();
    let (shown, is_old) = digits(old);
    assert!(is_old);
    assert_eq!(digits(new), (shown, false));
}

#[track_caller]
fn pair(old: &Broker, new: &Broker, spaces: u32) {
    begin_pair(old, new);
    old.agree_to_pair(true).unwrap();
    for b in [old, new] {
        until(|| !matches!(b.pairing().unwrap(), Some(PairingState::Giving)));
        until(|| !matches!(b.pairing().unwrap(), Some(PairingState::Compare { .. })));
        assert_eq!(b.pairing().unwrap(), Some(PairingState::Done { spaces }));
        b.stop_pairing().unwrap();
        assert_eq!(b.pairing().unwrap(), None);
    }
}

#[track_caller]
fn why_failed(b: &Broker) -> String {
    let failed = || match b.pairing().unwrap() {
        Some(PairingState::Failed { reason }) => Some(reason),
        _ => None,
    };
    until(|| failed().is_some());
    failed().unwrap()
}

/// Ana owns a space, and Bob has one of his own in which Ana only writes. Her second computer gets both.
#[test]
fn another_device_of_a_person_gets_all_their_spaces() {
    const OTHER: u64 = 8;
    let sides = homes("pair", [true; 3]);
    let brokers = sides.each_ref().map(Side::open);
    let [ana, bob, second] = &brokers;
    let db = sides[0].db;
    ana.set_my_name("Ana").unwrap();
    ana.name_device(ana.connection_key().unwrap(), Some("Desktop"))
        .unwrap();
    second.set_my_name("Nobody").unwrap();
    ana.create_space_numbered(db, SPACE).unwrap();
    success(ana, save(ana, 0, 10));
    bob.create_space_numbered(db, OTHER).unwrap();
    let text = bob.invite(db, OTHER, "Bob's", Role::Writer).unwrap().text;
    ana.join(&text).unwrap().unwrap();
    until(|| ana.members(db, OTHER).unwrap().is_some());

    let before = second.person().unwrap();
    assert_ne!(before, ana.person().unwrap());
    begin_pair(ana, second);
    // The new device cannot agree, and until the old one does, it is nobody else's.
    assert!(second.agree_to_pair(true).is_err());
    assert_eq!(second.person().unwrap(), before);
    ana.stop_pairing().unwrap();
    why_failed(second);

    pair(ana, second, 2);
    assert_eq!(second.person().unwrap(), ana.person().unwrap());
    assert_eq!(second.my_name().unwrap().as_deref(), Some("Ana"));
    for space in [SPACE, OTHER] {
        // The home of one of them is not the computer that it is paired with, so it asks twice.
        until_later(|| second.members(db, space).unwrap().is_some());
    }
    rows(second, 10);
    success(second, save(second, 100, 10));
    until_later(|| {
        let app = script(ana, 1, &["open tasks", &format!("rows 0 20 {SPACE}")]);
        let exit = ana.wait_app(app, Duration::from_secs(20)).unwrap();
        exit.is_some_and(|exit| exit.code() == Some(0))
    });
    // For Bob, it is the same person with one more device.
    until(|| {
        let members = bob.members(db, OTHER).unwrap().unwrap();
        let ana = ana.person().unwrap();
        let her = members.iter().find(|member| member.person == ana).unwrap();
        members.len() == 2 && her.devices.len() == 2
    });

    // Each of her computers knows the other one.
    let key = second.connection_key().unwrap();
    until(|| {
        let all = ana.own_devices().unwrap();
        all.len() == 2 && all[1].spaces == 2 && all[1].last_contact_ms.is_some()
    });
    let all = ana.own_devices().unwrap();
    assert!(all[0].is_here && !all[1].is_here);
    assert_eq!(
        (all[0].name.as_deref(), all[1].connection),
        (Some("Desktop"), key)
    );
    ana.name_device(key, Some("Laptop")).unwrap();
    assert_eq!(
        ana.own_devices().unwrap()[1].name.as_deref(),
        Some("Laptop")
    );
    assert_eq!(
        second.own_devices().unwrap()[1].name.as_deref(),
        Some("Desktop")
    );

    // A space that has come since goes over with another code, and nothing else changes.
    ana.create_space_numbered(db, 9).unwrap();
    until(|| ana.spaces(db).unwrap().len() == 3);
    pair(ana, second, 3);
    until(|| second.members(db, 9).unwrap().is_some());

    until(|| second.own_devices().unwrap()[1].spaces == 3);
    // The home of a space stays, so the desktop can only go from the one of Bob.
    let removed = second.remove_own_device(ana.connection_key().unwrap());
    let mut removed = removed.unwrap();
    removed.kept.sort_by_key(|(space, _)| *space);
    let homes = [SPACE, 9].map(|space| ((db, space), Kept::IsHome));
    assert_eq!((removed.spaces, removed.kept), (1, homes.to_vec()));
    until(|| ana.was_removed(db, OTHER).unwrap());
    let removed = ana.remove_own_device(key).unwrap();
    assert_eq!((removed.spaces, removed.kept), (2, vec![]));
    until(|| second.was_removed(db, SPACE).unwrap() && second.was_removed(db, 9).unwrap());
    assert_eq!(ana.own_devices().unwrap().len(), 1);
    assert!(
        ana.remove_own_device(ana.connection_key().unwrap())
            .is_err()
    );
    for b in brokers {
        nothing_refused(&b);
        b.shutdown();
    }
}

/// Ana pairs a laptop while the home of a space is off. The laptop waits for it, and is stolen.
#[test]
fn a_lost_computer_does_not_get_in_when_the_home_returns() {
    const OTHER: u64 = 8;
    let sides = homes("lost", [true; 3]);
    let [ana, bob, laptop] = sides.each_ref().map(Side::open);
    let db = sides[0].db;
    ana.create_space_numbered(db, SPACE).unwrap();
    bob.create_space_numbered(db, OTHER).unwrap();
    let text = bob.invite(db, OTHER, "Bob's", Role::Writer).unwrap().text;
    ana.join(&text).unwrap().unwrap();
    until(|| ana.members(db, OTHER).unwrap().is_some());
    bob.shutdown();

    pair(&ana, &laptop, 2);
    let stage = |laptop: &Broker| laptop.away(db).unwrap().get(&OTHER).copied();
    until_later(|| stage(&laptop) == Some(Stage::WaitingForHome));
    let lost = laptop.connection_key().unwrap();
    until_later(|| {
        let devices = ana.space_state(db, SPACE).unwrap().devices;
        devices.iter().any(|one| one.connection == Some(lost.0))
    });
    for b in [ana, laptop] {
        b.shutdown();
    }

    // While the store does not open, nobody knows who is in its spaces.
    let data = sides[0].folder().join("data.pax");
    let aside = sides[0].home.0.join("aside");
    fs::rename(&data, &aside).unwrap();
    fs::write(&data, "broken").unwrap();
    let ana = sides[0].open();
    let mut removed = ana.remove_own_device(lost).unwrap();
    removed.kept.sort_by_key(|(space, _)| *space);
    let both = [SPACE, OTHER].map(|space| ((db, space), Kept::Failed));
    assert_eq!((removed.spaces, removed.kept), (0, both.to_vec()));
    // So it stays in the list, and the user can try again.
    let all = ana.own_devices().unwrap();
    assert!(all.iter().any(|device| device.connection == lost));
    ana.shutdown();
    fs::rename(&aside, &data).unwrap();

    let ana = sides[0].open();
    let removed = ana.remove_own_device(lost).unwrap();
    assert_eq!(
        (removed.spaces, removed.kept, removed.offered),
        (2, vec![], 0)
    );
    assert_eq!(ana.own_devices().unwrap().len(), 1);
    // Bob confirms both that it was let in and that it was removed.
    let bob = sides[1].open();
    until_later(|| {
        let state = ana.space_state(db, OTHER).unwrap();
        state.own_last > 0 && state.confirmed_through == state.own_last
    });
    let members = bob.members(db, OTHER).unwrap().unwrap();
    assert_eq!(members.len(), 2);
    assert!(members.iter().all(|member| member.devices.len() == 1));

    // Now somebody turns the laptop on, and it asks for both spaces again.
    let laptop = sides[2].open();
    until_later(|| laptop.was_removed(db, SPACE).unwrap());
    for _ in 0..50 {
        assert!(laptop.members(db, OTHER).unwrap().is_none());
        thread::sleep(Duration::from_millis(100));
    }
    for b in [ana, bob, laptop] {
        b.shutdown();
    }
}

#[test]
fn nothing_goes_over_without_the_same_digits() {
    let sides = homes("digits", [true; 2]);
    let brokers = sides.each_ref().map(Side::open);
    let [ana, other] = &brokers;
    let before = other.person().unwrap();
    assert!(ana.agree_to_pair(true).is_err());
    assert!(ana.pair_with("FRT").is_err());
    let own = ana.pairing_code().unwrap();
    assert!(ana.pair_with(&own).is_err());

    begin_pair(ana, other);
    ana.agree_to_pair(false).unwrap();
    why_failed(ana);
    why_failed(other);
    // It is over, also if the user changes their mind.
    assert!(ana.agree_to_pair(true).is_err());

    begin_pair(ana, other);
    assert!(kill(ana.sync_pid()));
    why_failed(ana);
    // It notices that only after some time.
    until_later(|| matches!(other.pairing().unwrap(), Some(PairingState::Failed { .. })));
    assert_eq!(other.person().unwrap(), before);

    // A computer with spaces of its own stays whose it is.
    other.create_space_numbered(sides[1].db, SPACE).unwrap();
    until(|| other.members(sides[1].db, SPACE).unwrap().is_some());
    ana.pair_with(&other.pairing_code().unwrap()).unwrap();
    assert!(why_failed(other).contains("another person"));
    why_failed(ana);
    assert_eq!(other.person().unwrap(), before);
    for b in brokers {
        nothing_refused(&b);
        b.shutdown();
    }
}

/// The app of the space is missing on the new device, which also ends before it comes.
#[test]
fn a_space_waits_on_another_device_until_its_app_is_there() {
    let sides = homes("waits", [true, false]);
    let brokers = sides.each_ref().map(Side::open);
    let [ana, second] = brokers;
    let db = sides[0].db;
    ana.create_space_numbered(db, SPACE).unwrap();
    success(&ana, save(&ana, 0, 10));
    pair(&ana, &second, 1);
    second.shutdown();
    let second = sides[1].open();
    assert_eq!(second.person().unwrap(), ana.person().unwrap());
    let app = sides[1].home.pack("Tasks", 1, &define(), QUERY);
    assert_eq!(install(&second, app), 1);
    until(|| second.members(db, SPACE).unwrap().is_some());
    rows(&second, 10);
    for b in [ana, second] {
        nothing_refused(&b);
        b.shutdown();
    }
}
