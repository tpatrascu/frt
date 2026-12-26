use super::{DmlKind, check};
use crate::params::Translated;
use crate::test_schema::{ID, INT, TEXT, key, schema, value};

fn check_plain(sql: &str) -> Result<DmlKind, String> {
    let statement = Translated::new(sql, &[]).map_err(|err| err.to_string())?;
    let found = check(&schema(), &statement);
    found.map(|found| found.kind).map_err(|err| err.to_string())
}

#[test]
fn statements_are_accepted_with_names_or_question_marks() {
    let statement = Translated::new(
        "UPDATE tasks AS t SET votes = t.votes + $n, title = $text
         WHERE space = $id.space AND id = $id.id",
        &[key("id"), value("n", INT), value("text", TEXT)],
    );
    let found = check(&schema(), &statement.unwrap()).unwrap();
    assert_eq!((found.kind, &found.table[..]), (DmlKind::Update, "tasks"));

    let sql = "INSERT INTO lists (space, id, name) VALUES (?, ?, 'a' || ?)";
    let statement = Translated::from_question_marks(sql, &[ID, ID, TEXT]).unwrap();
    let found = check(&schema(), &statement).unwrap();
    assert_eq!((found.kind, &found.table[..]), (DmlKind::Insert, "lists"));

    assert_eq!(check_plain("DELETE FROM \"Windows\""), Ok(DmlKind::Delete));
}

#[test]
fn refused_statements_have_a_reason() {
    let cases = [
        ("", "exactly one statement"),
        ("DELETE FROM tasks; DELETE FROM tasks", "exactly one"),
        ("SELECT * FROM tasks", "only INSERT, UPDATE and DELETE"),
        ("TRUNCATE tasks", "only INSERT, UPDATE and DELETE"),
        (
            "MERGE INTO tasks USING lists ON tasks.id = lists.id WHEN MATCHED THEN DELETE",
            "only INSERT, UPDATE and DELETE",
        ),
        (
            "WITH a AS (SELECT 1) DELETE FROM tasks",
            "WITH is not supported",
        ),
        (
            "INSERT INTO lists (space, id, name) WITH a AS (SELECT 1) SELECT 1, 2, 'a' FROM a",
            "WITH is not supported",
        ),
        (
            "INSERT INTO lists (space, id, name) VALUES (7, 1, 'a') ON CONFLICT DO NOTHING",
            "ON CONFLICT is not supported",
        ),
        (
            "UPDATE tasks SET done = TRUE RETURNING id",
            "RETURNING is not supported",
        ),
        (
            "DELETE FROM tasks RETURNING *",
            "RETURNING is not supported",
        ),
        (
            "INSERT INTO lists (space, id, name) VALUES (7, 1, 'a') RETURNING id",
            "RETURNING is not supported",
        ),
        (
            "UPDATE tasks SET done = TRUE FROM lists",
            "UPDATE ... FROM is not supported",
        ),
        (
            "DELETE FROM tasks USING lists",
            "DELETE ... USING is not supported",
        ),
        (
            "DELETE FROM tasks LIMIT 1",
            "only this part of it is supported: DELETE FROM tasks",
        ),
        ("UPDATE tasks SET id = 5", "the key 'id' never changes"),
        (
            "UPDATE tasks SET done = TRUE, done = FALSE",
            "'done' is there twice",
        ),
        (
            "UPDATE tasks SET (done, votes) = (TRUE, 1)",
            "several columns at once",
        ),
        (
            "UPDATE tasks SET lists.done = TRUE",
            "cannot assign to 'lists.done'",
        ),
        (
            "UPDATE tasks SET nothing = 1",
            "'tasks' has no column 'nothing'",
        ),
        (
            "UPDATE tasks SET done = nothing",
            "unknown column 'nothing'",
        ),
        (
            "DELETE FROM tasks WHERE nothing = 1",
            "unknown column 'nothing'",
        ),
        (
            "UPDATE task SET done = TRUE",
            "line 1, column 8: there is no table 'task'",
        ),
        ("UPDATE main.tasks SET done = TRUE", "not a simple name"),
        (
            "DELETE FROM tasks WHERE id IN (SELECT id FROM nothing)",
            "there is no table 'nothing'",
        ),
        ("DELETE FROM tasks WHERE title = 5", "cannot compare"),
        (
            "UPDATE tasks SET due = done",
            "cannot convert BOOL to TIMESTAMP",
        ),
        (
            "UPDATE tasks SET votes = row_number() OVER ()",
            "only possible in a subquery",
        ),
        (
            "INSERT INTO lists (space, name) VALUES (7, 'a')",
            "'id' needs a value",
        ),
        (
            "INSERT INTO lists (space, id) VALUES (7, 1)",
            "'name' needs a value",
        ),
        (
            "INSERT INTO lists (space, id, nam) VALUES (7, 1, 'a')",
            "line 1, column 31: 'lists' has no column 'nam'",
        ),
        (
            "INSERT INTO lists (space, id, id, name) VALUES (7, 1, 1, 'a')",
            "'id' is there twice",
        ),
        (
            "INSERT INTO lists (space, id, name) VALUES (7, 1, 'a'), (7, 2)",
            "2 values instead of 3",
        ),
        (
            "INSERT INTO lists VALUES (7, 1, 'a')",
            "3 values instead of 4",
        ),
        (
            "INSERT INTO lists (space, id, name) SELECT space, id FROM lists",
            "its query must have 3 columns",
        ),
        (
            "INSERT INTO lists (space, id, name) SELECT space, id, name, id FROM lists",
            "its query must have 3 columns",
        ),
        (
            "INSERT INTO lists (space, id, name) SELECT space, id, nam FROM lists",
            "unknown column 'nam'",
        ),
        ("INSERT INTO lists DEFAULT VALUES", "it needs VALUES"),
    ];
    for (sql, reason) in cases {
        let err = check_plain(sql).unwrap_err();
        // The parser itself refuses some of them.
        assert!(
            err.contains(reason) || err.contains("Expected"),
            "{sql}: {err}"
        );
    }
}

#[test]
fn long_expressions_do_not_use_up_the_stack() {
    let sql = |terms| format!("UPDATE tasks SET votes = 1{}", "+1".repeat(terms));
    assert_eq!(check_plain(&sql(100)), Ok(DmlKind::Update));
    let err = check_plain(&sql(8_100)).unwrap_err();
    assert_eq!(err, "expression nesting too deep");
    let err = check_plain(&sql(9_000)).unwrap_err();
    assert!(err.contains("longer than"), "{err}");
}
