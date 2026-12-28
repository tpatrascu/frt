use std::cmp::Ordering;
use std::collections::BTreeMap;

use fdb_query::local::{LocalLimits, LocalQuery, LocalView};
use fdb_query::types::{DataType, Value};

use super::{Condition, Extraction, Followed, Split, Test, followed, split};
use crate::error::Error;
use crate::params::{Param, Translated};
use crate::test_schema::{ID, INT, TEXT, key, schema, value};

/// The query with those of these parameters that it uses.
fn translated(sql: &str) -> Translated {
    let mut declared: Vec<Param> = vec![
        key("list"),
        value("a", ID),
        value("b", ID),
        value("text", TEXT),
        value("n", INT),
        value("m", INT),
        value("float", DataType::Float64),
    ];
    declared.retain(|param| sql.contains(&format!("${}", param.name)));
    Translated::new(sql, &declared).unwrap()
}

fn split_of(sql: &str) -> Result<Split, Error> {
    let (query, tables) = (translated(sql), schema().local_tables());
    // Only queries that are right in every other way are interesting here.
    if let Err(err) = query.bind(&tables) {
        panic!("{sql}: {err}");
    }
    split(&query, &tables)
}

fn condition(column: &str, test: Test) -> Condition {
    let column = column.into();
    Condition { column, test }
}

#[test]
fn conditions_of_a_list_are_found() {
    let found = split_of(
        "SELECT space, id, title FROM tasks AS t WHERE (space = $list.space AND $list.id = t.List)
         AND NOT done AND (id IN ($a, ($b)) AND title <> 'x') AND votes BETWEEN $n AND $m",
    );
    let conditions = vec![
        condition("space", Test::Equals(0)),
        condition("list", Test::Equals(1)),
        condition("id", Test::In(vec![2, 3])),
        condition("votes", Test::Between(4, 5)),
    ];
    let extraction = Extraction::Filter;
    let expected = Split {
        extraction,
        conditions,
    };
    assert_eq!(found, Ok(expected));

    let cases = [
        ("votes < $n", Test::Less(0)),
        ("votes <= $n", Test::LessOrEqual(0)),
        ("votes > $n", Test::Greater(0)),
        ("votes >= $n", Test::GreaterOrEqual(0)),
        ("$n < votes", Test::Greater(0)),
        ("$n <= votes", Test::GreaterOrEqual(0)),
        ("$n > votes", Test::Less(0)),
        ("$n >= (tasks.votes)", Test::LessOrEqual(0)),
    ];
    for (text, test) in cases {
        let found = split_of(&format!("SELECT id FROM public.tasks WHERE {text}"));
        assert_eq!(found.unwrap().conditions, [condition("votes", test)]);
    }
}

#[test]
fn other_parameters_of_a_list_stay_in_the_text() {
    let cases = [
        "(space = $a OR id = $b)",
        "title ILIKE '%' || $text",
        "id = $list.id + 1",
        "NOT (space = $a)",
        "id NOT IN ($a, $b)",
        "id IN ($a, 5)",
        "votes NOT BETWEEN $n AND $n",
        "votes BETWEEN 1 AND $n",
        "id <> $a",
        "id + 1 = $a",
        "$a = $b",
        // The store cannot compare these like fdb.
        "pos = $float",
        "pos < $float",
        "votes < $float",
        "votes IN ($n, $a)",
        "votes BETWEEN $n AND $a",
    ];
    for text in cases {
        let sql = format!("SELECT id, title || $text FROM tasks WHERE done AND {text}");
        let found = split_of(&sql).unwrap();
        assert_eq!(found.extraction, Extraction::Filter, "{sql}");
        assert_eq!(found.conditions, [], "{sql}");
        // The others are still taken out.
        let found = split_of(&format!("{sql} AND votes = $m")).unwrap();
        assert_eq!(found.conditions.len(), 1, "{sql}");
    }
}

#[test]
fn all_other_queries_get_a_view_for_their_values() {
    let cases = [
        "SELECT count(*) FROM tasks WHERE list = $a",
        "SELECT 1 + SUM(votes) FROM tasks WHERE list = $a",
        "SELECT \"max\"(votes) FROM tasks WHERE votes BETWEEN $n AND $n",
        "SELECT list FROM tasks WHERE space = $a GROUP BY list",
        "SELECT list, count(*) FROM tasks GROUP BY list, $n",
        "SELECT count(*) FROM tasks GROUP BY list + $a",
        "SELECT list FROM tasks GROUP BY list HAVING count(*) > $n",
        "SELECT t.id FROM tasks t JOIN lists l ON l.id = t.list AND l.space = $a",
        "SELECT t.id FROM tasks t LEFT JOIN lists l ON l.space = t.space AND l.id = t.list
         WHERE t.space = $a AND l.name = $text",
        "SELECT t.id FROM tasks t, lists l WHERE t.space = $a",
        "SELECT id FROM tasks WHERE space = $a ORDER BY pos LIMIT 5",
        "SELECT id FROM tasks ORDER BY id LIMIT $n",
        "SELECT id FROM tasks ORDER BY id + $a LIMIT 5",
        "SELECT DISTINCT title FROM tasks WHERE space = $a",
        "SELECT DISTINCT ON (list + $a) title FROM tasks",
        "SELECT id, row_number() OVER (ORDER BY $n) FROM tasks WHERE space = $a",
        "SELECT id FROM tasks WHERE list IN (SELECT id FROM lists WHERE space = $a)",
        "SELECT id FROM (SELECT id FROM tasks WHERE space = $a) t",
        "WITH t AS (SELECT id FROM tasks WHERE space = $a) SELECT id FROM t",
        "SELECT id FROM tasks WHERE space = $a UNION ALL SELECT id FROM lists",
        // Here, `b` is the ID.
        "SELECT a FROM tasks AS t(a, b, c, d, e, f, g, h) WHERE b = $a",
    ];
    for sql in cases {
        let expected = Split {
            extraction: Extraction::Values,
            conditions: Vec::new(),
        };
        assert_eq!(split_of(sql), Ok(expected), "{sql}");
    }
}

#[test]
fn a_parameter_cannot_become_a_position() {
    let cases = [
        ("SELECT id FROM tasks ORDER BY $n LIMIT 5", "ORDER BY"),
        (
            "SELECT id FROM tasks ORDER BY id, $a DESC LIMIT 5",
            "ORDER BY",
        ),
        (
            "SELECT id FROM (SELECT id FROM tasks ORDER BY $n LIMIT 5) t",
            "ORDER BY",
        ),
        ("SELECT DISTINCT ON ($n) id FROM tasks", "DISTINCT ON"),
    ];
    for (sql, place) in cases {
        let err = split_of(sql).unwrap_err();
        assert!(
            err.text.contains(&format!("stands alone in {place}")),
            "{err}"
        );
        let (_, column) = err.at.unwrap();
        assert!(sql[column as usize - 1..].starts_with('$'), "{sql}: {err}");
    }
    // That is how fdb reads a number.
    let is_right = |sql: &str| LocalQuery::new(&schema().local_tables(), &[], sql, None).is_ok();
    assert!(is_right("SELECT id FROM tasks ORDER BY 1 LIMIT 5"));
    assert!(!is_right("SELECT id FROM tasks ORDER BY 7 LIMIT 5"));
    assert!(is_right("SELECT id FROM tasks ORDER BY (7) LIMIT 5"));
    assert!(is_right("SELECT DISTINCT ON (1) id FROM tasks"));
    assert!(!is_right("SELECT DISTINCT ON (7) id FROM tasks"));
    assert!(is_right("SELECT id FROM tasks GROUP BY id, 7"));
    assert!(!is_right("SELECT id FROM tasks GROUP BY 1"));
}

#[test]
fn only_queries_over_known_tables_are_split() {
    let statement = Translated::new("DELETE FROM tasks", &[]).unwrap();
    let err = split(&statement, &[]).unwrap_err();
    assert_eq!(err.to_string(), "a live query must be a SELECT");
    let err = split(&translated("SELECT id FROM tasks"), &[]).unwrap_err();
    assert_eq!(err.to_string(), "there is no table 'tasks'");
}

type Rows = BTreeMap<String, i64>;

/// All rows of a query over a few tasks, without the columns in front.
fn rows(query: &LocalQuery, params: &[Value], choose: impl Fn(&[Value]) -> Option<usize>) -> Rows {
    let table = schema().table("tasks").unwrap().local_table();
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
    let view = LocalView::create(query, params, limits, |_, add| add(batch.clone())).unwrap();
    let mut found = Rows::new();
    for (row, weight) in view.rows().to_vec().unwrap() {
        if let Some(extra) = choose(&row) {
            *found.entry(format!("{:?}", &row[extra..])).or_default() += weight;
        }
    }
    found
}

/// The check of the store. `NULL` never matches.
fn holds(test: &Test, value: &Value, params: &[Value]) -> bool {
    let order = |no: usize| match (value, &params[no]) {
        (Value::UInt64(one), Value::UInt64(other)) => Some(one.cmp(other)),
        (Value::Int64(one), Value::Int64(other)) => Some(one.cmp(other)),
        (Value::Null, _) => None,
        other => panic!("two types: {other:?}"),
    };
    let is = |no, wanted: &[Ordering]| order(no).is_some_and(|found| wanted.contains(&found));
    use Ordering::{Equal, Greater, Less};
    match test {
        Test::Equals(no) => is(*no, &[Equal]),
        Test::In(list) => list.iter().any(|no| is(*no, &[Equal])),
        Test::Between(low, high) => is(*low, &[Greater, Equal]) && is(*high, &[Less, Equal]),
        Test::Less(no) => is(*no, &[Less]),
        Test::LessOrEqual(no) => is(*no, &[Less, Equal]),
        Test::Greater(no) => is(*no, &[Greater]),
        Test::GreaterOrEqual(no) => is(*no, &[Greater, Equal]),
    }
}

/// One source for all values, whose rows are checked afterwards, gives the rows that the app wants.
#[test]
fn conditions_can_be_checked_after_the_query() {
    let cases = [
        "space = $a AND list = $b",
        "list IN ($a, $b)",
        "votes BETWEEN $n AND $m",
        "list < $b",
        "$b <= list",
        "votes > $n AND $m >= votes",
    ];
    let tables = schema().local_tables();
    for text in cases {
        let asked = translated(&format!(
            "SELECT id, title FROM tasks WHERE NOT done AND {text}"
        ));
        let values = asked.params.iter().map(|param| match &param.param[..] {
            "a" => Value::UInt64(1),
            "b" => Value::UInt64(2),
            "n" => Value::Int64(1),
            _ => Value::Int64(3),
        });
        let values: Vec<_> = values.collect();
        let wanted = rows(&asked.bind(&tables).unwrap(), &values, |_| Some(0));
        assert!(!wanted.is_empty(), "{text}");

        let Split { conditions, .. } = split(&asked, &tables).unwrap();
        let columns: Vec<_> = conditions.iter().map(|one| &one.column[..]).collect();
        assert!(!columns.is_empty(), "{text}");
        let source = format!(
            "SELECT {}, id, title FROM tasks WHERE NOT done",
            columns.join(", ")
        );
        let source = LocalQuery::new(&tables, &[], &source, None).unwrap();
        let chosen = rows(&source, &[], |row| {
            let mut checks = conditions.iter().zip(row);
            checks
                .all(|(condition, value)| holds(&condition.test, value, &values))
                .then_some(conditions.len())
        });
        assert_eq!(chosen, wanted, "{text}");
    }
}

fn followed_of(sql: &str) -> Option<Followed> {
    let query = translated(sql);
    let split = split_of(sql).unwrap();
    let found = followed(&query, &split, &schema().local_tables()).unwrap()?;
    // It is right, also without the values of the conditions.
    let types = query.types();
    let types: Vec<_> = found.params.iter().map(|no| types[*no]).collect();
    if let Err(err) = LocalQuery::new(&schema().local_tables(), &types, &found.sql, None) {
        panic!("{}: {err}", found.sql);
    }
    Some(found)
}

#[test]
fn a_source_delivers_the_columns_of_the_conditions_first() {
    let cases = [
        (
            "SELECT id, title FROM tasks WHERE space = $a AND list = $b AND NOT done",
            "SELECT \"space\" AS frt_0, \"list\" AS frt_1, id, title FROM tasks WHERE (NOT done)",
            vec![],
        ),
        // Without the last condition, there is no `WHERE`.
        (
            "SELECT * FROM tasks AS t WHERE ($n <= t.votes)",
            "SELECT \"votes\" AS frt_0, * FROM tasks AS t",
            vec![],
        ),
        // The other parameters get new numbers.
        (
            "SELECT id, $text AS x FROM tasks WHERE (done OR id = $b) AND list = $a
             AND (title = $text OR votes < $n)",
            "SELECT \"list\" AS frt_0, id, $1 AS x FROM tasks \
             WHERE (done OR id = $2) AND (title = $1 OR votes < $3)",
            vec![0, 1, 3],
        ),
        (
            "SELECT id AS FRT_0, 'frt__' AS b FROM tasks WHERE list = $a",
            "SELECT \"list\" AS frt___0, id AS FRT_0, 'frt__' AS b FROM tasks",
            vec![],
        ),
    ];
    for (sql, source, params) in cases {
        let found = followed_of(sql).unwrap();
        assert_eq!(found.sql, source);
        assert_eq!(found.params, params, "{sql}");
        assert_eq!(found.conditions, split_of(sql).unwrap().conditions);
    }
    assert_eq!(
        followed_of("SELECT count(*) FROM tasks WHERE id = $a"),
        None
    );
}

/// A row of another list must not end this one.
#[test]
fn a_source_cannot_fail_for_other_lists() {
    let cases = [
        "SELECT 10 / votes AS n FROM tasks WHERE list = $a",
        "SELECT votes + $n AS n FROM tasks WHERE list = $a",
        "SELECT id FROM tasks WHERE list = $a AND 10 / votes > $n",
        "SELECT CAST(title AS BIGINT) AS n FROM tasks WHERE list = $a",
        "SELECT id FROM tasks WHERE list = $a AND abs(votes) = $n",
        "SELECT id FROM tasks WHERE list = $a AND title LIKE $text",
        // fdb reads the text as a time, for each row.
        "SELECT id FROM tasks WHERE list = $a AND title = due",
        "SELECT id FROM tasks WHERE list = $a AND due IN ('2026-01-01', $text)",
        // Nothing to take out.
        "SELECT id FROM tasks WHERE list <> $a",
    ];
    for sql in cases {
        let found = followed_of(sql).unwrap();
        assert_eq!(found.sql, translated(sql).sql);
        assert_eq!(found.conditions, []);
        assert_eq!(found.params.len(), translated(sql).params.len());
    }
}
