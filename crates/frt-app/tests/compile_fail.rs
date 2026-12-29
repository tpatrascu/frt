//! Mistakes in the macros do not compile, and the errors say what is wrong and where.
//!
//! Each case is a program of its own in a small package, and one `cargo check` looks at all of them.
//! It keeps its files in the folder of the build, so only the first run takes about a minute.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;
use std::path::{Path, PathBuf};
use std::process::Command;

struct Case {
    name: &'static str,
    /// The content of a program without `main`.
    code: &'static str,
    /// Where the error points to: the source begins with this there.
    at: &'static str,
    /// Parts of its message: the cause, and how to fix it.
    message: &'static [&'static str],
}

const CASES: &[Case] = &[
    Case {
        name: "wrong_table",
        code: r#"live_query! { Tasks() -> Row { key: id } = "SELECT id FROM taks" }"#,
        at: r#""SELECT id FROM taks""#,
        message: &[
            "there is no table 'taks'",
            "tasks, lists, events",
            "    SELECT id FROM taks",
        ],
    },
    Case {
        name: "wrong_column",
        code: r#"live_query! {
            Tasks(space: u64) -> Row { key: id }
            = "SELECT id, titel
               FROM tasks WHERE space = $space"
        }"#,
        at: r#""SELECT id, titel"#,
        message: &[
            "line 1, column 12: unknown column 'titel'",
            "'tasks' has: space, id, list, title",
        ],
    },
    Case {
        name: "wrong_column_in_query",
        code: r#"query! { Tasks() -> Row = "SELECT id FROM tasks ORDER BY poss" }"#,
        at: r#""SELECT id FROM tasks ORDER BY poss""#,
        message: &["unknown column 'poss'", "'tasks' has:"],
    },
    Case {
        name: "wrong_type_of_parameter",
        code: r#"live_query! {
            Tasks(title: u64) -> Row { key: (space, id) } = "SELECT space, id FROM tasks WHERE title = $title"
        }"#,
        at: "\"SELECT space, id FROM tasks WHERE title",
        message: &["cannot compare VARCHAR and UINT64", "$title is UINT64"],
    },
    Case {
        name: "unknown_type_of_parameter",
        code: r#"live_query! {
            Tasks(list: ListKey) -> Row { key: (space, id) }
            = "SELECT space, id FROM tasks WHERE list = $list.id"
        }"#,
        at: "ListKey) ->",
        message: &["this type is not known", "ListId for 'lists'"],
    },
    Case {
        name: "other_type_with_the_same_name",
        code: r#"pub struct ListId { pub space: u32, pub id: u64 }
        impl std::fmt::Debug for ListId {
            fn fmt(&self, _: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { Ok(()) }
        }
        impl Clone for ListId { fn clone(&self) -> Self { ListId { ..*self } } }
        impl PartialEq for ListId { fn eq(&self, _: &Self) -> bool { true } }
        live_query! {
            Tasks(list: ListId) -> Row { key: id }
            = "SELECT id FROM tasks WHERE space = $list.space AND list = $list.id"
        }"#,
        at: "live_query!",
        message: &["mismatched types"],
    },
    Case {
        name: "order_without_limit",
        code: r#"live_query! {
            Tasks() -> Row { key: (space, id) } = "SELECT space, id FROM tasks ORDER BY pos"
        }"#,
        at: "\"SELECT space, id FROM tasks ORDER BY pos",
        message: &[
            "ORDER BY without LIMIT is not allowed in live_query!; use `order: <column>` instead",
        ],
    },
    Case {
        name: "missing_key",
        code: r#"live_query! { Tasks() -> Row { order: id } = "SELECT space, id FROM tasks" }"#,
        at: "Tasks() -> Row",
        message: &[
            "live_query! needs a key",
            "Tasks -> Row { key: (space, id) }",
        ],
    },
    Case {
        name: "key_without_space",
        code: r#"live_query! { Tasks() -> Row { key: (id) } = "SELECT space, id FROM tasks" }"#,
        at: "(id) }",
        message: &[
            "several rows can have the same `key: (id)`",
            "the primary key of 'tasks' is (space, id)",
            "Missing: `space`",
            "add `space` to `key:`",
        ],
    },
    Case {
        name: "key_without_a_group",
        code: r#"live_query! {
            Tasks() -> Row { key: list }
            = "SELECT list, done, count(*) AS n FROM tasks GROUP BY list, done"
        }"#,
        at: "list }",
        message: &["GROUP BY makes a row for each", "Missing: `done`"],
    },
    Case {
        name: "key_without_the_key_of_a_view",
        code: r#"queries! {
            live_query! { Tasks() -> Row { key: (space, id) } = "SELECT space, id, title FROM tasks" }
            local_view! { Titles() -> TitleRow { key: title } = "SELECT title FROM Tasks" }
        }"#,
        at: "title }",
        message: &[
            "the primary key of 'tasks' is (space, id)",
            "Missing: `space`, `id`",
        ],
    },
    Case {
        name: "unknown_column_in_key",
        code: r#"live_query! { Tasks() -> Row { key: (space, it) } = "SELECT space, id FROM tasks" }"#,
        at: "it)",
        message: &["the result has no column `it`, only space, id"],
    },
    Case {
        name: "unknown_column_in_order",
        code: r#"live_query! {
            Tasks() -> Row { key: (space, id), order: pos } = "SELECT space, id FROM tasks"
        }"#,
        at: "pos }",
        message: &["the result has no column `pos`", "Add it to SELECT"],
    },
    Case {
        name: "large_without_window",
        code: r#"live_query! {
            Events() -> Row { key: (space, id), order: at } = "SELECT space, id, at FROM events"
        }"#,
        at: "Events() -> Row",
        message: &["'events' is marked as large", "`window: <column>`"],
    },
    Case {
        name: "large_in_a_join",
        code: r#"live_query! {
            Events() -> Row { key: (id, event) }
            = "SELECT l.id, e.id AS event FROM lists l JOIN events e ON l.space = e.space"
        }"#,
        at: "Events() -> Row",
        message: &["'events' is marked as large"],
    },
    Case {
        name: "window_without_order",
        code: r#"live_query! {
            Events() -> Row { key: (space, id), order: id, window: at }
            = "SELECT space, id, at FROM events"
        }"#,
        at: "at }",
        message: &["`order:` must begin with `at`"],
    },
    Case {
        name: "window_of_text",
        code: r#"live_query! {
            Events() -> Row { key: (space, id), order: what, window: what }
            = "SELECT space, id, what FROM events"
        }"#,
        at: "what }",
        message: &["`what` is VARCHAR, but `window:` needs a whole number or a time"],
    },
    Case {
        name: "window_with_null",
        code: r#"live_query! {
            Tasks() -> Row { key: (space, id), order: due, window: due }
            = "SELECT space, id, due FROM tasks"
        }"#,
        at: "due }",
        message: &["`due` can be NULL"],
    },
    Case {
        name: "parameter_as_position",
        code: r#"live_query! {
            Tasks(column: i64) -> Row { key: (space, id) }
            = "SELECT space, id FROM tasks ORDER BY $column LIMIT 5"
        }"#,
        at: "\"SELECT space, id FROM tasks ORDER BY $column",
        message: &[
            "line 1, column 38: $column stands alone in ORDER BY",
            "Use a column or an expression",
        ],
    },
    Case {
        name: "drift_of_a_type",
        code: r#"live_query! { Open() -> Row { key: (space, id) } = "SELECT space, id, pos FROM tasks" }
        local_view! {
            Found() from Open(space: u64, id: u64, pos: i64) -> FoundRow { key: (space, id) }
            = "SELECT space, id FROM Open"
        }"#,
        at: "pos: i64",
        message: &["`from Open(...)` in Found: column 3 of Open is not `pos: i64`"],
    },
    Case {
        name: "drift_of_null",
        code: r#"live_query! { Open() -> Row { key: (space, id) } = "SELECT space, id, pos FROM tasks" }
        local_view! {
            Found() from Open(space: u64, id: u64, pos: Option<f64>) -> FoundRow { key: (space, id) }
            = "SELECT space, id FROM Open"
        }"#,
        at: "pos: Option<f64>",
        message: &["`from Open(...)` in Found: column 3 of Open is not `pos: Option<f64>`"],
    },
    Case {
        name: "drift_of_a_name",
        code: r#"live_query! { Open() -> Row { key: (space, id) } = "SELECT space, id, pos FROM tasks" }
        local_view! {
            Found() from Open(space: u64, id: u64, place: f64) -> FoundRow { key: (space, id) }
            = "SELECT space, id FROM Open"
        }"#,
        at: "place: f64",
        message: &["column 3 of Open is not `place: f64`"],
    },
    Case {
        name: "drift_of_the_number_of_columns",
        code: r#"live_query! { Open() -> Row { key: (space, id) } = "SELECT space, id, pos FROM tasks" }
        local_view! {
            Found() from Open(space: u64, id: u64) -> FoundRow { key: (space, id) }
            = "SELECT space, id FROM Open"
        }"#,
        at: "Open(space: u64, id: u64)",
        message: &["does not list all columns of Open"],
    },
    Case {
        name: "key_without_the_key_of_another_query",
        code: r#"live_query! { Open() -> Row { key: (space, id) } = "SELECT space, id FROM tasks" }
        local_view! {
            Found() from Open(space: u64, id: u64) -> FoundRow { key: (id) } = "SELECT id FROM Open"
        }"#,
        at: "(id) }",
        message: &[
            "`key:` in Found is not unique, because it does not contain the whole key of Open",
        ],
    },
    Case {
        name: "view_over_a_table",
        code: r#"local_view! { Found() -> FoundRow { key: (space, id) } = "SELECT space, id FROM tasks" }"#,
        at: "\"SELECT space, id FROM tasks",
        message: &[
            "'tasks' is a table of schema.sql, and the app does not have its rows",
            "Write a live_query! over it",
        ],
    },
    Case {
        name: "live_query_over_a_query",
        code: r#"queries! {
            live_query! { Open() -> Row { key: (space, id) } = "SELECT space, id FROM tasks" }
            live_query! { Again() -> AgainRow { key: (space, id) } = "SELECT space, id FROM Open" }
        }"#,
        at: "\"SELECT space, id FROM Open",
        message: &["'open' is another query, and only local_view! can read it"],
    },
    Case {
        name: "array",
        code: r#"live_query! {
            Tasks() -> Row { key: list } = "SELECT list, array_agg(id) AS ids FROM tasks GROUP BY list"
        }"#,
        at: "\"SELECT list, array_agg",
        message: &["the column 'ids' is an array", "string_agg"],
    },
    Case {
        name: "column_without_a_name",
        code: r#"query! { Tasks() -> Row = "SELECT id, id FROM tasks" }"#,
        at: "\"SELECT id, id",
        message: &["two columns of the result have the name 'id'", "with AS"],
    },
    Case {
        name: "missing_schema",
        code: r#"schema!("schemas.sql");"#,
        at: r#""schemas.sql""#,
        message: &[
            "schemas.sql: No such file",
            "The path starts at the folder with Cargo.toml",
        ],
    },
    Case {
        name: "wrong_schema",
        code: r#"schema!("wrong.sql");"#,
        at: r#""wrong.sql""#,
        message: &["wrong.sql: line 1, column 14: table 'tasks': it has no primary key"],
    },
    Case {
        name: "too_many_columns_missing_in_new",
        code: r#"schema!("schema.sql");
        pub fn new() -> NewTask { NewTask::new(1, 2) }"#,
        at: "NewTask::new",
        message: &["this function takes 3 arguments but 2 arguments were supplied"],
    },
    Case {
        name: "text_for_a_number",
        code: r#"schema!("schema.sql");
        pub fn set<S: Staging>(tx: &mut S, id: TaskId) -> Result<(), S::Error> {
            tx.tasks().update(id, |t| t.votes("many"))
        }"#,
        at: r#""many""#,
        message: &["mismatched types"],
    },
    Case {
        name: "adding_to_text",
        code: r#"schema!("schema.sql");
        pub fn add<S: Staging>(tx: &mut S, id: TaskId) -> Result<(), S::Error> {
            tx.tasks().add(id, |t| t.title(), 1)
        }"#,
        at: "title(), 1)",
        message: &["no method named `title` found for reference `&TaskCounters`"],
    },
    Case {
        name: "adding_to_a_key",
        code: r#"schema!("schema.sql");
        pub fn add<S: Staging>(tx: &mut S, id: TaskId) -> Result<(), S::Error> {
            tx.tasks().add(id, |t| t.id(), 1)
        }"#,
        at: "id(), 1)",
        message: &["no method named `id` found for reference `&TaskCounters`"],
    },
    Case {
        name: "statement_with_wrong_column",
        code: r#"schema!("schema.sql"); 
        #[command]
        fn finish(tx: &mut Stage, id: TaskId) -> Result<()> {
            tx.sql("UPDATE tasks SET finished = TRUE WHERE id = $id.id")
        }"#,
        at: r#""UPDATE tasks SET finished"#,
        message: &["'tasks' has no column 'finished'"],
    },
    Case {
        name: "statement_with_all_columns",
        code: r#"schema!("schema.sql");
        #[command]
        fn copy(tx: &mut Stage, id: TaskId) -> Result<()> {
            tx.sql("INSERT INTO lists SELECT * FROM lists WHERE id = $id.id")
        }"#,
        at: r#""INSERT INTO lists"#,
        message: &["`*` is not possible here", "Name those that it needs"],
    },
    Case {
        name: "query_with_all_columns",
        code: r#"live_query! {
            All() -> Row { key: (space, id) } = "SELECT t.* FROM tasks AS t"
        }"#,
        at: r#""SELECT t.*"#,
        message: &["`*` is not possible here", "SELECT t.* FROM tasks AS t"],
    },
    Case {
        name: "subquery_with_all_columns",
        code: r#"live_query! {
            All() -> Row { key: (space, id) }
            = "SELECT space, id FROM (SELECT * FROM tasks) AS t"
        }"#,
        at: r#""SELECT space"#,
        message: &["`*` is not possible here"],
    },
    Case {
        name: "query_with_natural_join",
        code: r#"query! {
            All() -> Row = "SELECT title FROM tasks NATURAL JOIN lists"
        }"#,
        at: r#""SELECT title"#,
        message: &["NATURAL JOIN depends on all columns"],
    },
    Case {
        name: "statement_that_reads",
        code: r#"schema!("schema.sql"); 
        #[command]
        fn finish(tx: &mut Stage, id: TaskId) -> Result<()> {
            tx.sql("SELECT id FROM tasks")
        }"#,
        at: r#""SELECT id FROM tasks")"#,
        message: &["only INSERT, UPDATE and DELETE can change rows"],
    },
    Case {
        name: "statement_that_changes_a_key",
        code: r#"schema!("schema.sql"); 
        #[command]
        fn finish(tx: &mut Stage, id: TaskId) -> Result<()> {
            tx.sql("UPDATE tasks SET id = ? WHERE id = 1", id.id)
        }"#,
        at: r#""UPDATE tasks SET id"#,
        message: &["id"],
    },
    Case {
        name: "statement_with_unknown_name",
        code: r#"schema!("schema.sql"); 
        #[command]
        fn finish(tx: &mut Stage, id: TaskId, votes: i64) -> Result<()> {
            tx.sql("DELETE FROM tasks WHERE votes = $vote")
        }"#,
        at: r#""DELETE FROM tasks"#,
        message: &["there is no parameter $vote, only $id, $votes"],
    },
    Case {
        name: "statement_with_a_value_missing",
        code: r#"schema!("schema.sql"); 
        #[command]
        fn finish(tx: &mut Stage, id: TaskId) -> Result<()> {
            tx.sql("DELETE FROM tasks WHERE space = ? AND id = ?", (id.space,))
        }"#,
        at: r#""DELETE FROM tasks"#,
        message: &["it has 2 parameters (?), but there are 1 values"],
    },
    Case {
        name: "statement_with_a_whole_key",
        code: r#"schema!("schema.sql"); 
        #[command]
        fn finish(tx: &mut Stage, id: TaskId) -> Result<()> {
            tx.sql("DELETE FROM tasks WHERE id = ?", id)
        }"#,
        at: r#"id)"#,
        message: &["a key has several values. Use id.space, id.id"],
    },
    Case {
        name: "statement_with_a_value_of_unknown_type",
        code: r#"schema!("schema.sql"); 
        #[command]
        fn finish(tx: &mut Stage, id: TaskId) -> Result<()> {
            tx.sql("DELETE FROM tasks WHERE id = ?", id.id.max(5))
        }"#,
        at: r#"id.id.max(5))"#,
        message: &[
            "does not see which type this value has",
            "`let value: i64 = ...`",
        ],
    },
    Case {
        name: "statement_with_wrong_type",
        code: r#"schema!("schema.sql"); 
        #[command]
        fn finish(tx: &mut Stage, id: TaskId, title: String) -> Result<()> {
            tx.sql("DELETE FROM tasks WHERE votes = $title AND id = $id.id")
        }"#,
        at: r#""DELETE FROM tasks WHERE votes"#,
        message: &["cannot compare INT64 and VARCHAR"],
    },
    Case {
        name: "value_with_another_type_than_it_seems",
        code: r#"schema!("schema.sql"); 
        #[command]
        fn finish(tx: &mut Stage, id: TaskId, votes: i64) -> Result<()> {
            let votes = "text".to_owned();
            let _ = id;
            tx.sql("DELETE FROM tasks WHERE votes = ?", (votes,))
        }"#,
        at: r#"votes,))"#,
        message: &["mismatched types"],
    },
    Case {
        name: "statement_that_is_no_text",
        code: r#"schema!("schema.sql"); 
        #[command]
        fn finish(tx: &mut Stage, id: TaskId) -> Result<()> {
            let text = "DELETE FROM tasks";
            tx.sql(text)
        }"#,
        at: r#"tx.sql(text)"#,
        message: &["needs its SQL as a text in quotes"],
    },
    Case {
        name: "statement_outside_of_a_command",
        code: r#"schema!("schema.sql"); 
        fn finish(tx: &mut Stage) -> Result<()> {
            tx.sql("DELETE FROM tasks")
        }"#,
        at: r#"sql("DELETE FROM tasks")"#,
        message: &["no method named `sql`"],
    },
    Case {
        name: "command_with_a_reference",
        code: r#"schema!("schema.sql"); 
        #[command]
        fn finish(tx: &mut Stage, id: TaskId, title: &str) -> Result<()> {
            tx.tasks().update(id, |t| t.title(title))
        }"#,
        at: r#"&str)"#,
        message: &["Use String instead of &str"],
    },
    Case {
        name: "command_without_an_area",
        code: r#"schema!("schema.sql"); 
        #[command]
        fn finish(id: TaskId) -> Result<()> { Ok(()) }"#,
        at: r#"finish(id: TaskId)"#,
        message: &["the first parameter of a command must be `tx: &mut Stage`"],
    },
    Case {
        name: "command_with_unknown_level",
        code: r#"schema!("schema.sql"); 
        #[command(done_when = Shared)]
        fn finish(tx: &mut Stage, id: TaskId) -> Result<()> {
            Ok(())
        }"#,
        at: r#"Shared)"#,
        message: &["done_when can be Saved, Confirmed, Received, Agreed"],
    },
    Case {
        name: "setting_a_column_to_another_type",
        code: r#"schema!("schema.sql"); 
        #[command]
        fn finish(tx: &mut Stage, id: TaskId) -> Result<()> {
            tx.tasks().update(id, |t| t.done(5))
        }"#,
        at: r#"5))"#,
        message: &["mismatched types"],
    },
];

/// What must compile, so that no case fails because of the package.
const CORRECT: &str = r#"
    schema!("schema.sql");
    queries! {
        live_query! {
            Tasks(list: ListId) -> TaskRow { key: id, order: pos }
            = "SELECT id, title, pos FROM tasks WHERE space = $list.space AND list = $list.id"
        }
        live_query! {
            Events() -> EventRow { key: (space, id), order: at, window: at }
            = "SELECT space, id, at FROM events"
        }
        live_query! {
            Last() -> LastRow { key: (space, id) }
            = "SELECT space, id, at FROM events ORDER BY at DESC LIMIT 10"
        }
        live_query! {
            Total() -> TotalRow { key: () } = "SELECT count(*) AS n FROM events"
        }
        live_query! { Names() -> NameRow { key: (space, name) } = "SELECT space, name FROM lists" }
        live_query! {
            Joined() -> JoinedRow { key: (space, id) }
            = "SELECT t.space, t.id, l.name FROM tasks t JOIN lists l ON l.id = t.list"
        }
        query! { Sorted() -> SortedRow = "SELECT id FROM tasks ORDER BY pos" }
        local_view! { Found() -> FoundRow { key: id } = "SELECT id FROM Tasks WHERE pos > 1" }
    }
    local_view! {
        Few() from Tasks(id: u64, title: String, pos: f64) -> FewRow { key: id }
        = "SELECT id FROM Tasks WHERE pos > 1"
    }
    #[command(done_when = Received, retry)]
    pub fn postpone(tx: &mut Stage, r#type: TaskId, mut days: i64, why: Option<String>) -> Result<()> {
        let task = tx.tasks().get(r#type)?;
        ensure!(task.votes() > days, "only {} votes", task.votes());
        days += 1;
        tx.sql("UPDATE tasks SET votes = $days, title = $why WHERE id = $type.id")?;
        let half: f64 = 0.5;
        tx.sql("UPDATE tasks SET pos = ? WHERE id = ?", (half, (days * 2) as u64))?;
        if why.is_some() {
            tx.sql("DELETE FROM tasks WHERE title = 'a $5 ? note' AND done = ?", true)?;
        }
        tx.tasks().delete(r#type)
    }
    fn runs(runner: &CommandRunner, id: TaskId) {
        runner.run(Postpone { r#type: id, days: 3, why: None }, |_| {});
    }
"#;

fn main_of(code: &str) -> String {
    format!(
        "#![allow(unused_imports, dead_code)]\n\
         use frt_app::*;\n{code}\nfn main() {{}}\n"
    )
}

/// Only what differs, so that Cargo does not check everything again.
fn write(path: &Path, text: &str) {
    if std::fs::read_to_string(path).is_ok_and(|old| old == text) {
        return;
    }
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

/// An error: its message, and the source from the place that it points to.
struct Found {
    message: String,
    source: String,
}

/// All errors by the names of the programs, and everything that Cargo printed.
fn check(folder: &Path) -> (BTreeMap<String, Vec<Found>>, String) {
    let output = Command::new(env!("CARGO"))
        .args(["check", "--offline", "--quiet", "--bins", "--keep-going"])
        .args(["--message-format=short", "--color=never"])
        .current_dir(folder)
        .env("CARGO_TARGET_DIR", folder.join("target"))
        .env_remove("RUSTFLAGS")
        .output()
        .unwrap();
    let output = String::from_utf8(output.stderr).unwrap();
    let mut errors: BTreeMap<String, Vec<Found>> = BTreeMap::new();
    let mut last = None;
    for line in output.lines() {
        // src/bin/name.rs:1:2: error[E0001]: what is wrong, possibly in several lines
        let place = line.split_once(": error").and_then(|(place, message)| {
            let mut parts = place.strip_prefix("src/bin/")?.split(':');
            let name = parts.next()?.strip_suffix(".rs")?;
            let line: usize = parts.next()?.parse().ok()?;
            let column: usize = parts.next()?.parse().ok()?;
            Some((name, line, column, message))
        });
        if let Some((name, line, column, message)) = place {
            let file = std::fs::read_to_string(folder.join(format!("src/bin/{name}.rs")));
            let file = file.unwrap();
            let rest: Vec<_> = file.lines().skip(line - 1).collect();
            let source = rest.join("\n").chars().skip(column - 1).collect();
            errors.entry(name.into()).or_default().push(Found {
                message: message.into(),
                source,
            });
            last = Some(name.to_owned());
        } else if line.starts_with("error: could not compile") {
            last = None;
        } else if let Some(name) = &last {
            let found = errors.get_mut(name).unwrap().last_mut().unwrap();
            found.message += "\n";
            found.message += line;
        }
    }
    (errors, output)
}

#[test]
fn mistakes_do_not_compile() {
    let crates = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let folder = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("compile_fail");
    let manifest = format!(
        "[package]\nname = \"compile-fail\"\nversion = \"0.0.0\"\nedition = \"2024\"\n\n\
         [dependencies]\nfrt-app = {{ path = {crates:?} }}\n\n[workspace]\n"
    );
    write(&folder.join("Cargo.toml"), &manifest);
    // The same versions of everything.
    let lock = std::fs::read_to_string(crates.join("../../Cargo.lock")).unwrap();
    let used = folder.join("lock-of-the-workspace");
    if !std::fs::read_to_string(&used).is_ok_and(|old| old == lock) {
        write(&folder.join("Cargo.lock"), &lock);
        write(&used, &lock);
    }
    let schema = std::fs::read_to_string(crates.join("tests/schema.sql")).unwrap();
    write(&folder.join("schema.sql"), &schema);
    write(&folder.join("wrong.sql"), "CREATE TABLE tasks (id BIGINT);");
    let programs = folder.join("src/bin");
    let mut names = BTreeSet::from(["correct"]);
    write(&programs.join("correct.rs"), &main_of(CORRECT));
    for case in CASES {
        assert!(names.insert(case.name), "{} is there twice", case.name);
        write(
            &programs.join(format!("{}.rs", case.name)),
            &main_of(case.code),
        );
    }
    // Cases that are not there anymore.
    for file in std::fs::read_dir(&programs).unwrap() {
        let path = file.unwrap().path();
        if !names.contains(path.file_stem().unwrap().to_str().unwrap()) {
            std::fs::remove_file(path).unwrap();
        }
    }

    let (errors, output) = check(&folder);
    let mut wrong = String::new();
    if let Some(errors) = errors.get("correct") {
        let _ = writeln!(wrong, "correct: {}", errors[0].message);
    }
    for Case {
        name, at, message, ..
    } in CASES
    {
        let Some(found) = errors.get(*name) else {
            let _ = writeln!(wrong, "{name}: compiles");
            continue;
        };
        let fits = |found: &Found| {
            let is_there = message.iter().all(|part| found.message.contains(part));
            is_there && found.source.starts_with(at)
        };
        if found.len() != 1 || !fits(&found[0]) {
            for Found { message, source } in found {
                let source = source.lines().next().unwrap_or_default();
                let _ = writeln!(wrong, "{name}: at `{source}`: {message}\n");
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong}\n{output}");
}
