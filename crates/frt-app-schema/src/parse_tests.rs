use fdb_query::types::{DataType, Value};

use crate::params::ParamType;
use crate::schema::{AppSchema, Merge, SyncMode};
use crate::test_schema::{ID, TEXT, schema};

#[test]
fn a_schema_is_read() {
    let schema = schema();
    let names: Vec<_> = schema
        .tables()
        .iter()
        .map(|table| &table.name[..])
        .collect();
    assert_eq!(names, ["tasks", "lists", "events", "Windows"]);

    let tasks = schema.table("tasks").unwrap();
    let columns = tasks.columns.iter();
    let columns: Vec<_> = columns
        .map(|column| (&column.name[..], column.data_type, column.nullable))
        .collect();
    assert_eq!(
        columns,
        [
            ("space", ID, false),
            ("id", ID, false),
            ("list", ID, true),
            ("title", TEXT, false),
            ("done", DataType::Bool, false),
            ("due", DataType::Timestamp, true),
            ("votes", DataType::Int64, false),
            ("pos", DataType::Float64, false),
        ]
    );
    assert_eq!(tasks.key, [0, 1]);
    assert_eq!((tasks.sync, tasks.large), (SyncMode::Ordered, false));
    let title = tasks.column("title").unwrap();
    assert_eq!((title.max_bytes, &title.default), (Some(100), &None));
    let default = |name: &str| tasks.column(name).unwrap().default.clone();
    assert_eq!(default("done"), Some(Value::Bool(false)));
    assert_eq!(default("votes"), Some(Value::Int64(5)));
    assert_eq!(default("pos"), Some(Value::Float64(0.0)));

    let lists = schema.table("lists").unwrap();
    // The default for tables. A key is never `NULL`.
    assert_eq!(lists.sync, SyncMode::Ordered);
    assert!(lists.key_columns().all(|column| !column.nullable));
    assert_eq!(lists.unique, [[0, 2]]);
    assert_eq!(lists.column("notes").unwrap().max_bytes, None);
    let fields = ["space", "id"].map(|name| (name.to_string(), ID));
    assert_eq!(lists.key_type(), ParamType::Fields(fields.to_vec()));

    let events = schema.table("events").unwrap();
    assert_eq!(events.sync, SyncMode::Merge(Merge::Set));
    assert!(events.large);
    let what = events.column("what").unwrap();
    assert_eq!(what.default, Some(Value::VarChar("it's new".into())));

    let windows = schema.table("Windows").unwrap();
    assert!(!windows.sync.is_shared());
    assert_eq!(
        (&windows.key[..], &windows.unique[..]),
        (&[0][..], &[vec![1]][..])
    );
}

#[test]
fn every_mode_has_a_name() {
    for mode in SyncMode::ALL {
        let name = mode.name();
        let sql = format!(
            "CREATE TABLE t (space BIGINT UNSIGNED PRIMARY KEY) WITH (large = false, sync = '{name}')"
        );
        let schema = AppSchema::parse(&sql).unwrap();
        assert_eq!(schema.tables()[0].sync, mode);
    }
}

#[test]
fn an_empty_schema_has_no_tables() {
    assert_eq!(AppSchema::parse("-- soon").unwrap().tables(), []);
}

/// `COLUMNS` are those of a shared table, `OPTIONS` come after the parentheses.
fn error_of(columns: &str, options: &str) -> String {
    let sql = format!("CREATE TABLE t ({columns}) {options}");
    match AppSchema::parse(&sql) {
        Ok(_) => panic!("{sql} was accepted"),
        Err(err) => err.to_string(),
    }
}

#[test]
fn wrong_tables_are_refused_with_a_reason() {
    let key = "space BIGINT UNSIGNED, id BIGINT, PRIMARY KEY (space, id)";
    let local = "WITH (sync = 'none')";
    let cases = [
        ("a INT", "", "table 't': it has no primary key"),
        (
            "id BIGINT PRIMARY KEY",
            "",
            "must begin with the column 'space': (space, id)",
        ),
        (
            "space BIGINT UNSIGNED, id INT, PRIMARY KEY (id, space)",
            "",
            "'space': (space, id)",
        ),
        (
            "space BIGINT, PRIMARY KEY (space)",
            "",
            "must be BIGINT UNSIGNED NOT NULL",
        ),
        (
            "space BIGINT UNSIGNED PRIMARY KEY, name VARCHAR(9) UNIQUE",
            "",
            "UNIQUE of a shared table must begin",
        ),
        (
            "space BIGINT UNSIGNED, name TEXT, PRIMARY KEY (space, name)",
            "",
            "'name' is in the primary key of a shared table and needs a maximum length",
        ),
        (
            "a INT PRIMARY KEY, b INT PRIMARY KEY",
            local,
            "more than one primary key",
        ),
        (
            "a INT PRIMARY KEY, PRIMARY KEY (a)",
            local,
            "more than one primary key",
        ),
        (
            "a INT, PRIMARY KEY (b)",
            local,
            "PRIMARY KEY: it has no column 'b'",
        ),
        (
            "a INT, PRIMARY KEY (a, a)",
            local,
            "PRIMARY KEY: 'a' is there twice",
        ),
        (
            "a INT PRIMARY KEY, UNIQUE (lower(a))",
            local,
            "is not a column",
        ),
        (
            "a INT PRIMARY KEY, UNIQUE (a DESC)",
            local,
            "only this part of it is supported",
        ),
        (
            "a INT PRIMARY KEY, A INT",
            local,
            "line 1, column 36: table 't': column 'a': it is there twice",
        ),
        (
            "a INT PRIMARY KEY DEFERRABLE INITIALLY DEFERRED",
            local,
            "only this part",
        ),
        ("a INT PRIMARY KEY DEFAULT NULL", local, "cannot be NULL"),
        (
            "a INT DEFAULT NULL, PRIMARY KEY (a)",
            local,
            "is in the primary key, but is NULL",
        ),
        (
            "a UUID PRIMARY KEY",
            local,
            "column 'a': unsupported SQL data type 'UUID'",
        ),
        ("a INT[] PRIMARY KEY", local, "cannot be an array"),
        (
            "a VARCHAR(5 CHARACTERS) PRIMARY KEY",
            local,
            "the length counts bytes",
        ),
        (
            "a VARCHAR(5000000000) PRIMARY KEY",
            local,
            "the length is too large",
        ),
        (
            "a INT PRIMARY KEY, b VARCHAR(3) DEFAULT 'four'",
            local,
            "the default is longer than VARCHAR(3)",
        ),
        (
            "a INT PRIMARY KEY, b VARCHAR(3) DEFAULT 'öö'",
            local,
            "the default is longer",
        ),
        (
            "a INT PRIMARY KEY, b INT DEFAULT 'x'",
            local,
            "column 'b': cannot cast 'x'",
        ),
        (
            "a INT PRIMARY KEY, b INT DEFAULT a",
            local,
            "column 'b': unknown column 'a'",
        ),
        (
            "a INT PRIMARY KEY, b INT DEFAULT random()",
            local,
            "non-deterministic",
        ),
        (
            "a INT PRIMARY KEY CHECK (a > 0)",
            local,
            "belong in the commands",
        ),
        (
            "a INT PRIMARY KEY, CHECK (a > 0)",
            local,
            "belong in the commands",
        ),
        (
            "a INT PRIMARY KEY REFERENCES b (c)",
            local,
            "belong in the commands",
        ),
        (
            "a INT PRIMARY KEY, b INT GENERATED ALWAYS AS IDENTITY",
            local,
            "is not supported",
        ),
        (
            "a INT PRIMARY KEY, _row_id INT",
            local,
            "'_row_id' of table 't' is reserved",
        ),
        (
            key,
            "WITH (sync = 'sometimes')",
            "there is no sync mode 'sometimes'. Possible are 'ordered'",
        ),
        (
            key,
            "WITH (sync = 'merge')",
            "say how: 'merge:counter', 'merge:set', 'merge:field', 'merge:text'",
        ),
        (
            key,
            "WITH (sync = ordered)",
            "needs quotes: sync = 'ordered'",
        ),
        (key, "WITH (large = 'yes')", "large must be true or false"),
        (key, "WITH (large)", "needs a value"),
        (
            key,
            "WITH (big = true)",
            "there is no option 'big', only sync and large",
        ),
        (
            key,
            "WITH (large = true, large = true)",
            "large is there twice",
        ),
        (key, "INHERITS (other)", "only this part of it is supported"),
    ];
    for (columns, options, reason) in cases {
        let err = error_of(columns, options);
        assert!(err.contains(reason), "{columns} {options}: {err}");
    }
}

#[test]
fn other_statements_are_refused() {
    let good = "CREATE TABLE a (space BIGINT UNSIGNED PRIMARY KEY)";
    let cases = [
        (
            format!("{good};\n{good}"),
            "line 2, column 14: table 'a' is there twice",
        ),
        (
            format!("{good}; DROP TABLE a"),
            "can only contain CREATE TABLE, not: DROP TABLE a",
        ),
        (
            format!("{good}; CREATE UNIQUE INDEX i ON a (space)"),
            "write UNIQUE (...) in the table",
        ),
        (
            good.replace(" a ", " frt_a "),
            "names with 'frt_' are reserved",
        ),
        (
            good.replace(" a ", " \"FDB_a\" "),
            "names with 'fdb_' are reserved",
        ),
        (
            good.replace(" a ", " main.a "),
            "'main.a' is not a simple name",
        ),
        (good.replace("TABLE", "TEMP TABLE"), "only this part"),
        (
            good.replace("TABLE", "TABLE IF NOT EXISTS"),
            "only this part",
        ),
        ("CREATE TABLE a AS SELECT 1".into(), "only this part"),
        (
            "CREATE TABLE a (\n  b INT,,\n)".into(),
            "line 2, column 9: Expected",
        ),
        (
            "CREATE TABLE a (b INT) WITH (sync = 'x)".into(),
            "line 1, column 37: Unterminated",
        ),
    ];
    for (sql, reason) in cases {
        let err = AppSchema::parse(&sql).unwrap_err().to_string();
        assert!(err.contains(reason), "{sql}: {err}");
    }
}

#[test]
fn errors_name_the_line() {
    let sql = include_str!("../tests/schema.sql").replace("due      TIMESTAMP", "due      DAY");
    let err = AppSchema::parse(&sql).unwrap_err();
    assert_eq!(err.at, Some((8, 5)));
    assert_eq!(
        err.text,
        "table 'tasks': column 'due': unsupported SQL data type 'DAY'"
    );
}
