//! What `frt-app/tests/compile_fail.rs` shows with the real compiler, here for more cases and
//! without it.

use frt_app_schema::AppSchema;
use proc_macro2::Span;

use crate::input::{Kind, Queries, Single};
use crate::{command, query, schema};

const SCHEMA: &str = "#![schema = \"../frt-app/tests/schema.sql\"]";

/// The code that a macro writes, or its errors.
fn expand(queries: syn::Result<Queries>) -> Result<String, Vec<String>> {
    let result = queries.and_then(|queries| query::expand(&queries));
    let tokens = result.map_err(|errors| {
        let errors = errors.into_iter().map(|err| err.to_string());
        errors.collect::<Vec<_>>()
    })?;
    // It must be Rust.
    syn::parse2::<syn::File>(tokens.clone()).unwrap();
    Ok(tokens.to_string())
}

fn single(kind: Kind, text: &str) -> Result<String, Vec<String>> {
    let parsed = syn::parse_str::<Single>(&format!("{SCHEMA} {text}"));
    expand(parsed.map(|single| single.into_queries(kind)))
}

fn block(text: &str) -> Result<String, Vec<String>> {
    expand(syn::parse_str(&format!("{SCHEMA} {text}")))
}

#[track_caller]
fn has_error(result: Result<String, Vec<String>>, expected: &str) {
    let errors = result.expect_err(expected);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert!(errors[0].contains(expected), "{}", errors[0]);
}

#[test]
fn wrong_declarations_say_what_is_possible() {
    let cases = [
        (
            r#"T() -> R { key: id, key: id } = "SELECT 1""#,
            "`key:` is there twice",
        ),
        (
            r#"T() -> R { sort: id } = "SELECT 1""#,
            "there is no option `sort`, only `key`, `order`",
        ),
        (
            r#"T() -> R { key: id } = "SELECT 1" U"#,
            "Several queries belong into queries!",
        ),
        (
            r#"T(a: &str) -> R { key: id } = "SELECT 1""#,
            "use String instead of &str",
        ),
        (
            r#"T(a: Option<ListId>) -> R { key: id } = "SELECT 1""#,
            "this type is not known here",
        ),
        (
            r#"T(a: Vec<u64>) -> R { key: id } = "SELECT 1""#,
            "this type is not known here",
        ),
        (
            r#"T(a: u64, a: u64) -> R { key: id } = "SELECT id FROM tasks WHERE id = $a""#,
            "the parameter $a is there twice",
        ),
        (
            r#"T(a: u64) -> R { key: id } = "SELECT id FROM tasks""#,
            "the parameter $a is not used",
        ),
        (
            r#"T(a: ListId) -> R { key: id } = "SELECT id FROM tasks WHERE id = $a""#,
            "$a has several values. Use one of $a.space, $a.id",
        ),
        (
            r#"T() -> T { key: id } = "SELECT 1""#,
            "there are two types with the name `T`",
        ),
        (
            r#"T() -> TKey { key: id } = "SELECT 1""#,
            "there are two types with the name `TKey`",
        ),
        (
            r#"T() -> R { key: (space, id, id) } = "SELECT space, id FROM tasks""#,
            "`id` is there twice",
        ),
        (
            r#"T() -> R { key: (space, id), order: at, window: (at, id) }
               = "SELECT space, id, at FROM events""#,
            "`window:` must be exactly one column",
        ),
        (
            r#"T() -> R { key: (space, id), order: at, window: at }
               = "SELECT space, id, at FROM events ORDER BY at LIMIT 10""#,
            "a query with LIMIT, or for a single row, cannot have a `window:`",
        ),
        (
            r#"T() -> R { key: () } = "SELECT count(*) AS \"self\" FROM tasks""#,
            "column 1 of the result has the name 'self', which is not possible in Rust",
        ),
        (
            r#"T() -> R { key: () } = "DELETE FROM tasks""#,
            "it must be a SELECT",
        ),
        (
            r#"T() from Other(id: u64) -> R { key: id } = "SELECT id FROM Other""#,
            "`from` is only for local_view!. live_query! reads the tables of schema.sql",
        ),
    ];
    for (text, expected) in cases {
        has_error(single(Kind::Live, text), expected);
    }
    let key = r#"T() -> R { key: id } = "SELECT id FROM tasks""#;
    has_error(
        single(Kind::Single, key),
        "query! runs only once, so it has no `key:`",
    );
    let window = r#"T() from Other(id: u64) -> R { key: id, order: id, window: id }
                    = "SELECT id FROM Other""#;
    has_error(single(Kind::View, window), "so it needs no `window:`");
    let sorted = r#"T() from Other(id: u64) -> R { key: id } = "SELECT id FROM Other ORDER BY id""#;
    has_error(single(Kind::View, sorted), "is not allowed in local_view!");
    let from = r#"T() from Other(id: ListId) -> R { key: id } = "SELECT id FROM Other""#;
    has_error(single(Kind::View, from), "this type is not known here");
    has_error(block("fn a() {}"), "queries! can only contain live_query!");
    let twice = "#![schema = \"a.sql\"] #![schema = \"b.sql\"]";
    has_error(expand(syn::parse_str(twice)), "only one #![schema");
}

#[test]
fn an_error_shows_its_line() {
    let text = "T() -> R { key: id }\n = \"SELECT id,\\n\\t 'ä' || titel AS t FROM tasks\"";
    has_error(
        single(Kind::Live, text),
        "line 2, column 10: unknown column 'titel'. 'tasks' has: space, id, list, title, done, \
         due, votes, pos\n\n    \t 'ä' || titel AS t FROM tasks\n    \t        ^",
    );
}

#[test]
fn each_mistake_in_a_block_is_reported_once() {
    let errors = block(
        r#"live_query! { A() -> ARow { key: (space, id) } = "SELECT space, idd FROM tasks" }
           local_view! { B() -> BRow { key: id } = "SELECT id FROM A" }
           live_query! { Tasks() -> CRow { key: id } = "SELECT id FROM tasks" }
           local_view! { D() -> DRow { key: id } = "SELECT id FROM Tasks" }
           live_query! { E() -> ERow { key: (space, id) } = "SELECT space, id FROM tasks" }
           local_view! { F() -> ERow { key: (space, id) } = "SELECT space, id FROM E" }"#,
    )
    .unwrap_err();
    let expected = [
        "line 1, column 15: unknown column 'idd'",
        "it reads 'a', which has an error itself",
        "several rows can have the same `key: (id)`",
        "it reads 'tasks', which has an error itself",
        "there are two types with the name `ERow`",
    ];
    assert_eq!(errors.len(), expected.len(), "{errors:?}");
    for (err, expected) in errors.iter().zip(expected) {
        assert!(err.starts_with(expected), "{err}");
    }
}

/// A list usually has the name of its table.
#[test]
fn a_view_means_the_query_and_not_the_table_with_the_same_name() {
    let tasks = r#"live_query! {
        Tasks(space: u64) -> TaskRow { key: id } = "SELECT id FROM tasks WHERE space = $space"
    }"#;
    let view = |sql: &str| {
        block(&format!(
            "{tasks} local_view! {{ V() -> VRow {{ key: id }} = \"{sql}\" }}"
        ))
    };
    view("SELECT id FROM Tasks").unwrap();
    has_error(view("SELECT id, title FROM Tasks"), "'tasks' has: id");
    // The other way around, a live query always means the table.
    let more = r#"live_query! {
        Names() -> NameRow { key: (space, id) } = "SELECT space, id, title FROM tasks"
    }"#;
    block(&format!("{tasks} {more}")).unwrap();
}

#[test]
fn tables_that_would_get_the_same_names_are_refused() {
    let types = |text: &str| {
        let schema = AppSchema::parse(text).unwrap();
        let types = schema::all_types(&schema, "schema.sql", Span::call_site());
        types.map(|tokens| {
            syn::parse2::<syn::File>(tokens).unwrap();
        })
    };
    let table = |name: &str, columns: &str| {
        format!("CREATE TABLE {name} ({columns}, PRIMARY KEY (id)) WITH (sync = 'none');")
    };
    let id = "id BIGINT NOT NULL";
    // Also a table with nothing but a key.
    types(&(table("tasks", id) + &table("task_lists", id))).unwrap();
    types("").unwrap();
    let cases = [
        (
            table("task", id) + &table("tasks", id),
            "the table 'tasks' and the table 'task' would both get the type `TaskId`",
        ),
        (
            table("\"a b\"", id),
            "Rust cannot have the name of the table 'a b'",
        ),
        (
            table("tasks", "id BIGINT NOT NULL, \"a-b\" INT"),
            "Rust cannot have the name of the column 'a-b' in 'tasks'",
        ),
    ];
    for (text, expected) in cases {
        let err = types(&text).unwrap_err().to_string();
        assert!(err.starts_with(expected), "{err}");
    }
}

/// The code for a command with these parameters after `tx`.
fn act(options: &str, parameters: &str, body: &str) -> Result<String, Vec<String>> {
    let options = format!("schema = \"../frt-app/tests/schema.sql\", {options}");
    let function = format!("fn act(tx: &mut Stage, {parameters}) -> Result {{ {body} }}");
    let expanded = syn::parse_str::<command::Options>(&options)
        .and_then(|options| command::expand(&options, syn::parse_str(&function)?));
    let tokens = expanded.map_err(|errors| {
        let errors = errors.into_iter().map(|err| err.to_string());
        errors.collect::<Vec<_>>()
    })?;
    syn::parse2::<syn::File>(tokens.clone()).unwrap();
    Ok(tokens.to_string())
}

#[test]
fn a_command_knows_its_options_and_statements() {
    let sql = r#"tx.sql("DELETE FROM tasks WHERE id = $id.id OR list = $id.id AND votes = $n")"#;
    let code = act(
        "retry, done_when = Agreed",
        "id: TaskId, n: i64, x: Other",
        sql,
    )
    .unwrap();
    for part in [
        "pub struct Act",
        "name : \"act\"",
        "DoneWhen :: Agreed",
        "retry : true",
        "id = $1 OR list = $1 AND votes = $2",
        "id . id",
    ] {
        let part = part.replace("pub struct Act", "struct Act");
        assert!(code.contains(&part), "{part} is not in {code}");
    }
    let code = act("", "", "Ok(())").unwrap();
    assert!(code.contains("retry : false") && code.contains("DoneWhen :: Saved"));
    assert!(code.contains("statements : & []"));
    // Another object can have a function with this name.
    assert!(act("", "db: Db", "db.sql(\"nothing\")").is_ok());
    // Also in a block or an expression.
    let nested = r#"if a { for _ in 0..2 { tx.sql("DELETE FROM nothing")?; } } Ok(())"#;
    has_error(act("", "a: bool", nested), "there is no table 'nothing'");
}

#[test]
fn a_command_says_what_is_wrong() {
    let ok = "Ok(())";
    has_error(act("retry, retry", "", ok), "`retry` is there twice");
    has_error(act("again", "", ok), "there is no option `again`");
    has_error(act("", "(a, b): (u64, u64)", ok), "needs a name");
    let sql = |values: &str| format!("tx.sql(\"DELETE FROM tasks WHERE id = ?\", {values})");
    let typed = |values: &str| act("", "id: TaskId, n: Option<u64>, o: Other", &sql(values));
    for right in ["id.id", "(n)", "(n,)", "((n),)", "id.space as u64"] {
        assert!(typed(right).is_ok(), "{right}");
    }
    has_error(typed("5"), "a constant can be in the SQL itself");
    has_error(typed("o"), "this type is not known");
    has_error(typed("id.nothing"), "does not see which type");
    has_error(
        typed("(n, n)"),
        "it has 1 parameters (?), but there are 2 values",
    );
    has_error(typed("n, n"), "several values belong into parentheses");
    // Every statement is checked.
    let two = r#"tx.sql("DELETE FROM a")?; tx.sql("DELETE FROM b")"#;
    assert_eq!(act("", "", two).unwrap_err().len(), 2);
    let function = |text: &str| {
        let result = command::expand(&command::Options::default(), syn::parse_str(text).unwrap());
        result.unwrap_err().to_string()
    };
    for (text, expected) in [
        (
            "async fn a(tx: &mut Stage) -> Result { }",
            "cannot be async",
        ),
        (
            "fn a<T>(tx: &mut Stage, t: T) -> Result { }",
            "cannot be generic",
        ),
        ("fn a(tx: &mut Stage) { }", "must return"),
        ("fn a(tx: &Stage) -> Result { }", "must be `tx: &mut Stage`"),
        ("fn a(&mut self) -> Result { }", "without `self`"),
        (
            "fn _1(tx: &mut Stage) -> Result { }",
            "needs a name with a letter",
        ),
    ] {
        let error = function(text);
        assert!(error.contains(expected), "{text}: {error}");
    }
}
