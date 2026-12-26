use std::collections::BTreeMap;

use fdb_query::local::{LocalLimits, LocalQuery, LocalView};
use fdb_query::types::Value;

use super::{Condition, Extraction, Split, Test, split};
use crate::error::Error;
use crate::params::Translated;
use crate::test_schema::{ID, INT, TEXT, key, schema, value};

/// Split a query with those of these parameters that it uses.
fn split_of(sql: &str) -> Result<Split, Error> {
    let mut declared = vec![
        key("list"),
        value("a", ID),
        value("b", ID),
        value("text", TEXT),
    ];
    declared.push(value("n", INT));
    declared.retain(|param| sql.contains(&format!("${}", param.name)));
    let query = Translated::new(sql, &declared).unwrap();
    // Only queries that are right in every other way are interesting here.
    if let Err(err) = query.bind(&schema().local_tables()) {
        panic!("{sql}: {err}");
    }
    split(&query)
}

fn condition(table: Option<&str>, column: &str, test: Test) -> Condition {
    Condition {
        table: table.map(Into::into),
        column: column.into(),
        test,
    }
}

#[test]
fn conditions_are_found() {
    let found = split_of(
        "SELECT space, id, title FROM tasks AS t WHERE (space = $list.space AND $list.id = t.List)
         AND NOT done AND (id IN ($a, ($b)) AND title <> 'x') AND votes BETWEEN $n AND $n",
    );
    let conditions = vec![
        condition(None, "space", Test::Equals(0)),
        condition(Some("t"), "list", Test::Equals(1)),
        condition(None, "id", Test::In(vec![2, 3])),
        condition(None, "votes", Test::Between(4, 4)),
    ];
    let extraction = Extraction::Filter;
    assert_eq!(
        found,
        Ok(Split {
            conditions,
            extraction
        })
    );
    // In a join, too, as long as they are in `WHERE`.
    let found = split_of(
        "SELECT t.id FROM tasks t LEFT JOIN lists l ON l.space = t.space AND l.id = t.list
         WHERE t.space = $a AND l.name = $text",
    );
    assert_eq!(found.unwrap().conditions.len(), 2);
}

#[test]
fn some_queries_cannot_do_without_their_conditions() {
    let cases = [
        ("SELECT id FROM tasks", Extraction::Filter),
        ("SELECT id FROM tasks WHERE space = $a", Extraction::Filter),
        (
            "SELECT id, (SELECT count(*) FROM lists) AS n FROM tasks WHERE FALSE",
            Extraction::Filter,
        ),
        (
            "SELECT count(*) FROM tasks WHERE list = $a",
            Extraction::Group,
        ),
        (
            "SELECT 1 + SUM(votes) FROM tasks WHERE list = $a",
            Extraction::Group,
        ),
        (
            "SELECT list, count(*) FROM tasks WHERE space = $a GROUP BY list",
            Extraction::Group,
        ),
        (
            "SELECT list FROM tasks WHERE list IN ($a, $b) GROUP BY tasks.list",
            Extraction::Group,
        ),
        (
            "SELECT list FROM tasks WHERE space = $a GROUP BY list HAVING count(*) > 1",
            Extraction::Group,
        ),
        // The app wants one number for both lists.
        (
            "SELECT count(*) FROM tasks WHERE list IN ($a, $b)",
            Extraction::Values,
        ),
        (
            "SELECT max(votes) FROM tasks WHERE votes BETWEEN $n AND $n",
            Extraction::Values,
        ),
        (
            "SELECT list FROM tasks WHERE id IN ($a, $b) GROUP BY list",
            Extraction::Values,
        ),
        (
            "SELECT id FROM tasks WHERE space = $a ORDER BY pos LIMIT 5",
            Extraction::Values,
        ),
        (
            "SELECT DISTINCT title FROM tasks WHERE space = $a",
            Extraction::Values,
        ),
        (
            "SELECT id, row_number() OVER (ORDER BY pos) FROM tasks WHERE space = $a",
            Extraction::Values,
        ),
        (
            "SELECT id FROM tasks UNION ALL SELECT id FROM lists",
            Extraction::Values,
        ),
    ];
    for (sql, extraction) in cases {
        // Views do not support this one, but the function has to leave the subquery alone.
        let found = if sql.contains("(SELECT count") {
            split(&Translated::new(sql, &[]).unwrap())
        } else {
            split_of(sql)
        };
        assert_eq!(found.unwrap().extraction, extraction, "{sql}");
    }
}

#[test]
fn parameters_in_other_places_are_refused() {
    let cases = [
        (
            "SELECT t.id FROM tasks t JOIN lists l ON l.id = t.list AND l.space = $a",
            "$a is in the condition of a JOIN",
        ),
        (
            "SELECT id FROM tasks WHERE space = $a OR id = $b",
            "`space = $a OR id = $b`",
        ),
        (
            "SELECT id FROM tasks WHERE title ILIKE '%' || $text",
            "$text is in `title ILIKE '%' || $text`",
        ),
        (
            "SELECT id FROM tasks WHERE id = $list.id + 1",
            "$list.id is in `id = $list.id + 1`",
        ),
        (
            "SELECT id FROM tasks WHERE NOT (space = $a)",
            "`NOT (space = $a)`",
        ),
        (
            "SELECT id FROM tasks WHERE id NOT IN ($a, $b)",
            "`id NOT IN ($a, $b)`",
        ),
        (
            "SELECT id FROM tasks WHERE id IN ($a, 5)",
            "`id IN ($a, 5)`",
        ),
        (
            "SELECT id FROM tasks WHERE votes NOT BETWEEN $n AND 5",
            "NOT BETWEEN",
        ),
        (
            "SELECT id FROM tasks WHERE votes BETWEEN 1 AND $n",
            "`votes BETWEEN 1 AND $n`",
        ),
        ("SELECT id FROM tasks WHERE votes > $n", "`votes > $n`"),
        ("SELECT id FROM tasks WHERE id <> $a", "`id <> $a`"),
        ("SELECT id FROM tasks WHERE id + 1 = $a", "`id + 1 = $a`"),
        (
            "SELECT id FROM tasks WHERE list IN (SELECT id FROM lists WHERE space = $a)",
            "$a is in `list IN",
        ),
        (
            "SELECT id, $text AS t FROM tasks",
            "$text is in the list of columns",
        ),
        (
            "SELECT count(*) FROM tasks GROUP BY list + $a",
            "$a is in GROUP BY",
        ),
        (
            "SELECT list FROM tasks GROUP BY list HAVING count(*) > $n",
            "$n is in HAVING",
        ),
        (
            "SELECT id FROM tasks ORDER BY id LIMIT $n",
            "$n is in LIMIT",
        ),
        (
            "SELECT id FROM (SELECT id FROM tasks WHERE space = $a) t",
            "$a is in a subquery or function in FROM",
        ),
        (
            "WITH t AS (SELECT id FROM tasks WHERE space = $a) SELECT id FROM t",
            "$a is in a WITH query",
        ),
        (
            "SELECT id FROM tasks WHERE space = $a UNION ALL SELECT id FROM lists",
            "$a is in a part of UNION",
        ),
        (
            "SELECT id FROM tasks ORDER BY id + $a LIMIT 5",
            "$a is in a place outside of WHERE",
        ),
    ];
    for (sql, reason) in cases {
        let err = split_of(sql).unwrap_err();
        assert!(err.text.contains(reason), "{sql}: {err}");
        assert!(
            err.text.contains("With query!, it can be anywhere"),
            "{err}"
        );
        let (_, column) = err.at.unwrap();
        let place = &sql[column as usize - 1..];
        assert!(place.starts_with('$'), "{sql}: {err}");
    }
    let statement = Translated::new("DELETE FROM tasks", &[]).unwrap();
    let err = split(&statement).unwrap_err();
    assert_eq!(err.to_string(), "a live query must be a SELECT");
}

type Rows = BTreeMap<String, i64>;

/// All rows of a query over a few tasks, without the columns in front.
fn rows(sql: &str, params: &[Value], choose: impl Fn(&[Value]) -> Option<usize>) -> Rows {
    let table = schema().table("tasks").unwrap().local_table();
    let types = vec![ID; params.len()];
    let query = LocalQuery::new(std::slice::from_ref(&table), &types, sql).unwrap();
    let list = |id: u64| {
        if id.is_multiple_of(5) {
            Value::Null
        } else {
            Value::UInt64(id % 4)
        }
    };
    let tasks = (0..60).map(|id| {
        vec![
            Value::UInt64(id % 3),
            Value::UInt64(id),
            list(id),
            Value::VarChar(format!("t{}", id % 8)),
            Value::Bool(id.is_multiple_of(7)),
            Value::Null,
            Value::Int64(id as i64 % 6),
            Value::Float64(0.0),
        ]
    });
    let batch = table.batch(tasks).unwrap();
    let limits = LocalLimits::memory(4 << 20);
    let view = LocalView::create(&query, params, limits, |_, add| add(batch.clone())).unwrap();
    let mut found = Rows::new();
    for (row, weight) in view.rows().to_vec().unwrap() {
        if let Some(extra) = choose(&row) {
            *found.entry(format!("{:?}", &row[extra..])).or_default() += weight;
        }
    }
    found
}

/// What the store does with one view for all parameters gives the rows that the app wants.
#[test]
fn conditions_can_be_checked_after_the_query() {
    let cases = [
        (
            "SELECT id, title FROM tasks WHERE space = $a AND list = $b AND NOT done",
            "SELECT space, list, id, title FROM tasks WHERE NOT done",
            Extraction::Filter,
        ),
        (
            "SELECT count(*), sum(votes) FROM tasks WHERE space = $a AND list = $b",
            "SELECT space, list, count(*), sum(votes) FROM tasks GROUP BY space, list",
            Extraction::Group,
        ),
        (
            "SELECT title, count(*) FROM tasks WHERE space = $a AND list = $b GROUP BY title
             HAVING count(*) > 1",
            "SELECT space, list, title, count(*) FROM tasks GROUP BY title, space, list
             HAVING count(*) > 1",
            Extraction::Group,
        ),
    ];
    let [a, b] = [Value::UInt64(1), Value::UInt64(2)];
    for (sql, view, extraction) in cases {
        assert_eq!(split_of(sql).unwrap().extraction, extraction);
        let asked = Translated::new(sql, &[value("a", ID), value("b", ID)]).unwrap();
        let wanted = rows(&asked.sql, &[a.clone(), b.clone()], |_| Some(0));
        assert!(!wanted.is_empty(), "{sql}");
        let chosen = rows(view, &[], |row| {
            (row[..2] == [a.clone(), b.clone()]).then_some(2)
        });
        assert_eq!(chosen, wanted, "{sql}");
    }
}
