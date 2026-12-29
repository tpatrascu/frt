//! What the installer will check, before anybody has the package.

use std::fs;
use std::path::Path;

use frt_app_schema::AppSchema;
use frt_app_schema::query::costs;
use frt_broker::queries_file::{self, Kind, WriteError};
use frt_items::{Database, Numbered, Sql, Type};
use frt_package::{DatabaseDecl, DatabaseNeed, PROJECT_PATH, Project};
use frt_store::app::{Package, Query};
use frt_store::app_schema::check_package;
use frt_store::errors::Error;
use frt_store::grant::{Grant, Limits, TableGrant};
use frt_sync::schema::ColumnType;

use crate::Result;
use crate::program::{Schema, Used};

/// Like in the library, because both ask the store for the same queries.
const MAX_PARAM_BYTES: u32 = 64 << 20;
/// From this size on, starting and sending the app take noticeably longer.
const LARGE_PROGRAM: usize = 30_000_000;

/// The numbered queries as the store knows them.
struct Queries {
    queries: Vec<Query>,
    live: Vec<Query>,
    statements: Vec<Query>,
}

impl Queries {
    fn new(numbered: &Numbered) -> Self {
        let list = |list: &[Sql]| {
            let queries = list.iter().map(|sql| {
                let params: Vec<_> = sql.params.iter().map(|&ty| column_type(ty)).collect();
                Query::new(&sql.text, &params)
            });
            queries.collect()
        };
        Self {
            queries: list(&numbered.queries),
            live: list(&numbered.live),
            statements: list(&numbered.statements),
        }
    }

    fn package(&self) -> Package<'_> {
        Package {
            queries: &self.queries,
            live: &self.live,
            statements: &self.statements,
            indexes: &[],
        }
    }
}

fn column_type(ty: Type) -> ColumnType {
    match ty {
        Type::Bool => ColumnType::Bool,
        Type::Int32 => ColumnType::Int32,
        Type::Int64 => ColumnType::Int64,
        Type::UInt64 => ColumnType::UInt64,
        Type::Float32 => ColumnType::Float32,
        Type::Float64 => ColumnType::Float64,
        Type::Timestamp => ColumnType::Timestamp,
        Type::Text => ColumnType::Text {
            max_bytes: MAX_PARAM_BYTES,
        },
        Type::Bytes => ColumnType::Bytes {
            max_bytes: MAX_PARAM_BYTES,
        },
    }
}

/// Check the conditions of `frt.toml`. That needs no program, so a mistake is found at once.
pub fn conditions(project: &Project, schemas: &[Schema]) -> Result {
    for (database, schema) in project.databases.iter().zip(schemas) {
        for only in &database.only {
            let at = format!("{PROJECT_PATH} line {}", only.line);
            let table = schema.tables.table(&only.table).ok_or_else(|| {
                let (table, path) = (&only.table, &database.schema);
                format!("{at}: {path} has no table '{table}'")
            })?;
            let names = table.columns.iter().map(|column| column.name.clone());
            let grant = grant(vec![TableGrant {
                table: only.table.clone(),
                read: names.collect(),
                condition: Some(only.condition.clone()),
                ..TableGrant::default()
            }]);
            let checked = check_package(&schema.tables, &grant, Package::default());
            checked.map_err(|err| format!("{at}: {}", without_prefix(err)))?;
        }
    }
    Ok(())
}

/// Every reason must belong to something that the app needs.
pub fn reasons(project: &Project, databases: &[Used]) -> Result {
    let needs = databases.iter().flat_map(|used| &used.list);
    let mut subjects: Vec<_> = needs.map(DatabaseNeed::subject).collect();
    let rights = project.rights.needs.iter().chain(&project.rights.optional);
    subjects.extend(rights.map(ToString::to_string));
    let unknown = |(reason, _): &&(frt_package::Reason, usize)| !subjects.contains(&reason.need);
    match project.reasons.iter().find(unknown) {
        Some((reason, line)) => Err(format!(
            "{PROJECT_PATH} line {line}: the app does not need {:?}, so nobody would see this \
             reason. It needs: {}",
            reason.need,
            subjects.join(", ")
        )),
        None => Ok(()),
    }
}

/// Check one database with the function of the installer, and with exactly the rights from the
/// manifest.
pub fn package(schema: &AppSchema, declared: &DatabaseDecl, used: &Used) -> Result {
    let queries = Queries::new(&used.numbered);
    let tables = declared.table_grants(&[]).map_err(|err| err.to_string())?;
    let tables = tables.into_iter().map(|table| TableGrant {
        table: table.table,
        read: table.read,
        insert: table.insert,
        update: table.update,
        delete: table.delete,
        condition: table.condition,
    });
    let checked = check_package(schema, &grant(tables.collect()), queries.package());
    checked.map_err(|err| match err {
        Error::Query { number, reason } => used.at(Kind::Query, number, &reason),
        Error::Live { number, reason } => used.at(Kind::Live, number, &reason),
        Error::Statement { number, reason } => used.at(Kind::Statement, number, &reason),
        err => format!("[database.{}]: {}", declared.name, without_prefix(err)),
    })
}

/// Here nobody knows yet what a grant is.
fn without_prefix(err: Error) -> String {
    match err {
        Error::Grant(text) => text,
        err => err.to_string(),
    }
}

fn grant(tables: Vec<TableGrant>) -> Grant {
    Grant {
        spaces: None,
        tables,
        limits: Limits::default(),
    }
}

/// The `queries.sql` of the package. `None` if the app has no queries.
pub fn queries_file(project: &Project, databases: &[Used]) -> Result<Option<String>> {
    let queries: Vec<_> = databases
        .iter()
        .map(|used| Queries::new(&used.numbered))
        .collect();
    let names = project.databases.iter().map(|database| &*database.name);
    let all: Vec<_> = names.zip(queries.iter().map(Queries::package)).collect();
    let is_empty = |package: &Package<'_>| {
        package.queries.is_empty() && package.live.is_empty() && package.statements.is_empty()
    };
    if all.iter().all(|(_, package)| is_empty(package)) {
        return Ok(None);
    }
    let written = queries_file::write(&all);
    written.map(Some).map_err(|WriteError { item, reason }| {
        let Some((database, kind, number)) = item else {
            return format!("cannot write queries.sql: {reason}");
        };
        databases[database].at(kind, number, &reason)
    })
}

impl Used {
    /// An error with the query that it is about.
    fn at(&self, kind: Kind, number: usize, reason: &str) -> String {
        let Database {
            queries,
            live,
            statements,
            rows,
            ..
        } = &self.program;
        let (list, all) = match kind {
            Kind::Query => (&self.numbered.queries, queries),
            Kind::Live => (&self.numbered.live, live),
            Kind::Statement => (&self.numbered.statements, statements),
        };
        let Some(sql) = list.get(number) else {
            return reason.into();
        };
        if let Some(query) = all.iter().find(|query| query.sql == *sql) {
            return format!("{} in {}: {reason}", query.name, query.place);
        }
        let mut tables = rows.keys();
        match tables.find(|table| self.program.lookup(table).as_ref() == Some(sql)) {
            Some(table) => format!("reading a row of '{table}' by its key: {reason}"),
            None => format!("{}: {reason}", sql.text),
        }
    }
}

/// What the developer should know, although the package is right.
pub fn hints(folder: &Path, project: &Project, databases: &[Used], program: usize) -> Vec<String> {
    let mut hints = Vec::new();
    for used in databases {
        // Only these are computed again with each change.
        for query in &used.program.live {
            hints.extend(
                costs(&query.sql.text)
                    .into_iter()
                    .map(|cost| format!("{} in {} is expensive: {cost}", query.name, query.place)),
            );
        }
        for need in &used.list {
            let subject = need.subject();
            let is_explained = || {
                project
                    .reasons
                    .iter()
                    .any(|(reason, _)| reason.need == subject)
            };
            if matches!(need, DatabaseNeed::Delete { .. }) && !is_explained() {
                hints.push(format!(
                    "people will ask why the app needs `{subject}`. Say it in {PROJECT_PATH}, \
                     below [reasons]"
                ));
            }
        }
    }
    if !["tests", "src"]
        .iter()
        .any(|name| has_test(&folder.join(name)))
    {
        hints.push("the app has no test. An example is in the app that `frt new` creates".into());
    }
    if program > LARGE_PROGRAM {
        hints.push(format!(
            "the program has {} MB, so it starts and spreads slowly",
            program / 1_000_000
        ));
    }
    hints
}

fn has_test(path: &Path) -> bool {
    if let Ok(entries) = fs::read_dir(path) {
        let mut paths = entries.filter_map(|entry| Some(entry.ok()?.path()));
        return paths.any(|path| has_test(&path));
    }
    let is_source = path.extension().is_some_and(|extension| extension == "rs");
    is_source && fs::read_to_string(path).is_ok_and(|text| text.contains("test]"))
}

#[cfg(test)]
mod tests {
    use frt_app_schema::needs;
    use frt_items::Place;
    use frt_package::{DatabaseRef, DatabaseSource};

    use super::*;

    fn query(name: &str, text: &str, params: &[Type]) -> frt_items::Query {
        let (text, params) = (text.into(), params.to_vec());
        let file = "src/main.rs".into();
        frt_items::Query {
            sql: Sql { text, params },
            name: name.into(),
            place: Place { file, line: 1 },
        }
    }

    /// Normally the needs come from the same program, so nobody would notice more rights here.
    #[test]
    fn a_package_is_checked_with_exactly_its_own_rights() {
        let schema = "CREATE TABLE tasks (space BIGINT UNSIGNED, id BIGINT UNSIGNED, \
                      title VARCHAR(20), done BOOLEAN, PRIMARY KEY (space, id));";
        let schema = AppSchema::parse(schema).unwrap();
        let open = "SELECT id, title FROM tasks WHERE space = $1 AND NOT done";
        let program = Database {
            live: [query("Open", open, &[Type::UInt64])].into(),
            statements: [query("clean_up", "DELETE FROM tasks WHERE done", &[])].into(),
            ..Database::default()
        };
        let used = Used {
            needs: needs(&schema, &program, &[]).unwrap(),
            list: Vec::new(),
            numbered: program.numbered(),
            program,
        };
        let check = |columns: &[&str], delete: bool| {
            let table = || "tasks".to_owned();
            let read = DatabaseNeed::Read {
                table: table(),
                columns: columns.iter().map(ToString::to_string).collect(),
                condition: None,
            };
            let delete = delete.then(|| DatabaseNeed::Delete { table: table() });
            let target = DatabaseRef {
                publisher: [1; 32],
                app_name: "Tasks".into(),
                db_name: table(),
            };
            let declared = DatabaseDecl {
                name: table(),
                source: DatabaseSource::Defines {
                    schema_path: "schema.sql".into(),
                },
                target,
                needs: [read].into_iter().chain(delete).collect(),
                optional: Vec::new(),
            };
            package(&schema, &declared, &used)
        };
        let all = ["space", "id", "title", "done"];
        check(&all, true).unwrap();
        let err = check(&all, false).unwrap_err();
        assert!(err.contains("clean_up"), "{err}");
        let err = check(&all[..3], true).unwrap_err();
        assert!(err.contains("done"), "{err}");
    }
}
