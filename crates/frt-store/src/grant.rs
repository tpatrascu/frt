//! What an app may do, and the rights of fdb that this becomes.
//!
//! The person using the device has approved a grant, but its texts may come from the app. So all
//! names must be in the schema, and a condition must be a single expression.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use frt_sync::change::{Malformed, Reader, Writer};
use frt_sync::schema::{ColumnNo, Schema, Table, TableNo};
use sqlparser::dialect::PostgreSqlDialect;
use sqlparser::parser::Parser;
use sqlparser::tokenizer::Token;

use crate::deep::with_deep_stack;
use crate::schema::StoreSchema;

/// The number of an app on this device, chosen by the host and never by the app.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct AppId(pub u64);

impl fmt::Display for AppId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "app {}", self.0)
    }
}

impl AppId {
    /// The name of its user in fdb.
    pub(crate) fn user(self) -> String {
        format!("app_{}", self.0)
    }
}

/// The longest condition. fdb keeps all rights in a table, so a grant should stay small.
const MAX_CONDITION_BYTES: usize = 4_096;
/// So that the statements for fdb have a limit too.
const MAX_SPACES: usize = 1_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Grant {
    /// `None` for all spaces, also those that are added later.
    pub spaces: Option<Vec<u64>>,
    pub tables: Vec<TableGrant>,
    pub limits: Limits,
}

/// Rights to one table. Names of columns are as in the schema.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TableGrant {
    pub table: String,
    /// All others are hidden. The key must be among them.
    pub read: Vec<String>,
    /// Columns that a new row can contain. Empty if the app cannot insert.
    pub insert: Vec<String>,
    /// Empty if the app cannot update.
    pub update: Vec<String>,
    pub delete: bool,
    /// Rows for which this is not true are hidden, and the app cannot create them either.
    pub condition: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    pub query_ms: u64,
    pub query_memory_bytes: u64,
    pub indexes: u32,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            query_ms: 2_000,
            query_memory_bytes: 64 << 20,
            indexes: 3,
        }
    }
}

pub(crate) fn quoted(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

/// Parse the text as one expression and print it again.
///
/// What is printed cannot end the statement around it, and contains no comments.
fn one_expression(text: &str) -> Result<String, String> {
    if text.len() > MAX_CONDITION_BYTES {
        return Err(format!("it is longer than {MAX_CONDITION_BYTES} bytes"));
    }
    with_deep_stack(|| parse_and_print(text))
}

fn parse_and_print(text: &str) -> Result<String, String> {
    let parse = |text: &str| {
        let mut parser = Parser::new(&PostgreSqlDialect {}).try_with_sql(text)?;
        let expr = parser.parse_expr()?;
        parser.expect_token(&Token::EOF)?;
        Ok(expr)
    };
    let error = |err: sqlparser::parser::ParserError| err.to_string();
    let expr = parse(text).map_err(error)?;
    let printed = expr.to_string();
    // A mistake in printing could mean something else than what was approved.
    if parse(&printed).map_err(error)? != expr {
        return Err("it cannot be printed again".into());
    }
    Ok(printed)
}

pub(crate) fn columns(
    table: &Table,
    what: &str,
    names: &[String],
) -> Result<Vec<ColumnNo>, String> {
    let mut found = Vec::new();
    for name in names {
        let position = table.columns.iter().position(|column| column.name == *name);
        let no = position.and_then(|position| u16::try_from(position).ok());
        let Some(no) = no.map(ColumnNo) else {
            return Err(format!("{what}: '{}' has no column '{name}'", table.name));
        };
        if found.contains(&no) {
            return Err(format!("{what}: the column '{name}' is there twice"));
        }
        found.push(no);
    }
    Ok(found)
}

/// A grant with numbers instead of names.
///
/// fdb only sees which rows are different after a change. What a change *says* goes to other
/// devices too, so the store compares every step with these.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Rights {
    spaces: Option<BTreeSet<u64>>,
    tables: BTreeMap<TableNo, TableRights>,
}

/// All lists are sorted.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct TableRights {
    pub(crate) read: Vec<ColumnNo>,
    pub(crate) insert: Vec<ColumnNo>,
    pub(crate) update: Vec<ColumnNo>,
    pub(crate) delete: bool,
}

impl Rights {
    pub(crate) fn has_space(&self, space: u64) -> bool {
        (self.spaces.as_ref()).is_none_or(|spaces| spaces.contains(&space))
    }

    /// `None` if the app cannot read anything of the table.
    pub(crate) fn table(&self, no: TableNo) -> Option<&TableRights> {
        self.tables.get(&no)
    }

    /// Whether the app may read all these columns. There must be a table with this number.
    pub(crate) fn reads(&self, no: TableNo, columns: &[ColumnNo]) -> bool {
        self.table(no)
            .is_some_and(|rights| columns.iter().all(|no| rights.read.contains(no)))
    }

    /// The values that the app may read, in the order of the columns of the table.
    pub(crate) fn visible<T: Clone>(&self, no: TableNo, row: &[T]) -> Vec<T> {
        let read = self.table(no).map_or(&[][..], |rights| &rights.read);
        read.iter()
            .map(|no| row[usize::from(no.0)].clone())
            .collect()
    }
}

impl TableGrant {
    /// The one statement that gives these rights.
    fn statement(
        &self,
        schema: &StoreSchema,
        spaces: Option<&[u64]>,
        user: &str,
    ) -> Result<String, String> {
        let name = &self.table;
        let mut tables = schema.tables().tables();
        let (no, table) = tables
            .find(|(_, table)| table.name == *name)
            .ok_or_else(|| format!("there is no shared table '{name}'"))?;

        let read = columns(table, "read", &self.read)?;
        if !table.key.iter().all(|no| read.contains(no)) {
            return Err(format!("read: the key of '{name}' is missing"));
        }
        let insert = columns(table, "insert", &self.insert)?;
        let update = columns(table, "update", &self.update)?;
        // The store asks fdb whether an app may make a change, in the columns that it reads.
        for (what, written) in [("insert", &insert), ("update", &update)] {
            if !written.iter().all(|no| read.contains(no)) {
                return Err(format!("{what}: a column of '{name}' cannot be read"));
            }
        }
        if update.iter().any(|no| table.key.contains(no)) {
            return Err(format!("update: the key of '{name}' never changes"));
        }
        if !insert.is_empty() {
            for (column_no, column) in (0..).map(ColumnNo).zip(&table.columns) {
                let is_key = table.key.contains(&column_no);
                let filled = !is_key && schema.default_of(no, column_no).is_some();
                if !insert.contains(&column_no) && !filled {
                    return Err(format!(
                        "insert: '{name}.{}' needs a value and is missing",
                        column.name
                    ));
                }
            }
        }

        let list = |names: &[String]| {
            let names: Vec<_> = names.iter().map(|name| quoted(name)).collect();
            names.join(", ")
        };
        let mut actions = vec![format!("SELECT ({})", list(&self.read))];
        for (action, names) in [("INSERT", &self.insert), ("UPDATE", &self.update)] {
            if !names.is_empty() {
                actions.push(format!("{action} ({})", list(names)));
            }
        }
        if self.delete {
            actions.push("DELETE".into());
        }

        let mut sql = format!("GRANT {} ON {} TO {user}", actions.join(", "), quoted(name));
        if let Some(condition) = self.row_condition(spaces)? {
            sql += &format!(" WHERE {condition}");
        }
        Ok(sql)
    }

    /// The complete predicate for fdb, including any space restriction. The package
    /// checker binds this same text before the store has a database to grant rights on.
    pub fn row_condition(&self, spaces: Option<&[u64]>) -> Result<Option<String>, String> {
        let name = &self.table;
        let mut conditions = Vec::new();
        if let Some(spaces) = spaces {
            let spaces: Vec<_> = spaces.iter().map(u64::to_string).collect();
            conditions.push(format!("\"space\" IN ({})", spaces.join(", ")));
        }
        if let Some(condition) = &self.condition {
            let condition = one_expression(condition)
                .map_err(|err| format!("the condition for '{name}': {err}"))?;
            conditions.push(format!("({condition})"));
        }
        Ok((!conditions.is_empty()).then(|| conditions.join(" AND ")))
    }
}

impl Grant {
    /// Only for a grant whose [`Self::statements`] fdb has accepted.
    pub(crate) fn rights(&self, schema: &StoreSchema) -> Result<Rights, String> {
        let mut tables = BTreeMap::new();
        for grant in &self.tables {
            let mut all = schema.tables().tables();
            let (no, table) = all
                .find(|(_, table)| table.name == grant.table)
                .ok_or_else(|| format!("there is no shared table '{}'", grant.table))?;
            let sorted = |what, names| {
                let mut columns = columns(table, what, names)?;
                columns.sort_unstable();
                Ok::<_, String>(columns)
            };
            let rights = TableRights {
                read: sorted("read", &grant.read)?,
                insert: sorted("insert", &grant.insert)?,
                update: sorted("update", &grant.update)?,
                delete: grant.delete,
            };
            tables.insert(no, rights);
        }
        Ok(Rights {
            spaces: (self.spaces.as_ref()).map(|spaces| spaces.iter().copied().collect()),
            tables,
        })
    }

    /// The statements that give a user exactly these rights, whatever it had before. They must run
    /// as one change.
    pub(crate) fn statements(
        &self,
        schema: &StoreSchema,
        user: &str,
    ) -> Result<Vec<String>, String> {
        if let Some(spaces) = &self.spaces {
            if spaces.is_empty() {
                return Err("there is no space".into());
            }
            if spaces.len() > MAX_SPACES {
                return Err(format!("there are more than {MAX_SPACES} spaces"));
            }
        }
        let mut sql = revoke_all(schema.tables(), user);
        for (position, table) in self.tables.iter().enumerate() {
            let before = &self.tables[..position];
            if before.iter().any(|other| other.table == table.table) {
                return Err(format!("the table '{}' is there twice", table.table));
            }
            sql.push(table.statement(schema, self.spaces.as_deref(), user)?);
        }
        // For live queries. The store allows it only while it creates a view itself, and nobody
        // takes it away, because an app without tables cannot create any.
        sql.push(format!("GRANT CREATE VIEW ON DATABASE TO {user}"));
        Ok(sql)
    }

    pub(crate) fn encode(&self) -> Vec<u8> {
        let mut out = Writer(Vec::new());
        out.number(ENCODING);
        out.bytes(&[u8::from(self.spaces.is_some())]);
        let spaces = self.spaces.as_deref().unwrap_or_default();
        out.length(spaces.len());
        for space in spaces {
            out.bytes(&space.to_le_bytes());
        }
        out.length(self.tables.len());
        for table in &self.tables {
            text(&mut out, &table.table);
            for names in [&table.read, &table.insert, &table.update] {
                out.length(names.len());
                for name in names {
                    text(&mut out, name);
                }
            }
            out.bytes(&[u8::from(table.delete), u8::from(table.condition.is_some())]);
            text(&mut out, table.condition.as_deref().unwrap_or_default());
        }
        out.bytes(&self.limits.query_ms.to_le_bytes());
        out.bytes(&self.limits.query_memory_bytes.to_le_bytes());
        out.bytes(&self.limits.indexes.to_le_bytes());
        out.0
    }

    pub(crate) fn decode(bytes: &[u8]) -> Result<Self, Malformed> {
        let mut input = Reader(bytes);
        if input.number()? != ENCODING {
            return Err(Malformed::Truncated);
        }
        let some_spaces = flag(&mut input)?;
        let count = input.length()?;
        let spaces = input.list(count, 8, |input| Ok(u64::from_le_bytes(input.array()?)))?;
        let count = input.length()?;
        let tables = input.list(count, 4, |input| {
            let table = read_text(input)?;
            let mut names = || {
                let count = input.length()?;
                input.list(count, 4, read_text)
            };
            let (read, insert, update) = (names()?, names()?, names()?);
            let delete = flag(input)?;
            let some_condition = flag(input)?;
            let condition = read_text(input)?;
            Ok(TableGrant {
                table,
                read,
                insert,
                update,
                delete,
                condition: some_condition.then_some(condition),
            })
        })?;
        let limits = Limits {
            query_ms: u64::from_le_bytes(input.array()?),
            query_memory_bytes: u64::from_le_bytes(input.array()?),
            indexes: u32::from_le_bytes(input.array()?),
        };
        input.end()?;
        Ok(Self {
            spaces: some_spaces.then_some(spaces),
            tables,
            limits,
        })
    }
}

/// The version of the encoding.
const ENCODING: u16 = 1;

fn text(out: &mut Writer, text: &str) {
    out.length(text.len());
    out.bytes(text.as_bytes());
}

fn read_text(input: &mut Reader) -> Result<String, Malformed> {
    let bytes = input.record()?.0;
    String::from_utf8(bytes.to_vec()).map_err(|_| Malformed::Truncated)
}

fn flag(input: &mut Reader) -> Result<bool, Malformed> {
    Ok(input.array::<1>()? != [0])
}

fn revoke_all(schema: &Schema, user: &str) -> Vec<String> {
    let tables = schema.tables();
    tables
        .map(|(_, table)| format!("REVOKE ALL ON {} FROM {user}", quoted(&table.name)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_store::{reports, schema};

    fn condition(text: &str) -> Result<Vec<String>, String> {
        let mut grant = reports();
        grant.tables[0].condition = Some(text.into());
        grant.statements(&schema(), "app_1")
    }

    #[test]
    fn a_grant_becomes_one_statement_for_each_table() {
        assert_eq!(
            reports().statements(&schema(), "app_1").unwrap(),
            [
                "REVOKE ALL ON \"tasks\" FROM app_1",
                "REVOKE ALL ON \"lists\" FROM app_1",
                "GRANT SELECT (\"space\", \"id\", \"title\", \"done\", \"due\"), \
                 UPDATE (\"done\") ON \"tasks\" TO app_1 \
                 WHERE \"space\" IN (7) AND (NOT archived)",
                "GRANT SELECT (\"space\", \"id\", \"name\") ON \"lists\" TO app_1 \
                 WHERE \"space\" IN (7)",
                "GRANT CREATE VIEW ON DATABASE TO app_1",
            ]
        );
    }

    #[test]
    fn a_condition_is_one_expression() {
        for text in [
            "",
            "done; DROP USER app_2",
            "done) OR (TRUE",
            "done) TO app_2 WHERE (TRUE",
            "done archived",
            "done, archived",
            "'open",
            "done /* open",
        ] {
            assert!(condition(text).is_err(), "{text}");
        }
        assert!(condition(&format!("title = '{}'", "x".repeat(5_000))).is_err());
        // Deep, but not too long.
        assert!(condition(&format!("price = 1{}", "+1".repeat(2_000))).is_ok());
        // The end of the line must not hide what follows.
        let sql = condition("done OR archived -- or not").unwrap();
        assert!(sql[2].ends_with("AND (done OR archived)"), "{}", sql[2]);
        let sql = condition("title = 'a'') OR (TRUE'").unwrap();
        assert!(
            sql[2].ends_with("AND (title = 'a'') OR (TRUE')"),
            "{}",
            sql[2]
        );
    }

    #[test]
    fn impossible_grants_are_refused() {
        type Edit = fn(&mut Grant);
        let edits: [(Edit, &str); 13] = [
            (|g| g.spaces = Some(vec![]), "no space"),
            (|g| g.spaces = Some(vec![1; 1_001]), "more than"),
            (|g| g.tables[0].table = "frt_apps".into(), "no shared table"),
            (|g| g.tables[0].table = "TASKS".into(), "no shared table"),
            (|g| g.tables[1] = g.tables[0].clone(), "twice"),
            (|g| g.tables[0].read.push("nothing".into()), "no column"),
            (|g| g.tables[0].read.push("done".into()), "twice"),
            (|g| drop(g.tables[0].read.remove(1)), "the key"),
            (
                |g| g.tables[0].update.push("price".into()),
                "cannot be read",
            ),
            (|g| g.tables[0].update.push("id".into()), "never changes"),
            (|g| g.tables[1].insert = vec!["space".into()], "'lists.id'"),
            (
                |g| g.tables[0].insert = vec!["space".into(), "id".into()],
                "'tasks.title'",
            ),
            (
                |g| g.tables[0].insert = vec!["price".into()],
                "cannot be read",
            ),
        ];
        for (edit, reason) in edits {
            let mut grant = reports();
            edit(&mut grant);
            let err = grant.statements(&schema(), "app_1").unwrap_err();
            assert!(err.contains(reason), "{err}");
        }
    }

    #[test]
    fn a_grant_decodes_to_itself() {
        let mut all = reports();
        all.spaces = None;
        all.tables[1].condition = Some(String::new());
        all.tables[1].delete = true;
        for grant in [reports(), all] {
            let bytes = grant.encode();
            assert_eq!(Grant::decode(&bytes), Ok(grant));
            for end in 0..bytes.len() {
                assert!(Grant::decode(&bytes[..end]).is_err());
            }
        }
    }
}
