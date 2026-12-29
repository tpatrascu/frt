use fdb_query::types::DataType;

use super::*;
use crate::test_schema::{ID, INT, TEXT, schema};

fn shown(used: Used) -> String {
    let tables = used.into_iter().map(|(table, columns)| {
        let columns: Vec<_> = columns.into_iter().collect();
        format!("{table}({})", columns.join(" "))
    });
    tables.collect::<Vec<_>>().join(" ")
}

#[test]
fn a_query_uses_the_columns_that_its_names_stand_for() {
    let cases: &[(&str, &[DataType], &str)] = &[
        (
            "SELECT id, title FROM tasks WHERE space = $1 AND NOT done",
            &[ID],
            "tasks(done id space title)",
        ),
        // Names of the result do not count, even if there are such columns and tables.
        ("SELECT count(*) AS lists FROM tasks", &[], "tasks()"),
        ("SELECT id AS votes FROM tasks", &[], "tasks(id)"),
        (
            "WITH lists AS (SELECT list AS name FROM tasks) SELECT name FROM lists",
            &[],
            "tasks(list)",
        ),
        // `name` is only in the inner table, `title` only in the outer one, and `id` in both.
        (
            "SELECT votes FROM tasks WHERE EXISTS (SELECT 1 FROM lists WHERE id = 1 AND name = title)",
            &[],
            "lists(id name) tasks(title votes)",
        ),
        (
            "SELECT id FROM tasks WHERE EXISTS (SELECT 1 FROM lists WHERE id = 1)",
            &[],
            "lists(id) tasks(id)",
        ),
        (
            "SELECT t.title FROM tasks t JOIN lists l ON l.space = t.space AND l.id = t.list
             WHERE l.name = $1",
            &[TEXT],
            "lists(id name space) tasks(list space title)",
        ),
        (
            "SELECT title FROM tasks JOIN lists USING (space, id)",
            &[],
            "lists(id space) tasks(id space title)",
        ),
        // The value of the condition is known, but fdb still has to look at the column.
        (
            "SELECT id FROM tasks WHERE title = title OR TRUE",
            &[],
            "tasks(id title)",
        ),
        (
            "SELECT list, sum(votes) AS n FROM tasks GROUP BY list HAVING max(pos) > 1",
            &[],
            "tasks(list pos votes)",
        ),
        (
            "SELECT \"title\" FROM \"tasks\" UNION ALL SELECT name FROM lists",
            &[],
            "lists(name) tasks(title)",
        ),
    ];
    for (sql, params, expected) in cases {
        let used = of_query(&schema(), sql, params, false).unwrap();
        assert_eq!(shown(used), *expected, "{sql}");
    }
    // Only a query that runs once can have this.
    let sorted = "SELECT title FROM tasks ORDER BY due";
    let used = of_query(&schema(), sorted, &[], true).unwrap();
    assert_eq!(shown(used), "tasks(due title)");
    of_query(&schema(), "SELECT nothing FROM tasks", &[], false).unwrap_err();
}

#[test]
fn a_statement_reads_what_its_conditions_and_values_name() {
    let cases: &[(&str, &[DataType], &str, &str)] = &[
        (
            "UPDATE tasks SET votes = 1 + $1 WHERE id = $2",
            &[INT, ID],
            "votes",
            "tasks(id votes)",
        ),
        (
            "UPDATE tasks SET done = votes > 3",
            &[],
            "done",
            "tasks(done votes)",
        ),
        ("DELETE FROM tasks", &[], "", "tasks()"),
        (
            "DELETE FROM tasks WHERE list IN (SELECT id FROM lists WHERE name = $1)",
            &[TEXT],
            "",
            "lists(id name) tasks(list)",
        ),
    ];
    for (sql, params, columns, reads) in cases {
        let (dml, used) = of_statement(&schema(), sql, params).unwrap();
        assert_eq!(dml.columns.join(" "), *columns, "{sql}");
        assert_eq!(shown(used), *reads, "{sql}");
    }
    let insert = "INSERT INTO lists (space, id, name) SELECT space, id, title FROM tasks";
    let (dml, used) = of_statement(&schema(), insert, &[]).unwrap();
    assert_eq!(dml.columns, ["space", "id", "name"]);
    assert_eq!(used["tasks"].len(), 3);
}
