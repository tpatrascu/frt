//! What an app can do with its grant, and what it learns when it tries something else.

use std::sync::atomic::{AtomicBool, Ordering};

use frt_sync::crypto::{CryptoError, DeviceSecret, PersonKey, PersonSecret};
use frt_sync::identity::DeviceCert;
use frt_sync::schema::{Column, ColumnNo, ColumnType, Schema, Table, TableNo};
use frt_sync::tx_fdb::Defaults;
use frt_sync::value::{Key, Row, Value};

use crate::answer::Answer;
use crate::app::Query;
use crate::errors::Error;
use crate::grant::{AppId, Grant, Limits, TableGrant};
use crate::own::{Identity, Role, TestSpace};
use crate::schema::StoreSchema;
use crate::store::{Settings, Store};
use crate::test_store::{
    LISTS, Logged, ME, TASKS, TempDir, ask, change, fill, names, open, open_logged, queries,
    reports, schema, task,
};

const REPORTS: AppId = AppId(17);
const OTHER: AppId = AppId(18);
const ALL_TASKS: &str = "SELECT * FROM tasks ORDER BY space, id";
const ALL_LISTS: &str = "SELECT * FROM lists ORDER BY space, id";

fn text(text: &str) -> Value {
    Value::Text(text.into())
}

/// A grant that allows everything in `tasks`.
fn everything() -> Grant {
    let all = ["space", "id", "title", "done", "due", "archived", "price"];
    Grant {
        spaces: None,
        tables: vec![TableGrant {
            table: "tasks".into(),
            read: names(&all),
            insert: names(&all),
            update: names(&all[2..]),
            delete: true,
            condition: None,
        }],
        limits: Limits::default(),
    }
}

#[test]
fn a_grant_gives_exactly_its_rows_and_columns() {
    let dir = TempDir::new();
    let store = open(dir.path());
    fill(&store);
    let mut all = queries(&[ALL_TASKS, ALL_LISTS]);
    let title = "SELECT title FROM tasks WHERE id = $1";
    all.push(Query::new(title, &[ColumnType::UInt64]));
    let app = store.install(REPORTS, &reports(), &all).unwrap();
    let paint: Row = task(7, 1, "Paint", false)[..5].to_vec();
    assert_eq!(ask(&app, 0, &[]).unwrap(), [paint]);
    let home = vec![Value::UInt64(7), Value::UInt64(1), text("Home")];
    assert_eq!(ask(&app, 1, &[]).unwrap(), [home]);
    // Task 2 is archived.
    assert_eq!(ask(&app, 2, &[Value::UInt64(2)]).unwrap(), [] as [Row; 0]);
    assert_eq!(ask(&app, 3, &[]).err(), Some(Answer::NotFound));

    let app = store
        .install(OTHER, &everything(), &queries(&[ALL_TASKS]))
        .unwrap();
    assert_eq!(ask(&app, 0, &[]).unwrap().len(), 3);
}

/// What is hidden looks the same as what does not exist, and so does everything that belongs to
/// the store or to fdb.
#[test]
fn an_app_with_a_forbidden_query_is_not_installed() {
    let dir = TempDir::new();
    let logged = Logged::default();
    let store = open_logged(dir.path(), &logged);
    let reason = |sql: &str| {
        let installed = store.install(REPORTS, &reports(), &queries(&[ALL_LISTS, sql]));
        let Err(Error::Query { number: 1, reason }) = installed else {
            panic!("{sql}: {:?}", installed.err());
        };
        assert_eq!(store.grant_of(REPORTS), Ok(None));
        assert!(store.own().run("SHOW USERS").is_empty());
        reason
    };
    let hidden = reason("SELECT price FROM tasks");
    let unknown = reason("SELECT prize FROM tasks");
    assert_eq!(hidden.replace("price", "prize"), unknown);
    for (hidden, unknown) in [("frt_apps", "xyz_apps"), ("fdb_rights", "xyz_rights")] {
        let hidden = reason(&format!("SELECT * FROM {hidden}"));
        let unknown = reason(&format!("SELECT * FROM {unknown}"));
        assert_eq!(
            hidden.replace("frt_", "xyz_").replace("fdb_", "xyz_"),
            unknown
        );
    }
    for sql in [
        "UPDATE tasks SET done = TRUE",
        "COMMIT",
        "BEGIN",
        "SHOW TABLES",
        "SHOW GRANTS",
        "SET worker_threads = 4",
        "CREATE VIEW v AS SELECT * FROM lists",
        "CREATE USER app_99",
        "SELECT 1; SELECT 2",
        "SELECT _row_id FROM lists",
    ] {
        reason(sql);
    }
    assert!(!logged.take().is_empty());
}

#[test]
fn each_action_needs_its_right() {
    let dir = TempDir::new();
    let store = open(dir.path());
    fill(&store);
    let paint = || {
        let mut row = task(7, 1, "Paint", false);
        row[6] = Value::Int64(50);
        row
    };
    let done = || {
        let mut row = paint();
        row[3] = Value::Bool(true);
        row
    };
    let new = || task(7, 3, "New", false);

    let insert = change(None, Some(new()));
    let update = change(Some(paint()), Some(done()));
    let delete = change(Some(paint()), None);
    let actions = [&insert, &update, &delete];
    for allowed in 0..actions.len() {
        let mut grant = everything();
        let rights = &mut grant.tables[0];
        if allowed != 0 {
            rights.insert.clear();
        }
        if allowed != 1 {
            rights.update.clear();
        }
        rights.delete = allowed == 2;
        let app = store
            .install(REPORTS, &grant, &queries(&[ALL_TASKS]))
            .unwrap();
        let mut session = app.checker().unwrap();
        for (number, action) in actions.into_iter().enumerate() {
            let expected = if number == allowed {
                Ok(())
            } else {
                Err(Answer::Denied)
            };
            assert_eq!(session.check(action), expected, "{allowed} {number}");
        }
        store.remove(REPORTS).unwrap();
    }

    // The fourth one is reading.
    let mut grant = everything();
    grant.tables.clear();
    let installed = store.install(REPORTS, &grant, &queries(&[ALL_TASKS]));
    assert!(matches!(installed, Err(Error::Query { number: 0, .. })));
    let app = store.install(REPORTS, &grant, &[]).unwrap();
    let mut session = app.checker().unwrap();
    assert_eq!(session.check(&insert), Err(Answer::NotFound));
    // Checking has written nothing.
    assert_eq!(store.own().run("SELECT * FROM tasks").len(), 3);
}

#[test]
fn rights_to_change_are_limited_to_rows_and_columns() {
    let dir = TempDir::new();
    let store = open(dir.path());
    fill(&store);
    let mut grant = reports();
    grant.tables[0].insert = names(&["space", "id", "title"]);
    let app = store.install(REPORTS, &grant, &[]).unwrap();
    let mut session = app.checker().unwrap();
    let mut check = |old: Option<Row>, new: Option<Row>| session.check(&change(old, new));

    let paint = |done| Some(task(7, 1, "Paint", done));
    // The hidden price is not the one in the database, and the app does not notice.
    assert_eq!(check(paint(false), paint(true)), Ok(()));
    let title = Some(task(7, 1, "Other", false));
    assert_eq!(check(paint(false), title), Err(Answer::Denied));
    assert_eq!(check(paint(true), paint(false)), Err(Answer::Conflict));
    // A hidden row, one in another space, and one that does not exist: the app cannot tell them
    // apart.
    for (space, id, title) in [(7, 2, "Old"), (8, 1, "Gift"), (7, 9, "None")] {
        let old = Some(task(space, id, title, false));
        let new = Some(task(space, id, title, true));
        assert_eq!(check(old, new), Err(Answer::Conflict), "{title}");
    }

    let new = |space, id, done| Some(task(space, id, "New", done));
    assert_eq!(check(None, new(7, 3, false)), Ok(()));
    // The column has no right to insert, so only its default is allowed.
    assert_eq!(check(None, new(7, 3, true)), Err(Answer::Denied));
    assert_eq!(check(None, new(8, 3, false)), Err(Answer::Denied));
    assert_eq!(check(None, new(8, 1, false)), Err(Answer::Denied));
    assert_eq!(check(None, new(7, 2, false)), Err(Answer::Conflict));
}

#[test]
fn a_change_of_the_grant_applies_at_once() {
    let dir = TempDir::new();
    let logged = Logged::default();
    let store = open_logged(dir.path(), &logged);
    fill(&store);
    let app = store
        .install(REPORTS, &reports(), &queries(&[ALL_TASKS, ALL_LISTS]))
        .unwrap();
    let mut checking = app.checker().unwrap();
    let done = change(
        Some(task(7, 1, "Paint", false)),
        Some(task(7, 1, "Paint", true)),
    );
    assert_eq!(ask(&app, 1, &[]).unwrap().len(), 1);
    assert_eq!(checking.check(&done), Ok(()));

    let mut less = reports();
    less.tables.truncate(1);
    less.tables[0].update.clear();
    less.limits.query_memory_bytes = 1 << 20;
    store.change_grant(REPORTS, &less).unwrap();
    assert_eq!(store.grant_of(REPORTS), Ok(Some(less)));
    assert!(logged.take().is_empty());
    assert_eq!(ask(&app, 1, &[]).err(), Some(Answer::Revoked));
    assert_eq!(checking.check(&done), Err(Answer::Denied));
    assert_eq!(logged.take().len(), 2);
    assert_eq!(ask(&app, 0, &[]).unwrap().len(), 1);

    let mut more = reports();
    more.spaces = None;
    store.change_grant(REPORTS, &more).unwrap();
    assert_eq!(ask(&app, 0, &[]).unwrap().len(), 2);
    assert_eq!(ask(&app, 1, &[]).unwrap().len(), 2);
    assert_eq!(checking.check(&done), Ok(()));
}

#[test]
fn a_removed_app_can_do_nothing_more() {
    let dir = TempDir::new();
    let store = open(dir.path());
    fill(&store);
    let install = || {
        store
            .install(REPORTS, &reports(), &queries(&[ALL_TASKS]))
            .unwrap()
    };
    let app = install();
    assert!(matches!(
        store.install(REPORTS, &reports(), &[]),
        Err(Error::Installed(REPORTS))
    ));
    let mut old_checking = app.checker().unwrap();
    let done = change(
        Some(task(7, 1, "Paint", false)),
        Some(task(7, 1, "Paint", true)),
    );
    ask(&app, 0, &[]).unwrap();
    old_checking.check(&done).unwrap();
    store.remove(REPORTS).unwrap();
    assert_eq!(ask(&app, 0, &[]).err(), Some(Answer::Revoked));
    assert_eq!(old_checking.check(&done), Err(Answer::Revoked));
    assert!(app.checker().is_err());
    assert_eq!(store.remove(REPORTS), Err(Error::NotInstalled(REPORTS)));
    let changed = store.change_grant(REPORTS, &reports());
    assert_eq!(changed, Err(Error::NotInstalled(REPORTS)));

    // A new app with the same number is another one.
    let new = install();
    assert_eq!(ask(&app, 0, &[]).err(), Some(Answer::Revoked));
    assert!(app.checker().is_err());
    ask(&new, 0, &[]).unwrap();
}

/// fdb decides that a condition could fail. Only then do the rights of the app come into play.
#[test]
fn a_grant_that_fdb_refuses_changes_nothing() {
    let dir = TempDir::new();
    let store = open(dir.path());
    fill(&store);
    let mut bad = reports();
    bad.tables[0].condition = Some("1 / price > 0".into());
    assert!(matches!(
        store.install(REPORTS, &bad, &[]),
        Err(Error::Grant(_))
    ));
    assert_eq!(store.grant_of(REPORTS), Ok(None));
    assert!(store.own().run("SHOW USERS").is_empty());

    let app = store
        .install(REPORTS, &reports(), &queries(&[ALL_TASKS]))
        .unwrap();
    let before = store.own().run("SHOW GRANTS");
    assert!(matches!(
        store.change_grant(REPORTS, &bad),
        Err(Error::Grant(_))
    ));
    assert_eq!(store.grant_of(REPORTS), Ok(Some(reports())));
    assert_eq!(store.own().run("SHOW GRANTS"), before);
    ask(&app, 0, &[]).unwrap();

    let mut greedy = reports();
    greedy.limits.query_memory_bytes = 1 << 40;
    assert!(matches!(
        store.change_grant(REPORTS, &greedy),
        Err(Error::Grant(_))
    ));
}

/// Conditions that try to get out of their parentheses, and whether they are allowed as they are.
const TRICKS: [(&str, bool); 28] = [
    ("done) OR (TRUE", false),
    ("TRUE) OR (space <> 7", false),
    ("TRUE\n) OR (\nTRUE", false),
    ("TRUE) OR TRUE --", false),
    ("TRUE) OR TRUE /*", false),
    ("TRUE /*", false),
    ("TRUE */ OR TRUE", false),
    ("(TRUE", false),
    ("TRUE)", false),
    (")", false),
    ("", false),
    ("-- nothing", false),
    ("TRUE; GRANT SELECT ON tasks TO app_17", false),
    ("TRUE, TRUE", false),
    ("TRUE TRUE", false),
    ("'a' = 'a') OR ('' = '", false),
    ("'a' = E'\\'') OR (TRUE --'", false),
    // fdb knows no such strings, but it is one expression.
    ("'a' <> E'\\') OR (TRUE'", false),
    ("title = 'a') OR (TRUE", false),
    ("title = \"title) OR (TRUE", false),
    ("title = $$a$$) OR (TRUE", false),
    ("space = $1", false),
    ("EXISTS (SELECT 1 FROM tasks)", false),
    ("TRUE OR space = 8", true),
    ("space = 8 OR NOT archived -- ) OR (TRUE", true),
    ("TRUE /* ) OR (TRUE */", true),
    ("title <> ') OR (TRUE'", true),
    ("title <> ') OR (TRUE --'\r-- more\r", true),
];

/// fdb gets the condition together with the spaces, as one text. Whatever an app writes there, other
/// spaces stay hidden: in a new grant, in a changed one, and in one that is finished after a crash.
#[test]
fn no_condition_opens_another_space() {
    let with = |condition: &str| {
        let mut grant = reports();
        grant.tables[0].condition = Some(condition.into());
        grant
    };
    let ids = queries(&["SELECT space, id FROM tasks ORDER BY space, id"]);
    let check = |store: &Store, condition: &str| {
        let app = store.open_app(REPORTS, &ids).unwrap();
        let found = ask(&app, 0, &[]).unwrap();
        assert!(!found.is_empty(), "{condition}");
        for row in found {
            assert_eq!(row[0], Value::UInt64(7), "{condition}");
        }
        let hidden = change(
            Some(task(8, 1, "Gift", false)),
            Some(task(8, 1, "Gift", true)),
        );
        let answer = app.checker().unwrap().check(&hidden);
        assert_eq!(answer, Err(Answer::Conflict), "{condition}");
    };
    for (condition, allowed) in TRICKS {
        let dir = TempDir::new();
        let store = open(dir.path());
        fill(&store);
        let grant = with(condition);
        let installed = store.install(REPORTS, &grant, &[]).map(|_| ());
        assert_eq!(installed.is_ok(), allowed, "{condition}: {installed:?}");
        if allowed {
            check(&store, condition);
            store.remove(REPORTS).unwrap();
        } else {
            assert!(matches!(installed, Err(Error::Grant(_))), "{installed:?}");
            assert!(store.own().run("SHOW USERS").is_empty());
        }

        store.install(REPORTS, &reports(), &[]).unwrap();
        let changed = store.change_grant(REPORTS, &grant);
        assert_eq!(changed.is_ok(), allowed, "{condition}: {changed:?}");
        check(&store, condition);

        // As if the process had ended before fdb got the rights. An older store may have accepted
        // the condition.
        store.remove(REPORTS).unwrap();
        let bytes = grant.encode();
        let hex: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
        store.own().run(&format!(
            "INSERT INTO frt_apps (app, state, grant_now, grant_next) VALUES (17, 1, X'', X'{hex}')"
        ));
        drop(store);
        let store = open(dir.path());
        let expected = allowed.then_some(grant);
        assert_eq!(store.grant_of(REPORTS), Ok(expected), "{condition}");
        if allowed {
            check(&store, condition);
        } else {
            assert!(store.own().run("SHOW USERS").is_empty(), "{condition}");
        }
    }
}

/// What the store looks up for a change by key is what the app gets for the same key with SQL, also
/// after its rights have changed.
#[test]
fn a_row_is_looked_up_with_the_rights_of_the_app() {
    let dir = TempDir::new();
    let store = open(dir.path());
    fill(&store);
    let mut open_tasks = reports();
    open_tasks.spaces = None;
    open_tasks.tables[0].read = names(&["space", "id", "price"]);
    open_tasks.tables[0].update = vec![];
    open_tasks.tables[0].condition = Some("price > 55".into());
    let mut no_tasks = reports();
    no_tasks.tables.remove(0);
    // Prepared once, and used with all of these rights.
    let mut kept = None;
    let mut seen = Vec::new();
    for grant in [reports(), everything(), open_tasks, reports()] {
        let columns = grant.tables[0].read.join(", ");
        let sql = format!("SELECT {columns} FROM tasks WHERE space = $1 AND id = $2");
        let query = [Query {
            sql,
            params: vec![ColumnType::UInt64; 2],
        }];
        // The same installation goes on with other rights.
        if kept.is_none() {
            store.install(REPORTS, &grant, &[]).unwrap();
        }
        store.change_grant(REPORTS, &grant).unwrap();
        let app = store.open_app(REPORTS, &query).unwrap();
        let kept = kept.get_or_insert_with(|| app.checker().unwrap());
        let mut fresh = app.checker().unwrap();
        let mut found = 0;
        for (space, id) in [(7, 1), (7, 2), (7, 3), (8, 1), (8, 2), (0, 0)] {
            let key = [Value::UInt64(space), Value::UInt64(id)];
            let expected = ask(&app, 0, &key).unwrap().pop();
            let key = Key(key.to_vec());
            for checker in [&mut *kept, &mut fresh] {
                let row = checker.read(TableNo(0), &key).unwrap();
                assert_eq!(row, expected, "{key:?} with {grant:?}");
            }
            found += usize::from(expected.is_some());
        }
        seen.push(found);
    }
    assert_eq!(seen, [1, 3, 2, 1]);
    // Without any right to the table, there is nothing to look up.
    store.change_grant(REPORTS, &no_tasks).unwrap();
    let key = Key(vec![Value::UInt64(7), Value::UInt64(1)]);
    let row = kept.unwrap().read(TableNo(0), &key);
    assert!(matches!(row, Err(fdb::Error::TableNotFound(_))), "{row:?}");
}

/// An app that gets the same rights again keeps what it has prepared.
#[test]
fn the_same_grant_changes_nothing() {
    let dir = TempDir::new();
    let logged = Logged::default();
    let store = open_logged(dir.path(), &logged);
    fill(&store);
    let app = store
        .install(REPORTS, &reports(), &queries(&[ALL_TASKS]))
        .unwrap();
    let kept = || app.kept_statement(0).lock().unwrap().clone().unwrap().1;
    let (before, grants) = (kept(), store.own().run("SHOW GRANTS"));
    store.change_grant(REPORTS, &reports()).unwrap();
    assert_eq!(ask(&app, 0, &[]).unwrap().len(), 1);
    assert!(std::sync::Arc::ptr_eq(&before, &kept()));
    assert_eq!(store.own().run("SHOW GRANTS"), grants);

    // Rights that the new grant does not have are gone, and nobody else has lost any.
    store.install(OTHER, &everything(), &[]).unwrap();
    store.change_grant(REPORTS, &everything()).unwrap();
    assert_eq!(ask(&app, 0, &[]).unwrap().len(), 3);
    assert!(!std::sync::Arc::ptr_eq(&before, &kept()));
    store.remove(OTHER).unwrap();
    store.change_grant(REPORTS, &reports()).unwrap();
    assert_eq!(store.own().run("SHOW GRANTS"), grants);
    assert_eq!(ask(&app, 0, &[]).unwrap().len(), 1);
    assert_eq!(logged.take(), [] as [String; 0]);
}

#[test]
fn an_app_does_not_notice_changes_for_another_one() {
    let dir = TempDir::new();
    let logged = Logged::default();
    let store = open_logged(dir.path(), &logged);
    fill(&store);
    let app = store
        .install(REPORTS, &reports(), &queries(&[ALL_TASKS, ALL_LISTS]))
        .unwrap();
    store.install(OTHER, &everything(), &[]).unwrap();
    let finished = AtomicBool::new(false);
    std::thread::scope(|scope| {
        let readers: Vec<_> = (0..3)
            .map(|_| {
                scope.spawn(|| {
                    let mut checking = app.checker().unwrap();
                    let done = change(
                        Some(task(7, 1, "Paint", false)),
                        Some(task(7, 1, "Paint", true)),
                    );
                    let mut calls = 0;
                    while !finished.load(Ordering::Relaxed) {
                        for number in [0, 1] {
                            assert_eq!(ask(&app, number, &[]).unwrap().len(), 1);
                        }
                        checking.check(&done).unwrap();
                        calls += 1;
                    }
                    calls
                })
            })
            .collect();
        for round in 0..1_000 {
            let mut grant = everything();
            grant.tables[0].delete = round % 2 == 0;
            store.change_grant(OTHER, &grant).unwrap();
        }
        finished.store(true, Ordering::Relaxed);
        for reader in readers {
            assert!(reader.join().unwrap() > 0);
        }
    });
    assert_eq!(logged.take(), [] as [String; 0]);
}

/// Another query can have prepared the statement with the old rights, and keep it only now.
#[test]
fn an_outdated_statement_can_come_back_at_any_time() {
    let dir = TempDir::new();
    let store = open(dir.path());
    fill(&store);
    let app = (store.install(REPORTS, &reports(), &queries(&[ALL_TASKS]))).unwrap();
    let old = app.kept_statement(0).lock().unwrap().clone().unwrap();
    store.change_grant(REPORTS, &everything()).unwrap();
    let finished = AtomicBool::new(false);
    std::thread::scope(|scope| {
        scope.spawn(|| {
            while !finished.load(Ordering::Relaxed) {
                *app.kept_statement(0).lock().unwrap() = Some(old.clone());
            }
        });
        let answers: Vec<_> = (0..50)
            .map(|_| ask(&app, 0, &[]).map(|rows| rows.len()))
            .collect();
        finished.store(true, Ordering::Relaxed);
        assert_eq!(answers, [Ok(3); 50]);
    });
}

/// The app only gets a fixed answer, the log has the reason.
#[test]
fn errors_go_to_the_log() {
    let dir = TempDir::new();
    let logged = Logged::default();
    let store = open_logged(dir.path(), &logged);
    fill(&store);
    let app = store
        .install(
            REPORTS,
            &reports(),
            &[Query::new(
                "SELECT 1 / (id - $1) FROM tasks",
                &[ColumnType::UInt64],
            )],
        )
        .unwrap();
    let failed = ask(&app, 0, &[Value::UInt64(1)]).err();
    assert_eq!(failed, Some(Answer::Invalid));
    let log = logged.take();
    assert!(log.len() == 1 && log[0].starts_with("app 17: "), "{log:?}");
    assert!(log[0].contains("division by zero"), "{log:?}");

    // Inside a view, fdb does not even tell the app what failed.
    let own = store.own();
    own.run("CREATE VIEW shares AS SELECT id, 1 / (id - 1) AS share FROM tasks");
    own.run("GRANT SELECT ON shares TO app_17");
    let app = store
        .open_app(
            REPORTS,
            &queries(&[
                "SELECT share FROM shares",
                "SELECT id FROM tasks",
                "SELECT CAST(title AS BIGINT) FROM tasks",
            ]),
        )
        .unwrap();
    assert_eq!(ask(&app, 0, &[]).err(), Some(Answer::Internal));
    let log = logged.take();
    assert!(
        log.len() == 1 && log[0].contains("division by zero"),
        "{log:?}"
    );

    // The same pooled session succeeds and then fails for a different reason.
    assert_eq!(app.idle_sessions(), 1);
    assert!(ask(&app, 1, &[]).is_ok());
    assert_eq!(app.idle_sessions(), 1);
    assert_eq!(ask(&app, 2, &[]), Err(Answer::Invalid));
    let log = logged.take();
    assert_eq!(log.len(), 1, "{log:?}");
    assert!(!log[0].contains("division by zero"), "{log:?}");
    assert!(log[0].contains("Paint"), "{log:?}");
}

/// fdb fills in the defaults when it checks an insertion, so it must know them.
#[test]
fn defaults_and_names_must_fit() {
    let tables = || schema().tables().clone();
    let default = |no, value| StoreSchema::new(tables(), Defaults::from([((TASKS, no), value)]));
    assert!(default(ColumnNo(6), Value::Int64(1)).is_ok());
    assert!(default(ColumnNo(6), Value::Int32(1)).is_err());
    assert!(default(ColumnNo(6), Value::Null).is_err());
    assert!(default(ColumnNo(2), text(&"x".repeat(101))).is_err());
    assert!(default(ColumnNo(7), Value::Int64(1)).is_err());
    for name in ["frt_x", "FRT_x", "fdb_x"] {
        let mut table = tables().table(LISTS).unwrap().clone();
        table.name = name.into();
        let tables = Schema::new(vec![table], vec![]).unwrap();
        assert!(StoreSchema::new(tables, Defaults::new()).is_err());
    }

    let dir = TempDir::new();
    drop(open(dir.path()));
    drop(open(dir.path()));
    let other = default(ColumnNo(6), Value::Int64(1)).unwrap();
    let opened = Store::open_unsynced(dir.path(), other, ME.clone(), Settings::default());
    assert!(matches!(opened.err(), Some(Error::Database(_))));
}

#[test]
fn unusual_names_and_spaces_work() {
    let column = |name: &str, ty| Column {
        name: name.into(),
        ty,
        nullable: false,
        indexable: true,
    };
    let table = Table {
        name: "Select \"x\"; DROP".into(),
        columns: vec![
            column("space", ColumnType::UInt64),
            column("Größe\"", ColumnType::Int64),
        ],
        key: vec![ColumnNo(0)],
    };
    let tables = Schema::new(vec![table], vec![]).unwrap();
    let strange = StoreSchema::new(tables, Defaults::new()).unwrap();
    let dir = TempDir::new();
    let store = Store::open_unsynced(dir.path(), strange, ME.clone(), Settings::default()).unwrap();
    let all = "SELECT * FROM \"Select \"\"x\"\"; DROP\"";
    store.own().run(&format!(
        "INSERT INTO \"Select \"\"x\"\"; DROP\" VALUES ({}, 1), (1, 2)",
        u64::MAX
    ));
    let grant = Grant {
        spaces: Some(vec![u64::MAX, 3]),
        tables: vec![TableGrant {
            table: "Select \"x\"; DROP".into(),
            read: names(&["space", "Größe\""]),
            ..TableGrant::default()
        }],
        limits: Limits::default(),
    };
    let app = store
        .install(AppId(u64::MAX), &grant, &queries(&[all]))
        .unwrap();
    let found = ask(&app, 0, &[]).unwrap();
    assert_eq!(found, [vec![Value::UInt64(u64::MAX), Value::Int64(1)]]);
}

#[test]
fn roles_are_kept_for_each_space() {
    let dir = TempDir::new();
    let store = open(dir.path());
    let (ana, bob) = (ME.person(), PersonKey::from_u64_id(u64::MAX));
    let home = Identity::for_tests(2);
    for space in [7, 8] {
        let new = TestSpace::at(&home, &ME);
        store.create_test_space(space, new).unwrap();
    }
    store.pretend_role(7, ana, Some(Role::Owner)).unwrap();
    store.pretend_role(7, bob, Some(Role::Writer)).unwrap();
    store.pretend_role(7, bob, Some(Role::Reader)).unwrap();
    store.pretend_role(8, bob, Some(Role::Writer)).unwrap();
    drop(store);
    let store = open(dir.path());
    assert_eq!(store.role(7, ana), Ok(Some(Role::Owner)));
    assert_eq!(store.role(7, bob), Ok(Some(Role::Reader)));
    assert_eq!(store.role(8, bob), Ok(Some(Role::Writer)));
    assert_eq!(store.role(8, ana), Ok(None));
    store.pretend_role(8, bob, None).unwrap();
    assert_eq!(store.role(8, bob), Ok(None));
}

/// Everything that is not limited by a user belongs into `own.rs`.
#[test]
fn only_one_file_works_without_a_user() {
    let forbidden = [
        "SqlSession::new",
        "OwnedTransaction",
        "FdbStore",
        "FdbTx",
        "Database::",
        "Database>",
        "&Database",
        "begin_",
        ".space(",
        ".db()",
        "set_user",
        "set_allowed",
        "change_rights(",
        "apply_rights",
        "set_user_grants",
        "create_index_with_cancel",
        "drop_index_",
        "checkpoint_with_outcome",
        "create_in_memory_view",
    ];
    let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = 0;
    let mut paths = vec![src];
    while let Some(path) = paths.pop() {
        if path.is_dir() {
            let inside = std::fs::read_dir(path).unwrap();
            paths.extend(inside.map(|entry| entry.unwrap().path()));
            continue;
        }
        let name = path.file_name().unwrap().to_str().unwrap().to_owned();
        if name == "own.rs" || name.starts_with("test_") || name.ends_with("_tests.rs") {
            continue;
        }
        files += 1;
        let text = std::fs::read_to_string(&path).unwrap();
        for (number, line) in text.lines().enumerate() {
            for word in forbidden {
                let found = !line.trim_start().starts_with("//") && line.contains(word);
                assert!(!found, "{name}:{}: {word}", number + 1);
            }
        }
    }
    assert!(files > 5);
}

#[test]
fn an_identity_needs_a_certificate_for_its_own_device() {
    let person = PersonSecret::from_seed([1; 32]);
    let device = |seed| DeviceSecret::from_seed([seed; 32]);
    let good = DeviceCert::for_device(&person, &device(2));
    let identity = Identity::new([2; 32], good.clone()).unwrap();
    assert_eq!(identity.device(), device(2).public());
    assert_eq!(identity.person(), person.public());

    let refused = |cert| Identity::new([2; 32], cert).unwrap_err();
    let other = DeviceCert::for_device(&person, &device(3));
    assert_eq!(refused(other), CryptoError::InvalidKey);
    // Others would encrypt keys for somebody else.
    let mixed = DeviceCert::sign(&person, &device(2), device(3).x25519_public());
    assert_eq!(refused(mixed), CryptoError::InvalidKey);
    let mut stolen = good;
    stolen.person = PersonSecret::from_seed([9; 32]).public();
    assert_eq!(refused(stolen), CryptoError::InvalidSignature);

    // Neither as text nor as a list of numbers.
    let text = format!("{identity:?} {:?}", identity.secret());
    let (ed, x) = identity.secret().to_seeds();
    for secret in [[2; 32], ed, x] {
        let hex: String = secret.iter().map(|byte| format!("{byte:02x}")).collect();
        assert!(!text.contains(&hex[..8]), "{text}");
        assert!(
            !text.contains(&format!("{:?}", &secret[..4])[1..11]),
            "{text}"
        );
    }
}

/// The broker chooses numbers at random, so most are larger than any `i64`.
#[test]
fn spaces_can_have_any_number() {
    let dir = TempDir::new();
    let store = open(dir.path());
    let spaces = [u64::MAX, 1 << 63, (1 << 63) - 1, 0x9e37_79b9_7f4a_7c15];
    let grant = Grant {
        spaces: Some(spaces[..3].to_vec()),
        ..reports()
    };
    let sql = ["SELECT space, title FROM tasks ORDER BY space"];
    let app = store.install(AppId(1), &grant, &queries(&sql)).unwrap();
    for space in spaces {
        store.create_space(space).unwrap();
        store
            .pretend_role(space, ME.person(), Some(Role::Owner))
            .unwrap();
        assert_eq!(store.role(space, ME.person()), Ok(Some(Role::Owner)));
        store.own().run(&format!(
            "INSERT INTO tasks (space, id, title) VALUES ({space}, 1, 'Paint')"
        ));
        assert!(store.create_space(space).is_err());
    }
    let seen = ask(&app, 0, &[]).unwrap();
    let mut expected = spaces[..3].to_vec();
    expected.sort();
    let row = |space| vec![Value::UInt64(space), Value::Text("Paint".into())];
    assert_eq!(seen, expected.into_iter().map(row).collect::<Vec<_>>());
}
