//! Compare compile-time and package checks with a real store under full and narrowed grants.

use std::path::PathBuf;

use fdb_query::types::DataType;
use frt_app_schema::{AppSchema, TableDef, Translated, dml};
use frt_store::answer::Answer;
use frt_store::app::{Package, Query};
use frt_store::app_schema::{check_package, column_type, store_schema};
use frt_store::batch::{BatchStep, ChangeBatch, RowStep, Submitted};
use frt_store::errors::Error;
use frt_store::grant::{AppId, Grant, Limits, TableGrant};
use frt_store::limits::Rate;
use frt_store::own::{Identity, Person, Role};
use frt_store::store::{Settings, Store};
use frt_sync::change::Op;
use frt_sync::crypto::DeviceKey;
use frt_sync::schema::ColumnType;
use frt_sync::schema::TableNo;
use frt_sync::value::Value;

struct TempDir(PathBuf);

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn shared(schema: &AppSchema) -> impl Iterator<Item = (TableNo, &TableDef)> {
    let shared = schema
        .tables()
        .iter()
        .filter(|table| table.sync.is_shared());
    (0..).map(TableNo).zip(shared)
}

fn all_rights(schema: &AppSchema) -> Grant {
    let tables = shared(schema).map(|(_, table)| {
        let names: Vec<_> = table
            .columns
            .iter()
            .map(|column| column.name.clone())
            .collect();
        let others = (0..names.len()).filter(|no| !table.key.contains(no));
        TableGrant {
            table: table.name.clone(),
            update: others.map(|no| names[no].clone()).collect(),
            insert: names.clone(),
            read: names,
            delete: true,
            condition: None,
        }
    });
    Grant {
        spaces: None,
        tables: tables.collect(),
        limits: Limits::default(),
    }
}

const U64: DataType = DataType::UInt64;
const I64: DataType = DataType::Int64;
const TEXT: DataType = DataType::VarChar;

/// Statements with a `?` for each value.
const STATEMENTS: &[(&str, &[DataType])] = &[
    (
        "UPDATE tasks SET votes = votes + ? WHERE space = ? AND id = ?",
        &[I64, U64, U64],
    ),
    ("UPDATE tasks SET done = NOT done, due = NULL", &[]),
    (
        "UPDATE tasks AS t SET t.title = t.title || ? WHERE t.list IS NULL",
        &[TEXT],
    ),
    ("UPDATE Tasks SET \"title\" = 'x'", &[]),
    (
        "UPDATE tasks SET votes = (SELECT count(*) FROM lists) WHERE id = ?",
        &[U64],
    ),
    (
        "UPDATE tasks SET votes = (SELECT max(votes) OVER () FROM tasks LIMIT 1)",
        &[],
    ),
    ("UPDATE tasks SET pos = random()", &[]),
    ("UPDATE tasks SET pos = 1.5, votes = 1.5, title = 5", &[]),
    ("UPDATE tasks SET done = ?", &[TEXT]),
    ("UPDATE tasks SET due = ?", &[TEXT]),
    ("DELETE FROM tasks", &[]),
    (
        "DELETE FROM tasks t WHERE t.space = ? AND t.id IN (SELECT id FROM lists)",
        &[U64],
    ),
    (
        "DELETE FROM tasks WHERE EXISTS (SELECT 1 FROM lists l WHERE l.id = tasks.list)",
        &[],
    ),
    (
        "DELETE FROM tasks WHERE title ILIKE '%' || ? || '%' AND votes BETWEEN 1 AND ?",
        &[TEXT, I64],
    ),
    (
        "INSERT INTO lists VALUES (?, ?, 'a', NULL), (1, 2, ?, 'b')",
        &[U64, U64, TEXT],
    ),
    (
        "INSERT INTO tasks (title, space, id) VALUES (?, 7, 1)",
        &[TEXT],
    ),
    (
        "INSERT INTO lists (space, id, name) SELECT space, id + ?, title FROM tasks LIMIT 3",
        &[U64],
    ),
    (
        "INSERT INTO lists (space, id, name) SELECT 1, 2, 'a' UNION ALL SELECT 1, 3, 'b'",
        &[],
    ),
    (
        "INSERT INTO events (space, id, at) VALUES (1, 2, TIMESTAMP '2026-01-01')",
        &[],
    ),
    // All others are wrong.
    (
        "INSERT INTO lists (space, id, name) VALUES (7, (SELECT max(id) + 1 FROM lists), 'a')",
        &[],
    ),
    ("", &[]),
    ("DELETE FROM tasks; DROP TABLE tasks", &[]),
    ("SELECT * FROM tasks", &[]),
    ("TRUNCATE tasks", &[]),
    ("COMMIT", &[]),
    (
        "MERGE INTO tasks USING lists ON tasks.id = lists.id WHEN MATCHED THEN DELETE",
        &[],
    ),
    ("WITH a AS (SELECT 1) UPDATE tasks SET done = TRUE", &[]),
    (
        "INSERT INTO lists (space, id, name) WITH a AS (SELECT 1) SELECT 1, 2, 'a' FROM a",
        &[],
    ),
    (
        "INSERT INTO lists (space, id, name) VALUES (7, 1, 'a') ON CONFLICT DO NOTHING",
        &[],
    ),
    (
        "INSERT INTO lists (space, id, name) VALUES (7, 1, 'a') RETURNING id",
        &[],
    ),
    ("UPDATE tasks SET done = TRUE RETURNING id", &[]),
    ("DELETE FROM tasks RETURNING *", &[]),
    ("UPDATE tasks SET done = TRUE FROM lists", &[]),
    ("DELETE FROM tasks USING lists", &[]),
    ("UPDATE tasks SET done = TRUE LIMIT 3", &[]),
    ("DELETE FROM tasks ORDER BY id", &[]),
    ("UPDATE ONLY tasks SET done = TRUE", &[]),
    ("UPDATE tasks JOIN lists ON TRUE SET done = TRUE", &[]),
    ("UPDATE tasks AS t (a) SET done = TRUE", &[]),
    ("UPDATE tasks SET id = 5", &[]),
    ("UPDATE tasks SET space = space", &[]),
    ("UPDATE tasks SET done = TRUE, done = FALSE", &[]),
    ("UPDATE tasks SET (done, title) = (TRUE, 'a')", &[]),
    ("UPDATE tasks AS t SET other.done = TRUE", &[]),
    ("UPDATE tasks AS t SET done = TRUE WHERE tasks.id = 1", &[]),
    ("UPDATE tasks SET nothing = 1", &[]),
    ("UPDATE tasks SET done = nothing", &[]),
    ("UPDATE nothing SET done = TRUE", &[]),
    ("UPDATE \"Tasks\" SET done = TRUE", &[]),
    ("UPDATE main.tasks SET done = TRUE", &[]),
    ("UPDATE tasks SET votes = row_number() OVER ()", &[]),
    ("UPDATE tasks SET votes = count(*)", &[]),
    ("UPDATE tasks SET votes = nothing(1)", &[]),
    (
        "DELETE FROM tasks WHERE id IN (SELECT id FROM nothing)",
        &[],
    ),
    ("INSERT INTO lists (space, name) VALUES (7, 'a')", &[]),
    ("INSERT INTO lists (space, id) VALUES (7, 1)", &[]),
    (
        "INSERT INTO lists (space, id, id, name) VALUES (7, 1, 1, 'a')",
        &[],
    ),
    (
        "INSERT INTO lists (space, id, name) VALUES (7, 1, 'a'), (7, 2)",
        &[],
    ),
    (
        "INSERT INTO lists (space, id, name) SELECT space, id FROM lists",
        &[],
    ),
    (
        "INSERT INTO lists (space, id, name) SELECT space, id, name, id FROM lists",
        &[],
    ),
    ("INSERT INTO lists DEFAULT VALUES", &[]),
];
/// So many of them are right.
const RIGHT: usize = 19;

/// The store accepts them, but they fail whenever they run. The compiler finds that out earlier.
const FAIL_LATER: [&str; 3] = [
    "UPDATE tasks SET due = done",
    "DELETE FROM tasks WHERE title = 5",
    "DELETE FROM tasks WHERE votes",
];

#[test]
fn the_same_statements_are_refused_as_by_the_store() {
    let schema = AppSchema::parse(include_str!("../../frt-app-schema/tests/schema.sql")).unwrap();
    let dir = std::env::temp_dir().join(format!("frt_app_schema_{}", std::process::id()));
    let dir = TempDir(dir);
    std::fs::create_dir_all(&dir.0).unwrap();
    let me = Identity {
        device: DeviceKey::from_u64_id(1),
        person: Person(1),
    };
    // The refused ones are expected, so nothing is logged.
    let settings = Settings {
        log: std::sync::Arc::new(|_, _| {}),
        batch_rate: Rate {
            per_second: 1_000,
            burst: 1_000,
        },
        ..Settings::default()
    };
    let store = Store::open_unsynced(&dir.0, store_schema(&schema).unwrap(), me, settings).unwrap();
    let app = AppId(1);
    let nothing: [Query; 0] = [];
    let installed = store.install(app, &all_rights(&schema), &nothing).unwrap();
    store.create_space(7, me.device).unwrap();
    store.set_role(7, me.person, Some(Role::Writer)).unwrap();
    let task = RowStep {
        table: "tasks".into(),
        op: Op::Insert,
        key: vec![Value::UInt64(7), Value::UInt64(1)],
        set: vec![("title".into(), Value::Text("Paint".into()))],
        add: vec![],
        expect: vec![],
    };
    let steps = vec![task.into()];
    let saved = installed
        .submit(1, 1, ChangeBatch { steps })
        .unwrap()
        .wait();
    assert!(
        matches!(saved, Ok(Submitted::Committed { .. })),
        "{saved:?}"
    );

    // The parser, fdb and the store each have a limit for long texts.
    let long = |terms| format!("UPDATE tasks SET votes = 1{}", "+1".repeat(terms));
    let long = [
        (long(100), true),
        (long(8_100), false),
        (long(9_000), false),
    ];
    let long = long.iter().map(|(sql, right)| (&sql[..], &[][..], *right));
    let short = STATEMENTS.iter().enumerate();
    let short = short.map(|(number, (sql, types))| (*sql, *types, number < RIGHT));

    let late = FAIL_LATER.iter().map(|sql| (*sql, &[][..], true));

    let mut wrong = Vec::new();
    for (sql, types, right) in short.chain(long).chain(late) {
        let late = FAIL_LATER.contains(&sql);
        let statement = Translated::from_question_marks(sql, types).unwrap();
        let ours = dml::check(&schema, &statement);
        let params: Vec<_> = types
            .iter()
            .map(|ty| column_type(*ty, None).unwrap())
            .collect();
        let statements = [Query::new(&statement.sql, &params)];
        let package = Package {
            statements: &statements,
            ..Package::default()
        };
        let checked = check_package(&schema, &all_rights(&schema), package);
        assert_eq!(checked.is_ok(), right && !late, "{sql}: {checked:?}");
        let theirs = match store.open_app(app, package) {
            Ok(app) => Ok(app),
            Err(Error::Statement { reason, .. }) => Err(reason),
            Err(err) => panic!("{sql}: {err}"),
        };
        // Whether fdb can run it at all, whatever it does then.
        let runs = theirs.as_ref().is_ok_and(|app| {
            let params = vec![Value::Null; types.len()];
            let step = BatchStep::Sql {
                statement: 0,
                params,
            };
            let batch = ChangeBatch { steps: vec![step] };
            app.preview(batch).unwrap().wait() != Err(Answer::Invalid)
        });
        let theirs = theirs.map(|_| ());
        let expected = (right && !late, right, right && !late);
        if (ours.is_ok(), theirs.is_ok(), runs) != expected {
            let sql = sql.get(..200).unwrap_or(sql);
            wrong.push(format!(
                "{sql}\n  compiler: {ours:?}\n  store: {theirs:?}, runs: {runs}"
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn narrowed_grants_match_installation() {
    use frt_store::index::Index;
    use frt_sync::schema::ColumnType;

    let schema = AppSchema::parse(include_str!("../../frt-app-schema/tests/schema.sql")).unwrap();
    let dir = TempDir(std::env::temp_dir().join(format!("frt_narrow_{}", std::process::id())));
    std::fs::create_dir_all(&dir.0).unwrap();
    let me = Identity {
        device: DeviceKey::from_u64_id(2),
        person: Person(2),
    };
    let store = Store::open_unsynced(
        &dir.0,
        store_schema(&schema).unwrap(),
        me,
        Settings::default(),
    )
    .unwrap();
    let names = |s: &str| s.split_whitespace().map(str::to_owned).collect();
    let grant = Grant {
        spaces: Some(vec![7]),
        tables: vec![
            TableGrant {
                table: "tasks".into(),
                read: names("space id title done"),
                insert: names("space id title"),
                update: names("done"),
                condition: Some("votes > 0".into()),
                ..Default::default()
            },
            TableGrant {
                table: "lists".into(),
                read: names("space id notes"),
                delete: true,
                ..Default::default()
            },
        ],
        limits: Limits {
            indexes: 1,
            ..Default::default()
        },
    };
    let app = AppId(8);
    let compare = |grant: &Grant, package: Package<'_>, expected: bool| {
        let checked = check_package(&schema, grant, package);
        let installed = store.install(app, grant, package);
        let actual = (checked.is_ok(), installed.is_ok());
        if installed.is_ok() {
            store.remove(app).unwrap();
        }
        assert_eq!(
            actual,
            (expected, expected),
            "{grant:?} {:?} {:?} {:?}: check {checked:?}, install {:?}",
            package.queries,
            package.statements,
            package.indexes,
            installed.err()
        );
        assert!(store.installed_apps().unwrap().is_empty());
    };
    compare(&grant, Package::default(), true);
    for condition in [
        "nothing",
        "votes",
        "title = 1",
        "done; SELECT 1",
        "done AND $1",
        "1 / votes = 1",
        "EXISTS (SELECT 1)",
        "random() > 0",
        "done) OR (TRUE",
        "TRUE) OR TRUE --",
        "TRUE) OR TRUE /*",
        "(TRUE",
        "",
        "-- nothing",
    ] {
        let mut bad = grant.clone();
        bad.tables[0].condition = Some(condition.into());
        compare(&bad, Package::default(), false);
    }
    for condition in ["votes > 0 -- ) OR (TRUE", "title <> ') OR (TRUE'"] {
        let mut good = grant.clone();
        good.tables[0].condition = Some(condition.into());
        compare(&good, Package::default(), true);
    }
    // With a space restriction, the complete predicate is Boolean even when
    // the supplied expression is NULL. NULL alone has no Boolean type.
    let mut null = grant.clone();
    null.tables[0].condition = Some("NULL".into());
    compare(&null, Package::default(), true);
    null.spaces = None;
    compare(&null, Package::default(), false);

    let changes: [fn(&mut TableGrant); 7] = [
        |g| g.table = "missing".into(),
        |g| g.read.push("nothing".into()),
        |g| g.read.retain(|n| n != "space"),
        |g| g.update.push("id".into()),
        |g| g.update.push("votes".into()),
        |g| g.insert.push("votes".into()),
        |g| g.insert.retain(|n| n != "title"),
    ];
    for change in changes {
        let mut bad = grant.clone();
        change(&mut bad.tables[0]);
        compare(&bad, Package::default(), false);
    }

    let u = ColumnType::UInt64;
    for (sql, params, ok) in [
        (
            "SELECT title FROM tasks WHERE space = $1 ORDER BY id",
            &[u][..],
            true,
        ),
        (
            "SELECT * FROM tasks WHERE id = $2 OR space = $1",
            &[u, u],
            true,
        ),
        ("SELECT votes FROM tasks ORDER BY id", &[], false),
        ("SELECT title FROM tasks WHERE votes > 0", &[], false),
        ("SELECT * FROM events", &[], false),
        ("SELECT id FROM tasks WHERE space = $2", &[u, u], false),
        ("SELECT id FROM tasks WHERE space = $1", &[], false),
        ("SELECT id FROM tasks WHERE space = $1", &[u, u], false),
    ] {
        compare(
            &grant,
            Package {
                queries: &[Query::new(sql, params)],
                ..Default::default()
            },
            ok,
        );
    }
    for (sql, ok) in [
        ("UPDATE tasks SET done = NOT done", true),
        ("UPDATE tasks SET title = 'x'", false),
        ("UPDATE tasks SET done = votes > 0", false),
        ("DELETE FROM tasks", false),
        ("DELETE FROM lists WHERE id IN (SELECT id FROM tasks)", true),
        ("INSERT INTO tasks VALUES (7,1,'t',false)", false),
        ("INSERT INTO tasks (id,space,title) VALUES (1,7,'t')", true),
        (
            "INSERT INTO tasks (id,space,title,done) VALUES (1,7,'t',false)",
            false,
        ),
        ("INSERT INTO lists (id,space) VALUES (1,7)", false),
    ] {
        compare(
            &grant,
            Package {
                statements: &[Query::new(sql, &[])],
                ..Default::default()
            },
            ok,
        );
    }
    let title = Index::new("tasks", &["title"]);
    for (indexes, ok) in [
        (vec![title.clone(), title.clone()], true),
        (vec![title, Index::new("tasks", &["done"])], false),
        (vec![Index::new("tasks", &["votes"])], false),
        (vec![Index::new("lists", &["notes"])], false),
    ] {
        compare(
            &grant,
            Package {
                indexes: &indexes,
                ..Default::default()
            },
            ok,
        );
    }
}

#[test]
fn shared_defaults_and_unbounded_values_survive_conversion() {
    use frt_sync::schema::{ColumnNo, ColumnType};
    let schema = AppSchema::parse(
        "
        CREATE TABLE samples (
            space BIGINT UNSIGNED, id BIGINT UNSIGNED,
            b BOOLEAN DEFAULT TRUE, i INT DEFAULT 3, n BIGINT DEFAULT 4,
            u BIGINT UNSIGNED DEFAULT 5, f REAL DEFAULT 6, d DOUBLE PRECISION DEFAULT 7,
            t TIMESTAMP DEFAULT TIMESTAMP '2026-01-01', s VARCHAR DEFAULT 'hello',
            blob_value BYTEA DEFAULT X'0102', empty INT DEFAULT NULL,
            PRIMARY KEY (space, id)
        );",
    )
    .unwrap();
    let converted = store_schema(&schema).unwrap();
    let table = converted.tables().table(TableNo(0)).unwrap();
    assert_eq!(
        table.columns[9].ty,
        ColumnType::Text {
            max_bytes: u32::MAX
        }
    );
    assert_eq!(
        table.columns[10].ty,
        ColumnType::Bytes {
            max_bytes: u32::MAX
        }
    );
    assert!(!table.columns[9].indexable && !table.columns[10].indexable);
    let default = |i| converted.default_of(TableNo(0), ColumnNo(i)).unwrap();
    assert_eq!(default(2), Value::Bool(true));
    assert_eq!(default(3), Value::Int32(3));
    assert_eq!(default(4), Value::Int64(4));
    assert_eq!(default(5), Value::UInt64(5));
    assert_eq!(default(6), Value::Float32(6.0));
    assert_eq!(default(7), Value::Float64(7.0));
    assert!(matches!(default(8), Value::Timestamp(_)));
    assert_eq!(default(9), Value::Text("hello".into()));
    assert_eq!(default(10), Value::Bytes(vec![1, 2]));
    assert_eq!(default(11), Value::Null);
}

/// The installer refuses a live query for the same reasons as the store.
#[test]
fn live_queries_are_checked_before_the_installation() {
    let schema = AppSchema::parse(include_str!("../../frt-app-schema/tests/schema.sql")).unwrap();
    let dir = std::env::temp_dir().join(format!("frt_live_schema_{}", std::process::id()));
    let dir = TempDir(dir);
    std::fs::create_dir_all(&dir.0).unwrap();
    let me = Identity {
        device: DeviceKey::from_u64_id(1),
        person: Person(1),
    };
    let store = store_schema(&schema).unwrap();
    let store = Store::open_unsynced(&dir.0, store, me, Settings::default()).unwrap();
    let grant = all_rights(&schema);
    for (sql, right) in [
        ("SELECT id, title FROM tasks WHERE title = $1", true),
        (
            "SELECT title, count(*) AS n FROM tasks WHERE title <> $1 GROUP BY title",
            true,
        ),
        (
            "SELECT id, title FROM tasks WHERE title = $1 ORDER BY id",
            false,
        ),
        ("SELECT id, random() FROM tasks WHERE title = $1", false),
        (
            "SELECT id FROM tasks WHERE title = $1 AND due < now()",
            false,
        ),
        ("SELECT id FROM tasks", false),
        ("SELECT id FROM nothing WHERE title = $1", false),
    ] {
        let live = [Query::new(sql, &[ColumnType::Text { max_bytes: 100 }])];
        let package = || Package {
            live: &live,
            ..Package::default()
        };
        let checked = check_package(&schema, &grant, package());
        assert_eq!(checked.is_ok(), right, "{sql}: {checked:?}");
        let installed = store.install(AppId(1), &grant, package());
        assert_eq!(installed.is_ok(), right, "{sql}: {:?}", installed.err());
        if right {
            store.remove(AppId(1)).unwrap();
        }
    }
}
