//! How changes of a table that are not committed yet show in the rows of a live query.
//!
//! An app knows the new values of single columns, so this only works where each row of the result
//! comes from one row of the table, and its key says from which.

use crate::error::Result;
use crate::params::Translated;
use crate::query::{Source, read};
use crate::scope::{Scope, outputs};
use crate::split::{Test, list, split};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Staged {
    pub table: String,
    /// For each column of the result, the position of the column of the table that it contains
    /// unchanged. `None` if it is computed.
    pub columns: Vec<Option<usize>>,
    /// Where the values of the primary key of the table are, in its order.
    pub key: Vec<KeyPart>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyPart {
    /// In this column of the result, which is a part of `key:`.
    Column(usize),
    /// In this parameter, because `WHERE` compares both. 0 stands for `$1`.
    Param(usize),
}

/// `None` if staged changes cannot be shown: the query is not a [list](crate::Extraction::Filter),
/// or its rows do not say which row of the table they come from. `count` is the number of columns of
/// the result, and `key` has the positions of `key:`. The query must have been
/// [bound](crate::query::bind) before.
pub fn staged(
    query: &Translated,
    sources: &[Source],
    count: usize,
    key: &[usize],
) -> Result<Option<Staged>> {
    let tables: Vec<_> = sources.iter().map(|source| source.table.clone()).collect();
    let conditions = split(query, &tables)?.conditions;
    read(query, |parsed| {
        let found = || {
            let (select, table) = list(parsed)?;
            let scope = Scope::new(select, sources)?;
            let [relation] = &scope.relations[..] else {
                return None;
            };
            let columns: Vec<_> = outputs(select, &scope, count)?
                .iter()
                .map(|expr| scope.column(expr).map(|(_, column)| column))
                .collect();
            let primary = relation.source.keys.as_ref()?.first()?;
            // Otherwise the key of the table would not lead to the row.
            let is_primary = |&no: &usize| columns[no].is_some_and(|no| primary.contains(&no));
            if !key.iter().all(is_primary) {
                return None;
            }
            let part = |&no: &usize| {
                if let Some(&column) = key.iter().find(|&&column| columns[column] == Some(no)) {
                    return Some(KeyPart::Column(column));
                }
                let name = &relation.source.table.columns()[no].name;
                conditions
                    .iter()
                    .find_map(|condition| match condition.test {
                        Test::Equals(param) if condition.column == *name => {
                            Some(KeyPart::Param(param))
                        }
                        _ => None,
                    })
            };
            let key = primary.iter().map(part).collect::<Option<_>>()?;
            Some(Staged {
                table,
                columns,
                key,
            })
        };
        Ok(found())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::params::Param;
    use crate::test_schema::{ID, TEXT, key, schema, value};

    #[test]
    fn only_lists_that_know_their_rows_show_staged_changes() {
        use KeyPart::{Column, Param as Value};
        // The columns of `tasks` are space, id, list, title and so on.
        let cases = [
            (
                "SELECT space, id, title FROM tasks",
                3,
                vec![0, 1],
                Some((vec![Some(0), Some(1), Some(3)], vec![Column(0), Column(1)])),
            ),
            (
                "SELECT upper(title) AS t, (id) AS task, t.title FROM tasks AS t
                 WHERE $list.space = space AND list = $list.id",
                3,
                vec![1],
                Some((vec![None, Some(1), Some(3)], vec![Value(0), Column(1)])),
            ),
            // The key needs no column if the parameters say everything.
            (
                "SELECT title FROM tasks WHERE space = $list.space AND id = $list.id",
                1,
                vec![],
                Some((vec![Some(3)], vec![Value(0), Value(1)])),
            ),
            // A constant is not known when the app runs, also if the result has the column.
            ("SELECT id FROM tasks WHERE space = 5", 1, vec![0], None),
            (
                "SELECT id, space FROM tasks WHERE space = 5",
                2,
                vec![0],
                None,
            ),
            (
                "SELECT id FROM tasks WHERE space = $n OR id = $n",
                1,
                vec![0],
                None,
            ),
            // One of the columns of the key is not a part of the primary key.
            ("SELECT space, id, title FROM tasks", 3, vec![0, 1, 2], None),
            ("SELECT space, id + 1 AS id FROM tasks", 2, vec![0, 1], None),
            // Not lists.
            ("SELECT count(*) AS n FROM tasks", 1, vec![], None),
            (
                "SELECT space, id FROM tasks ORDER BY id LIMIT 5",
                2,
                vec![0, 1],
                None,
            ),
            (
                "SELECT t.space, t.id FROM tasks t JOIN lists l ON l.id = t.list",
                2,
                vec![0, 1],
                None,
            ),
        ];
        let sources: Vec<_> = schema().tables().iter().map(Source::from).collect();
        for (sql, count, columns, expected) in cases {
            let mut declared: Vec<Param> = vec![key("list"), value("n", ID), value("text", TEXT)];
            declared.retain(|param| sql.contains(&format!("${}", param.name)));
            let query = Translated::new(sql, &declared).unwrap();
            let found = staged(&query, &sources, count, &columns).unwrap();
            let expected = expected.map(|(columns, key)| Staged {
                table: "tasks".into(),
                columns,
                key,
            });
            assert_eq!(found, expected, "{sql}");
        }
    }
}
