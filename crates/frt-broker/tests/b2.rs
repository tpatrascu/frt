//! Package management against real sandboxed checkers, stores and apps.
#![cfg(all(target_os = "linux", target_arch = "x86_64"))]

mod common;

use common::*;
use frt_broker::{
    Broker, Choices, Update,
    grants::now_unix_secs,
    proto::{AppLimits, GrantUntil},
    state::StateStore,
};
use frt_package::{self as pkg, SigningKey, format_hex_32, format_publisher_key};
use frt_store::sync::Decision;
use frt_sync::{
    crypto::{DeviceSecret, PersonSecret},
    decide::Wish,
    governance::Role,
    identity::DeviceCert,
};
use std::{
    fs,
    os::unix::fs::FileExt,
    path::PathBuf,
    thread,
    time::{Duration, Instant},
};

#[test]
fn signed_install_update_launch_and_revoke() {
    let home = Home::on_disk("launch");
    home.with_app();
    let b = home.open();
    assert!(Broker::open(&home.0, Home::paths()).is_err());
    let package = home.pack(
        "Tasks",
        1,
        DEFINE,
        "-- frt queries 1\n-- query 0:\nSELECT title FROM tasks;",
    );
    let offer = b.offer(&package).unwrap();
    assert!(offer.new_publisher());
    assert_eq!(offer.unavailable().len(), 1);
    let db = offer.manifest().databases[0].target.id();
    let mut choices = offer.choices().clone();
    let choice = choices.databases.get_mut("tasks").unwrap();
    choice.spaces = Some(vec![7]);
    choice
        .accepted_optional
        .push(offer.manifest().databases[0].optional[0].clone());
    let app = b.accept(offer, choices).unwrap();
    let installed = b.state().unwrap();
    assert_eq!(installed.generation, 2);
    assert!(b.offer(&package).is_err());
    b.create_space_numbered(db, 7).unwrap();
    let hold = hold(&b, app, "tasks", 3);
    until(|| b.open_channel_count() == 3);
    let hash = b.launched_package(hold).unwrap().unwrap();
    let narrower = narrow();
    let update = home.pack("Tasks", 2, &narrower, QUERY);
    assert!(matches!(b.update(&update).unwrap(),Update::Installed(a) if a==app));
    assert_eq!(b.state().unwrap().generation, 3);
    assert_eq!(b.launched_package(hold).unwrap(), Some(hash));
    assert_eq!(b.open_channel_count(), 3);
    let rights = b.store_apps(db).unwrap().remove(0).grant;
    assert_eq!(rights.spaces, Some(vec![7]));
    assert_eq!(rights.tables[0].read, ["space", "id"]);
    assert!(rights.tables[0].update.is_empty());
    success(&b, run(&b, app, &["--bench-first-query", "tasks"]));
    until(|| b.open_channel_count() == 3);
    let grant = installed.grants[0].id;
    let outcome = b.revoke(grant).unwrap();
    assert_eq!(outcome.closed_channels.len(), 3);
    assert!(success(&b, hold).contains(&format!("revoked {grant}")));
    assert!(!b.has_active_grant(app, db));
    assert!(b.store_apps(db).unwrap().is_empty());
    assert_eq!(b.open_channel_count(), 0);
    success(&b, run(&b, app, &["--request-denied", "tasks"]));
    assert_eq!(b.store_stats(&format_hex_32(&db)).unwrap().total, 0);
    drop(b);
    let b = home.open();
    assert!(b.state().unwrap().grants.is_empty());
    assert!(b.store_apps(db).unwrap().is_empty());
    b.remove_app(app).unwrap();
    assert!(b.start_app(app).is_err());
    assert_eq!(
        b.accept(b.offer(update).unwrap(), Choices::default())
            .unwrap(),
        app
    );
}

#[test]
fn offers_preserve_choices_and_dropped_databases_lose_rights() {
    let home = Home::new("offers");
    let b = home.open();
    assert!(b.offer(home.pack("Reports", 1, &uses(), QUERY)).is_err());
    let bad = QUERY.replace("SELECT id", "SELECT archived");
    assert!(b.offer(home.pack("Tasks", 1, DEFINE, &bad)).is_err());
    let path = home.pack("Tasks", 1, DEFINE, QUERY);
    let mut damaged = fs::read(&path).unwrap();
    damaged.push(42);
    fs::write(home.0.join("bad"), damaged).unwrap();
    assert!(b.offer(home.0.join("bad")).is_err());
    b.offer(&path).unwrap().decline().unwrap();
    assert_eq!(fs::read_dir(home.0.join("apps")).unwrap().count(), 0);
    assert!(!home.0.join("broker/state").exists());
    let stale = b.offer(&path).unwrap();
    let offer = b.offer(path).unwrap();
    let db = offer.manifest().databases[0].target.id();
    let mut choices = offer.choices().clone();
    choices.databases.get_mut("tasks").unwrap().spaces = Some(vec![11]);
    let id = b.accept(offer, choices).unwrap();
    assert!(b.accept(stale, Choices::default()).is_err());
    let old = b.state().unwrap();
    let changed = home.signed("Tasks", 2, DEFINE, QUERY, &format!("{SCHEMA}\n"), 12);
    assert!(
        b.update(changed)
            .unwrap_err()
            .to_string()
            .contains("schema changes")
    );
    assert_eq!(b.state().unwrap(), old);
    let wide = DEFINE.replace("not archived", "true");
    let Update::Offer(offer) = b.update(home.pack("Tasks", 2, &wide, QUERY)).unwrap() else {
        panic!("widening must prompt")
    };
    assert_eq!(offer.previous_version(), Some(1));
    assert!(!offer.new_publisher());
    assert!(!offer.needs_diff().unwrap().added.is_empty());
    assert_eq!(b.state().unwrap(), old);
    assert_eq!(b.accept(*offer, Choices::default()).unwrap(), id);
    let rights = b.store_apps(db).unwrap().remove(0).grant;
    assert_eq!(rights.spaces, Some(vec![11]));
    assert_eq!(rights.tables[0].condition.as_deref(), Some("true"));
    let other = b
        .accept(
            b.offer(home.pack("Reports", 1, &uses(), QUERY)).unwrap(),
            Choices::default(),
        )
        .unwrap();
    b.remove_app(id).unwrap();
    drop(b);
    let b = home.open();
    assert_eq!(b.store_apps(db).unwrap()[0].app_id, other);
    assert!(
        matches!(b.update(home.pack("Reports",2,"","")).unwrap(),Update::Installed(a) if a==other)
    );
    assert!(b.store_apps(db).unwrap().is_empty());
    assert_eq!(b.store_stats(&format_hex_32(&db)).unwrap().total, 0);
}

/// The user can choose for each app how long its live queries keep their views unread.
#[test]
fn the_time_for_unread_changes_reaches_the_store() {
    let home = Home::new("unread");
    home.with_app();
    let b = home.open();
    let accept = |name, needs: &str| {
        let offer = b.offer(home.pack(name, 1, needs, QUERY)).unwrap();
        let db = offer.manifest().databases[0].target.id();
        (b.accept(offer, Choices::default()).unwrap(), db)
    };
    let (app, db) = accept("Tasks", DEFINE);
    let (other, _) = accept("Reports", &uses());
    let times = |b: &Broker| -> Vec<_> {
        let apps = b.store_apps(db).unwrap().into_iter();
        let mut times: Vec<_> = apps.map(|a| (a.app_id, a.grant.unread_ms)).collect();
        times.sort_unstable();
        times
    };
    assert_eq!(times(&b), [(app, 30_000), (other, 30_000)]);
    let hold = hold(&b, app, "tasks", 1);
    until(|| b.open_channel_count() == 1);
    let limits = |unread_ms| {
        Some(AppLimits {
            memory: 128 << 20,
            threads: 24,
            weight: 100,
            unread_ms,
        })
    };
    assert!(b.set_limits(app, limits(999)).is_err());
    b.set_limits(app, limits(5_000)).unwrap();
    assert_eq!(times(&b), [(app, 5_000), (other, 30_000)]);
    // The app goes on with the channel that it has.
    assert_eq!(b.open_channel_count(), 1);
    b.close_app(hold).unwrap();
    drop(b);

    let b = home.open();
    assert_eq!(times(&b), [(app, 5_000), (other, 30_000)]);
    b.set_limits(app, None).unwrap();
    assert_eq!(times(&b), [(app, 30_000), (other, 30_000)]);
}

#[test]
fn recovers_reservation_and_repairs_store_grants_at_startup() {
    let home = Home::new("repair");
    home.with_app();
    let b = home.open();
    let app = b
        .accept(
            b.offer(home.pack("Tasks", 1, DEFINE, QUERY)).unwrap(),
            Choices::default(),
        )
        .unwrap();
    let other = b
        .accept(
            b.offer(home.pack("Reports", 1, "", "")).unwrap(),
            Choices::default(),
        )
        .unwrap();
    let state = b.state().unwrap();
    let db = state.databases[0].id;
    let grant = state.grants[0].id;
    let dbs = home.0.join("databases");
    let schema = dbs.join(format_hex_32(&db)).join("schema.sql");
    drop(b);

    // Reproduce a crash after a durable state write but before schema rename
    // and before the ChangeGrant and Install messages reached the store.
    fs::rename(&schema, dbs.join("schema.new")).unwrap();
    fs::create_dir(home.0.join("apps/.staging-leftover")).unwrap();
    let (mut disk, mut state) = StateStore::open(&home.0).unwrap();
    state.grants[0].choices.spaces = Some(vec![7]);
    disk.save(&mut state).unwrap();
    drop(disk);
    let child = home.pass_on(grant, other, "reports");
    let mut state = StateStore::open(&home.0).unwrap().1;
    let b = home.open();
    assert!(schema.exists());
    assert!(!dbs.join("schema.new").exists());
    assert!(!home.0.join("apps/.staging-leftover").exists());
    let installed = b.store_apps(db).unwrap();
    assert_eq!(installed.len(), 2);
    assert_eq!(installed[0].app_id, app);
    assert_eq!(installed[0].grant.spaces, Some(vec![7]));
    assert_eq!(installed[1].grant.tables[0].read, ["space", "id"]);
    let parent_run = hold(&b, app, "tasks", 3);
    let child_run = hold(&b, other, "reports", 2);
    until(|| b.open_channel_count() == 5);
    let revoked = b.revoke(grant).unwrap();
    assert_eq!(revoked.closed_channels.len(), 5);
    assert!(success(&b, parent_run).contains(&format!("revoked {grant}")));
    assert!(success(&b, child_run).contains(&format!("revoked {child}")));
    assert_eq!(b.open_channel_count(), 0);
    assert_eq!(revoked.revoked_grants[1].id, child);
    assert!(b.store_apps(db).unwrap().is_empty());
    drop(b);
    let (mut disk, _) = StateStore::open(&home.0).unwrap();
    disk.save(&mut state).unwrap();
    drop(disk);
    let b = home.open();
    assert_eq!(b.store_apps(db).unwrap().len(), 2);
    drop(b);
    let (mut disk, mut state) = StateStore::open(&home.0).unwrap();
    state.grants[0].until = GrantUntil::AppCloses;
    disk.save(&mut state).unwrap();
    drop(disk);
    let b = home.open();
    assert!(b.state().unwrap().grants.is_empty());
    assert!(b.store_apps(db).unwrap().is_empty());
    assert_eq!(b.store_stats(&format_hex_32(&db)).unwrap().total, 0);
}

#[test]
fn clock_expiry_persists_and_removes_store_rights() {
    let home = Home::new("expiry");
    let b = home.open();
    let offer = b.offer(home.pack("Tasks", 1, DEFINE, QUERY)).unwrap();
    let db = offer.manifest().databases[0].target.id();
    let mut choices = offer.choices().clone();
    choices.databases.get_mut("tasks").unwrap().until = GrantUntil::Date(now_unix_secs() + 2);
    let app = b.accept(offer, choices).unwrap();
    until(|| !b.has_active_grant(app, db) && b.state().unwrap().grants.is_empty());
    assert!(b.store_apps(db).unwrap().is_empty());
    assert_eq!(b.store_stats(&format_hex_32(&db)).unwrap().total, 0);
    drop(b);
    let (_disk, state) = StateStore::open(&home.0).unwrap();
    assert!(state.grants.is_empty());
}

#[test]
fn interactive_update_adds_database_and_app_close_expires_only_that_grant() {
    let home = Home::new("two");
    home.with_app();
    let b = home.open();
    let install = |path| {
        b.accept(b.offer(path).unwrap(), Choices::default())
            .unwrap()
    };
    let owner = install(home.pack("Tasks", 1, DEFINE, QUERY));
    let reports = install(home.pack("Reports", 1, &uses(), QUERY));
    let first = b.state().unwrap().databases[0].clone();
    let both = format!("{}\n{DEFINE}", uses());
    let body = QUERY.split_once('\n').unwrap().1;
    let sql = format!("-- frt queries 1\n-- database local\n{body}\n-- database tasks\n{body}");
    let Update::Offer(offer) = b.update(home.pack("Reports", 2, &both, &sql)).unwrap() else {
        panic!("new database requires consent")
    };
    let second = offer.manifest().defining_database().unwrap().target.id();
    let mut choices = offer.choices().clone();
    choices.databases.get_mut("tasks").unwrap().until = GrantUntil::AppCloses;
    assert_eq!(b.state().unwrap().databases.len(), 1);
    assert_eq!(b.accept(*offer, choices).unwrap(), reports);
    let state = b.state().unwrap();
    assert_ne!(first.device_seed, state.databases[1].device_seed);
    assert!(b.has_active_grant(reports, second));
    success(&b, run(&b, reports, &["--bench-first-query", "tasks"]));
    until(|| !b.has_active_grant(reports, second));
    assert!(b.store_apps(second).unwrap().is_empty());
    assert_eq!(b.store_apps(first.id).unwrap().len(), 2);
    success(&b, run(&b, reports, &["--bench-first-query", "local"]));
    let live = run(&b, reports, &["--idle"]);
    b.remove_app(reports).unwrap();
    assert!(b.app_pid(live).is_none());
    assert_eq!(b.store_apps(first.id).unwrap()[0].app_id, owner);
    for id in [first.id, second] {
        assert_eq!(b.store_stats(&format_hex_32(&id)).unwrap().total, 0);
    }
}

#[test]
fn same_name_under_another_publisher_needs_its_own_consent() {
    let home = Home::new("identity");
    let b = home.open();
    let first = b
        .accept(
            b.offer(home.pack("Tasks", 2, "", "")).unwrap(),
            Choices::default(),
        )
        .unwrap();
    assert!(b.update(home.pack("Tasks", 1, "", "")).is_err());
    let other = home.signed("Tasks", 1, "", "", "", 13);
    let Update::Offer(offer) = b.update(other).unwrap() else {
        panic!("new publisher installed silently")
    };
    assert!(offer.new_publisher());
    assert_eq!(offer.previous_version(), None);
    let second = b.accept(*offer, Choices::default()).unwrap();
    assert_ne!(first, second);
    assert_eq!(b.state().unwrap().apps.len(), 2);
}

const FULL_SCHEMA: &str = "
CREATE TABLE tasks (
    space BIGINT UNSIGNED, id BIGINT UNSIGNED, title VARCHAR(200) NOT NULL,
    done BOOLEAN NOT NULL DEFAULT FALSE, archived BOOLEAN NOT NULL DEFAULT FALSE,
    price BIGINT NOT NULL DEFAULT 0, PRIMARY KEY (space, id)
);
CREATE TABLE lists (
    space BIGINT UNSIGNED, id BIGINT UNSIGNED, name VARCHAR(200) NOT NULL,
    secret VARCHAR(200), PRIMARY KEY (space, id)
);";

// The queries that frt-b1-app expects from the fixed B1 store.
const FULL_QUERIES: &str = "-- frt queries 1
-- query 0: uint64
SELECT id, title, done FROM tasks WHERE space = $1 ORDER BY id;
-- query 1: uint64, bool
SELECT count(*) FROM tasks WHERE space = $1 AND done = $2;
-- query 2:
SELECT space, id, name FROM lists ORDER BY space, id;
-- query 3:
SELECT space, id, title, done FROM tasks ORDER BY space, id;
-- live 0:
SELECT id, title, done FROM tasks;
-- statement 0: bool, uint64, uint64
UPDATE tasks SET done = $1 WHERE space = $2 AND id = $3;
-- index tasks(title)
";

fn publisher() -> String {
    format_publisher_key(&SigningKey::from_bytes(&[12; 32]).verifying_key().to_bytes())
}

type Traces = (Option<Vec<u8>>, Vec<Vec<std::ffi::OsString>>);

/// Everything a refused package could have changed.
fn traces(home: &Home) -> Traces {
    let folders = ["broker", "apps", "databases"].map(|dir| {
        let mut names: Vec<_> = fs::read_dir(home.0.join(dir))
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        names.sort();
        names
    });
    (fs::read(home.0.join("broker/state")).ok(), folders.into())
}

#[test]
fn an_installed_app_has_the_rights_of_b1() {
    let home = Home::new("rights");
    home.with_app();
    let b = home.open();
    // The owner sees every column and row, so that it can write what the other app must not see.
    let owner = home.signed(
        "Owner",
        1,
        r#"[database.tasks]
defines = "schema.sql"
needs = [
    "read tasks(space, id, title, done, archived, price)",
    "insert tasks(space, id, title, done, archived, price)",
    "read lists(space, id, name, secret)",
    "insert lists(space, id, name, secret)",
]
"#,
        "",
        FULL_SCHEMA,
        12,
    );
    let owner = install(&b, owner);
    let db = b.state().unwrap().databases[0].id;
    for space in [7, 8] {
        b.create_space_numbered(db, space).unwrap();
    }
    let seed = script(
        &b,
        owner,
        &[
            "open tasks",
            "insert tasks 7 1 title=Visible_task price=50",
            "insert tasks 7 2 title=Archived archived=true price=999",
            "insert tasks 8 1 title=Other_space price=777",
            "insert lists 7 1 name=Home secret=password",
            "insert lists 8 1 name=Hidden secret=other",
        ],
    );
    success(&b, seed);
    let viewer = format!(
        r#"[database.tasks]
uses = "{}/Owner/tasks"
needs = [
    "read tasks(space, id, title, done) where not archived",
    "insert tasks(space, id, title, done)",
    "update tasks(title, done)",
    "delete tasks",
    "read lists(space, id, name)",
]
"#,
        publisher()
    );
    let offer = b
        .offer(home.pack("Viewer", 1, &viewer, FULL_QUERIES))
        .unwrap();
    let mut choices = offer.choices().clone();
    choices.databases.get_mut("tasks").unwrap().spaces = Some(vec![7]);
    let viewer = b.accept(offer, choices).unwrap();
    let out = success(&b, run(&b, viewer, &["--db-roundtrip", "tasks"]));
    assert!(out.contains("[db-roundtrip]: OK"), "{out}");
    assert_eq!(b.store_stats(&format_hex_32(&db)).unwrap().total, 0);
}

/// Offer a file with changes. Each must be refused without a trace.
struct Changed {
    home: Home,
    broker: Broker,
    path: PathBuf,
    file: fs::File,
    bytes: Vec<u8>,
    before: Traces,
}

impl Changed {
    fn new(tag: &str, real: bool) -> Self {
        let home = Home::new(tag);
        let broker = home.open();
        install(&broker, home.pack("Earlier", 1, "", ""));
        if real {
            home.with_app();
        }
        let path = home.pack("Tasks", 1, DEFINE, QUERY);
        broker.offer(&path).unwrap().decline().unwrap();
        Self {
            file: fs::File::options().write(true).open(&path).unwrap(),
            bytes: fs::read(&path).unwrap(),
            before: traces(&home),
            home,
            broker,
            path,
        }
    }
    fn refused(&self, what: impl std::fmt::Display) {
        assert!(self.broker.offer(&self.path).is_err(), "{what}: accepted");
        assert_eq!(traces(&self.home), self.before, "{what}");
    }
    fn flip(&self, at: usize, mask: u8) {
        let byte = self.bytes[at];
        self.file.write_all_at(&[byte ^ mask], at as u64).unwrap();
        self.refused(format_args!("changed byte {at}"));
        self.file.write_all_at(&[byte], at as u64).unwrap();
    }
}

#[test]
fn no_change_of_a_small_package_leaves_a_trace() {
    thread::scope(|s| {
        for part in 0..2 {
            s.spawn(move || {
                let changed = Changed::new(&format!("small-{part}"), false);
                for at in (part..changed.bytes.len()).step_by(2) {
                    changed.flip(at, 1);
                }
            });
        }
        s.spawn(|| {
            let changed = Changed::new("length", false);
            let len = changed.bytes.len();
            changed.file.write_all_at(&[0], len as u64).unwrap();
            changed.refused("one more byte");
            for len in (0..len).rev() {
                changed.file.set_len(len as u64).unwrap();
                changed.refused(format_args!("length {len}"));
            }
        });
    });
}

#[test]
fn no_change_of_a_real_package_leaves_a_trace() {
    // Everything up to the end of the manifest, then random places. Each part has its own broker.
    const PARTS: usize = 4;
    thread::scope(|s| {
        for part in 0..PARTS {
            s.spawn(move || {
                let changed = Changed::new(&format!("real-{part}"), true);
                let bytes = &changed.bytes;
                let index = u32::from_le_bytes(bytes[8..12].try_into().unwrap()) as usize;
                let manifest = pkg::verify_reader(&bytes[..]).unwrap().manifest_bytes;
                let front = 12 + index + pkg::SIGNATURE_LEN + manifest.len();
                let mut seed = 0x9e37_79b9_7f4a_7c15 ^ part as u64;
                let random = std::iter::repeat_with(|| {
                    seed ^= seed << 13;
                    seed ^= seed >> 7;
                    seed ^= seed << 17;
                    seed as usize % bytes.len()
                });
                for at in (part..front)
                    .step_by(PARTS)
                    .chain(random.take(4096 / PARTS))
                {
                    changed.flip(at, 0x10);
                }
                // The file is whole again.
                changed.broker.offer(&changed.path).unwrap();
            });
        }
    });
}

#[test]
fn hostile_packages_change_nothing() {
    let home = Home::new("hostile");
    let b = home.open();
    install(&b, home.pack("Earlier", 1, "", ""));
    let before = traces(&home);
    let refused = |bytes: &[u8], reason: &str| {
        let path = home.0.join("package");
        fs::write(&path, bytes).unwrap();
        let error = b.offer(&path).expect_err(reason).to_string();
        assert!(error.contains(reason), "expected {reason:?}, got {error:?}");
        assert_eq!(traces(&home), before, "{reason}");
    };
    let key = |signer| {
        SigningKey::from_bytes(&[signer; 32])
            .verifying_key()
            .to_bytes()
    };
    let app = |publisher: &[u8; 32], name: &str, runtime: u64, rest: &str| {
        format!(
            "[app]\nname = \"{name}\"\npublisher = \"{}\"\nversion = 1\nruntime = {runtime}\n{rest}",
            format_publisher_key(publisher)
        )
    };
    let manifest = app(&key(12), "Hostile", 1, "");
    let first = ("manifest.toml", manifest.len() as u64, manifest.as_bytes());
    let bin = ("bin/app", 1, &[1][..]);
    let pack = |entries: &[(&str, u64, &[u8])]| raw(key(12), 12, entries);

    // The helper makes valid packages, so every refusal below has the named reason.
    let valid = home.0.join("package");
    fs::write(&valid, pack(&[first, bin])).unwrap();
    b.offer(&valid).unwrap().decline().unwrap();

    // Keys and signatures.
    refused(&raw(key(12), 13, &[first, bin]), "signature");
    refused(&raw(key(13), 13, &[first, bin]), "publisher");
    let mut identity = [0; 32];
    identity[0] = 1;
    refused(&raw(identity, 12, &[first, bin]), "weak");
    let mut above_prime = [0xff; 32];
    above_prime[0] = 0xee;
    above_prime[31] = 0x7f;
    refused(&raw(above_prime, 12, &[first, bin]), "publisher key");
    let mut swapped = pack(&[first, bin]);
    let other = pack(&[first, ("bin/app", 1, &[2])]);
    let end = swapped.len() - 1;
    swapped[end..].copy_from_slice(&other[end..]);
    refused(&swapped, "bin/app");

    // Paths and sizes.
    for (path, reason) in [
        ("../evil", ".."),
        ("assets/../../evil", ".."),
        ("/evil", "empty"),
        ("assets//evil", "empty"),
        ("assets/a\0b", "NUL"),
        ("schema.sql/evil", "schema.sql/evil"),
        ("evil", "evil"),
        ("assets/link/", "empty"),
    ] {
        let mut entries = vec![first, (path, 1, &[7][..]), bin];
        entries[1..].sort_by_key(|e| e.0);
        refused(&pack(&entries), reason);
    }
    let asset = |path| (path, 1, &[7][..]);
    refused(
        &pack(&[
            first,
            asset("assets/a"),
            asset("assets/a-file"),
            asset("assets/a/b"),
            bin,
        ]),
        "assets/a/b",
    );
    refused(
        &pack(&[first, asset("assets/a"), asset("assets/a"), bin]),
        "duplicate",
    );
    refused(&pack(&[first]), "bin/app");
    let names: Vec<_> = (0..20_000).map(|i| format!("assets/{i:05}")).collect();
    let mut many = vec![first];
    many.extend(names.iter().map(|n| (n.as_str(), 0, &[][..])));
    many.push(bin);
    refused(&pack(&many), "entries");
    refused(&pack(&[first, ("assets/a", 2 << 30, &[7]), bin]), "total");
    refused(
        &pack(&[
            first,
            ("assets/a", u64::MAX - 100, &[7]),
            ("bin/app", 200, &[1]),
        ]),
        "total",
    );
    refused(&pack(&[first, ("bin/app", 2, &[1])]), "bin/app");

    // Manifests.
    let with = |manifest: &str| {
        let entry = ("manifest.toml", manifest.len() as u64, manifest.as_bytes());
        pack(&[entry, bin])
    };
    refused(&with(&format!("{manifest}color = \"red\"\n")), "color");
    refused(&with(&format!("{manifest}a.b = 1\n")), "dotted");
    refused(&with(&app(&key(12), "a/b", 1, "")), "name");
    refused(&with(&app(&key(12), "a\u{202e}b", 1, "")), "name");
    refused(&with(&app(&key(12), "Hostile", 2, "")), "runtime");
    refused(
        &with(&app(
            &key(12),
            "Hostile",
            1,
            "[[wants]]\ninterface = \"select.Object\"\n",
        )),
        "select.Object",
    );
    refused(
        &with(&app(
            &key(12),
            "Hostile",
            1,
            "[[outside]]\nserver = \"api.example.com\"\n",
        )),
        "api.example.com",
    );

    // SQL that asks for more than the manifest says.
    let define = r#"[database.tasks]
defines = "schema.sql"
needs = ["read tasks(space, id, title)", "update tasks(title)"]
"#;
    let read_only = define
        .replace("title)\"", "title, archived)\"")
        .replace("update tasks(title, archived)", "update tasks(archived)");
    for (define, sql, reason) in [
        (define, "query 0:\nSELECT archived FROM tasks;", "archived"),
        (
            &read_only,
            "statement 0: text(9)\nUPDATE tasks SET title = $1;",
            "title",
        ),
    ] {
        let sql = format!("-- frt queries 1\n-- {sql}");
        let bytes = fs::read(home.pack("Hostile", 1, define, &sql)).unwrap();
        refused(&bytes, reason);
    }
}

#[test]
fn running_versions_keep_their_queries_and_lose_dropped_rights() {
    let home = Home::new("versions");
    home.with_app();
    let b = home.open();
    let define = DEFINE.replace(
        "archived\"]",
        "archived\", \"insert tasks(space, id, title)\"]",
    );
    let app = install(&b, home.pack("Tasks", 1, &define, QUERY));
    let db = b.state().unwrap().databases[0].id;
    b.create_space_numbered(db, 7).unwrap();

    // Each second `open` tells the test that the first query has been answered.
    let v1 = script(
        &b,
        app,
        &["open tasks", "rows 0 0 7", "open tasks", "rows 0 1 7"],
    );
    until(|| b.open_channel_count() == 2);
    let titles = format!("{QUERY}\n-- query 1: uint64\nSELECT title FROM tasks WHERE space = $1;");
    let updated =
        |package| assert!(matches!(b.update(package), Ok(Update::Installed(a)) if a == app));
    updated(home.pack("Tasks", 2, &define, &titles));
    let v2 = script(
        &b,
        app,
        &[
            "open tasks",
            "insert tasks 7 1 title=First",
            "rows 1 1 7",
            "open tasks",
            "cut 1 7",
            "rows 0 1 7",
        ],
    );
    // Version 1 sees the new row through its own query, after version 2 was installed.
    assert!(success(&b, v1).contains("UInt64(1)"));
    until(|| b.open_channel_count() == 2);

    // Version 3 may not read titles any more. Version 2 loses the column while it runs.
    let narrow = narrow();
    updated(home.pack("Tasks", 3, &narrow, QUERY));
    let out = success(&b, v2);
    assert!(out.contains("First") && out.contains("cut 1"), "{out}");

    // Version 4 has no database any more.
    until(|| b.open_channel_count() == 0);
    let v3 = hold(&b, app, "tasks", 2);
    until(|| b.open_channel_count() == 2);
    updated(home.pack("Tasks", 4, "", ""));
    success(&b, v3);
    assert!(b.store_apps(db).unwrap().is_empty());
    assert!(b.update(home.pack("Tasks", 4, "", "")).is_err());
    assert!(b.update(home.pack("Tasks", 3, "", "")).is_err());
    assert_eq!(b.store_stats(&format_hex_32(&db)).unwrap().total, 0);
}

/// Query 0 is another one in the new package. The old process opens the database only after the update,
/// and once more after the store has started again.
#[test]
fn a_late_channel_of_an_old_version_gets_the_old_queries() {
    let home = Home::new("late");
    home.with_app();
    let b = home.open();
    let define = DEFINE.replace(
        "archived\"]",
        "archived\", \"insert tasks(space, id, title)\"]",
    );
    let app = install(&b, home.pack("Tasks", 1, &define, QUERY));
    let db = b.state().unwrap().databases[0].id;
    b.create_space_numbered(db, 7).unwrap();
    let old = script(
        &b,
        app,
        &[
            "delay-connect 1500",
            "open tasks",
            "rows 0 1 7",
            "sleep 1500",
            "open tasks",
            "rows 0 1 7",
        ],
    );
    let before = b.launched_package(old).unwrap();
    let titles = "-- frt queries 1\n-- query 0: uint64\nSELECT title FROM tasks WHERE space = $1;";
    let package = home.pack("Tasks", 2, &define, titles);
    assert!(matches!(b.update(package), Ok(Update::Installed(a)) if a == app));
    let new = ["open tasks", "insert tasks 7 1 title=First", "rows 0 1 7"];
    assert!(success(&b, script(&b, app, &new)).contains("First"));
    assert_eq!(b.launched_package(old).unwrap(), before);
    until(|| b.open_channel_count() == 1);
    thread::sleep(Duration::from_millis(500));
    let pid = b.store_pid(&format_hex_32(&db)).unwrap();
    assert_eq!(unsafe { libc::kill(pid as i32, libc::SIGKILL) }, 0);
    let out = success(&b, old);
    assert_eq!(out.matches("UInt64(1)").count(), 2, "{out}");
    assert!(!out.contains("First"), "{out}");
    assert!(success(&b, script(&b, app, &["open tasks", "rows 0 1 7"])).contains("First"));
}

#[test]
fn revoking_ends_everything_derived_and_nothing_else() {
    let home = Home::new("revoke");
    home.with_app();
    let b = home.open();
    let a = install(&b, home.pack("Tasks", 1, DEFINE, QUERY));
    let other = install(&b, home.pack("Reports", 1, "", ""));
    let c = install(&b, home.pack("Viewer", 1, &uses(), QUERY));
    let state = b.state().unwrap();
    let (db, grant) = (state.databases[0].id, state.grants[0].id);
    drop(b);
    let child = home.pass_on(grant, other, "reports");

    let b = home.open();
    let in_a = hold(&b, a, "tasks", 3);
    let in_b = hold(&b, other, "reports", 2);
    let in_c = script(
        &b,
        c,
        &[
            "open local",
            "rows 0 0 7",
            "open local",
            "rows 0 1 7",
            "hold",
        ],
    );
    until(|| b.open_channel_count() == 7);
    let outcome = b.revoke(grant).unwrap();
    let revoked: Vec<_> = outcome.revoked_grants.iter().map(|g| g.id).collect();
    assert_eq!(revoked, [grant, child]);
    assert_eq!(outcome.closed_channels.len(), 5);
    assert!(success(&b, in_a).contains(&format!("revoked {grant}")));
    assert!(success(&b, in_b).contains(&format!("revoked {child}")));
    let only_c = |b: &Broker| {
        let apps = b.store_apps(db).unwrap();
        assert_eq!(apps.iter().map(|a| a.app_id).collect::<Vec<_>>(), [c]);
        assert_eq!(b.state().unwrap().grants.len(), 1);
        success(b, script(b, a, &["denied tasks"]));
        success(b, script(b, other, &["denied reports"]));
    };
    only_c(&b);
    assert_eq!(b.open_channel_count(), 2);
    // C still sees changes. Nobody else has rights now, so a new owner writes the row.
    b.create_space_numbered(db, 7).unwrap();
    let writer = uses().replace(
        "read tasks(space, id) where not archived\"",
        "read tasks(space, id, title) where not archived\", \"insert tasks(space, id, title)\"",
    );
    let writer = install(&b, home.pack("Writer", 1, &writer, QUERY));
    success(
        &b,
        script(&b, writer, &["open local", "insert tasks 7 1 title=New"]),
    );
    until(|| b.open_channel_count() == 2);
    b.remove_app(writer).unwrap();
    assert!(b.app_pid(in_c).is_some());
    drop(b);

    let b = home.open();
    only_c(&b);
    success(&b, script(&b, c, &["open local", "rows 0 1 7"]));
    assert_eq!(b.store_stats(&format_hex_32(&db)).unwrap().total, 0);
}

/// Stop or continue every process in the store's scope.
fn signal_store(b: &Broker, db: &[u8; 32], signal: i32) {
    let pid = b.store_pid(&format_hex_32(db)).unwrap();
    let group = fs::read_to_string(format!("/proc/{pid}/cgroup")).unwrap();
    let group = group.trim().strip_prefix("0::").unwrap();
    assert!(group.ends_with(".scope"), "{group}");
    let pids = fs::read_to_string(format!("/sys/fs/cgroup{group}/cgroup.procs")).unwrap();
    assert!(pids.lines().count() > 1);
    for pid in pids.lines() {
        assert_eq!(unsafe { libc::kill(pid.parse().unwrap(), signal) }, 0);
    }
}

/// The disk is full, and the user tries again later. Or something else is saved first.
#[test]
fn a_revocation_that_was_not_saved_is_saved_later() {
    for again in [true, false] {
        let home = Home::new("unsaved");
        home.with_app();
        let b = home.open();
        let a = install(&b, home.pack("Tasks", 1, DEFINE, QUERY));
        let other = install(&b, home.pack("Reports", 1, "", ""));
        let state = b.state().unwrap();
        let (db, grant) = (state.databases[0].id, state.grants[0].id);
        drop(b);
        home.pass_on(grant, other, "reports");

        let b = home.open();
        let held = hold(&b, a, "tasks", 1);
        until(|| b.open_channel_count() == 1);
        // The broker cannot write a file with this name now.
        let blocked = home.0.join("broker/state.new");
        fs::create_dir(&blocked).unwrap();
        assert!(b.revoke(grant).is_err());
        success(&b, held);
        assert!(b.revoke(grant).is_err());
        // A store that starts in the meantime does not give the rights back.
        let pid = b.store_pid(&format_hex_32(&db)).unwrap();
        assert_eq!(unsafe { libc::kill(pid as i32, libc::SIGKILL) }, 0);
        until(|| b.store_apps(db).is_ok_and(|apps| apps.is_empty()));
        fs::remove_dir(&blocked).unwrap();
        if again {
            b.revoke(grant).unwrap();
        } else {
            install(&b, home.pack("Third", 1, "", ""));
        }
        drop(b);
        let b = home.open();
        assert!(b.state().unwrap().grants.is_empty());
        assert!(b.store_apps(db).unwrap().is_empty());
    }
}

#[test]
fn revoking_wins_over_a_store_that_answers_late_or_never() {
    let home = Home::new("stuck");
    home.with_app();
    let b = home.open();
    let a = install(&b, home.pack("Tasks", 1, DEFINE, QUERY));
    let c = install(&b, home.pack("Viewer", 1, &uses(), QUERY));
    let state = b.state().unwrap();
    let db = state.databases[0].id;
    let revoke = |holder| {
        let grant = state.grants.iter().find(|g| g.holder == holder).unwrap().id;
        let started = Instant::now();
        thread::scope(|s| {
            let revoked = s.spawn(|| b.revoke(grant));
            // Nobody gets this grant any more, although the store has not answered yet.
            until(|| !b.has_active_grant(holder, db));
            assert!(started.elapsed() < Duration::from_secs(1));
            assert!(!revoked.is_finished());
            if holder == a {
                signal_store(&b, &db, libc::SIGCONT);
            }
            revoked.join().unwrap()
        })
    };

    // The store answers AddApp only after the grant is gone.
    signal_store(&b, &db, libc::SIGSTOP);
    let late = script(&b, a, &["denied tasks"]);
    thread::sleep(Duration::from_millis(500));
    revoke(a).unwrap();
    success(&b, late);
    assert_eq!(b.open_channel_count(), 0);
    assert_eq!(b.store_apps(db).unwrap()[0].app_id, c);

    // The store never answers. After 5 s the broker ends it, and with it every channel.
    let never = script(&b, c, &["open local", "event", "denied local", "closed"]);
    until(|| b.open_channel_count() == 1);
    signal_store(&b, &db, libc::SIGSTOP);
    revoke(c).unwrap();
    success(&b, never);
    assert!(b.store_pid(&format_hex_32(&db)).is_none());
    assert!(b.state().unwrap().grants.is_empty());
    drop(b);
    assert!(home.open().store_apps(db).unwrap().is_empty());
}

#[test]
fn a_date_ends_running_apps_and_counts_while_the_broker_is_down() {
    let home = Home::new("date");
    home.with_app();
    let b = home.open();
    let until_date = |path, name: &str, secs| {
        let offer = b.offer(path).unwrap();
        let mut choices = offer.choices().clone();
        choices.databases.get_mut(name).unwrap().until = GrantUntil::Date(now_unix_secs() + secs);
        b.accept(offer, choices).unwrap()
    };
    let a = until_date(home.pack("Tasks", 1, DEFINE, QUERY), "tasks", 3);
    let c = until_date(home.pack("Viewer", 1, &uses(), QUERY), "local", 6);
    let state = b.state().unwrap();
    let db = state.databases[0].id;
    let held = hold(&b, a, "tasks", 3);
    assert!(success(&b, held).contains(&format!("revoked {}", state.grants[0].id)));
    until(|| b.store_apps(db).unwrap().len() == 1);
    assert!(b.has_active_grant(c, db));
    drop(b);

    let GrantUntil::Date(end) = state.grants[1].until else {
        unreachable!()
    };
    until(|| now_unix_secs() >= end);
    let b = home.open();
    success(&b, script(&b, c, &["denied local"]));
    assert!(b.store_apps(db).unwrap().is_empty());
    assert!(b.state().unwrap().grants.is_empty());
}

#[test]
fn data_outlives_the_app_that_defined_it() {
    let home = Home::new("data");
    home.with_app();
    let b = home.open();
    let define = DEFINE.replace(
        "archived\"]",
        "archived\", \"insert tasks(space, id, title)\"]",
    );
    let package = home.pack("Tasks", 1, &define, QUERY);
    let first = home.0.join("first");
    fs::copy(package, &first).unwrap();
    let owner = install(&b, first.clone());
    let c = install(&b, home.pack("Viewer", 1, &uses(), QUERY));
    let db = b.state().unwrap().databases[0].id;
    b.create_space_numbered(db, 7).unwrap();
    let running = script(
        &b,
        owner,
        &[
            "open tasks",
            "insert tasks 7 1 title=Old",
            "open tasks",
            "hold",
        ],
    );
    until(|| b.open_channel_count() == 2);
    b.remove_app(owner).unwrap();
    assert!(b.app_pid(running).is_none());
    assert_eq!(b.open_channel_count(), 0);
    assert_eq!(b.store_apps(db).unwrap()[0].app_id, c);
    drop(b);

    let b = home.open();
    success(&b, script(&b, c, &["open local", "rows 0 1 7"]));
    assert_eq!(install(&b, first), owner);
    success(&b, script(&b, owner, &["open tasks", "rows 0 1 7"]));
    assert_eq!(b.state().unwrap().databases.len(), 1);
    assert_eq!(b.store_stats(&format_hex_32(&db)).unwrap().total, 0);
}

/// The person signs for all databases, and everybody has to find the same one again.
#[test]
fn a_home_keeps_its_person_and_refuses_to_become_another_one() {
    use std::os::unix::fs::PermissionsExt;

    let home = Home::new("person");
    let b = home.open();
    let (person, connection) = (b.person().unwrap(), b.connection_key().unwrap());
    assert_ne!(person.0, connection.0);
    let app = install(&b, home.pack("Tasks", 1, DEFINE, QUERY));
    let db = b.state().unwrap().databases[0].clone();
    // Random numbers, which the store takes as they are.
    let spaces = [0; 3].map(|_| b.create_space(db.id).unwrap());
    assert!(spaces[0] != spaces[1] && spaces[1] != spaces[2]);
    for space in spaces {
        assert!(b.create_space_numbered(db.id, space).is_err());
    }
    // The broker signs what the user decides. Each decision is a change of the space.
    let bea = PersonSecret::from_seed([2; 32]);
    let device = DeviceSecret::from_seed([2; 32]);
    let saved = |wish| b.govern(db.id, spaces[0], wish).unwrap();
    let (who, role) = (bea.public(), Role::Writer);
    let wishes = [
        Wish::AddMember { person: who, role },
        Wish::AddDevice {
            cert: DeviceCert::for_device(&bea, &device),
        },
        Wish::SetRole {
            person: who,
            role: Role::Reader,
        },
        Wish::RemoveDevice {
            person: who,
            device: device.public(),
        },
        Wish::RemoveMember { person: who },
    ];
    for (number, wish) in (1..).zip(wishes) {
        assert_eq!(saved(wish), Decision::Saved { number });
    }
    // The last owner has to stay.
    let role = Role::Reader;
    let last = Wish::SetRole { person, role };
    assert!(b.govern(db.id, spaces[0], last).is_err());
    let unknown = Wish::RemoveMember { person: who };
    assert!(b.govern(db.id, !spaces[0], unknown).is_err());
    let name = format_hex_32(&db.id);
    let pid = b.store_pid(&name).unwrap();
    let mounts = fs::read_to_string(format!("/proc/{}/mountinfo", innermost(pid))).unwrap();
    let home_name = home.0.file_name().unwrap().to_str().unwrap();
    let mounted: Vec<_> = mounts.lines().filter(|l| l.contains(home_name)).collect();
    assert_eq!(mounted.len(), 1, "{mounts}");
    assert!(
        mounted[0].contains(&format!("databases/{name} ")),
        "{mounts}"
    );
    assert!(!format!("{:?}", b.state().unwrap()).contains(&format!("{:?}", db.device_seed.0)));
    drop(b);

    let mode = |path: &str| {
        fs::metadata(home.0.join(path))
            .unwrap()
            .permissions()
            .mode()
            & 0o777
    };
    assert_eq!(
        (mode("broker/person"), mode("sync/connection")),
        (0o600, 0o600)
    );
    assert_eq!((mode("broker"), mode("sync")), (0o700, 0o700));
    fs::remove_file(home.0.join("sync/connection")).unwrap();
    let b = home.open();
    assert_eq!(b.person().unwrap(), person);
    assert_ne!(b.connection_key().unwrap(), connection);
    assert_eq!(b.state().unwrap().databases[0].device_seed, db.device_seed);
    assert_eq!(b.store_apps(db.id).unwrap()[0].app_id, app);
    drop(b);

    let (key, away) = (home.0.join("broker/person"), home.0.join("away"));
    fs::rename(&key, &away).unwrap();
    let error = Broker::open(&home.0, Home::paths()).err().unwrap();
    assert!(error.to_string().contains("broker/person"), "{error}");
    assert!(!key.exists());
    fs::rename(&away, &key).unwrap();
    assert_eq!(home.open().person().unwrap(), person);
}
