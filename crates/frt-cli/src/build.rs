//! `frt build`: from the folder of an app to a signed package.

use std::collections::BTreeSet;
use std::fs;
use std::io::ErrorKind;
use std::path::Path;

use frt_app_schema::Right;
use frt_app_schema::needs::Reason;
use frt_package::manifest::SUPPORTED_RUNTIME_VERSION;
use frt_package::path::{BIN_APP_PATH, MANIFEST_PATH};
use frt_package::write::write_manifest;
use frt_package::{
    AppMeta, DatabaseDecl, DatabaseRef, DatabaseSource, Manifest, PROJECT_PATH, Project,
    ProjectDatabase, ProjectSource, QUERIES_PATH, SCHEMA_PATH, format_publisher_key, parse_project,
};

use crate::Result;
use crate::check;
use crate::key::KeyFolder;
use crate::lock::{LOCK_PATH, Lock, Need, rights};
use crate::package::{Other, Packages, own_files};
use crate::program::{Used, compile, databases, schemas};

#[derive(Default)]
struct Options<'a> {
    /// Fail if the needs or queries are not those in `frt.lock`, or the dependencies not those in
    /// `Cargo.lock`.
    locked: bool,
    /// The same version again.
    again: bool,
    /// Compare with this package instead of writing one.
    verify: Option<&'a str>,
}

fn options<'a>(arguments: &[&'a str]) -> Result<Options<'a>> {
    let mut options = Options::default();
    let mut arguments = arguments.iter();
    while let Some(&argument) = arguments.next() {
        match argument {
            "--locked" => options.locked = true,
            "--again" => options.again = true,
            "--verify" => {
                let path = arguments.next();
                options.verify = Some(path.ok_or("which package? `frt build --verify other.frt`")?);
            }
            _ => return Err(format!("`frt build` has no option `{argument}`")),
        }
    }
    if options.again && options.verify.is_some() {
        return Err("--verify writes no package, so --again means nothing".into());
    }
    Ok(options)
}

pub fn run(arguments: &[&str]) -> Result {
    let options = options(arguments)?;
    let folder = Path::new(".");
    // Everything that needs no program comes first, because compiling takes longest.
    let project = read_project(folder)?;
    let schemas = schemas(folder, &project)?;
    check::conditions(&project, &schemas)?;
    let mut files = own_files(folder)?;
    let packages = Packages::new(folder, &project);
    let other = options.verify.map(|path| Other::read(Path::new(path)));
    let other = other.transpose()?;
    let (publisher, key) = match &other {
        Some(other) => (other.publisher(), None),
        None => {
            let key = KeyFolder::of_user()?.for_build()?;
            let publisher = key.verifying_key().to_bytes();
            if !options.again {
                packages.check_version(&publisher)?;
            }
            (publisher, Some(key))
        }
    };

    let compiled = compile(folder, options.locked)?;
    let databases = databases(&project, &schemas, &compiled.program)?;
    let old = Lock::read(folder)?;
    for (database, used) in project.databases.iter().zip(&databases) {
        let old = old.as_ref().map(|old| old.needs(&database.name));
        report(database, used, old.as_ref(), project.databases.len() > 1);
    }
    check::reasons(&project, &databases)?;
    let manifest = manifest(&project, publisher, &databases);
    let all = schemas.iter().zip(&manifest.databases).zip(&databases);
    for ((schema, declared), used) in all {
        check::package(&schema.tables, declared, used)?;
    }
    let queries = check::queries_file(&project, &databases)?;
    for hint in check::hints(folder, &project, &databases, compiled.bytes.len()) {
        eprintln!("  hint     {hint}");
    }

    let names = project.databases.iter().map(|database| &*database.name);
    let needs = names.zip(databases.iter().map(|used| &*used.list));
    let lock = Lock::new(needs, queries.as_deref());
    if options.locked && !old.is_some_and(|old| old.is_same(&lock)) {
        return Err(format!(
            "{LOCK_PATH} is not up to date, so nobody has reviewed these needs and queries. Run \
             `frt build` without --locked, and commit the file"
        ));
    }

    let text = write_manifest(&manifest).map_err(|err| err.to_string())?;
    files.push((MANIFEST_PATH.into(), text.into_bytes()));
    files.push((BIN_APP_PATH.into(), compiled.bytes));
    files.extend(queries.map(|queries| (QUERIES_PATH.into(), queries.into_bytes())));
    let mut defined = project.databases.iter().zip(schemas);
    let defined = defined.find(|(database, _)| database.source == ProjectSource::Defines);
    files.extend(defined.map(|(_, schema)| (SCHEMA_PATH.into(), schema.text.into_bytes())));

    if let Some(other) = &other {
        other.compare(&files)?;
        println!("  same     {}", options.verify.unwrap_or_default());
        return Ok(());
    }
    let Some(key) = key else {
        unreachable!("only --verify has no key");
    };
    let written = packages.write(&files, &key)?;
    lock.write(folder)?;
    let publisher = format_publisher_key(&publisher);
    // The first digits are enough to recognize it.
    println!(
        "  signed   {}… ({} {})",
        &publisher[..12],
        project.name,
        project.version
    );
    println!("  {}   {:.1} MB", written.path, written.bytes as f64 / 1e6);
    Ok(())
}

fn manifest(project: &Project, publisher: [u8; 32], databases: &[Used]) -> Manifest {
    let databases = project.databases.iter().zip(databases);
    Manifest {
        app: AppMeta {
            name: project.name.clone(),
            publisher,
            version: project.version,
            runtime: SUPPORTED_RUNTIME_VERSION,
        },
        databases: databases
            .map(|(database, used)| {
                let (source, target) = match &database.source {
                    ProjectSource::Defines => (
                        DatabaseSource::Defines {
                            schema_path: SCHEMA_PATH.into(),
                        },
                        DatabaseRef {
                            publisher,
                            app_name: project.name.clone(),
                            db_name: database.name.clone(),
                        },
                    ),
                    ProjectSource::Uses(other) => {
                        (DatabaseSource::Uses(other.clone()), other.clone())
                    }
                };
                DatabaseDecl {
                    name: database.name.clone(),
                    source,
                    target,
                    needs: used.list.clone(),
                    optional: Vec::new(),
                }
            })
            .collect(),
        provides: project.provides.clone(),
        wants: project.wants.clone(),
        rights: project.rights.clone(),
        outside: project.outside.clone(),
        reasons: (project.reasons.iter())
            .map(|(reason, _)| reason.clone())
            .collect(),
    }
}

/// Print what the app needs, and what of it is not in the old `frt.lock`.
fn report(database: &ProjectDatabase, used: &Used, old: Option<&BTreeSet<Need>>, with_name: bool) {
    if with_name {
        println!("  {}", database.name);
    }
    let mut label = "needs";
    let mut line = |mark, need: &str, note: String| {
        let line = format!("  {label:<7}{mark} {need:<44}{note}");
        println!("{}", line.trim_end());
        label = "";
    };
    let mut now = BTreeSet::new();
    for need in &used.list {
        let rights = rights(need);
        let new = rights
            .iter()
            .filter(|right| old.is_some_and(|old| !old.contains(*right)));
        let new: Vec<_> = new.collect();
        let mark = if new.is_empty() { ' ' } else { '+' };
        let note = note(used, &new, new.len() == rights.len());
        line(mark, &need.to_string(), note);
        now.extend(rights);
    }
    let mut gone = Vec::<(&str, Right, Vec<&str>)>::new();
    for (table, right, column) in old.into_iter().flatten() {
        if now.contains(&(table.clone(), *right, column.clone())) {
            continue;
        }
        match gone.last_mut() {
            Some((last, of, columns)) if last == table && of == right => columns.push(column),
            _ => gone.push((table, *right, vec![column])),
        }
    }
    for (table, right, columns) in gone {
        let need = match right {
            Right::Delete => format!("delete {table}"),
            _ => format!("{right} {table}({})", columns.join(", ")),
        };
        line('-', &need, "not needed anymore".into());
    }
    let numbered = &used.numbered;
    let statements = numbered.statements.len();
    println!(
        "  queries  {} live, {} other, {statements} statement{}",
        numbered.live.len(),
        numbered.queries.len(),
        if statements == 1 { "" } else { "s" }
    );
}

/// Why something is new: `new: claim_task, src/commands.rs:21`
fn note(used: &Used, new: &[&Need], is_all: bool) -> String {
    let Some(first) = new.first() else {
        return String::new();
    };
    let reason = new.iter().find_map(|need| reason(used, need));
    let reason = reason.map(|Reason { name, place }| format!("{name}, {place}"));
    if is_all || first.1 == Right::Delete {
        return reason.map_or("new".into(), |reason| format!("new: {reason}"));
    }
    let columns: Vec<_> = new.iter().map(|(_, _, column)| &**column).collect();
    let columns = columns.join(", ");
    match reason {
        Some(reason) => format!("new: {columns}, for {reason}"),
        None => format!("new: {columns}"),
    }
}

/// Whoever changes a column also reads it, but only the change has a reason then.
fn reason<'a>(used: &'a Used, (table, right, column): &Need) -> Option<&'a Reason> {
    let others = match right {
        Right::Read => &[Right::Read, Right::Update, Right::Insert][..],
        right => std::slice::from_ref(right),
    };
    others.iter().find_map(|right| {
        let key = (table.clone(), *right, column.clone());
        used.needs.reasons.get(&key)?.first()
    })
}

fn read_project(folder: &Path) -> Result<Project> {
    let bytes = fs::read(folder.join(PROJECT_PATH)).map_err(|err| match err.kind() {
        ErrorKind::NotFound => format!(
            "there is no {PROJECT_PATH} here. Run this in the folder of an app, or create one with \
             `frt new`"
        ),
        _ => format!("cannot read {PROJECT_PATH}: {err}"),
    })?;
    parse_project(&bytes).map_err(|err| err.to_string())
}
