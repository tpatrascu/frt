//! Compiles the program of an app, and finds out what is in it.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use frt_app_schema::{AppSchema, Needs, needs, schema_id};
use frt_items::{Database, Numbered, Place, Program};
use frt_package::items::read_items;
use frt_package::{DatabaseNeed, PROJECT_PATH, Project, ProjectDatabase};
use serde_json::Value;

use crate::Result;

/// The profile in the `Cargo.toml` of an app, and what it must be. The list of needs is only right if
/// the linker leaves out everything that nobody can reach, so this counts and not the file.
const PROFILE: &str = "frt-package";
const PROFILE_VALUES: &[&str] = &[
    "inherits=\"release\"",
    "lto=\"fat\"",
    "codegen-units=1",
    "strip=true",
];

/// Compile the app in this folder, and read what its program says about itself.
pub fn compile(folder: &Path) -> Result<Program> {
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let mut command = Command::new(cargo);
    command
        .args(["build", "--bins", "--profile", PROFILE])
        .arg("--message-format=json-render-diagnostics")
        .current_dir(folder)
        .stderr(Stdio::inherit());
    for value in PROFILE_VALUES {
        command.args(["--config", &format!("profile.{PROFILE}.{value}")]);
    }
    let output = command
        .output()
        .map_err(|err| format!("cannot start cargo: {err}"))?;
    if !output.status.success() {
        return Err("the app does not compile, so there is no package".into());
    }
    let path = executable(folder, &output.stdout)?;
    let bytes = fs::read(&path).map_err(|err| format!("cannot read {}: {err}", path.display()))?;
    let program = read_items(&bytes).map_err(|err| format!("{}: {err}", path.display()))?;
    if !program.has_library {
        return Err("the app does not start with #[frt::app], so nobody knows its queries".into());
    }
    if program.has_unused {
        return Err(
            "the linker has kept code that nobody uses, so the app would ask for too much. Use the \
             linker of Rust, without options for it in RUSTFLAGS or .cargo/config.toml"
                .into(),
        );
    }
    Ok(program)
}

/// The program that cargo has made for this folder. It writes a line of JSON for each result.
fn executable(folder: &Path, messages: &[u8]) -> Result<PathBuf> {
    let manifest = folder.join("Cargo.toml").canonicalize();
    let manifest = manifest.map_err(|err| format!("cannot find Cargo.toml: {err}"))?;
    let found = messages.split(|&byte| byte == b'\n').filter_map(|line| {
        let message: Value = serde_json::from_slice(line).ok()?;
        let of_app = message["manifest_path"].as_str()? == manifest.to_str()?;
        let path = message["executable"].as_str().filter(|_| of_app)?;
        Some(PathBuf::from(path))
    });
    let mut found: Vec<_> = found.collect();
    match found.len() {
        1 => Ok(found.remove(0)),
        0 => Err("the app has no program. It needs a src/main.rs with #[frt::app]".into()),
        _ => {
            let names = found.iter().filter_map(|path| path.file_name()?.to_str());
            let names = names.collect::<Vec<_>>().join(", ");
            Err(format!("an app has only one program, but here are {names}"))
        }
    }
}

/// What the app does with one database.
pub struct Used {
    /// The same as in the manifest.
    pub list: Vec<DatabaseNeed>,
    pub numbered: Numbered,
}

/// Find out what the app needs in each database of `frt.toml`, in the same order.
pub fn databases(folder: &Path, project: &Project, program: &Program) -> Result<Vec<Used>> {
    let mut unknown: BTreeMap<_, _> = program.databases.iter().collect();
    let mut found = Vec::new();
    let mut ids: BTreeMap<String, &str> = BTreeMap::new();
    for database in &project.databases {
        let path = folder.join(&database.schema);
        let text = fs::read_to_string(&path);
        let text = text.map_err(|err| {
            let line = database.line;
            format!(
                "{PROJECT_PATH} line {line}: cannot read {}: {err}",
                database.schema
            )
        })?;
        let in_schema = |err: String| format!("{}: {err}", database.schema);
        let schema = AppSchema::parse(&text).map_err(|err| in_schema(err.to_string()))?;
        let id = schema_id(&text);
        if let Some(other) = ids.insert(id.clone(), &database.name) {
            return Err(format!(
                "{PROJECT_PATH} line {}: [database.{other}] has the same schema, so nobody knows \
                 which one a query means",
                database.line
            ));
        }
        let used = unknown.remove(&id);
        let used = used.cloned().unwrap_or_default();
        let needs = needs(&schema, &used, &program.commands);
        let needs = needs.map_err(|err| err.to_string())?;
        found.push(Used {
            list: list(database, &needs)?,
            numbered: used.numbered(),
        });
    }
    if let Some((_, database)) = unknown.into_iter().next() {
        let place = place(database).map_or(String::new(), |(name, place)| {
            format!(", such as {name} in {place}")
        });
        return Err(format!(
            "the program uses a schema that is not in {PROJECT_PATH}{place}. Add [database.<name>] \
             with `defines` or `schema`"
        ));
    }
    Ok(found)
}

/// Any place that belongs to the database.
fn place(database: &Database) -> Option<(&str, &Place)> {
    let mut all = (database.live.iter())
        .chain(&database.queries)
        .chain(&database.statements);
    all.next().map(|query| (&*query.name, &query.place))
}

/// The needs as the manifest has them, with the conditions of `frt.toml`.
fn list(database: &ProjectDatabase, needs: &Needs) -> Result<Vec<DatabaseNeed>> {
    let mut list = Vec::new();
    for (table, needs) in &needs.tables {
        let table = || table.clone();
        let only = database.only.iter().find(|only| only.table == table());
        list.push(DatabaseNeed::Read {
            table: table(),
            columns: needs.read.clone(),
            condition: only.map(|only| only.condition.clone()),
        });
        if !needs.insert.is_empty() {
            list.push(DatabaseNeed::Insert {
                table: table(),
                columns: needs.insert.clone(),
            });
        }
        if !needs.update.is_empty() {
            list.push(DatabaseNeed::Update {
                table: table(),
                columns: needs.update.clone(),
            });
        }
        if needs.delete {
            list.push(DatabaseNeed::Delete { table: table() });
        }
    }
    let unread = |only: &&frt_package::Only| !needs.tables.contains_key(&only.table);
    if let Some(only) = database.only.iter().find(unread) {
        return Err(format!(
            "{PROJECT_PATH} line {}: the app does not read '{}', so there is nothing to narrow",
            only.line, only.table
        ));
    }
    Ok(list)
}
