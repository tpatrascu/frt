//! Homes, signed packages and installed apps for the package tests.
#![allow(dead_code)]

pub mod bench;

use frt_broker::{
    Broker, BrokerPaths, Choices,
    grants::{GrantTable, now_unix_secs},
    proto::{GrantChoices, GrantUntil, StoredTableGrant},
    state::StateStore,
};
use frt_package::{self as pkg, Entry, PackageIndex, SigningKey, format_publisher_key};
use frt_sandbox::systemd::{StdioMode, list_active_frt_scopes};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    thread,
    time::{Duration, Instant},
};

pub const SCHEMA: &str = "CREATE TABLE tasks (space BIGINT UNSIGNED, id BIGINT UNSIGNED, title VARCHAR(200) NOT NULL, archived BOOLEAN NOT NULL DEFAULT FALSE, PRIMARY KEY (space,id));";
pub const QUERY: &str =
    "-- frt queries 1\n-- query 0: uint64\nSELECT id FROM tasks WHERE space = $1 ORDER BY id;";
pub const DEFINE: &str = r#"[database.tasks]
defines = "schema.sql"
needs = ["read tasks(space, id, title) where not archived"]
optional = ["update tasks(title)", "own queries"]
"#;
/// `DEFINE` without any right to titles.
pub fn narrow() -> String {
    DEFINE
        .replace(", title", "")
        .replace("\"update tasks(title)\", ", "")
}
pub struct Home(pub PathBuf);
impl Drop for Home {
    fn drop(&mut self) {
        pkg::remove_readonly_tree(&self.0).unwrap();
    }
}
impl Home {
    /// In memory, because even SIGKILL loses nothing from the page cache. On a busy disk, one sync
    /// can take longer than the five seconds that the broker gives a store.
    pub fn new(tag: &str) -> Self {
        Self::inside(&std::env::temp_dir(), tag)
    }
    pub fn on_disk(tag: &str) -> Self {
        Self::inside(Path::new("/var/tmp"), tag)
    }
    fn inside(dir: &Path, tag: &str) -> Self {
        let root = dir.join(format!("frt-b2-{tag}-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        Self(root)
    }
    pub fn paths() -> BrokerPaths {
        let host = Path::new(env!("CARGO_BIN_EXE_frt-store-host"));
        BrokerPaths::with_defaults(
            host.with_file_name("frt-launch"),
            host.with_file_name("frt-escape"),
            host,
            host.with_file_name("frt-net"),
        )
    }
    pub fn open(&self) -> Broker {
        Broker::open(&self.0, Self::paths()).unwrap()
    }
    pub fn pack(&self, name: &str, version: u64, dbs: &str, sql: &str) -> PathBuf {
        self.signed(name, version, dbs, sql, SCHEMA, 12)
    }
    pub fn signed(
        &self,
        name: &str,
        version: u64,
        dbs: &str,
        sql: &str,
        schema: &str,
        signer: u8,
    ) -> PathBuf {
        self.with_assets(name, version, dbs, sql, schema, signer, &[])
    }
    #[allow(clippy::too_many_arguments)]
    pub fn with_assets(
        &self,
        name: &str,
        version: u64,
        dbs: &str,
        sql: &str,
        schema: &str,
        signer: u8,
        assets: &[(String, Vec<u8>)],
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
        entries.extend(assets.iter().map(|(p, body)| (p.as_str(), body.as_slice())));
        let (bytes, _) = pkg::pack_entries_to_vec(&entries, &key).unwrap();
        let path = self.0.join("package");
        fs::write(&path, bytes).unwrap();
        path
    }
    /// Pass a grant on with fewer rights. Until B5 only the state file can do that.
    pub fn pass_on(&self, parent: u64, to: u64, name: &str) -> u64 {
        let (mut disk, mut state) = StateStore::open(&self.0).unwrap();
        let (mut grants, _) = GrantTable::from_state(&state, now_unix_secs()).unwrap();
        let words = |w: &[&str]| w.iter().map(|w| (*w).to_owned()).collect();
        let choices = GrantChoices {
            spaces: Some(vec![7]),
            accepted_optional: vec![],
            passed_on_name: Some(name.into()),
            explicit_tables: vec![StoredTableGrant {
                table: "tasks".into(),
                read: words(&["space", "id"]),
                insert: vec![],
                update: vec![],
                delete: false,
                condition: Some("not archived".into()),
            }],
        };
        let child = grants
            .pass_on(parent, to, GrantUntil::Revoked, choices, now_unix_secs())
            .unwrap();
        grants.sync_to_state(&mut state);
        disk.save(&mut state).unwrap();
        child
    }
    pub fn with_app(&self) {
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
pub fn run(b: &Broker, id: u64, args: &[&str]) -> u64 {
    b.start_app_with(id, args.iter().map(Into::into).collect(), StdioMode::Piped)
        .unwrap()
}

/// Start the app with commands for `run_script` in frt-b1-app.
pub fn script(b: &Broker, id: u64, commands: &[&str]) -> u64 {
    run(b, id, &[&["--script"], commands].concat())
}

/// What an app with `n` open channels to `name` sees when its grant ends.
pub fn hold(b: &Broker, id: u64, name: &str, n: usize) -> u64 {
    let open = format!("open {name}");
    let mut commands = vec![open.as_str(); n];
    let denied = format!("denied {name}");
    commands.extend(["event", denied.as_str(), "closed"]);
    script(b, id, &commands)
}
pub fn success(b: &Broker, id: u64) -> String {
    success_within(b, id, Duration::from_secs(8))
}

pub fn success_within(b: &Broker, id: u64, time: Duration) -> String {
    let status = b.wait_app(id, time).unwrap().expect("app timed out");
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
pub fn until(mut f: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(8);
    while !f() {
        assert!(Instant::now() < deadline, "timed out");
        thread::sleep(Duration::from_millis(10))
    }
}

pub fn uses() -> String {
    let key = SigningKey::from_bytes(&[12; 32]);
    let publisher = format_publisher_key(&key.verifying_key().to_bytes());
    format!(
        "[database.local]\nuses = \"{publisher}/Tasks/tasks\"\nneeds = [\"read tasks(space, id) where not archived\"]\n"
    )
}

/// A signed package whose index is not checked first, unlike the one from `pack_entries_to_vec`.
/// Each entry has a path, the size it claims and its contents.
pub fn raw(publisher: [u8; 32], signer: u8, entries: &[(&str, u64, &[u8])]) -> Vec<u8> {
    let index = PackageIndex {
        format: pkg::PACKAGE_FORMAT,
        publisher,
        entries: entries
            .iter()
            .map(|(path, size, body)| Entry {
                path: (*path).to_owned(),
                size: *size,
                hash: *blake3::hash(body).as_bytes(),
            })
            .collect(),
    };
    let mut enc = frt_ipc::Encoder::with_max_bytes(4 << 20);
    index.encode_for(pkg::PACKAGE_FORMAT, &mut enc).unwrap();
    let index = enc.into_parts().0;
    let mut out = pkg::MAGIC.to_vec();
    out.extend((index.len() as u32).to_le_bytes());
    out.extend(&index);
    out.extend(pkg::sign_index(
        &SigningKey::from_bytes(&[signer; 32]),
        &index,
    ));
    for (_, _, body) in entries {
        out.extend(*body);
    }
    out
}

pub fn install(b: &Broker, package: PathBuf) -> u64 {
    b.accept(b.offer(package).unwrap(), Choices::default())
        .unwrap()
}

/// Folder of the scope of a running process.
pub fn scope(pid: u32) -> PathBuf {
    let group = fs::read_to_string(format!("/proc/{pid}/cgroup")).unwrap();
    let group = group.trim().strip_prefix("0::/").unwrap();
    assert!(group.ends_with(".scope"), "{group}");
    PathBuf::from("/sys/fs/cgroup").join(group)
}

pub fn monotonic() -> Duration {
    let mut ts: libc::timespec = unsafe { std::mem::zeroed() };
    unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) };
    Duration::new(ts.tv_sec as u64, ts.tv_nsec as u32)
}

/// The program itself inside the sandbox.
pub fn innermost(pid: u32) -> i32 {
    let pids = fs::read_to_string(scope(pid).join("cgroup.procs")).unwrap();
    pids.lines().last().unwrap().parse().unwrap()
}

/// Everything a dead broker started ends without its help.
pub fn nothing_runs(broker: u32) {
    let started_by = format!("-{broker}-");
    until(|| {
        let scopes = list_active_frt_scopes().unwrap();
        !scopes.iter().any(|s| s.contains(&started_by))
    });
}
