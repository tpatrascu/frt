//! Runs the program `frt` with folders of its own. Nothing here sees the key of the developer.
#![allow(dead_code)]

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

use frt_package::verify_file;

pub struct TempDir(pub PathBuf);

impl TempDir {
    pub fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let number = NEXT.fetch_add(1, Ordering::Relaxed);
        let name = format!("frt_cli_{}_{number}", std::process::id());
        let path = std::env::temp_dir().join(name);
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        _ = std::fs::remove_dir_all(&self.0);
    }
}

/// What a program has written, and whether it succeeded.
#[derive(Debug)]
pub struct Ran {
    pub ok: bool,
    pub out: String,
    pub err: String,
}

impl From<Output> for Ran {
    fn from(output: Output) -> Self {
        let text = |bytes| String::from_utf8(bytes).unwrap();
        Self {
            ok: output.status.success(),
            out: text(output.stdout),
            err: text(output.stderr),
        }
    }
}

impl Ran {
    #[track_caller]
    pub fn success(self) -> Self {
        assert!(self.ok, "{}\n{}", self.out, self.err);
        self
    }

    /// The error, without `error: ` in front of it.
    #[track_caller]
    pub fn failure(self) -> String {
        assert!(!self.ok, "{}\n{}", self.out, self.err);
        let at = self.err.rfind("error: ").expect("an error is written");
        self.err[at + "error: ".len()..].trim_end().to_owned()
    }
}

/// `frt` with its configuration in this folder.
pub fn frt(config: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_frt"));
    command.env("XDG_CONFIG_HOME", config);
    // If the other one is not used, this fails instead of touching anything.
    command.env("HOME", "/dev/null");
    command
}

pub fn run<S: AsRef<OsStr>>(command: &mut Command, arguments: &[S], input: &str) -> Ran {
    let mut child = command
        .args(arguments)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // It may end before it has read everything.
    _ = child.stdin.take().unwrap().write_all(input.as_bytes());
    child.wait_with_output().unwrap().into()
}

/// `cargo` in the folder of an app. All apps of these tests share what they have compiled.
pub fn cargo(folder: &Path) -> Command {
    let mut command = Command::new(env!("CARGO"));
    command
        .current_dir(folder)
        .env("CARGO_TARGET_DIR", target())
        // Nobody debugs these, and without it everything is compiled in half the time.
        .env("CARGO_PROFILE_DEV_DEBUG", "0")
        .env_remove("RUSTFLAGS");
    command
}

pub fn target() -> PathBuf {
    PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("apps")
}

/// Where cargo has its downloads. `frt` runs without `HOME`, so it cannot find them itself.
pub fn cargo_home() -> PathBuf {
    let home = || PathBuf::from(std::env::var_os("HOME").unwrap()).join(".cargo");
    std::env::var_os("CARGO_HOME").map_or_else(home, PathBuf::from)
}

/// An empty folder for an app, which is always the same. The options for the compiler contain its path,
/// so in a new one, `frt build` would compile all libraries again.
pub fn kept(name: &str) -> PathBuf {
    let folder = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
    std::fs::create_dir_all(folder.join("target")).unwrap();
    _ = std::fs::remove_dir_all(folder.join("target/frt"));
    for entry in std::fs::read_dir(&folder).unwrap() {
        let path = entry.unwrap().path();
        if path.is_file() {
            std::fs::remove_file(path).unwrap();
        } else if !path.ends_with("target") {
            std::fs::remove_dir_all(path).unwrap();
        }
    }
    folder
}

/// `frt` for `frt build` in the folder of an app.
pub fn frt_build(config: &Path, app: &Path) -> Command {
    let mut command = frt(config);
    command
        .current_dir(app)
        .env("CARGO", env!("CARGO"))
        .env("CARGO_HOME", cargo_home())
        .env_remove("CARGO_TARGET_DIR")
        // Only so that the tests end sooner.
        .env("CARGO_PROFILE_FRT_PACKAGE_OPT_LEVEL", "1");
    command
}

/// An app without a window, which compiles faster. Everything in it is used.
pub fn write_small_app(folder: &Path) {
    let repository = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let repository = repository.canonicalize().unwrap();
    let cargo = format!(
        "[package]\nname = \"small\"\nedition = \"2024\"\n\n[dependencies]\n\
         frt = {{ path = {:?}, default-features = false }}\n\n[workspace]\n\n\
         [profile.frt-package]\ninherits = \"release\"\n",
        repository.join("crates/frt")
    );
    std::fs::create_dir_all(folder.join("src")).unwrap();
    let lock = std::fs::read_to_string(repository.join("Cargo.lock")).unwrap();
    for (path, text) in [
        ("Cargo.toml", &*cargo),
        ("Cargo.lock", &*lock),
        ("frt.toml", SMALL_PROJECT),
        ("schema.sql", SMALL_SCHEMA),
        ("src/main.rs", SMALL_SOURCE),
    ] {
        std::fs::write(folder.join(path), text).unwrap();
    }
}

const SMALL_PROJECT: &str = r#"[app]
name = "Small"
version = 1

[database.tasks]
defines = "schema.sql"

[database.tasks.only]
tasks = "not done"

[rights]
optional = ["notifications"]

[reasons]
"delete tasks" = "Removes finished tasks"
"#;

const SMALL_SCHEMA: &str = "\
CREATE TABLE tasks (
    space BIGINT UNSIGNED,
    id BIGINT UNSIGNED,
    title VARCHAR(200) NOT NULL,
    done BOOLEAN NOT NULL DEFAULT FALSE,
    owner BIGINT UNSIGNED,
    PRIMARY KEY (space, id)
);
CREATE TABLE unread (
    space BIGINT UNSIGNED,
    id BIGINT UNSIGNED,
    PRIMARY KEY (space, id)
);
";

const SMALL_SOURCE: &str = r##"use frt::{Action, App, Query, Stage, command, ensure};
use schema::*;

mod schema {
    frt::schema!("schema.sql");
}

frt::queries! {
    live_query! {
        OpenTasks(space: u64) -> OpenTask { key: id }
        = "SELECT id, title FROM tasks WHERE space = $space AND NOT done"
    }

    live_query! {
        Finished(space: u64) -> FinishedCount { key: () }
        = "SELECT count(*) AS tasks FROM tasks WHERE space = $space AND done"
    }
}

#[command]
fn create(tx: &mut Stage, id: TaskId, title: String) -> frt::Result {
    tx.tasks().insert(NewTask::new(id.space, id.id, title))
}

#[command]
fn finish(tx: &mut Stage, id: TaskId) -> frt::Result {
    let task = tx.tasks().get(id)?;
    ensure!(task.owner().is_none(), "somebody else has it");
    tx.tasks().update(id, |t| t.done(true))
}

#[command]
fn clean_up(tx: &mut Stage, id: TaskId) -> frt::Result {
    tx.sql("DELETE FROM tasks WHERE space = $id.space AND id = $id.id AND done")
}

#[frt::app]
fn small(_: &mut App) {
    std::hint::black_box(OpenTasks { space: 1 }.values());
    std::hint::black_box(Finished { space: 1 }.values());
    let id = TaskId { space: 1, id: 1 };
    let title = String::new();
    let actions = [
        Action::from(Create { id, title }),
        Action::from(Finish { id }),
        Action::from(CleanUp { id }),
    ];
    std::hint::black_box(actions);
}
"##;

/// The files of a package, after it was checked.
pub fn package(path: &Path) -> BTreeMap<String, Vec<u8>> {
    let header = verify_file(path).unwrap();
    let bytes = std::fs::read(path).unwrap();
    // They are at its end, one after the other.
    let total = usize::try_from(header.total_bytes).unwrap();
    let mut rest = &bytes[bytes.len() - total..];
    let files = header.index.entries.iter().map(|entry| {
        let (content, after) = rest.split_at(usize::try_from(entry.size).unwrap());
        rest = after;
        (entry.path.clone(), content.to_vec())
    });
    files.collect()
}

/// Create an app, with the same versions of everything as in this workspace.
pub fn new_app(config: &Path, folder: &Path) {
    run(
        &mut frt(config),
        &[OsStr::new("new"), folder.as_os_str()],
        "",
    )
    .success();
    let lock = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Cargo.lock");
    std::fs::copy(lock, folder.join("Cargo.lock")).unwrap();
}

/// All files in a folder.
pub fn files(folder: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        match path.is_dir() {
            true => found.extend(files(&path)),
            false => found.push(path),
        }
    }
    found
}
