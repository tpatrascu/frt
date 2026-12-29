//! `frt.lock`: the needs and queries of an app, in its project. So a review shows when they change.

use std::collections::BTreeSet;
use std::fs;
use std::io::ErrorKind;
use std::path::Path;

use frt_app_schema::Right;
use frt_package::{DatabaseNeed, parse_database_need};

use crate::Result;

pub const LOCK_PATH: &str = "frt.lock";
const FIRST_LINE: &str = "-- frt lock 1";
const EXPLANATION: &str = "\
-- Written by `frt build`. It belongs into version control, so that a review shows what has changed.
";

/// A right in one database: the table, what may be done, and with which column. For `delete`, the
/// column is empty.
pub type Need = (String, Right, String);

pub struct Lock(String);

impl Lock {
    /// `queries` is the `queries.sql` of the package.
    pub fn new<'a>(
        databases: impl IntoIterator<Item = (&'a str, &'a [DatabaseNeed])>,
        queries: Option<&str>,
    ) -> Self {
        let mut text = format!("{FIRST_LINE}\n{EXPLANATION}");
        for (name, needs) in databases {
            text.push_str(&format!("\n-- database {name}\n"));
            for need in needs {
                text.push_str(&format!("-- need {need}\n"));
            }
        }
        if let Some(queries) = queries {
            text.push('\n');
            text.push_str(queries);
        }
        Self(text)
    }

    /// `None` if there is none yet.
    pub fn read(folder: &Path) -> Result<Option<Self>> {
        match fs::read(folder.join(LOCK_PATH)) {
            // One that is damaged, for example by a merge, only makes the report less exact.
            Ok(bytes) => Ok(Some(Self(String::from_utf8_lossy(&bytes).into_owned()))),
            Err(err) if err.kind() == ErrorKind::NotFound => Ok(None),
            Err(err) => Err(format!("cannot read {LOCK_PATH}: {err}")),
        }
    }

    pub fn write(&self, folder: &Path) -> Result {
        let written = fs::write(folder.join(LOCK_PATH), &self.0);
        written.map_err(|err| format!("cannot write {LOCK_PATH}: {err}"))
    }

    pub fn is_same(&self, other: &Self) -> bool {
        self.0 == other.0
    }

    /// The needs of a database.
    pub fn needs(&self, database: &str) -> BTreeSet<Need> {
        let mut needs = BTreeSet::new();
        let mut current = None;
        for line in self.0.lines() {
            if line.starts_with("-- frt queries") {
                break;
            } else if let Some(name) = line.strip_prefix("-- database ") {
                current = Some(name);
            } else if let Some(need) = line.strip_prefix("-- need ")
                && current == Some(database)
                && let Ok(need) = parse_database_need(need, 1)
            {
                needs.extend(rights(&need));
            }
        }
        needs
    }
}

/// The single rights of a line.
pub fn rights(need: &DatabaseNeed) -> Vec<Need> {
    let of = |table: &String, right, columns: &[String]| {
        let columns = columns.iter();
        columns
            .map(|column| (table.clone(), right, column.clone()))
            .collect()
    };
    match need {
        DatabaseNeed::Read { table, columns, .. } => of(table, Right::Read, columns),
        DatabaseNeed::Insert { table, columns } => of(table, Right::Insert, columns),
        DatabaseNeed::Update { table, columns } => of(table, Right::Update, columns),
        DatabaseNeed::Delete { table } => of(table, Right::Delete, &[String::new()]),
        DatabaseNeed::OwnQueries => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn needs_are_read_as_they_were_written() {
        let need = |text| parse_database_need(text, 1).unwrap();
        let tasks = [
            need("read tasks(space, id, title) where title <> '-- need delete tasks'"),
            need("delete tasks"),
        ];
        let lists = [need("read lists(id)")];
        let queries =
            "-- frt queries 1\n-- query 0:\nSELECT '\n-- database tasks\n-- need delete a'";
        let all = [("tasks", &tasks[..]), ("lists", &lists[..])];
        let lock = Lock::new(all, Some(queries));
        for (name, needs) in all {
            let expected: BTreeSet<_> = needs.iter().flat_map(rights).collect();
            assert_eq!(lock.needs(name), expected);
        }
        assert!(lock.needs("other").is_empty());
        assert!(
            Lock("<<<<<<<\n-- need read".into())
                .needs("tasks")
                .is_empty()
        );
    }
}
