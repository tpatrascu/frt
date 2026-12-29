use fdb_query::types::DataType;

use super::Translated;
use crate::params::Param;
use crate::test_schema::{ID, INT, TEXT, key, schema, value};

fn error_of(sql: &str, declared: &[Param]) -> String {
    Translated::new(sql, declared).unwrap_err().to_string()
}

#[test]
fn names_become_numbers_in_the_order_of_the_text() {
    let sql = "SELECT id, title FROM tasks\n WHERE id = $list.id AND title ILIKE '%'||$text||'%'\n \
               AND space = $list.space AND list = $list.id -- $list\n";
    let query = Translated::new(sql, &[key("list"), value("text", TEXT)]).unwrap();
    assert_eq!(
        query.sql,
        "SELECT id, title FROM tasks\n WHERE id = $1 AND title ILIKE '%'||$2||'%'\n \
         AND space = $3 AND list = $1 -- $list\n"
    );
    let params: Vec<_> = query.params.iter().map(ToString::to_string).collect();
    assert_eq!(params, ["$list.id", "$text", "$list.space"]);
    assert_eq!(query.types(), [ID, TEXT, ID]);
    let bound = query.bind(&schema().local_tables()).unwrap();
    assert_eq!(bound.inputs().collect::<Vec<_>>(), ["tasks"]);
    assert_eq!(bound.columns()[1].name, "title");
}

#[test]
fn text_and_comments_stay_as_they_are() {
    let sql = "SELECT 'cost is $10', 'it''s $n ?', E'a\\'$n', $$ $n $$, $x$ $n $y$ $x$, \
               \"$n\", a$n /* $n /* $n */ $n */ FROM ü -- $n ?\n WHERE ä = $n";
    let query = Translated::new(sql, &[value("n", INT)]).unwrap();
    let expected = format!("{}$1", sql.strip_suffix("$n").unwrap());
    assert_eq!(query.sql, expected);

    let sql = "SELECT '?', \"?\", $$?$$ /* ? */ -- ?";
    assert_eq!(Translated::from_question_marks(sql, &[]).unwrap().sql, sql);
}

#[test]
fn many_parameters_keep_their_numbers() {
    let declared: Vec<_> = (0..12).map(|no| value(&format!("p{no}"), INT)).collect();
    let names: Vec<_> = (0..12).map(|no| format!("$p{no}")).collect();
    let query = Translated::new(&names.join(" + "), &declared).unwrap();
    assert!(query.sql.ends_with("$10 + $11 + $12"), "{}", query.sql);
}

#[test]
fn wrong_parameters_are_refused() {
    let list = [key("list")];
    let cases = [
        (
            "SELECT $text",
            "line 1, column 8: there is no parameter $text, only $list",
        ),
        (
            "SELECT\n  $List.id",
            "line 2, column 3: there is no parameter $List",
        ),
        (
            "SELECT $list.name",
            "$list has no field 'name', only $list.space, $list.id",
        ),
        (
            "SELECT $list",
            "$list has several values. Use one of $list.space, $list.id",
        ),
        ("SELECT $list .id", "$list has several values"),
        ("SELECT $1", "there is no parameter $1, only $list"),
        (
            "SELECT $list.id = ?",
            "column 19: a parameter needs a name, such as $name",
        ),
        ("SELECT 1", "the parameter $list is not used"),
        ("SELECT '$list.id'", "the parameter $list is not used"),
        ("SELECT 'a", "line 1, column 8: Unterminated"),
    ];
    for (sql, reason) in cases {
        let err = error_of(sql, &list);
        assert!(err.contains(reason), "{sql}: {err}");
    }
    let err = error_of("SELECT $text.id", &[value("text", TEXT)]);
    assert!(
        err.contains("$text is a VARCHAR and has no field 'id'"),
        "{err}"
    );
    let err = error_of("SELECT $a", &[value("a", INT), value("a", TEXT)]);
    assert_eq!(err, "the parameter $a is there twice");
    let err = error_of("SELECT $a", &[]);
    assert!(err.contains("because none is declared"), "{err}");
    let array = DataType::list_of(INT).unwrap();
    let err = error_of("SELECT $a", &[value("a", array)]);
    assert!(err.contains("$a is an array"), "{err}");
}

#[test]
fn types_of_parameters_are_checked() {
    let bind = |sql: &str, ty| {
        let query = Translated::new(sql, &[value("p", ty)]).unwrap();
        let bound = query.bind(&schema().local_tables());
        bound
            .map(|_| ())
            .map_err(|err| crate::Error::from(err).text)
    };
    let sql = "SELECT id FROM tasks WHERE title = $p";
    assert_eq!(bind(sql, TEXT), Ok(()));
    let err = bind(sql, INT).unwrap_err();
    assert_eq!(err, "cannot compare VARCHAR and INT64");
    let err = bind("SELECT id FROM task WHERE id = $p", ID).unwrap_err();
    assert_eq!(err, "there is no table 'task'");
    let err = bind("SELECT ip FROM tasks WHERE id = $p", ID).unwrap_err();
    assert_eq!(err, "unknown column 'ip'");
}

#[test]
fn question_marks_get_numbers() {
    let sql = "UPDATE tasks SET title = 'a?' ||?||?, votes = ?-1 WHERE id = ?";
    let types = [TEXT, TEXT, INT, ID];
    let statement = Translated::from_question_marks(sql, &types).unwrap();
    let expected = "UPDATE tasks SET title = 'a?' ||$1||$2, votes = $3-1 WHERE id = $4";
    assert_eq!(statement.sql, expected);
    assert_eq!(statement.types(), types);
    let error = |sql, types: &[_]| {
        let refused = Translated::from_question_marks(sql, types);
        refused.unwrap_err().to_string()
    };
    assert_eq!(
        error("? ?", &[INT]),
        "it has 2 parameters (?), but there are 1 values"
    );
    assert_eq!(
        error("?", &[INT, INT]),
        "it has 1 parameters (?), but there are 2 values"
    );
    let err = error("? $id", &[INT]);
    assert!(
        err.starts_with("line 1, column 3: use either names, such as $id"),
        "{err}"
    );
}

#[test]
fn positions_are_those_of_the_developer() {
    // The parser sees `$1`, which is shorter than the name.
    let sql = "SELECT id FROM tasks\nWHERE space = $list.space AND id = $list.id GROUP id";
    let query = Translated::new(sql, &[key("list")]).unwrap();
    let err = crate::split::split(&query, &[]).unwrap_err();
    let place = sql.lines().nth(1).unwrap().find("GROUP").unwrap() as u64 + 1;
    assert!(err.text.starts_with("Expected"), "{err}");
    assert_eq!(err.at, Some((2, place)), "{err}");
}

#[test]
fn types_preserve_the_original_positions_and_sql_spelling() {
    let sql = "SELECT 'é $1', $2, /* $3 */ $1,\r\n$2 -- $4";
    let typed = super::typed_sql(sql, &[DataType::Int32, DataType::VarChar]).unwrap();
    assert_eq!(
        typed,
        "SELECT 'é $1', CAST($2 AS VARCHAR), /* $3 */ CAST($1 AS INT32),\r\nCAST($2 AS VARCHAR) -- $4"
    );
    assert!(super::typed_sql("SELECT $0", &[DataType::Int32]).is_err());
    assert!(super::typed_sql("SELECT $2", &[DataType::Int32]).is_err());
}

#[test]
fn the_text_for_the_program_has_no_comments() {
    let plain = |sql: &str| Translated::with_some_of(sql, &[]).unwrap().text();
    let sql =
        "\n  -- first\n  SELECT '-- no', /* two\nlines */ \"/* no */\"\n-- live 0:\nFROM t -- last";
    let expected = "SELECT '-- no',   \"/* no */\"\n \nFROM t";
    assert_eq!(plain(sql), expected);
    assert_eq!(plain(expected), expected);
    assert_eq!(plain("SELECT 1/**/+/*ä*/2 --"), "SELECT 1 + 2");
}
