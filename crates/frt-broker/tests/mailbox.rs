//! A space with a server of its own: real brokers, stores and sync services in their sandboxes, and a
//! real server. The computers are almost never on at the same time.
#![cfg(all(target_os = "linux", target_arch = "x86_64"))]

mod common;

use common::sides::*;
use common::*;
use frt_broker::person::Person;
use frt_broker::{Broker, CannotUse, ServerState};
use frt_server::RunningServer;
use frt_server::config::ServerConfig;
use frt_server::engine::EngineStats;
use frt_store::outside::Stage;
use frt_store::own::Role;
use frt_store::sync::Decision;
use frt_sync::crypto::SpaceTag;
use frt_sync::decide::Wish;
use frt_sync::identity::Invitation;
use frt_sync::server::Server;
use std::collections::BTreeSet;
use std::net::{Ipv4Addr, SocketAddr, UdpSocket};
use std::path::PathBuf;
use std::time::{Duration, Instant};
use std::{fs, thread};
use tokio::runtime::Runtime;

/// The server of a test.
struct TestServer {
    runtime: Runtime,
    server: Option<RunningServer>,
    folder: PathBuf,
    code: String,
}

impl TestServer {
    fn new(tag: &str) -> Self {
        let folder = std::env::temp_dir().join(format!("frt-server-{tag}-{}", std::process::id()));
        fs::create_dir(&folder).unwrap();
        let config = ServerConfig {
            data_dir: folder.clone(),
            bind_ip: Ipv4Addr::LOCALHOST.into(),
            port: 0,
            ..ServerConfig::default()
        };
        let runtime = Runtime::new().unwrap();
        let server = runtime.block_on(RunningServer::start_in_process(&config));
        let server = server.unwrap();
        let code = server.first_start.as_ref().unwrap().encoded_code.clone();
        Self {
            runtime,
            server: Some(server),
            folder,
            code,
        }
    }

    fn server(&self) -> &RunningServer {
        self.server.as_ref().unwrap()
    }

    fn stats(&self) -> EngineStats {
        self.runtime.block_on(self.server().stats()).unwrap()
    }

    /// Everything that it has saved for the spaces. It is off after that.
    fn files(&mut self) -> Vec<(PathBuf, Vec<u8>)> {
        let server = self.server.take().unwrap();
        self.runtime.block_on(server.shutdown());
        let (mut folders, mut files) = (vec![self.folder.join("mailbox")], vec![]);
        while let Some(folder) = folders.pop() {
            for entry in fs::read_dir(folder).unwrap() {
                let path = entry.unwrap().path();
                match path.is_dir() {
                    true => folders.push(path),
                    false => files.push((path.clone(), fs::read(path).unwrap())),
                }
            }
        }
        files
    }

    /// The services may talk to nobody else than this.
    fn name_to(&self, sides: &mut [Side]) {
        let key = frt_package::format_hex_32(&self.server().server_key.0);
        instead(sides, &key, self.server().bound_addr);
    }
}

impl Drop for TestServer {
    fn drop(&mut self) {
        if let Some(server) = self.server.take() {
            self.runtime.block_on(server.shutdown());
        }
        let _ = fs::remove_dir_all(&self.folder);
    }
}

fn instead(sides: &mut [Side], key: &str, address: SocketAddr) {
    for side in sides {
        side.args.push("--instead".into());
        side.args.push(format!("{key}={address}").into());
    }
}

/// Like `until`, for what takes longer than a few seconds.
#[track_caller]
fn until_later(what: &str, mut f: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(40);
    while !f() {
        assert!(Instant::now() < end, "timed out: {what}");
        thread::sleep(Duration::from_millis(20));
    }
}

fn state(b: &Broker, side: &Side) -> Option<ServerState> {
    b.server_state(side.db, SPACE).unwrap()
}

/// How many rows the app sees.
fn visible(b: &Broker) -> usize {
    let app = script(b, 1, &["open tasks", &format!("ids 0 {SPACE}")]);
    let out = success_within(b, app, Duration::from_secs(20));
    out.split_whitespace().next().unwrap().parse().unwrap()
}

fn write(b: &Broker, first: u64, count: u64) {
    let save = format!("save tasks tasks {SPACE} {first} {count}");
    success(b, script(b, 1, &[&save]));
}

/// Whether nothing is saved on the server anymore.
fn is_quiet(server: &TestServer) -> bool {
    let before = server.stats().total_commits;
    thread::sleep(Duration::from_millis(1_500));
    server.stats().total_commits == before
}

/// Write five rows and give the server the time to save them. The number of its pieces says nothing: a
/// device confirms old ones at any time within 30 seconds, and then they are deleted. Whoever comes
/// next shows whether all is there.
fn write_and_bring(b: &Broker, side: &Side, server: &TestServer) {
    until_later("ready", || {
        state(b, side).is_some_and(|it| it.reachable && it.is_ready) && is_quiet(server)
    });
    let before = server.stats().total_commits;
    write(b, 1, 5);
    until_later("brought", || {
        server.stats().total_commits > before && is_quiet(server)
    });
}

/// A space that this one has made, with the server and all the others in it. All are off again.
fn team<const N: usize>(tag: &str, home: usize) -> ([Side; N], TestServer) {
    team_of(tag, home, home)
}

/// The same, but `boss` is an owner too, and enters the server.
fn team_of<const N: usize>(tag: &str, home: usize, boss: usize) -> ([Side; N], TestServer) {
    let server = TestServer::new(tag);
    let mut sides = homes(tag, [true; N]);
    server.name_to(&mut sides);
    let brokers = sides.each_ref().map(Side::open);
    let (b, db) = (&brokers[home], sides[home].db);
    b.create_space_numbered(db, SPACE).unwrap();
    assert!(state(b, &sides[home]).is_none());
    let wrong = b.set_server(db, SPACE, "no such code").unwrap();
    assert!(matches!(wrong, Err(CannotUse::Code(_))), "{wrong:?}");
    let join = |n: usize, role| {
        let text = b.invite(db, SPACE, "Family", role).unwrap().text;
        brokers[n].join(&text).unwrap().unwrap();
        until_later("joined", || {
            brokers[n].away(db).unwrap().get(&SPACE) == Some(&Stage::Joined)
        });
        Invitation::from_text(&text).unwrap().server
    };
    if boss != home {
        assert!(join(boss, Role::Owner).is_none());
    }
    let decision = brokers[boss].set_server(db, SPACE, &server.code);
    let decision = decision.unwrap().unwrap();
    assert!(matches!(decision, Decision::Saved { .. }), "{decision:?}");
    until_later("the server knows the space", || {
        state(b, &sides[home]).is_some_and(|it| it.is_ready)
    });
    for n in (0..N).filter(|&n| n != home && n != boss) {
        let named = join(n, Role::Writer).unwrap();
        assert_eq!(named.key.0, server.server().server_key.0);
    }
    for (b, side) in brokers.iter().zip(&sides) {
        until_later("all know each other and the server", || {
            let members = b.members(db, SPACE).unwrap();
            members.is_some_and(|all| all.len() == N)
                && state(b, side).is_some_and(|it| it.is_ready && it.reachable)
                && b.space_state(db, SPACE).unwrap().devices.len() == N - 1
        });
    }
    // Until nothing happens anymore.
    until_later("quiet", || is_quiet(&server));
    for b in brokers {
        assert_eq!(b.sync_stats().unwrap().total, 0);
        b.shutdown();
    }
    (sides, server)
}

/// Ana writes and goes, then Bob comes.
#[test]
fn whoever_comes_later_gets_it_from_the_server() {
    let ([ana, bob], server) = team("later", 0);
    let a = ana.open();
    write_and_bring(&a, &ana, &server);
    a.shutdown();

    let b = bob.open();
    until_later("Bob has it", || visible(&b) == 5);
    let server_state = state(&b, &bob).unwrap();
    assert!(server_state.reachable && server_state.last_contact_ms.is_some());
    assert!(!server_state.is_leaving);
    // Nobody else was there.
    assert!((b.space_state(bob.db, SPACE).unwrap().devices.iter()).all(|other| !other.connected));
    b.shutdown();
}

/// The same, but Bob's computer decides the order.
#[test]
fn the_home_takes_changes_from_the_server_and_confirms_them() {
    let ([ana, bob], server) = team("home", 1);
    let a = ana.open();
    write_and_bring(&a, &ana, &server);
    let own = a.space_state(ana.db, SPACE).unwrap();
    assert!(own.confirmed_through < own.own_last);
    a.shutdown();

    let b = bob.open();
    until_later("Bob has it", || visible(&b) == 5);
    until_later("Bob has brought it", || is_quiet(&server));
    b.shutdown();

    let a = ana.open();
    until_later("Ana knows that it is final", || {
        let own = a.space_state(ana.db, SPACE).unwrap();
        own.confirmed_through == own.own_last
    });
    a.shutdown();
}

/// Eva's computer decides the order, and is off.
#[test]
fn what_waits_for_the_home_comes_after_it_was_on_once() {
    let ([ana, bob, eva], server) = team("waits", 2);
    let a = ana.open();
    write_and_bring(&a, &ana, &server);
    a.shutdown();

    let before = bob.have();
    let b = bob.open();
    let device = ana.identity_key();
    until_later("connected", || {
        state(&b, &bob).is_some_and(|it| it.reachable && it.is_ready)
    });
    thread::sleep(Duration::from_secs(2));
    assert_eq!(visible(&b), 0);
    b.shutdown();
    // It is there, but nobody has given it its place.
    let after = bob.have();
    assert_eq!(before.log_number, after.log_number);
    let seen = |have: &frt_sync::message::Have| have.seen.get(&device).copied().unwrap_or(0);
    assert!(seen(&after) > seen(&before), "{before:?}\n{after:?}");

    let e = eva.open();
    until_later("Eva has it", || visible(&e) == 5);
    until_later("Eva has brought it", || is_quiet(&server));
    e.shutdown();

    let b = bob.open();
    until_later("Bob sees it", || visible(&b) == 5);
    b.shutdown();
}

/// Ana removes Bob while he and Eva are off.
#[test]
fn a_new_key_waits_for_whoever_stays_and_not_for_whoever_was_removed() {
    let ([ana, bob, eva], server) = team("removed", 0);
    let b = bob.open();
    let his = b.person().unwrap();
    b.shutdown();
    let before = bob.have();

    let a = ana.open();
    write(&a, 1, 5);
    let decision = a.remove_member(ana.db, SPACE, his).unwrap();
    assert!(matches!(decision, Decision::Saved { .. }), "{decision:?}");
    write(&a, 100, 7);
    until_later("quiet", || {
        is_quiet(&server) && state(&a, &ana).is_some_and(|it| it.is_ready)
    });
    a.shutdown();

    let b = bob.open();
    until_later("the server does not know him", || {
        state(&b, &bob).is_some_and(|it| it.reachable && !it.is_ready)
    });
    thread::sleep(Duration::from_secs(2));
    assert_eq!(visible(&b), 0);
    b.shutdown();
    let after = bob.have();
    assert_eq!(
        (before.epoch, before.log_number),
        (after.epoch, after.log_number)
    );

    let e = eva.open();
    until_later("Eva has all of it", || visible(&e) == 12);
    until_later("and knows who is left", || {
        e.members(eva.db, SPACE).unwrap().unwrap().len() == 2
    });
    e.shutdown();
    assert!(eva.have().epoch > before.epoch);
}

/// What the log says about the server.
/// Whoever has the files of the server finds nobody and nothing in them. Eva is off all the time, so
/// nothing is deleted.
#[test]
fn the_files_of_the_server_say_nothing_about_the_space() {
    let ([ana, bob, _eva], mut server) = team("files", 0);
    let (a, b) = (ana.open(), bob.open());
    a.set_my_name("Ana Kowalska").unwrap();
    b.set_my_name("Bob Nowak").unwrap();
    let named = a.set_space_name(ana.db, SPACE, "Holidays").unwrap();
    assert!(matches!(named, Decision::Saved { .. }), "{named:?}");
    write(&a, 1, 5);
    write(&b, 100, 5);
    for (b, side) in [(&a, &ana), (&b, &bob)] {
        until_later("all have everything", || {
            let names = b.member_names(side.db, SPACE).unwrap();
            let has = |name| names.iter().any(|it| it.text == name);
            visible(b) == 10
                && has("Ana Kowalska")
                && has("Bob Nowak")
                && b.space_name(side.db, SPACE).unwrap().text == "Holidays"
        });
    }
    until_later("brought", || {
        is_quiet(&server)
            && [(&a, &ana), (&b, &bob)]
                .iter()
                .all(|(b, side)| state(b, side).is_some_and(|it| it.is_ready))
    });
    assert!(server.stats().total_pieces > 0);
    a.shutdown();
    b.shutdown();

    let mut secret: Vec<(String, Vec<u8>)> = Vec::new();
    for text in [
        "kowalska", "nowak", "holidays", "family", "tasks", "title", "row 1",
    ] {
        secret.push((text.into(), text.into()));
    }
    let mut known = Vec::new();
    for side in [&ana, &bob] {
        let identity = side.identity();
        let port = fs::read_to_string(side.home.0.join("sync/port")).unwrap();
        let first = port.trim().parse::<u16>().unwrap() as u8 | 0x80;
        for (what, key) in [
            ("a person", identity.person().0),
            ("a device", identity.device().0),
        ] {
            secret.push((what.into(), key.to_vec()));
            secret.push((what.into(), frt_package::format_hex_32(&key).into()));
        }
        secret.push(("an address".into(), vec![192, 0, 2, 1, first]));
        secret.push(("an address".into(), "192.0.2.1".into()));
        known.push(side.connection().public().0);
    }
    let files = server.files();
    let has = |needle: &[u8]| {
        let mut all = files.iter();
        all.any(|(_, bytes)| {
            let mut parts = bytes.windows(needle.len());
            parts.any(|part| part.eq_ignore_ascii_case(needle))
        })
    };
    // It needs these, so the search would find the others too.
    assert!(known.iter().all(|key| has(key)));
    let mut found = secret.iter().filter(|(_, needle)| has(needle));
    let found: Vec<_> = found.by_ref().map(|(what, _)| what).collect();
    assert!(found.is_empty(), "{found:?}");
}

fn entry(b: &Broker, side: &Side) -> Server {
    let state = b.space_state(side.db, SPACE).unwrap();
    Server::decode(&state.server.unwrap().entry).unwrap()
}

/// Bob has entered the server, and is off when Ana removes Eva. Later he is no longer an owner.
#[test]
fn every_owner_can_tell_the_server_who_belongs_to_the_space() {
    let ([ana, bob, eva], server) = team_of("owners", 0, 1);
    let (a, b) = (ana.open(), bob.open());
    let [hers, his] = [&a, &b].map(|broker| broker.person().unwrap());
    until_later("both have the key", || {
        let both = |broker, side| {
            entry(broker, side)
                .copies
                .keys()
                .eq([hers, his].iter().collect::<BTreeSet<_>>())
        };
        both(&a, &ana) && both(&b, &bob)
    });
    let e = eva.open();
    let evas = e.person().unwrap();
    e.shutdown();
    let first = entry(&b, &bob);
    b.shutdown();

    a.remove_member(ana.db, SPACE, evas).unwrap();
    write(&a, 1, 5);
    until_later("the server knows the new name", || {
        is_quiet(&server) && state(&a, &ana).is_some_and(|it| it.is_ready)
    });
    assert_eq!(entry(&a, &ana).signers, first.signers);
    a.shutdown();
    let b = bob.open();
    until_later("Bob has it", || visible(&b) == 5);
    b.shutdown();
    let e = eva.open();
    until_later("the server does not know Eva", || {
        state(&e, &eva).is_some_and(|it| it.reachable && !it.is_ready)
    });
    e.shutdown();

    // Nobody has to do anything for the next key.
    let a = ana.open();
    let role = Role::Writer;
    let decision = a.govern(ana.db, SPACE, Wish::SetRole { person: his, role });
    assert!(
        matches!(decision, Ok(Decision::Saved { .. })),
        "{decision:?}"
    );
    until_later("only Ana has the next key", || {
        let next = entry(&a, &ana);
        next.signers.len() == 2 && next.copies.keys().eq([&hers])
    });
    let next = entry(&a, &ana);
    let signs = |side: &Side, server: &Server| {
        let person = Person::open(&side.home.0.join("broker"), false).unwrap();
        let list = person.mailbox_list(server, SpaceTag([1; 32]), None, &[], false, 1);
        list.is_some()
    };
    assert!(signs(&ana, &next) && !signs(&bob, &next) && signs(&bob, &first));
    write(&a, 100, 7);
    until_later("the server knows the next key", || {
        is_quiet(&server) && state(&a, &ana).is_some_and(|it| it.is_ready)
    });
    a.shutdown();
    // He still is a member.
    let b = bob.open();
    until_later("Bob has all of it", || visible(&b) == 12);
    assert_eq!(entry(&b, &bob), next);
    b.shutdown();
}

#[test]
fn a_server_that_was_removed_keeps_nothing() {
    let ([ana, bob], server) = team("leaves", 0);
    assert_eq!(server.stats().total_active_spaces, 1);
    let a = ana.open();
    assert_eq!(
        a.set_server(ana.db, SPACE, &TestServer::new("other").code)
            .unwrap(),
        Err(CannotUse::HasServer)
    );
    a.remove_server(ana.db, SPACE).unwrap();
    until_later("Ana waits for Bob", || {
        state(&a, &ana).is_some_and(|it| it.is_leaving && it.reachable)
    });
    thread::sleep(Duration::from_secs(1));
    assert_eq!(server.stats().total_active_spaces, 1);
    a.shutdown();

    let b = bob.open();
    until_later("Bob knows it", || state(&b, &bob).is_none());
    b.shutdown();
    let a = ana.open();
    until_later("and then Ana ends it", || state(&a, &ana).is_none());
    assert_eq!(server.stats().total_active_spaces, 0);
    assert_eq!(server.stats().total_pieces, 0);
    a.shutdown();
}

/// Everything that comes to the address of a server is counted.
#[test]
fn a_space_without_a_server_contacts_none() {
    let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
    socket.set_nonblocking(true).unwrap();
    let mut packets = 0;
    let mut count = || {
        while socket.recv_from(&mut [0; 2_000]).is_ok() {
            packets += 1;
        }
        packets
    };
    // Its code is a real one, but somebody else is at its address.
    let server = TestServer::new("none");
    let mut sides = homes("none", [true; 2]);
    let key = frt_package::format_hex_32(&server.server().server_key.0);
    instead(&mut sides, &key, socket.local_addr().unwrap());
    let brokers = sides.each_ref().map(Side::open);
    let [a, b] = &brokers;
    let db = sides[0].db;
    a.create_space_numbered(db, SPACE).unwrap();
    let text = a.invite(db, SPACE, "Family", Role::Writer).unwrap().text;
    assert!(Invitation::from_text(&text).unwrap().server.is_none());
    b.join(&text).unwrap().unwrap();
    until_later("joined", || {
        b.away(db).unwrap().get(&SPACE) == Some(&Stage::Joined)
    });
    for n in 0..10 {
        write(a, n * 10, 5);
    }
    until_later("Bob has it", || visible(b) == 50);
    thread::sleep(Duration::from_secs(2));
    assert_eq!(count(), 0);

    // The same socket counts as soon as the space has the server.
    a.set_server(db, SPACE, &server.code).unwrap().unwrap();
    until_later("packets", || count() > 0);
    for b in brokers {
        b.shutdown();
    }
}
