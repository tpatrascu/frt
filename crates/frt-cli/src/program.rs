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

/// The program of an app, and what it says about itself.
pub struct Compiled {
    pub bytes: Vec<u8>,
    pub program: Program,
}

/// Compile the app in this folder.
pub fn compile(folder: &Path, locked: bool) -> Result<Compiled> {
    let mut command = cargo();
    command
        .args(["build", "--bins", "--profile", PROFILE])
        .arg("--message-format=json-render-diagnostics")
        .current_dir(folder)
        // These count instead of all others, so that a package does not depend on the settings of
        // whoever builds it.
        .env("CARGO_ENCODED_RUSTFLAGS", without_paths(folder, locked)?)
        .stderr(Stdio::inherit());
    if locked {
        command.arg("--locked");
    }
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
             linker of Rust, and no other one from .cargo/config.toml"
                .into(),
        );
    }
    Ok(Compiled { bytes, program })
}

fn cargo() -> Command {
    Command::new(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()))
}

/// Options for the compiler that replace the folders of this computer in the program, for example in
/// the places of panics. So the same source gives the same package everywhere, and nobody can read
/// the name of the developer in it.
fn without_paths(folder: &Path, locked: bool) -> Result<String> {
    let mut metadata = cargo();
    metadata.args(["metadata", "--format-version=1"]);
    if locked {
        metadata.arg("--locked");
    }
    let output = output(metadata.current_dir(folder).stderr(Stdio::inherit()))?;
    let metadata: Value = serde_json::from_slice(&output)
        .map_err(|err| format!("cannot understand `cargo metadata`: {err}"))?;
    let rustc = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
    let sysroot = output_text(Command::new(rustc).args(["--print", "sysroot"]))?;

    let text = |value: &Value| value.as_str().map(str::to_owned);
    let mut folders = vec![(sysroot, "/rust".to_owned())];
    for (key, to) in [("workspace_root", "/app"), ("target_directory", "/target")] {
        folders.extend(text(&metadata[key]).map(|from| (from, to.into())));
    }
    let cargo_home = std::env::var_os("CARGO_HOME").map(PathBuf::from);
    let cargo_home =
        cargo_home.or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(".cargo")));
    let cargo_home = cargo_home.and_then(|path| {
        path.canonicalize()
            .unwrap_or(path)
            .into_os_string()
            .into_string()
            .ok()
    });
    folders.extend(cargo_home.map(|from| (from, "/cargo".into())));
    for package in metadata["packages"].as_array().into_iter().flatten() {
        // The others are in the folder of cargo.
        if package["source"].is_null()
            && let Some(manifest) = text(&package["manifest_path"])
            && let Some(from) = Path::new(&manifest).parent().and_then(Path::to_str)
            && !Path::new(from).starts_with(metadata["workspace_root"].as_str().unwrap_or_default())
        {
            let name = package["name"].as_str().unwrap_or_default();
            folders.push((from.into(), format!("/packages/{name}")));
        }
    }
    // If several fit, the compiler takes the last one. So the innermost folder comes last.
    folders.sort_by_key(|(from, _)| from.len());
    let options = folders
        .iter()
        .map(|(from, to)| format!("--remap-path-prefix={from}={to}"));
    // Cargo separates options like this, because a path can contain spaces.
    Ok(options.collect::<Vec<_>>().join("\x1f"))
}

fn output(command: &mut Command) -> Result<Vec<u8>> {
    let name = command.get_program().display().to_string();
    let output = command.output();
    let output = output.map_err(|err| format!("cannot start {name}: {err}"))?;
    match output.status.success() {
        true => Ok(output.stdout),
        false => Err(format!("{name} has failed, so there is no package")),
    }
}

fn output_text(command: &mut Command) -> Result<String> {
    let text = String::from_utf8(output(command)?);
    Ok(text.map_err(|err| err.to_string())?.trim_end().into())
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

/// A `schema.sql`
pub struct Schema {
    pub text: String,
    pub tables: AppSchema,
    id: String,
}

/// Read the schema of each database in `frt.toml`, in the same order.
pub fn schemas(folder: &Path, project: &Project) -> Result<Vec<Schema>> {
    let mut found: Vec<Schema> = Vec::new();
    for database in &project.databases {
        let at = format!("{PROJECT_PATH} line {}", database.line);
        let path = &database.schema;
        let text = fs::read_to_string(folder.join(path));
        let text = text.map_err(|err| format!("{at}: cannot read {path}: {err}"))?;
        let tables = AppSchema::parse(&text).map_err(|err| match err.at {
            Some((line, _)) => format!("{path} line {line}: {}", err.text),
            None => format!("{at}: {path}: {err}"),
        })?;
        let id = schema_id(&text);
        if let Some(other) = found.iter().position(|other| other.id == id) {
            let other = &project.databases[other].name;
            return Err(format!(
                "{at}: [database.{other}] has the same schema, so nobody knows which one a query \
                 means"
            ));
        }
        found.push(Schema { text, tables, id });
    }
    Ok(found)
}

/// What the app does with one database.
pub struct Used {
    pub program: Database,
    pub needs: Needs,
    /// The same as in the manifest.
    pub list: Vec<DatabaseNeed>,
    pub numbered: Numbered,
}

/// Find out what the app needs in each database of `frt.toml`, in the same order.
pub fn databases(project: &Project, schemas: &[Schema], program: &Program) -> Result<Vec<Used>> {
    let mut unknown: BTreeMap<_, _> = program.databases.iter().collect();
    let mut found = Vec::new();
    for (database, schema) in project.databases.iter().zip(schemas) {
        let program_part = unknown.remove(&schema.id).cloned().unwrap_or_default();
        let needs = needs(&schema.tables, &program_part, &program.commands);
        let needs = needs.map_err(|err| err.to_string())?;
        found.push(Used {
            list: list(database, &needs)?,
            needs,
            numbered: program_part.numbered(),
            program: program_part,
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
