//! All items of a program, and what follows from them.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use crate::{Action, Type};

/// What a program says about itself. Equal programs give equal ones, in whatever order the linker
/// has put the items.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Program {
    /// Whether it was written with the library.
    pub has_library: bool,
    /// Whether it also has what nobody uses, because of another linker or profile. Then it asks for
    /// too much.
    pub has_unused: bool,
    /// By the id of the `schema.sql`.
    pub databases: BTreeMap<String, Database>,
    pub commands: BTreeSet<Command>,
}

/// What a program does with one database.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Database {
    pub queries: BTreeSet<Query>,
    pub live: BTreeSet<Query>,
    /// Their name is that of the command.
    pub statements: BTreeSet<Query>,
    /// Tables whose rows are read by key.
    pub rows: BTreeMap<String, Row>,
    pub tables: BTreeMap<String, Actions>,
}

/// SQL with the types of `$1`, `$2` and so on. The order is that of the numbers.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Sql {
    pub text: String,
    pub params: Vec<Type>,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Query {
    pub sql: Sql,
    pub name: String,
    pub place: Place,
}

/// Where something is in the source.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Place {
    pub file: String,
    pub line: u32,
}

impl fmt::Display for Place {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.file, self.line)
    }
}

/// A table as the macros know it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub columns: Vec<(String, Type)>,
    /// Positions in `columns`. There is at least one.
    pub key: Vec<usize>,
}

/// What functions for the columns of a table are used.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Actions {
    pub read: BTreeSet<String>,
    pub insert: BTreeSet<String>,
    pub update: BTreeSet<String>,
    pub delete: bool,
    /// Whether a row is only compared with what was read. The store asks for the right to update for
    /// this too.
    pub check: bool,
}

impl Actions {
    pub(crate) fn columns(&mut self, action: Action) -> &mut BTreeSet<String> {
        match action {
            Action::Read => &mut self.read,
            Action::Insert => &mut self.insert,
            Action::Update => &mut self.update,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Command {
    pub name: String,
    pub place: Place,
    pub calls: Vec<(String, u32)>,
}

/// The queries of a database. Their places in the lists are the numbers that the app uses.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Numbered {
    /// Also those that read a row by its key.
    pub queries: Vec<Sql>,
    pub live: Vec<Sql>,
    pub statements: Vec<Sql>,
}

impl Numbered {
    /// The number of a query in one of the lists.
    pub fn find(list: &[Sql], text: &str, params: &[Type]) -> Option<usize> {
        let found = list.binary_search_by(|sql| (&*sql.text, &*sql.params).cmp(&(text, params)));
        found.ok()
    }
}

impl Database {
    /// The numbers follow from the sorted texts, and with the same text from the types of the
    /// parameters. So the program and `frt build` find the same ones, whatever the linker has done.
    pub fn numbered(&self) -> Numbered {
        let sorted = |queries: &BTreeSet<Query>| {
            let queries = queries.iter().map(|query| query.sql.clone());
            // The same query can be at several places.
            queries.collect::<BTreeSet<_>>()
        };
        let mut queries = sorted(&self.queries);
        let tables = self.rows.keys();
        queries.extend(tables.filter_map(|table| self.lookup(table)));
        let list = |queries: BTreeSet<_>| queries.into_iter().collect();
        Numbered {
            queries: list(queries),
            live: list(sorted(&self.live)),
            statements: list(sorted(&self.statements)),
        }
    }

    /// The query that reads a row by its key. `None` if nobody does that.
    pub fn lookup(&self, table: &str) -> Option<Sql> {
        let row = self.rows.get(table)?;
        let columns = self.lookup_columns(table);
        let columns = columns.iter().map(|&no| quoted(&row.columns[no].0));
        let columns = columns.collect::<Vec<_>>().join(", ");
        let key = row.key.iter().map(|&no| &row.columns[no]);
        let conditions = (key.clone().zip(1..))
            .map(|((name, _), no)| format!("{} = ${no}", quoted(name)))
            .collect::<Vec<_>>()
            .join(" AND ");
        Some(Sql {
            text: format!("SELECT {columns} FROM {} WHERE {conditions}", quoted(table)),
            params: key.map(|(_, data_type)| *data_type).collect(),
        })
    }

    /// The positions of the columns in the result of [`lookup`](Self::lookup): the key, and those
    /// that some command reads. No code asks for any other.
    pub fn lookup_columns(&self, table: &str) -> Vec<usize> {
        let Some(row) = self.rows.get(table) else {
            return Vec::new();
        };
        let read = self.tables.get(table).map(|actions| &actions.read);
        let is_read = |name| read.is_some_and(|read| read.contains(name));
        let columns = row.columns.iter().enumerate();
        columns
            .filter(|(no, (name, _))| row.key.contains(no) || is_read(name))
            .map(|(no, _)| no)
            .collect()
    }
}

fn quoted(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
