//! What the apps of a test may do.

use frt_app::store_backend::StorePackage;
use frt_app::{Numbers, marks};
use frt_items::{Database as Items, Sql};
use frt_package::{DatabaseNeed, parse_database_need};
use frt_store::grant::{AppId, Grant, Limits, TableGrant};
use frt_store::schema::StoreSchema;
use frt_store::store::Store;

/// Another app that uses the same database, with its own rights.
///
/// ```ignore
/// struct Reports;
///
/// impl OtherApp for Reports {
///     const NAME: &str = "Reports";
///     // Or the file that `frt build` has written: include_str!("../../reports/frt.lock")
///     const NEEDS: &str = "read tasks(space, id, title)";
/// }
///
/// let reports = t.app::<Reports>(&ana);
/// assert!(reports.run(CompleteTask { id }).is_err());
/// ```
///
/// It has all queries and commands of the test program for which its rights are enough. All others
/// fail with `Denied`.
pub trait OtherApp {
    const NAME: &str;
    /// One need in each line, as `frt build` shows them, or a whole `frt.lock`.
    const NEEDS: &str;
}

/// An app as a device has it. It survives the end of the store.
#[derive(Clone)]
pub(crate) struct Installed {
    pub name: &'static str,
    pub grant: Grant,
    pub package: StorePackage,
    /// Queries and statements that it has no right to, and why.
    pub refused: Vec<String>,
}

fn limits() -> Limits {
    Limits {
        // Nothing is optimized here, and other tests run at the same time.
        query_ms: 30_000,
        ..Limits::default()
    }
}

impl Installed {
    /// The app of the test, with all rights to the shared tables.
    pub fn everything(schema: &StoreSchema, id: &str) -> Self {
        let tables = schema.tables().tables().map(|(_, table)| {
            let names = |with_key: bool| {
                let columns = table.columns.iter().zip(0u16..);
                let columns =
                    columns.filter(|(_, no)| with_key || !table.key.iter().any(|key| key.0 == *no));
                columns.map(|(column, _)| column.name.clone()).collect()
            };
            TableGrant {
                table: table.name.clone(),
                read: names(true),
                insert: names(true),
                update: names(false),
                delete: true,
                condition: None,
            }
        });
        Self {
            name: "the app",
            grant: Grant {
                spaces: None,
                tables: tables.collect(),
                limits: limits(),
            },
            package: StorePackage::of_program(id),
            refused: Vec::new(),
        }
    }

    /// Install an app that has only these rights, with everything that works with them.
    pub fn other(
        store: &Store,
        (id, schema): (AppId, &str),
        name: &'static str,
        grant: Grant,
    ) -> Result<Self, String> {
        let mut items = marks::program()
            .databases
            .get(schema)
            .cloned()
            .unwrap_or_default();
        restrict(&mut items, &grant);
        let mut refused = Vec::new();
        loop {
            let numbered = items.numbered();
            let package = StorePackage::from(Numbers::from(items.clone()));
            let installed = store.install(id, &grant, package.for_store()).map(drop);
            let (sql, reason) = match installed {
                Ok(()) => {
                    return Ok(Self {
                        name,
                        grant,
                        package,
                        refused,
                    });
                }
                // The live queries come after the others, because they also run once here.
                Err(frt_store::errors::Error::Query { number, reason }) => {
                    let all = numbered.queries.iter().chain(&numbered.live);
                    (all.into_iter().nth(number).cloned(), reason)
                }
                Err(frt_store::errors::Error::Live { number, reason }) => {
                    (numbered.live.get(number).cloned(), reason)
                }
                Err(frt_store::errors::Error::Statement { number, reason }) => {
                    (numbered.statements.get(number).cloned(), reason)
                }
                Err(err) => return Err(err.to_string()),
            };
            let what = sql.as_ref().and_then(|sql| take_out(&mut items, sql));
            let what = what.ok_or_else(|| reason.clone())?;
            refused.push(format!("{what}: {reason}"));
        }
    }
}

/// Without rows by key that the app may not read.
fn restrict(items: &mut Items, grant: &Grant) {
    let of = |table: &str| grant.tables.iter().find(|grant| grant.table == table);
    items.rows.retain(|table, _| of(table).is_some());
    for (table, actions) in &mut items.tables {
        if let Some(grant) = of(table) {
            actions.read.retain(|column| grant.read.contains(column));
        }
    }
}

/// Returns the names of what had this text.
fn take_out(items: &mut Items, sql: &Sql) -> Option<String> {
    let mut names = Vec::new();
    for list in [&mut items.queries, &mut items.live, &mut items.statements] {
        list.retain(|query| {
            let stays = query.sql != *sql;
            if !stays {
                names.push(query.name.clone());
            }
            stays
        });
    }
    names.sort();
    names.dedup();
    (!names.is_empty()).then(|| names.join(", "))
}

/// Read needs as `frt build` writes them. Of a `frt.lock` with several databases, `database` counts.
pub(crate) fn grant(needs: &str, database: &str) -> Result<Grant, String> {
    let mut grant = Grant {
        spaces: None,
        tables: Vec::new(),
        limits: limits(),
    };
    let several = needs.matches("\n-- database ").count() > 1;
    let mut counts = true;
    for (line, no) in needs.lines().map(str::trim).zip(1..) {
        if line.starts_with("-- frt queries") {
            break;
        }
        if let Some(name) = line.strip_prefix("-- database ") {
            counts = !several || name == database;
        }
        let need = match (line.strip_prefix("-- need "), line.starts_with("--")) {
            (Some(need), _) => need,
            (None, true) => continue,
            (None, false) if line.is_empty() => continue,
            (None, false) => line,
        };
        if counts {
            let need = parse_database_need(need, no).map_err(|err| err.to_string())?;
            add(&mut grant, need);
        }
    }
    if grant.tables.is_empty() {
        return Err("there is no need in it, such as `read tasks(space, id)`".into());
    }
    Ok(grant)
}

/// The rights of an app to one table.
fn of(grant: &mut Grant, table: String) -> &mut TableGrant {
    let found = grant.tables.iter().position(|grant| grant.table == table);
    let at = found.unwrap_or_else(|| {
        grant.tables.push(TableGrant {
            table,
            ..TableGrant::default()
        });
        grant.tables.len() - 1
    });
    &mut grant.tables[at]
}

fn add(grant: &mut Grant, need: DatabaseNeed) {
    match need {
        DatabaseNeed::Read {
            table,
            columns,
            condition,
        } => {
            let grant = of(grant, table);
            (grant.read, grant.condition) = (columns, condition);
        }
        DatabaseNeed::Insert { table, columns } => of(grant, table).insert = columns,
        DatabaseNeed::Update { table, columns } => of(grant, table).update = columns,
        DatabaseNeed::Delete { table } => of(grant, table).delete = true,
        DatabaseNeed::OwnQueries => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn needs_come_from_lines_or_a_lock() {
        let lines = "read tasks(space, id, title) where title <> 'x'\n  delete tasks\n";
        let found = grant(lines, "").unwrap();
        assert_eq!(found.tables.len(), 1);
        assert_eq!(found.tables[0].read, ["space", "id", "title"]);
        assert_eq!(found.tables[0].condition.as_deref(), Some("title <> 'x'"));
        assert!(found.tables[0].delete && found.tables[0].insert.is_empty());

        let lock = "-- frt lock 1\n\n-- database a\n-- need read tasks(id)\n\n-- database b\n\
                    -- need read lists(id)\n\n-- frt queries 1\nSELECT 1";
        let tables = |database| {
            let grant = grant(lock, database).unwrap();
            grant.tables[0].table.clone()
        };
        assert_eq!((tables("a"), tables("b")), ("tasks".into(), "lists".into()));
        for wrong in ["", "-- frt lock 1", "look at tasks(id)", "read tasks"] {
            grant(wrong, "").unwrap_err();
        }
    }
}
