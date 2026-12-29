use super::*;
use crate::test_schema::schema;

fn query(sql: &str, params: &[Type]) -> Query {
    Query {
        sql: frt_items::Sql {
            text: sql.into(),
            params: params.into(),
        },
        name: "Open".into(),
        place: Place {
            file: "src/queries.rs".into(),
            line: 3,
        },
    }
}

fn names(names: &[&str]) -> BTreeSet<String> {
    names.iter().map(|&name| name.into()).collect()
}

#[test]
fn whoever_changes_a_column_can_read_it_and_the_key() {
    let mut database = Database::default();
    let actions = Actions {
        insert: names(&["space", "id", "title"]),
        update: names(&["done"]),
        ..Actions::default()
    };
    database.tables.insert("tasks".into(), actions);
    let live = query(
        "SELECT count(*) AS n FROM lists WHERE name = $1",
        &[Type::Text],
    );
    database.live.insert(live);
    let command = Command {
        name: "finish".into(),
        place: Place {
            file: "src/commands.rs".into(),
            line: 7,
        },
        calls: [("tasks", 8), ("update", 8), ("done", 9)]
            .map(|(name, line)| (name.to_owned(), line))
            .into(),
    };
    let found = needs(&schema(), &database, [&command]).unwrap();
    let tasks = &found.tables["tasks"];
    // In the order of the schema.
    assert_eq!(tasks.read, ["space", "id", "title", "done"]);
    assert_eq!(tasks.insert, ["space", "id", "title"]);
    assert_eq!(tasks.update, ["done"]);
    assert!(!tasks.delete);
    assert_eq!(found.tables["lists"].read, ["space", "id", "name"]);

    let reasons = |table: &str, right, column: &str| {
        let place = (table.to_owned(), right, column.to_owned());
        let reasons = found.reasons[&place].iter();
        let texts = reasons.map(|reason| format!("{} {}", reason.name, reason.place));
        texts.collect::<Vec<_>>()
    };
    assert_eq!(
        reasons("tasks", Right::Update, "done"),
        ["finish src/commands.rs:9"]
    );
    assert_eq!(
        reasons("lists", Right::Read, "name"),
        ["Open src/queries.rs:3"]
    );
    // Nobody knows which command it is.
    assert!(reasons("tasks", Right::Insert, "id").is_empty());
}

#[test]
fn what_does_not_fit_the_schema_is_an_error() {
    let error = |change: &dyn Fn(&mut Database)| {
        let mut database = Database::default();
        change(&mut database);
        needs(&schema(), &database, []).unwrap_err().to_string()
    };
    let err = error(&|database| {
        let wrong = query("SELECT gone FROM tasks", &[]);
        database.queries.insert(wrong);
    });
    assert!(err.starts_with("Open in src/queries.rs:3: "), "{err}");
    let err = error(&|database| {
        let actions = Actions {
            read: names(&["gone"]),
            ..Actions::default()
        };
        database.tables.insert("tasks".into(), actions);
    });
    assert_eq!(err, "the table 'tasks' has no column 'gone'");
    let err = error(&|database| {
        let actions = Actions {
            check: true,
            ..Actions::default()
        };
        database.tables.insert("tasks".into(), actions);
    });
    assert!(err.starts_with("expect_unchanged needs the right"), "{err}");
    let err = error(&|database| {
        let row = frt_items::Row {
            columns: vec![("id".into(), Type::Int64)],
            key: vec![0],
        };
        database.rows.insert("tasks".into(), row);
    });
    assert!(err.contains("another version of the table"), "{err}");
    let err = error(&|database| {
        database
            .queries
            .insert(query("SELECT width FROM \"Windows\"", &[]));
    });
    assert!(err.contains("sync = 'none'"), "{err}");
}
