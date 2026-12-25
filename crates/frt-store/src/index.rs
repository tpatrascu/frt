//! Ordinary indexes that apps ask for. They only make queries faster, and other devices never learn
//! of them.

use frt_sync::schema::{ColumnNo, Schema, Table, TableNo};

use crate::grant::{Rights, columns};

/// An index from the package of an app. The order of its columns matters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Index {
    pub table: String,
    pub columns: Vec<String>,
}

/// So begin the names of all indexes that apps have asked for, and no others.
const PREFIX: &str = "frt_index_";

/// What an index consists of.
///
/// Its name says it completely, so equal requests get the same index, and after a crash the name is
/// enough to build it. The columns are numbers, because their names can contain anything.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Parts<'a> {
    no: TableNo,
    pub(crate) table: &'a Table,
    pub(crate) columns: Vec<ColumnNo>,
}

impl Index {
    pub fn new(table: &str, columns: &[&str]) -> Self {
        Self {
            table: table.into(),
            columns: columns.iter().map(|name| (*name).into()).collect(),
        }
    }

    /// The parts of this index, if an app with these rights can have it. The reason names nothing
    /// that is hidden from the app.
    pub(crate) fn parts<'a>(
        &self,
        schema: &'a Schema,
        rights: &Rights,
    ) -> Result<Parts<'a>, String> {
        let mut tables = schema.tables();
        let (no, table) = tables
            .find(|(no, table)| table.name == self.table && rights.table(*no).is_some())
            .ok_or_else(|| format!("there is no table '{}'", self.table))?;
        let unknown = |name| format!("'{}' has no column '{name}'", table.name);
        for name in &self.columns {
            let one = columns(table, "", std::slice::from_ref(name));
            let visible = |found: Vec<ColumnNo>| rights.reads(no, &found);
            if !one.is_ok_and(visible) {
                return Err(unknown(name));
            }
        }
        let parts = Parts {
            no,
            table,
            columns: columns(table, "index", &self.columns)?,
        };
        if parts.columns.is_empty() {
            return Err("it has no column".into());
        }
        let fits = |no: &ColumnNo| table.column(*no).is_some_and(|column| column.indexable);
        match parts.columns.iter().position(|no| !fits(no)) {
            Some(position) => Err(format!(
                "the column '{}' cannot be in an index",
                self.columns[position]
            )),
            None => Ok(parts),
        }
    }
}

impl<'a> Parts<'a> {
    pub(crate) fn name(&self) -> String {
        let columns: Vec<_> = (self.columns.iter()).map(|no| no.0.to_string()).collect();
        format!("{PREFIX}{}_on_{}", columns.join("_"), self.table.name)
    }

    /// `None` if this is not the name of such an index, or its table is gone.
    pub(crate) fn from_name(name: &str, schema: &'a Schema) -> Option<Self> {
        // The first part has only numbers, so the name of the table can contain anything.
        let (numbers, table) = name.strip_prefix(PREFIX)?.split_once("_on_")?;
        let (no, table) = schema.tables().find(|(_, other)| other.name == table)?;
        let columns = numbers.split('_').map(|no| {
            let no = ColumnNo(no.parse().ok()?);
            table.column(no).map(|_| no)
        });
        let columns = columns.collect::<Option<_>>()?;
        Some(Self { no, table, columns })
    }

    pub(crate) fn is_allowed(&self, rights: &Rights) -> bool {
        rights.reads(self.no, &self.columns)
    }
}

pub(crate) fn is_ours(name: &str) -> bool {
    name.starts_with(PREFIX)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_store::{reports, schema, schema_with_titles};

    fn name(index: &Index) -> Result<String, String> {
        let schema = schema();
        let rights = reports().rights(&schema).unwrap();
        index.parts(schema.tables(), &rights).map(|it| it.name())
    }

    #[test]
    fn the_name_says_everything() {
        let index = Index::new("tasks", &["due", "space"]);
        assert_eq!(name(&index).unwrap(), "frt_index_4_0_on_tasks");
        let schema = schema();
        let parts = Parts::from_name("frt_index_4_0_on_tasks", schema.tables()).unwrap();
        assert_eq!(parts.table.name, "tasks");
        assert_eq!(parts.columns, [ColumnNo(4), ColumnNo(0)]);
        assert_eq!(parts.name(), "frt_index_4_0_on_tasks");
        for other in [
            "tasks_key",
            "frt_index_",
            "frt_index_4",
            "frt_index__on_tasks",
            "frt_index_7_on_tasks",
            "frt_index_4_on_other",
            "frt_index_x_on_tasks",
        ] {
            assert_eq!(Parts::from_name(other, schema.tables()), None, "{other}");
        }
    }

    #[test]
    fn impossible_indexes_are_refused() {
        // The app cannot tell what is hidden from what does not exist.
        for column in ["price", "nothing"] {
            let reason = name(&Index::new("tasks", &["due", column])).unwrap_err();
            assert_eq!(reason, format!("'tasks' has no column '{column}'"));
        }
        for table in ["frt_apps", "nothing", "TASKS"] {
            let reason = name(&Index::new(table, &["app"])).unwrap_err();
            assert_eq!(reason, format!("there is no table '{table}'"));
        }
        assert!(name(&Index::new("tasks", &[])).is_err());
        assert!(name(&Index::new("tasks", &["due", "due"])).is_err());

        let long = schema_with_titles(5_000);
        let rights = reports().rights(&long).unwrap();
        let title = Index::new("tasks", &["title"]);
        let reason = title.parts(long.tables(), &rights).unwrap_err();
        assert_eq!(reason, "the column 'title' cannot be in an index");
    }
}
