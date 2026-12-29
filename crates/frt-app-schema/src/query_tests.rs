use fdb_query::types::DataType;

use super::{Rows, Source, bind, costs, in_window, is_only_sorted, reads, rows, with_limit};
use crate::params::{Param, Translated};
use crate::split::{Condition, Extraction, Split, Test, split};
use crate::test_schema::{INT, TEXT, key, schema, value};

fn sources() -> Vec<Source> {
    schema().tables().iter().map(Source::from).collect()
}

fn translated(sql: &str) -> Translated {
    let mut declared: Vec<Param> = vec![key("list"), value("n", INT), value("text", TEXT)];
    declared.retain(|param| sql.contains(&format!("${}", param.name)));
    Translated::new(sql, &declared).unwrap()
}

#[test]
fn errors_say_where_they_are_and_what_there_is() {
    let cases = [
        (
            "SELECT id,\n  titel FROM tasks",
            "line 2, column 3: unknown column 'titel'. 'tasks' has: space, id, list, title,",
        ),
        (
            "SELECT id FROM tasks WHERE id = $list.id AND t.space = 1",
            "line 1, column 46: unknown table qualifier 't'",
        ),
        (
            "SELECT id FROM taks",
            "line 1, column 16: there is no table 'taks'. There are: tasks, lists, events, Windows",
        ),
        (
            "SELECT id FROM tasks WHERE list = $list.id AND title = $n",
            "cannot compare VARCHAR and INT64. Of the parameters, $list.id is UINT64 ($1), $n is \
             INT64 ($2)",
        ),
        (
            "SELECT id FORM tasks",
            "line 1, column 16: Expected: end of statement",
        ),
        (
            "SELECT id FROM tasks WHERE id = $list.id AND",
            "Expected: an expression",
        ),
        ("DELETE FROM tasks", "it must be a SELECT"),
        ("SELECT 1; SELECT 2", "it must be exactly one statement"),
        (
            "SELECT random() AS r",
            "it contains what a view cannot: non-deterministic",
        ),
    ];
    for (sql, expected) in cases {
        let err = bind(&translated(sql), &sources()).unwrap_err().to_string();
        assert!(err.starts_with(expected), "{sql}: {err}");
    }
}

#[test]
fn the_number_of_rows_is_known_for_totals_and_limits() {
    let cases = [
        ("SELECT count(*) FROM events", Rows::One),
        (
            "SELECT 1 + max(id) FROM events ORDER BY 1 LIMIT 5",
            Rows::One,
        ),
        ("SELECT sum(count(*)) OVER () FROM events", Rows::One),
        ("SELECT 1 FROM events HAVING count(*) > 1", Rows::One),
        ("SELECT id FROM events LIMIT 1", Rows::One),
        ("SELECT id FROM events LIMIT 10", Rows::Limited),
        ("SELECT id FROM events ORDER BY at LIMIT $n", Rows::Limited),
        ("SELECT id FROM events LIMIT ALL", Rows::Any),
        ("SELECT id FROM events", Rows::Any),
        ("SELECT id, count(*) OVER () FROM events", Rows::Any),
        (
            "SELECT id FROM events WHERE id = (SELECT max(id) FROM lists)",
            Rows::Any,
        ),
        (
            "SELECT id, (SELECT max(id) FROM lists) FROM events",
            Rows::Any,
        ),
        ("SELECT id, count(*) FROM events GROUP BY id", Rows::Any),
        (
            "SELECT count(*) FROM lists UNION SELECT id FROM events",
            Rows::Any,
        ),
    ];
    for (sql, expected) in cases {
        assert_eq!(rows(&translated(sql)), Ok(expected), "{sql}");
    }
}

#[test]
fn all_named_sources_are_found() {
    let sql = "SELECT id FROM public.Tasks WHERE id IN (SELECT e.id FROM events e) -- lists";
    assert_eq!(
        reads(&translated(sql), &sources()).unwrap(),
        ["tasks", "events"]
    );
}

#[test]
fn sorting_without_a_limit_can_be_checked() {
    for (sql, sorted) in [
        ("SELECT id FROM tasks ORDER BY pos", true),
        ("SELECT id FROM tasks ORDER BY pos OFFSET 5;", true),
        (
            "SELECT id FROM tasks ORDER BY pos FETCH FIRST 5 ROWS ONLY -- all",
            true,
        ),
        ("SELECT id FROM tasks ORDER BY pos LIMIT 5", false),
        ("SELECT id FROM tasks", false),
    ] {
        let query = translated(sql);
        assert_eq!(is_only_sorted(&query), Ok(sorted), "{sql}");
        assert_eq!(bind(&query, &sources()).is_err(), sorted, "{sql}");
        bind(&with_limit(&query).unwrap(), &sources()).unwrap();
    }
    let wrong = translated("SELECT id FROM tasks ORDER BY poss");
    let err = bind(&with_limit(&wrong).unwrap(), &sources()).unwrap_err();
    assert!(err.text.starts_with("unknown column 'poss'"), "{err}");
}

const TIME: DataType = DataType::Timestamp;

fn windowed(sql: &str, columns: &[&str], column: usize) -> Result<Translated, String> {
    let columns: Vec<_> = columns.iter().map(ToString::to_string).collect();
    let query = translated(sql);
    bind(&query, &sources()).unwrap();
    let result = in_window(&query, &sources(), &columns, column, TIME);
    result.map_err(|err| err.to_string())
}

#[test]
fn a_window_becomes_a_condition_of_a_list() {
    let range = |column: &str, from: usize| Condition {
        column: column.into(),
        test: Test::Between(from, from + 1),
    };
    let equals = |column: &str, no: usize| Condition {
        column: column.into(),
        test: Test::Equals(no),
    };
    let cases = [
        ("SELECT id, at FROM events", vec![range("at", 0)]),
        (
            "SELECT id, e.at AS t FROM events e WHERE space = $list.space OR id = 1 -- all",
            vec![range("at", 1)],
        ),
        (
            "SELECT id, e.at AS t FROM events e WHERE space = $list.space AND id = $list.id;",
            vec![equals("space", 0), equals("id", 1), range("at", 2)],
        ),
        // Not a column, so the store cannot take it out.
        ("SELECT id, at + INTERVAL '1 day' AS t FROM events", vec![]),
    ];
    for (sql, conditions) in cases {
        let query = windowed(sql, &["id", "at"], 1).unwrap();
        bind(&query, &sources()).unwrap_or_else(|err| panic!("{}: {err}", query.sql));
        assert_eq!(query.types()[query.params.len() - 2..], [TIME; 2]);
        assert_eq!(query.params.last().unwrap().to_string(), "$window.high");
        let extraction = Extraction::Filter;
        let expected = Split {
            extraction,
            conditions,
        };
        let tables = schema().local_tables();
        assert_eq!(split(&query, &tables), Ok(expected), "{}", query.sql);
    }
    let all = ["space", "id", "at", "what"];
    let query = windowed("SELECT * FROM events", &all, 2).unwrap();
    let expected = r#"SELECT * FROM events WHERE "events"."at" BETWEEN $1 AND $2"#;
    assert_eq!(query.sql, expected);
}

#[test]
fn a_window_goes_around_other_queries() {
    let sql = "SELECT at, count(*) AS n FROM events WHERE id > $n GROUP BY at";
    let query = windowed(sql, &["at", "n"], 0).unwrap();
    let sql = sql.replace("$n", "$1");
    let expected = format!("SELECT * FROM ({sql}) AS windowed WHERE \"at\" BETWEEN $2 AND $3");
    assert_eq!(query.sql, expected);
    bind(&query, &sources()).unwrap();

    let err = windowed("SELECT at FROM events LIMIT 10", &["at"], 0).unwrap_err();
    assert!(err.contains("cannot have a `window:`"), "{err}");
}

#[test]
fn the_developer_hears_about_expensive_shapes() {
    let cheap = [
        "SELECT id FROM tasks WHERE space = $1",
        "SELECT t.id FROM tasks AS t JOIN lists AS l ON t.list = l.id AND l.pos > t.pos",
        "SELECT t.id FROM tasks AS t JOIN lists AS l USING (space) LEFT JOIN e ON (e.id = t.id)",
        "SELECT t.id FROM tasks AS t, lists AS l WHERE t.pos > 1 AND (t.list = l.id)",
        "SELECT list, sum(pos) AS n FROM tasks GROUP BY list",
        "SELECT id FROM tasks WHERE EXISTS (SELECT 1 FROM lists WHERE lists.id = tasks.list)",
    ];
    for sql in cheap {
        assert!(costs(sql).is_empty(), "{sql}");
    }
    let window = [
        "SELECT id, row_number() OVER (ORDER BY pos) AS no FROM tasks",
        "SELECT n FROM (SELECT sum(pos) OVER (PARTITION BY list) AS n FROM tasks) AS t",
    ];
    for sql in window {
        assert!(
            matches!(costs(sql)[..], [text] if text.contains("OVER")),
            "{sql}"
        );
    }
    let product = [
        "SELECT t.id FROM tasks AS t, lists AS l WHERE t.pos > l.pos",
        "SELECT t.id FROM tasks AS t CROSS JOIN lists AS l",
        "SELECT t.id FROM tasks AS t JOIN lists AS l ON t.list = l.id OR l.id = 1",
        "SELECT t.id FROM tasks AS t JOIN lists AS l ON t.list = $1 WHERE l.id = $1",
        "SELECT 1 AS n UNION ALL SELECT t.id FROM tasks AS t JOIN lists AS l ON l.pos < t.pos",
    ];
    for sql in product {
        assert!(
            matches!(costs(sql)[..], [text] if text.contains("`=`")),
            "{sql}"
        );
    }
}
