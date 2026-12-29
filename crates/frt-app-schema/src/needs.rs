//! The rights that an app needs, from what its program says about itself.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use fdb_query::types::DataType;
use frt_items::{Actions, Command, Database, Place, Query, Type};

use crate::dml::DmlKind;
use crate::schema::{AppSchema, TableDef};
use crate::used::{of_query, of_statement};

/// What an app does with a column, or for [`Delete`](Right::Delete) with a table.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Right {
    Read,
    Insert,
    Update,
    Delete,
}

impl fmt::Display for Right {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Read => "read",
            Self::Insert => "insert",
            Self::Update => "update",
            Self::Delete => "delete",
        })
    }
}

/// Why an app needs something.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Reason {
    /// The query or command.
    pub name: String,
    pub place: Place,
}

/// The rights to one table. The columns are in the order of the schema.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TableNeeds {
    pub read: Vec<String>,
    pub insert: Vec<String>,
    pub update: Vec<String>,
    pub delete: bool,
}

/// Everything that an app needs in one database.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Needs {
    pub tables: BTreeMap<String, TableNeeds>,
    /// The queries and commands behind each right to a column. For `delete`, the column is empty.
    /// Not every right has one: a command can call a function that does the work.
    pub reasons: BTreeMap<(String, Right, String), BTreeSet<Reason>>,
}

/// The program and the schema do not fit together.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unfit {
    /// `None` if it is about a table, and not about a certain query.
    pub reason: Option<Reason>,
    pub text: String,
}

impl fmt::Display for Unfit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(Reason { name, place }) = &self.reason {
            write!(f, "{name} in {place}: ")?;
        }
        f.write_str(&self.text)
    }
}

impl std::error::Error for Unfit {}

type Result<T, E = Unfit> = std::result::Result<T, E>;

/// Find out what the app needs in a database. `commands` are only for the reasons.
pub fn needs<'a>(
    schema: &AppSchema,
    database: &Database,
    commands: impl IntoIterator<Item = &'a Command> + Clone,
) -> Result<Needs> {
    let mut found = Found {
        schema,
        tables: BTreeMap::new(),
        reasons: BTreeMap::new(),
        checked: BTreeSet::new(),
    };
    for (table, row) in &database.rows {
        let def = found.table(table)?;
        let known = def.columns.iter();
        let known = known.map(|column| (column.name.as_str(), column.data_type));
        let same = row
            .columns
            .iter()
            .map(|(name, ty)| (&**name, data_type(*ty)));
        if !known.eq(same) || row.key != def.key {
            return Err(Unfit {
                reason: None,
                text: format!(
                    "the program was compiled with another version of the table '{table}'"
                ),
            });
        }
        found.touch(table);
    }
    for (table, actions) in &database.tables {
        found.actions(table, actions, commands.clone())?;
    }
    let single = database.queries.iter().map(|query| (query, true));
    let live = database.live.iter().map(|query| (query, false));
    for (query, is_single) in single.chain(live) {
        let params = params(query);
        let used = of_query(schema, &query.sql.text, &params, is_single);
        for (table, columns) in used.map_err(|err| unfit(query, err))? {
            found.touch(&table);
            found.add(&table, Right::Read, &columns, Some(&reason(query)));
        }
    }
    for statement in &database.statements {
        let used = of_statement(schema, &statement.sql.text, &params(statement));
        let (dml, used) = used.map_err(|err| unfit(statement, err))?;
        let by = reason(statement);
        for (table, columns) in used {
            found.touch(&table);
            found.add(&table, Right::Read, &columns, Some(&by));
        }
        let (right, columns) = match dml.kind {
            DmlKind::Insert => (Right::Insert, dml.columns),
            DmlKind::Update => (Right::Update, dml.columns),
            DmlKind::Delete => (Right::Delete, vec![String::new()]),
        };
        found.add(&dml.table, right, &columns, Some(&by));
    }
    found.finish()
}

fn reason(query: &Query) -> Reason {
    Reason {
        name: query.name.clone(),
        place: query.place.clone(),
    }
}

fn unfit(query: &Query, err: crate::Error) -> Unfit {
    Unfit {
        reason: Some(reason(query)),
        text: err.to_string(),
    }
}

fn params(query: &Query) -> Vec<DataType> {
    query.sql.params.iter().map(|&ty| data_type(ty)).collect()
}

pub fn data_type(ty: Type) -> DataType {
    match ty {
        Type::Bool => DataType::Bool,
        Type::Int32 => DataType::Int32,
        Type::Int64 => DataType::Int64,
        Type::UInt64 => DataType::UInt64,
        Type::Float32 => DataType::Float32,
        Type::Float64 => DataType::Float64,
        Type::Timestamp => DataType::Timestamp,
        Type::Text => DataType::VarChar,
        Type::Bytes => DataType::VarBytes,
    }
}

struct Found<'a> {
    schema: &'a AppSchema,
    /// The columns of each right. A table is also here if only its rows are counted.
    tables: BTreeMap<String, BTreeMap<Right, BTreeSet<String>>>,
    reasons: BTreeMap<(String, Right, String), BTreeSet<Reason>>,
    /// Tables with `expect_unchanged`.
    checked: BTreeSet<String>,
}

impl<'a> Found<'a> {
    fn table(&self, name: &str) -> Result<&'a TableDef> {
        self.schema.table(name).ok_or_else(|| Unfit {
            reason: None,
            text: format!("the program uses a table '{name}', which is not in the schema"),
        })
    }

    fn touch(&mut self, table: &str) {
        self.tables.entry(table.into()).or_default();
    }

    fn add<'b>(
        &mut self,
        table: &str,
        right: Right,
        columns: impl IntoIterator<Item = &'b String>,
        by: Option<&Reason>,
    ) {
        let rights = self.tables.entry(table.into()).or_default();
        let known = rights.entry(right).or_default();
        for column in columns {
            known.insert(column.clone());
            let place = (table.to_owned(), right, column.clone());
            self.reasons.entry(place).or_default().extend(by.cloned());
        }
    }

    /// What the functions of `schema!` do.
    fn actions<'b>(
        &mut self,
        table: &str,
        actions: &Actions,
        commands: impl IntoIterator<Item = &'b Command> + Clone,
    ) -> Result<()> {
        let def = self.table(table)?;
        self.touch(table);
        let delete = actions.delete.then(String::new).into_iter().collect();
        for (right, columns, callers) in [
            (Right::Read, &actions.read, &["get"][..]),
            (Right::Insert, &actions.insert, &["insert"]),
            (Right::Update, &actions.update, &["update", "add"]),
            (Right::Delete, &delete, &["delete"]),
        ] {
            for column in columns {
                if right != Right::Delete && def.column(column).is_none() {
                    return Err(Unfit {
                        reason: None,
                        text: format!("the table '{table}' has no column '{column}'"),
                    });
                }
                self.add(table, right, [column], None);
                // The commands whose text has `tx.tasks().update(id, |t| t.title(...))`.
                for command in commands.clone() {
                    let line = |name: &str| {
                        let mut calls = command.calls.iter();
                        calls.find(|(call, _)| call == name).map(|(_, line)| *line)
                    };
                    let caller = callers.iter().find_map(|name| line(name));
                    let (Some(_), Some(caller)) = (line(table), caller) else {
                        continue;
                    };
                    let line = match (right, line(column)) {
                        (Right::Delete, _) => caller,
                        (_, Some(line)) => line,
                        // `NewTask::new(...)` has no name for its columns.
                        (Right::Insert, None) => caller,
                        _ => continue,
                    };
                    let by = Reason {
                        name: command.name.clone(),
                        place: Place {
                            file: command.place.file.clone(),
                            line,
                        },
                    };
                    self.add(table, right, [column], Some(&by));
                }
            }
        }
        if actions.check {
            self.checked.insert(table.into());
        }
        Ok(())
    }

    /// Whoever changes a column can also read it, and every row has its key.
    fn finish(self) -> Result<Needs> {
        let mut tables = BTreeMap::new();
        for (name, rights) in self.tables {
            let def = self
                .schema
                .table(&name)
                .expect("only tables of the schema are added");
            let is_in = |right, column: &str| {
                let columns = rights.get(&right);
                columns.is_some_and(|columns: &BTreeSet<String>| columns.contains(column))
            };
            let columns = |fits: &dyn Fn(usize, &str) -> bool| {
                let columns = def.columns.iter().enumerate();
                let columns = columns.filter(|(no, column)| fits(*no, &column.name));
                columns.map(|(_, column)| column.name.clone()).collect()
            };
            if !def.sync.is_shared() {
                return Err(Unfit {
                    reason: None,
                    text: format!(
                        "'{name}' has sync = 'none', and the store does not have such tables yet"
                    ),
                });
            }
            if self.checked.contains(&name) && !rights.contains_key(&Right::Update) {
                return Err(Unfit {
                    reason: None,
                    text: format!(
                        "expect_unchanged needs the right to update a row of '{name}', but no \
                         command updates a column of it"
                    ),
                });
            }
            let needs = TableNeeds {
                read: columns(&|no, column| {
                    let changed = [Right::Read, Right::Insert, Right::Update];
                    def.key.contains(&no) || changed.iter().any(|&right| is_in(right, column))
                }),
                insert: columns(&|_, column| is_in(Right::Insert, column)),
                update: columns(&|_, column| is_in(Right::Update, column)),
                delete: rights.contains_key(&Right::Delete),
            };
            tables.insert(name, needs);
        }
        Ok(Needs {
            tables,
            reasons: self.reasons,
        })
    }
}

#[cfg(test)]
#[path = "needs_tests.rs"]
mod tests;
