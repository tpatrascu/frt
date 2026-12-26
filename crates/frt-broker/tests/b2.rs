//! Package management against real sandboxed checkers, stores and apps.
#![cfg(all(target_os = "linux", target_arch = "x86_64"))]

use frt_broker::{
    Broker, BrokerPaths, Choices, Update, grants::now_unix_secs, proto::GrantUntil,
    state::StateStore,
};
use frt_package::{self as pkg, SigningKey, format_hex_32, format_publisher_key};
use frt_sandbox::systemd::StdioMode;
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    thread,
    time::{Duration, Instant},
};

const SCHEMA: &str = "CREATE TABLE tasks (space BIGINT UNSIGNED, id BIGINT UNSIGNED, title VARCHAR(200) NOT NULL, archived BOOLEAN NOT NULL DEFAULT FALSE, PRIMARY KEY (space,id));";
const QUERY: &str =
    "-- frt queries 1\n-- query 0: uint64\nSELECT id FROM tasks WHERE space = $1 ORDER BY id;";
const DEFINE: &str = r#"[database.tasks]
defines = "schema.sql"
needs = ["read tasks(space, id, title) where not archived"]
optional = ["update tasks(title)", "own queries"]
"#;
struct Home(PathBuf);
impl Drop for Home {
    fn drop(&mut self) {
        pkg::remove_readonly_tree(&self.0).unwrap();
    }
}
impl Home {
    fn new(tag: &str) -> Self {
        let root = PathBuf::from(format!("/var/tmp/frt-b2-{tag}-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        Self(root)
    }
    fn paths() -> BrokerPaths {
        let host = Path::new(env!("CARGO_BIN_EXE_frt-store-host"));
        BrokerPaths::with_defaults(
            host.with_file_name("frt-launch"),
            host.with_file_name("frt-escape"),
            host,
        )
    }
    fn open(&self) -> Broker {
        Broker::open(&self.0, Self::paths()).unwrap()
    }
    fn pack(&self, name: &str, version: u64, dbs: &str, sql: &str) -> PathBuf {
        self.signed(name, version, dbs, sql, SCHEMA, 12)
    }
    fn signed(
        &self,
        name: &str,
        version: u64,
        dbs: &str,
        sql: &str,
        schema: &str,
        signer: u8,
    ) -> PathBuf {
        let key = SigningKey::from_bytes(&[signer; 32]);
        let publisher = format_publisher_key(&key.verifying_key().to_bytes());
        let text = format!(
            "[app]\nname = \"{name}\"\npublisher = \"{publisher}\"\nversion = {version}\nruntime = 1\n{dbs}"
        );
        let mut entries = vec![("manifest.toml", text.as_bytes())];
        let exe = fs::read(self.0.join("app")).unwrap_or_else(|_| vec![1]);
        entries.push(("bin/app", &exe));
        if dbs.contains("defines") {
            entries.push(("schema.sql", schema.as_bytes()))
        }
        if !sql.is_empty() {
            entries.push(("queries.sql", sql.as_bytes()))
        }
        let (bytes, _) = pkg::pack_entries_to_vec(&entries, &key).unwrap();
        let path = self.0.join("package");
        fs::write(&path, bytes).unwrap();
        path
    }
    fn with_app(&self) {
        // Keep the debug build's hundreds of MB of symbols out of every test archive.
        assert!(
            Command::new("strip")
                .arg("-o")
                .arg(self.0.join("app"))
                .arg(env!("CARGO_BIN_EXE_frt-b1-app"))
                .status()
                .unwrap()
                .success()
        );
    }
}
fn run(b: &Broker, id: u64, args: &[&str]) -> u64 {
    b.start_app_with(id, args.iter().map(Into::into).collect(), StdioMode::Piped)
        .unwrap()
}
fn success(b: &Broker, id: u64) -> String {
    let status = b
        .wait_app(id, Duration::from_secs(8))
        .unwrap()
        .expect("app timed out");
    let (out, err) = b.take_app_output(id);
    assert!(status.success(), "{status} {out} {err}");
    // AppLoop names its thread with PR_SET_NAME, as in the B1 fixture.
    let stats = b.app_stats(id).unwrap();
    assert!(
        stats.counts.keys().all(|&nr| nr == libc::SYS_prctl as u32),
        "{stats:?}"
    );
    out
}
fn until(mut f: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(8);
    while !f() {
        assert!(Instant::now() < deadline, "timed out");
        thread::sleep(Duration::from_millis(10))
    }
}
#[test]
fn signed_install_update_launch_and_revoke() {
    let home = Home::new("launch");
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
    b.create_space(db, 7).unwrap();
    b.set_role(db, 7, Some(2)).unwrap();
    let hold = run(&b, app, &["--hold-database", "tasks", "3"]);
    until(|| b.open_channel_count() == 3);
    let hash = b.launched_package(hold).unwrap().unwrap();
    let narrower = DEFINE
        .replace(", title", "")
        .replace("\"update tasks(title)\", ", "");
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

fn uses() -> String {
    let key = SigningKey::from_bytes(&[12; 32]);
    let publisher = format_publisher_key(&key.verifying_key().to_bytes());
    format!(
        "[database.local]\nuses = \"{publisher}/Tasks/tasks\"\nneeds = [\"read tasks(space, id) where not archived\"]\n"
    )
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

#[test]
fn recovers_reservation_and_repairs_store_grants_at_startup() {
    use frt_broker::grants::GrantTable;
    use frt_broker::proto::GrantChoices;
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
    let (mut grants, _) = GrantTable::from_state(&state, now_unix_secs()).unwrap();
    let child = grants
        .pass_on(
            grant,
            other,
            GrantUntil::Revoked,
            GrantChoices {
                spaces: Some(vec![7]),
                accepted_optional: vec![],
                passed_on_name: Some("reports".into()),
                explicit_tables: vec![frt_broker::proto::StoredTableGrant {
                    table: "tasks".into(),
                    read: vec!["space".into(), "id".into()],
                    insert: vec![],
                    update: vec![],
                    delete: false,
                    condition: Some("not archived".into()),
                }],
            },
            now_unix_secs(),
        )
        .unwrap();
    grants.sync_to_state(&mut state);
    disk.save(&mut state).unwrap();
    drop(disk);
    let b = home.open();
    assert!(schema.exists());
    assert!(!dbs.join("schema.new").exists());
    assert!(!home.0.join("apps/.staging-leftover").exists());
    let installed = b.store_apps(db).unwrap();
    assert_eq!(installed.len(), 2);
    assert_eq!(installed[0].app_id, app);
    assert_eq!(installed[0].grant.spaces, Some(vec![7]));
    assert_eq!(installed[1].grant.tables[0].read, ["space", "id"]);
    let parent_run = run(&b, app, &["--hold-database", "tasks", "3"]);
    let child_run = run(&b, other, &["--hold-database", "reports", "2"]);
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
    assert_ne!(first.device_key, state.databases[1].device_key);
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
