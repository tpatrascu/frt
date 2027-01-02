//! SQL statements as steps of a batch, and previews.

use std::time::{Duration, Instant};

use frt_sync::change::{Op, Step};
use frt_sync::schema::{ColumnNo, ColumnType};
use frt_sync::tx::Tx;
use frt_sync::value::{Key, Row, Value};

use crate::answer::Answer;
use crate::app::{App, Package, Query};
use crate::batch::{
    BatchStep, ChangeBatch, ChangedRow, Conflict, ConflictKind, Previewed, Reject, Submitted,
};
use crate::errors::Error;
use crate::grant::Grant;
use crate::limits::Rate;
use crate::statement::Statement;
use crate::store::{Settings, Store};
use crate::test_store::{ME, reports, schema};
use crate::write_tests::{
    APP, SESSION, Test, all, content, delete, done, editor, insert, nothing, patient, prepare,
    task, text, update,
};

const INT: ColumnType = ColumnType::Int64;
const ID: ColumnType = ColumnType::UInt64;
const TITLE: ColumnType = ColumnType::Text { max_bytes: 100 };

fn compile(sql: &str, params: &[ColumnType], grant: &Grant) -> Result<Statement, String> {
    let schema = schema();
    Statement::new(&Query::new(sql, params), &schema, &grant.rights(&schema)?)
}

fn query(sql: &str, params: &[ColumnType]) -> String {
    compile(sql, params, &all()).unwrap().query
}

#[test]
fn a_statement_becomes_a_query() {
    assert_eq!(
        query(
            "UPDATE tasks SET price = price + 1, title = $2 WHERE space = $1 AND due IS NULL",
            &[ID, TITLE]
        ),
        "SELECT \"space\", \"id\", \"title\", \"due\", \"price\", \
         CAST(price + 1 AS BIGINT), CAST(1 AS BIGINT), CAST($2 AS VARCHAR) \
         FROM tasks WHERE space = $1 AND due IS NULL LIMIT 2001"
    );
    assert_eq!(
        query("delete from Tasks as t where t.done -- all of them", &[]),
        "SELECT \"space\", \"id\", \"done\" FROM Tasks AS t WHERE t.done LIMIT 2001"
    );
    assert_eq!(
        query(
            "INSERT INTO tasks (id, space, title) VALUES (1, 2, 'a'), ($1, 2, NULL)",
            &[ID]
        ),
        "VALUES (CAST(1 AS BIGINT UNSIGNED), CAST(2 AS BIGINT UNSIGNED), CAST('a' AS VARCHAR)), \
         (CAST($1 AS BIGINT UNSIGNED), CAST(2 AS BIGINT UNSIGNED), CAST(NULL AS VARCHAR))"
    );
    assert_eq!(
        query(
            "INSERT INTO tasks (space, id, title) SELECT 7, id, title FROM tasks LIMIT 3",
            &[]
        ),
        "SELECT CAST(c0 AS BIGINT UNSIGNED), CAST(c1 AS BIGINT UNSIGNED), CAST(c2 AS VARCHAR) \
         FROM (SELECT 7, id, title FROM tasks LIMIT 3) AS new (c0, c1, c2) LIMIT 2001"
    );
}

#[test]
fn unsupported_statements_are_refused_with_a_reason() {
    let cases = [
        ("", "exactly one statement"),
        ("DELETE FROM tasks; DELETE FROM tasks", "exactly one"),
        ("DELETE FROM tasks; DROP TABLE tasks", "exactly one"),
        ("SELECT * FROM tasks", "only INSERT, UPDATE and DELETE"),
        ("TRUNCATE tasks", "only INSERT, UPDATE and DELETE"),
        ("DROP TABLE tasks", "only INSERT, UPDATE and DELETE"),
        ("COMMIT", "only INSERT, UPDATE and DELETE"),
        (
            "MERGE INTO tasks USING lists ON tasks.id = lists.id WHEN MATCHED THEN DELETE",
            "only INSERT, UPDATE and DELETE",
        ),
        (
            "WITH a AS (SELECT 1) UPDATE tasks SET done = TRUE",
            "WITH is not supported",
        ),
        (
            "WITH a AS (SELECT 1) DELETE FROM tasks",
            "WITH is not supported",
        ),
        (
            "INSERT INTO tasks (space, id, title) WITH a AS (SELECT 1) SELECT 1, 2, 'a' FROM a",
            "WITH is not supported",
        ),
        (
            "INSERT INTO tasks (space, id, title) VALUES (7, 1, 'a') ON CONFLICT DO NOTHING",
            "ON CONFLICT is not supported",
        ),
        (
            "INSERT INTO tasks (space, id, title) VALUES (7, 1, 'a') RETURNING id",
            "RETURNING is not supported",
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
            "UPDATE tasks SET done = TRUE FROM lists",
            "UPDATE ... FROM is not supported",
        ),
        (
            "DELETE FROM tasks USING lists",
            "DELETE ... USING is not supported",
        ),
        (
            "UPDATE tasks SET done = TRUE LIMIT 3",
            "only this part of it is supported: UPDATE tasks SET done = true",
        ),
        ("DELETE FROM tasks ORDER BY id", "only this part"),
        ("DELETE FROM tasks LIMIT 1", "only this part"),
        ("UPDATE ONLY tasks SET done = TRUE", "only this part"),
        (
            "UPDATE tasks JOIN lists ON TRUE SET done = TRUE",
            "only this part",
        ),
        ("UPDATE tasks AS t (a) SET done = TRUE", "only this part"),
        ("UPDATE tasks SET id = 5", "the key 'id' never changes"),
        ("UPDATE tasks SET space = space", "the key 'space'"),
        (
            "UPDATE tasks SET done = TRUE, done = FALSE",
            "'done' is there twice",
        ),
        (
            "UPDATE tasks SET (done, title) = (TRUE, 'a')",
            "several columns at once",
        ),
        ("UPDATE tasks SET lists.done = TRUE", "cannot assign"),
        ("UPDATE tasks AS t SET other.done = TRUE", "cannot assign"),
        ("UPDATE tasks SET nothing = 1", "has no column 'nothing'"),
        ("UPDATE lists SET name = 'a'", "no shared table 'lists'"),
        ("UPDATE frt_apps SET state = 1", "no shared table"),
        ("UPDATE \"Tasks\" SET done = TRUE", "no shared table"),
        ("UPDATE main.tasks SET done = TRUE", "not a simple name"),
        (
            "UPDATE tasks SET price = row_number() OVER ()",
            "only possible in a subquery",
        ),
        (
            "INSERT INTO tasks (space, title) VALUES (7, 'a')",
            "'id' needs a value",
        ),
        (
            "INSERT INTO tasks (space, id) VALUES (7, 1)",
            "'title' needs a value",
        ),
        (
            "INSERT INTO tasks (space, id, id, title) VALUES (7, 1, 1, 'a')",
            "'id' is there twice",
        ),
        (
            "INSERT INTO tasks (space, id, title) VALUES (7, 1, 'a'), (7, 2)",
            "2 values instead of 3",
        ),
        ("INSERT INTO tasks DEFAULT VALUES", "it needs VALUES"),
        ("UPDATE tasks SET done = $2", "$2 has no type"),
    ];
    for (sql, reason) in cases {
        let refused = compile(sql, &[], &all());
        let err = refused.map(|statement| statement.query).unwrap_err();
        // The parser itself refuses some of them.
        assert!(
            err.contains(reason) || err.contains("Expected"),
            "{sql}: {err}"
        );
    }
}

#[test]
fn a_statement_needs_its_rights() {
    let mut grant = editor();
    let refused = |sql: &str, grant: &Grant| compile(sql, &[], grant).unwrap_err();
    let hidden = refused("UPDATE tasks SET price = 1", &grant);
    // The same as for a column that does not exist.
    assert_eq!(hidden, "'tasks' has no column 'price'");
    let err = refused("UPDATE tasks SET due = NULL", &grant);
    assert_eq!(err, "the app has no right to update 'due'");
    let err = refused("INSERT INTO tasks VALUES (7, 1, 'a', TRUE, NULL)", &grant);
    assert_eq!(err, "the app has no right to insert 'due'");
    let err = refused("UPDATE lists SET name = 'a'", &grant);
    assert_eq!(err, "no right to update 'lists'");
    grant.tables[0].delete = false;
    grant.tables[0].insert.clear();
    let err = refused("DELETE FROM tasks", &grant);
    assert_eq!(err, "no right to delete from 'tasks'");
    let err = refused("INSERT INTO tasks VALUES (1)", &grant);
    assert_eq!(err, "no right to insert into 'tasks'");
}

#[test]
fn long_expressions_do_not_use_up_the_stack() {
    let sql = |terms| format!("UPDATE tasks SET price = 1{}", "+1".repeat(terms));
    assert!(compile(&sql(8_100), &[], &all()).is_ok());
    let err = compile(&sql(9_000), &[], &all()).unwrap_err();
    assert!(err.contains("longer than"), "{err}");
    let nested = format!(
        "UPDATE tasks SET price = {}1{}",
        "(".repeat(8_000),
        ")".repeat(8_000)
    );
    // The parser has a limit of its own.
    assert!(compile(&nested, &[], &all()).is_err());
}

/// The app again, now with these statements.
fn with_statements(test: &mut Test, statements: &[Query]) {
    test.app = open(test, statements).unwrap();
}

fn open(test: &Test, statements: &[Query]) -> Result<App, Error> {
    let queries = [];
    test.store.open_app(
        APP,
        Package {
            queries: &queries,
            statements,
            ..Package::default()
        },
    )
}

fn sql(statement: usize, params: &[Value]) -> BatchStep {
    BatchStep::Sql {
        statement,
        params: params.to_vec(),
    }
}

fn batch(steps: Vec<BatchStep>) -> ChangeBatch {
    ChangeBatch { steps }
}

fn submit(test: &mut Test, steps: Vec<BatchStep>) -> Result<Submitted, Answer> {
    test.number += 1;
    test.app.submit(SESSION, test.number, batch(steps))?.wait()
}

fn saved(test: &mut Test, steps: Vec<BatchStep>) {
    let answer = submit(test, steps);
    assert!(
        matches!(answer, Ok(Submitted::Committed { .. })),
        "{answer:?}, {:?}",
        test.logged.take()
    );
}

/// The steps by key of the last change, as other devices get them.
fn last_steps(test: &Test) -> Vec<Step> {
    let tx = test.store.own().begin(7);
    let outbox = tx.all().outbox().unwrap();
    outbox
        .last()
        .unwrap()
        .payload
        .as_change()
        .unwrap()
        .steps()
        .to_vec()
}

/// A command reads a row, runs SQL and then deletes the row. The conditions of the deletion go before the
/// statement, as a step of their own.
#[test]
fn a_check_before_a_statement_needs_no_right_to_update() {
    let mut grant = all();
    grant.tables[0].update.clear();
    let mut test = Test::new(&grant);
    let new = "INSERT INTO tasks (space, id, title) VALUES (7, $1, 'History')";
    let nothing = "DELETE FROM tasks WHERE space = 7 AND id = $1 AND title = 'nobody'";
    let statements = [new, nothing].map(|sql| Query::new(sql, &[ID]));
    with_statements(&mut test, &statements);
    let check = |id, done| {
        let mut step = update(id, &[]);
        step.expect = vec![("done".into(), Value::Bool(done))];
        BatchStep::Row(step)
    };
    let id = |id| [Value::UInt64(id)];

    let wrong = vec![check(1, true), sql(0, &id(50)), BatchStep::Row(delete(1))];
    let answer = submit(&mut test, wrong);
    assert!(matches!(&answer, Ok(Submitted::Conflict(_))), "{answer:?}");
    // Without any change, the log would only get the check.
    let only_checks = vec![check(1, false), sql(1, &id(1))];
    let answer = submit(&mut test, only_checks);
    assert!(
        matches!(&answer, Ok(Submitted::Rejected(Reject::Denied))),
        "{answer:?}"
    );
    let all = vec![check(1, false), sql(0, &id(50)), BatchStep::Row(delete(1))];
    saved(&mut test, all);
    let ops: Vec<_> = last_steps(&test).iter().map(|step| step.op).collect();
    assert_eq!(ops, [Op::Update, Op::Insert, Op::Delete]);
}

const DONE: ColumnNo = ColumnNo(3);
const DUE: ColumnNo = ColumnNo(4);
const ARCHIVED: ColumnNo = ColumnNo(5);
const PRICE: ColumnNo = ColumnNo(6);

fn price(id: u64) -> Query {
    Query::new(
        &format!("UPDATE tasks SET price = price + $1 WHERE space = 7 AND id = {id}"),
        &[INT],
    )
}

#[test]
fn an_update_becomes_what_it_changes_and_what_it_used() {
    let mut test = Test::new(&all());
    test.store
        .own()
        .run("INSERT INTO tasks (space, id, title) VALUES (7, 3, 'Clean')");
    let statements = [
        "UPDATE tasks SET price = price + 1, done = TRUE WHERE space = 7 AND NOT archived",
        "UPDATE tasks SET price = price - 2 * id WHERE space = 7 AND id = 3",
        "UPDATE tasks SET price = price * 2 WHERE id = 3",
        "UPDATE tasks SET price = price + 1 WHERE id = 3 AND price < 100",
        "UPDATE tasks AS t SET price = (1 + t.price), title = 'Clean' WHERE id = 3",
        "UPDATE tasks SET price = price + 0.5 WHERE id = 3",
        "UPDATE tasks SET price = 1.5 + price, due = 0 WHERE id = 3",
        "UPDATE tasks SET price = price + NULL WHERE id = 3",
        "UPDATE tasks SET price = price - (2 * 3) WHERE id = 3",
        "UPDATE tasks SET price = price + price WHERE id = 3",
    ]
    .map(|sql| Query::new(sql, &[]));
    // `id` is no whole number with a sign.
    with_statements(&mut test, &statements);
    let step = |id, op| Step {
        table: crate::test_store::TASKS,
        key: Key(vec![Value::UInt64(7), Value::UInt64(id)]),
        op,
        set: vec![],
        add: vec![],
        expect: vec![],
    };
    let update = |id| step(id, Op::Update);
    let number = Value::Int64;

    saved(&mut test, vec![sql(0, &[])]);
    let both = [1, 3].map(|id| Step {
        set: vec![(DONE, Value::Bool(true))],
        add: vec![(PRICE, 1)],
        expect: vec![(ARCHIVED, Value::Bool(false))],
        ..update(id)
    });
    assert_eq!(last_steps(&test), both);

    // The price was 6.
    saved(&mut test, vec![sql(1, &[])]);
    let by_hand = |old, new| {
        [Step {
            set: vec![(PRICE, number(new))],
            expect: vec![(PRICE, number(old))],
            ..update(3)
        }]
    };
    assert_eq!(last_steps(&test), by_hand(6, 0));
    test.store
        .own()
        .run("UPDATE tasks SET price = 4 WHERE id = 3");
    saved(&mut test, vec![sql(2, &[])]);
    assert_eq!(last_steps(&test), by_hand(4, 8));
    saved(&mut test, vec![sql(3, &[])]);
    assert_eq!(last_steps(&test), by_hand(8, 9));
    saved(&mut test, vec![sql(4, &[])]);
    let sum = [Step {
        add: vec![(PRICE, 1)],
        ..update(3)
    }];
    assert_eq!(last_steps(&test), sum);
    // Nothing changes, because fdb rounds 10.5 to the even number.
    let before = content(&test.store);
    saved(&mut test, vec![sql(5, &[])]);
    assert_eq!(content(&test.store), before);
    saved(&mut test, vec![sql(6, &[])]);
    let fraction = [Step {
        set: vec![(DUE, Value::Timestamp(0)), (PRICE, number(12))],
        expect: vec![(PRICE, number(10))],
        ..update(3)
    }];
    assert_eq!(last_steps(&test), fraction);
    saved(&mut test, vec![sql(8, &[])]);
    let minus = [Step {
        add: vec![(PRICE, -6)],
        ..update(3)
    }];
    assert_eq!(last_steps(&test), minus);
    // Another device could have another price, and the double of it is something else there.
    saved(&mut test, vec![sql(9, &[])]);
    assert_eq!(last_steps(&test), by_hand(6, 12));
    let answer = submit(&mut test, vec![sql(7, &[])]);
    let reject = Reject::NullNotAllowed {
        step: 0,
        column: "price".into(),
    };
    assert_eq!(answer, Ok(Submitted::Rejected(reject)));
}

#[test]
fn a_sum_with_an_amount_that_does_not_fit_becomes_its_result() {
    let mut test = Test::new(&all());
    let statement = "UPDATE tasks SET price = price - $1 WHERE space = 7 AND id = 1";
    with_statements(&mut test, &[Query::new(statement, &[INT])]);
    test.commit(vec![update(1, &[("price", Value::Int64(-1))])]);
    // Adding the opposite of this number is not possible in 64 bits.
    saved(&mut test, vec![sql(0, &[Value::Int64(i64::MIN)])]);
    let [step] = &last_steps(&test)[..] else {
        panic!("one row");
    };
    assert_eq!(step.set, [(PRICE, Value::Int64(i64::MAX))]);
    assert_eq!(step.expect, [(PRICE, Value::Int64(-1))]);
    assert_eq!(step.add, []);
}

#[test]
fn rows_are_deleted_only_as_they_were_found() {
    let mut test = Test::new(&editor());
    let statement = Query::new("DELETE FROM tasks WHERE title LIKE 'P%'", &[]);
    with_statements(&mut test, &[statement]);
    saved(&mut test, vec![sql(0, &[])]);
    let [step] = &last_steps(&test)[..] else {
        panic!("one row");
    };
    assert_eq!(step.op, Op::Delete);
    assert_eq!(step.expect, [(ColumnNo(2), text("Paint"))]);
    // It is not told that another one matches in a space that is hidden from it.
    let before = content(&test.store);
    saved(&mut test, vec![sql(0, &[])]);
    assert_eq!(content(&test.store), before);
}

#[test]
fn inserted_rows_get_their_defaults() {
    let mut test = Test::new(&editor());
    let statements = [
        Query::new(
            "INSERT INTO tasks (id, title, space) VALUES ($1, 'a' || $2, 7), (4, 5, 7)",
            &[ID, TITLE],
        ),
        Query::new(
            "INSERT INTO tasks (space, id, title) SELECT space, id + 10, title FROM tasks",
            &[],
        ),
    ];
    with_statements(&mut test, &statements);
    assert_eq!(test.app.unchecked_statements(), [1]);
    saved(&mut test, vec![sql(0, &[Value::UInt64(3), text("b")])]);
    saved(&mut test, vec![sql(1, &[])]);
    let rows = test
        .store
        .own()
        .run("SELECT id, title, done, price FROM tasks WHERE space = 7 AND id > 2 ORDER BY id");
    use fdb::Value::{Bool, Int64, UInt64, VarChar};
    let row = |id, title: &str| vec![UInt64(id), VarChar(title.into()), Bool(false), Int64(5)];
    // The archived task 2 is hidden from the app.
    let expected = [
        row(3, "ab"),
        row(4, "5"),
        row(11, "Paint"),
        row(13, "ab"),
        row(14, "5"),
    ];
    assert_eq!(rows, expected);
}

#[test]
fn later_steps_see_the_earlier_ones() {
    let mut test = Test::new(&all());
    let statements = [
        Query::new(
            "UPDATE tasks SET title = title || $1 WHERE space = 7 AND NOT archived",
            &[TITLE],
        ),
        Query::new("DELETE FROM tasks WHERE title = 'Paint!?'", &[]),
        price(3),
    ];
    with_statements(&mut test, &statements);
    let steps = vec![
        insert(3, &[("title", text("New"))]).into(),
        sql(0, &[text("!")]),
        sql(0, &[text("?")]),
        sql(1, &[]),
        sql(2, &[Value::Int64(2)]),
        done(3).into(),
    ];
    let before = content(&test.store);
    let preview = test.app.preview(batch(steps.clone())).unwrap().wait();
    assert_eq!(content(&test.store), before);
    saved(&mut test, steps);
    let row = |id: u64, title: &str, done: bool, price: i64| -> Row {
        vec![
            Value::UInt64(7),
            Value::UInt64(id),
            text(title),
            Value::Bool(done),
            Value::Null,
            Value::Bool(false),
            Value::Int64(price),
        ]
    };
    let changed = |id, old, new| ChangedRow {
        table: "tasks".into(),
        key: Key(vec![Value::UInt64(7), Value::UInt64(id)]),
        old,
        new,
    };
    let changes = vec![
        changed(1, Some(row(1, "Paint", false, 50)), None),
        changed(3, None, Some(row(3, "New!?", true, 7))),
    ];
    assert_eq!(preview, Ok(Previewed::Changes(changes)));
    let rows = test
        .store
        .own()
        .run("SELECT title, done, price FROM tasks WHERE space = 7 AND NOT archived");
    use fdb::Value::{Bool, Int64, VarChar};
    assert_eq!(rows, [[VarChar("New!?".into()), Bool(true), Int64(7)]]);
}

#[test]
fn refusals_name_the_step_of_the_batch() {
    let mut test = Test::new(&editor());
    let statements = [
        Query::new("UPDATE tasks SET title = title || $1", &[TITLE]),
        Query::new(
            "INSERT INTO tasks (space, id, title) VALUES (7, 3, 'c'), (7, $1, 'd')",
            &[ID],
        ),
    ];
    with_statements(&mut test, &statements);
    let twice = vec![sql(0, &[text("x")]), done(1).into(), delete(9).into()];
    let missing = Conflict {
        kind: ConflictKind::Missing { step: 2 },
        rows: vec![nothing(9)],
    };
    let before = content(&test.store);
    let answer = submit(&mut test, twice);
    assert_eq!(answer, Ok(Submitted::Conflict(missing)));
    let exists = Conflict {
        kind: ConflictKind::Exists { step: 1 },
        rows: vec![task(1, "Paint", true)],
    };
    // Shown as the app sees it before the batch.
    let exists = Conflict {
        rows: vec![task(1, "Paint", false)],
        ..exists
    };
    let steps = vec![done(1).into(), sql(1, &[Value::UInt64(1)])];
    let preview = test.app.preview(batch(steps.clone())).unwrap().wait();
    assert_eq!(preview, Ok(Previewed::Conflict(exists.clone())));
    assert_eq!(submit(&mut test, steps), Ok(Submitted::Conflict(exists)));
    // Also if an earlier part already fails.
    let steps = vec![
        sql(1, &[Value::UInt64(4)]),
        delete(4).into(),
        sql(0, &[text("x")]),
    ];
    let reject = Reject::DeletesOwnRow { step: 1 };
    assert_eq!(submit(&mut test, steps), Ok(Submitted::Rejected(reject)));
    let long = text(&"x".repeat(98));
    let reject = Reject::TooLong {
        step: 0,
        column: "title".into(),
    };
    let steps = vec![sql(0, &[long])];
    assert_eq!(submit(&mut test, steps), Ok(Submitted::Rejected(reject)));
    assert_eq!(content(&test.store), before);
}

#[test]
fn rights_count_for_statements_too() {
    let mut test = Test::new(&editor());
    let statements = [
        Query::new("UPDATE tasks SET done = $1", &[ColumnType::Bool]),
        Query::new(
            "INSERT INTO tasks (space, id, title) VALUES ($1, 9, 'x')",
            &[ID],
        ),
    ];
    with_statements(&mut test, &statements);
    let other_space = vec![sql(1, &[Value::UInt64(8)])];
    let denied = Ok(Submitted::Rejected(Reject::Denied));
    assert_eq!(submit(&mut test, other_space), denied);
    // Only the visible rows.
    saved(&mut test, vec![sql(0, &[Value::Bool(true)])]);
    let done = test.store.own().run("SELECT id FROM tasks WHERE done");
    assert_eq!(done, [[fdb::Value::UInt64(1)]]);
    assert_eq!(submit(&mut test, vec![sql(2, &[])]), Err(Answer::NotFound));
    for params in [&[][..], &[Value::Int64(1)], &[Value::Null, Value::Null]] {
        let answer = submit(&mut test, vec![sql(0, params)]);
        assert_eq!(answer, Err(Answer::Invalid));
    }
    // Losing the right to a column, or only to change it.
    for read in [
        &["space", "id", "title", "done"][..],
        &["space", "id", "title"],
    ] {
        let mut grant = reports();
        grant.tables[0].read = crate::test_store::names(read);
        grant.tables[0].update = crate::test_store::names(&["title"]);
        test.store.change_grant(APP, &grant).unwrap();
        let answer = submit(&mut test, vec![sql(0, &[Value::Bool(false)])]);
        assert_eq!(answer, Err(Answer::Revoked));
        let refused = open(&test, &statements);
        assert!(matches!(refused, Err(Error::Statement { number: 0, .. })));
    }
    // And back again.
    test.store.change_grant(APP, &editor()).unwrap();
    saved(&mut test, vec![sql(0, &[Value::Bool(false)])]);
}

#[test]
fn an_app_with_a_bad_statement_is_not_installed() {
    let test = Test::new(&all());
    let id = crate::write_tests::OTHER;
    let cases = [
        ("DELETE FROM tasks WHERE nothing = 1", "nothing"),
        ("DELETE FROM tasks WHERE count(*) > 1", ""),
        ("UPDATE tasks SET price = max(price)", ""),
        ("INSERT INTO tasks SELECT * FROM lists", ""),
        (
            "INSERT INTO tasks (space, id, title) SELECT space, id FROM tasks",
            "",
        ),
        (
            "INSERT INTO tasks (space, id, title) SELECT * FROM tasks",
            "too many columns",
        ),
    ];
    for (sql, reason) in cases {
        let statements = [Query::new(sql, &[])];
        let package = Package {
            queries: &[],
            statements: &statements,
            ..Package::default()
        };
        let installed = test.store.install(id, &all(), package);
        let Err(Error::Statement {
            number: 0,
            reason: found,
        }) = installed
        else {
            panic!("{sql} was accepted");
        };
        assert!(found.contains(reason), "{sql}: {found}");
        assert_eq!(test.store.grant_of(id), Ok(None));
    }
}

#[test]
fn nothing_to_change_is_no_problem() {
    let mut test = Test::new(&all());
    with_statements(&mut test, &[price(5)]);
    let before = content(&test.store);
    let amount = [Value::Int64(1)];
    let preview = test.app.preview(batch(vec![sql(0, &amount)])).unwrap();
    assert_eq!(preview.wait(), Ok(Previewed::Changes(vec![])));
    saved(&mut test, vec![sql(0, &amount)]);
    assert_eq!(content(&test.store), before);
    // The same batch again finds something in the meantime, as if it had come only now.
    test.commit(vec![insert(5, &[("title", text("a"))])]);
    let again = test.app.submit(SESSION, 1, batch(vec![sql(0, &amount)]));
    assert!(matches!(
        again.unwrap().wait(),
        Ok(Submitted::Committed { .. })
    ));
    let price = test.store.own().run("SELECT price FROM tasks WHERE id = 5");
    assert_eq!(price, [[fdb::Value::Int64(6)]]);
}

#[test]
fn a_failing_statement_leaves_the_rows_free_for_others() {
    let mut test = Test::new(&all());
    let statements = [
        Query::new(
            "UPDATE tasks SET price = 1 / (price - $1) WHERE space = 7",
            &[INT],
        ),
        price(1),
    ];
    with_statements(&mut test, &statements);
    let before = content(&test.store);
    let one = [Value::Int64(1)];
    let steps = vec![
        update(1, &[("price", Value::Int64(1))]).into(),
        sql(0, &one),
    ];
    for _ in 0..3 {
        assert_eq!(submit(&mut test, steps.clone()), Err(Answer::Invalid));
        let preview = test.app.preview(batch(steps.clone())).unwrap().wait();
        assert_eq!(preview, Err(Answer::Invalid));
    }
    assert_eq!(content(&test.store), before);
    let log = test.logged.take().concat();
    assert!(log.contains("zero"), "{log}");
    test.commit(vec![done(1)]);
    saved(&mut test, vec![done(1).into(), sql(1, &one)]);
}

#[test]
fn statements_have_limits_for_rows_and_time() {
    let rows = |count: u64| {
        let sql = format!(
            "INSERT INTO tasks (space, id, title) \
             SELECT 7, n, 'x' FROM generate_series(100, {}) AS s (n)",
            99 + count
        );
        Query::new(&sql, &[])
    };
    let mut test = Test::new(&all());
    let unchanged = Query::new("UPDATE tasks SET done = FALSE", &[]);
    with_statements(&mut test, &[rows(2_000), rows(2_001), price(1), unchanged]);
    let too_large = Ok(Submitted::Rejected(Reject::TooLarge));
    assert_eq!(submit(&mut test, vec![sql(1, &[])]), too_large);
    let steps = vec![done(1).into(), sql(0, &[])];
    assert_eq!(submit(&mut test, steps), too_large);
    saved(&mut test, vec![sql(0, &[])]);
    // It would change nothing in the rows that it finds. But it does not get all of them, so the
    // others would be left out without anybody noticing.
    assert_eq!(submit(&mut test, vec![sql(3, &[])]), too_large);

    let settings = Settings {
        batch_time: Duration::from_millis(100),
        ..Settings::default()
    };
    let mut test = Test::with(&all(), settings);
    let endless = "DELETE FROM tasks WHERE price = \
                   (SELECT count(*) FROM generate_series(1, 100000000000) AS s (n))";
    with_statements(&mut test, &[Query::new(endless, &[]), price(1)]);
    let timeout = Reject::Timeout;
    for before in [vec![], vec![done(1).into()]] {
        let begin = Instant::now();
        let steps = [before, vec![sql(0, &[])]].concat();
        let answer = submit(&mut test, steps.clone());
        assert_eq!(answer, Ok(Submitted::Rejected(timeout.clone())));
        assert!(begin.elapsed() < Duration::from_secs(20));
        let preview = test.app.preview(batch(steps)).unwrap().wait();
        assert_eq!(preview, Ok(Previewed::Rejected(timeout.clone())));
    }
    // The transaction of the attempt is gone, although its time was over.
    let content = content(&test.store);
    assert_eq!(content[0].len(), 3);
    test.store.own().run("UPDATE tasks SET done = TRUE");
}

#[test]
fn statements_have_limits_for_memory_and_parameters() {
    let mut test = Test::new(&all());
    let ten_kb = "x".repeat(10_000);
    let length = |count: u64| {
        let sql = format!(
            "UPDATE tasks SET price = (SELECT length(string_agg('{ten_kb}', '')) \
             FROM generate_series(1, {count}) AS s (n)) WHERE space = 7 AND id = 1"
        );
        Query::new(&sql, &[])
    };
    let long = ColumnType::Text {
        max_bytes: 10_000_000,
    };
    let titled = Query::new("DELETE FROM tasks WHERE title = $1", &[long]);
    // The app may use 64 MiB for a query, but a statement only gets 8 of them.
    with_statements(&mut test, &[length(100), length(1_500), titled]);
    let too_large = Ok(Submitted::Rejected(Reject::TooLarge));
    saved(&mut test, vec![sql(0, &[])]);
    assert_eq!(submit(&mut test, vec![sql(1, &[])]), too_large);
    // Nothing has this title, but the store does not even look.
    let title = |bytes| [text(&"x".repeat(bytes))];
    saved(&mut test, vec![sql(2, &title(1_000_000))]);
    let answer = submit(&mut test, vec![sql(2, &title(5_000_000))]);
    assert_eq!(answer, too_large);
}

#[test]
fn a_statement_reads_only_so_many_bytes() {
    let dir = crate::test_store::TempDir::new();
    let schema = crate::test_store::schema_with_titles(1 << 20);
    let store = Store::open_unsynced(dir.path(), schema, ME.clone(), patient()).unwrap();
    prepare(&store);
    let mb = "x".repeat(1_000_000);
    let add = |id: u64| {
        let sql = "INSERT INTO tasks (space, id, title) VALUES";
        store.own().run(&format!("{sql} (7, {id}, '{mb}')"));
    };
    (100..103).for_each(add);
    let same = [Query::new("UPDATE tasks SET title = title", &[])];
    let package = Package {
        queries: &[],
        statements: &same,
        ..Package::default()
    };
    let app = store.install(APP, &all(), package).unwrap();
    let submit = |number| {
        let batch = batch(vec![sql(0, &[])]);
        app.submit(SESSION, number, batch).unwrap().wait()
    };
    // Each title comes twice, as the old and as the new value.
    assert!(matches!(submit(1), Ok(Submitted::Committed { .. })));
    (103..105).for_each(add);
    assert_eq!(submit(2), Ok(Submitted::Rejected(Reject::TooLarge)));
}

#[test]
fn a_preview_counts_for_the_rate() {
    let settings = Settings {
        batch_rate: Rate {
            per_second: 1,
            burst: 2,
        },
        ..patient()
    };
    let test = Test::with(&all(), settings);
    let preview = || test.app.preview(batch(vec![done(1).into()]));
    assert!(preview().is_ok() && preview().is_ok());
    assert_eq!(preview().err(), Some(Answer::Busy));
}

#[test]
fn a_preview_does_not_touch_the_files() {
    let mut test = Test::with(&all(), patient());
    with_statements(&mut test, &[price(1)]);
    let files = |test: &Test| {
        let mut files: Vec<_> = (std::fs::read_dir(test.dir.path()).unwrap())
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.is_file())
            .map(|path| (path.clone(), std::fs::read(path).unwrap()))
            .collect();
        files.sort();
        files
    };
    let steps = vec![
        insert(3, &[("title", text("New"))]).into(),
        sql(0, &[Value::Int64(1)]),
    ];
    // Prepares everything, which may also write.
    test.app
        .preview(batch(steps.clone()))
        .unwrap()
        .wait()
        .unwrap();
    let before = files(&test);
    assert!(!before.is_empty());
    for _ in 0..5 {
        let preview = test.app.preview(batch(steps.clone())).unwrap().wait();
        let Ok(Previewed::Changes(changes)) = preview else {
            panic!("{preview:?}");
        };
        assert_eq!(changes.len(), 2);
    }
    assert!(files(&test) == before);
}

#[test]
fn previews_come_after_all_waiting_batches() {
    let mut test = Test::new(&all());
    with_statements(&mut test, &[price(1)]);
    let (sender, receiver) = std::sync::mpsc::channel::<()>();
    let source = crate::turns::Source::Sync;
    let busy = test.store.writer().start(source, move |_| receiver.recv());
    let add = || batch(vec![sql(0, &[Value::Int64(1)])]);
    let preview = test.app.preview(add()).unwrap();
    let batches: Vec<_> = (1..=5)
        .map(|number| test.app.submit(SESSION, number, add()).unwrap())
        .collect();
    sender.send(()).unwrap();
    busy.unwrap().recv().unwrap().unwrap();
    let Ok(Previewed::Changes(changes)) = preview.wait() else {
        panic!("no changes");
    };
    let price = |row: &Option<Row>| row.as_ref().unwrap()[6].clone();
    assert_eq!(price(&changes[0].old), Value::Int64(55));
    assert_eq!(price(&changes[0].new), Value::Int64(56));
    for batch in batches {
        assert!(matches!(batch.wait(), Ok(Submitted::Committed { .. })));
    }
}

#[test]
fn a_preview_shows_only_what_the_app_sees() {
    let mut test = Test::new(&editor());
    let statement = Query::new("UPDATE tasks SET title = 'x' WHERE id < 3", &[]);
    with_statements(&mut test, &[statement]);
    let preview = test.app.preview(batch(vec![sql(0, &[])])).unwrap().wait();
    let changed = ChangedRow {
        table: "tasks".into(),
        key: task(1, "", false).key,
        old: task(1, "Paint", false).row,
        new: task(1, "x", false).row,
    };
    assert_eq!(preview, Ok(Previewed::Changes(vec![changed])));
    let hidden = vec![insert(2, &[("title", text("x"))]).into()];
    let exists = Conflict {
        kind: ConflictKind::Exists { step: 0 },
        rows: vec![nothing(2)],
    };
    let preview = test.app.preview(batch(hidden)).unwrap().wait();
    assert_eq!(preview, Ok(Previewed::Conflict(exists)));
}
