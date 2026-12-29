//! The needs of an app are exactly what its program can do.
//!
//! Each variant has a table of its own, and all of them are in one program. So this compiles a few
//! programs instead of a hundred.

mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use common::{TempDir, cargo, run};
use frt_app_schema::{AppSchema, TableNeeds, needs, schema_id};
use frt_items::{Program, Sql};
use frt_package::items::read_items;

/// Something that an app does with a table `t`, and the rights for it. Written by hand.
struct Part {
    place: Place,
    code: &'static str,
    uses: &'static [&'static str],
}

#[derive(PartialEq)]
enum Place {
    /// In a command.
    Code,
    /// A column of the live query.
    Column,
    /// A condition of the live query.
    Live,
    /// A condition of the other query.
    Single,
}

const fn part(place: Place, code: &'static str, uses: &'static [&'static str]) -> Part {
    Part { place, code, uses }
}

use Place::*;

const PARTS: [Part; 25] = [
    part(Code, "read(tx.t().get(id)?.a());", &["read a"]),
    part(Code, "read(tx.t().get(id)?.b());", &["read b"]),
    part(Code, "read(tx.t().get(id)?.c());", &["read c"]),
    part(Code, "read(tx.t().get(id)?.d());", &["read d"]),
    part(Code, "read(tx.t().get(id)?.e());", &["read e"]),
    part(Code, "tx.t().update(id, |t| t.b(None))?;", &["update b"]),
    part(Code, "tx.t().update(id, |t| t.c(4))?;", &["update c"]),
    part(Code, "tx.t().update(id, |t| t.d(None))?;", &["update d"]),
    part(Code, "tx.t().update(id, |t| t.e(None))?;", &["update e"]),
    part(
        Code,
        "tx.t().insert(NewT::new(1, 2, \"a\"))?;",
        &["insert space", "insert id", "insert a"],
    ),
    part(
        Code,
        "tx.t().insert(NewT::new(1, 2, \"a\").b(None))?;",
        &["insert space", "insert id", "insert a", "insert b"],
    ),
    part(
        Code,
        "tx.t().insert(NewT::new(1, 2, \"a\").c(1))?;",
        &["insert space", "insert id", "insert a", "insert c"],
    ),
    part(
        Code,
        "tx.t().insert(NewT::new(1, 2, \"a\").d(None))?;",
        &["insert space", "insert id", "insert a", "insert d"],
    ),
    part(
        Code,
        "tx.t().insert(NewT::new(1, 2, \"a\").e(None))?;",
        &["insert space", "insert id", "insert a", "insert e"],
    ),
    part(Code, "tx.t().delete(id)?;", &["delete"]),
    part(Code, "tx.t().add(id, |t| t.b(), 1)?;", &["update b"]),
    part(Code, "tx.t().add(id, |t| t.c(), 1)?;", &["update c"]),
    part(
        Code,
        "tx.sql(\"UPDATE t SET d = 'x' WHERE id = 1 AND a > 'y'\")?;",
        &["update d", "read a"],
    ),
    part(
        Code,
        "tx.sql(\"DELETE FROM t WHERE e\")?;",
        &["delete", "read e"],
    ),
    part(
        Code,
        "tx.sql(\"INSERT INTO t (space, id, a, d) SELECT space, id + 1, 'x', 'y' FROM t WHERE c > 1\")?;",
        &[
            "insert space",
            "insert id",
            "insert a",
            "insert d",
            "read c",
        ],
    ),
    part(Column, ", a", &["read a"]),
    part(Column, ", d AS other", &["read d"]),
    part(Live, " AND e", &["read e"]),
    part(
        Live,
        " AND EXISTS (SELECT 1 FROM t AS x WHERE x.b = t.id)",
        &["read b"],
    ),
    part(Single, " AND d IS NULL", &["read d"]),
];

/// An app with a few parts, and one that already does more.
const BASES: [&[usize]; 2] = [&[1, 6, 9, 20], &[2, 8, 14, 15, 17, 21, 23]];

/// The two bases, and for each of them 25 variants with one part more or less.
fn variants() -> Vec<BTreeSet<usize>> {
    let mut variants = Vec::new();
    for base in BASES {
        let base: BTreeSet<_> = base.iter().copied().collect();
        variants.push(base.clone());
        for part in 0..PARTS.len() {
            let mut variant = base.clone();
            if !variant.remove(&part) {
                variant.insert(part);
            }
            variants.push(variant);
        }
    }
    variants
}

const COLUMNS: [&str; 7] = ["space", "id", "a", "b", "c", "d", "e"];

/// The rights by hand: whoever changes a column can read it, and every row has its key.
fn expected(variant: &BTreeSet<usize>) -> TableNeeds {
    let uses: BTreeSet<_> = variant
        .iter()
        .flat_map(|&no| PARTS[no].uses)
        .copied()
        .collect();
    let columns = |right: &str| -> Vec<String> {
        let columns = COLUMNS.iter();
        let columns = columns.filter(|column| uses.contains(&*format!("{right} {column}")));
        columns.map(ToString::to_string).collect()
    };
    let (read, insert, update) = (columns("read"), columns("insert"), columns("update"));
    let is_read = |column: &&str| {
        ["space", "id"].contains(column)
            || [&read, &insert, &update]
                .iter()
                .any(|list| list.iter().any(|name| name == column))
    };
    TableNeeds {
        read: COLUMNS
            .iter()
            .filter(|name| is_read(name))
            .map(ToString::to_string)
            .collect(),
        insert,
        update,
        delete: uses.contains("delete"),
    }
}

/// Replace the table `t` everywhere, also in the names of types.
fn of_table(code: &str, no: usize) -> String {
    code.replace("tx.t()", &format!("tx.t{no}()"))
        .replace("NewT:", &format!("NewT{no}:"))
        .replace("INTO t ", &format!("INTO t{no} "))
        .replace("FROM t ", &format!("FROM t{no} "))
        .replace("UPDATE t ", &format!("UPDATE t{no} "))
        .replace("= t.id", &format!("= t{no}.id"))
}

fn write(path: PathBuf, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

/// The queries and commands that nobody can reach are in the program and in its library.
const REST: &str = r#"
#![forbid(unsafe_code)]

use std::hint::black_box;

use frt::{Action, Command, Numbers, Query, Stage, command};
use schema::*;

#[allow(clippy::all)]
mod schema {
    frt::schema!("schema.sql");
}

fn read<T>(value: T) {
    black_box(value);
}

frt::queries! {
    live_query! { SameA(x: i64) -> SameARow { key: (space, id) } = "SELECT space, id FROM others WHERE b = $x" }
    live_query! { SameB(x: i32) -> SameBRow { key: (space, id) } = "SELECT space, id FROM others WHERE b = $x" }
    live_query! { Unused() -> UnusedRow { key: (space, id) } = "SELECT space, id, a FROM others" }
}

#[command]
fn checked(tx: &mut Stage, id: OtherId) -> frt::Result {
    tx.expect_unchanged(&id)?;
    tx.others().update(id, |t| t.b(None))
}

#[command]
fn not_used(tx: &mut Stage, id: OtherId) -> frt::Result {
    read(tx.others().get(id)?.a());
    tx.sql("DELETE FROM others")
}

pub fn not_called(tx: &mut Stage, id: OtherId) -> frt::Result {
    tx.others().delete(id)
}

/// Whoever starts it with an argument gets all numbers as the program knows them.
fn main() {
    let numbers = Numbers::of_program(SCHEMA.id);
    let all = numbers.all();
    for (kind, list) in [("query", &all.queries), ("live", &all.live), ("statement", &all.statements)] {
        for (no, sql) in list.iter().enumerate() {
            println!("{kind} {no}: {sql:?}");
        }
    }
    for (query, info) in [("A", SameA::INFO), ("B", SameB::INFO)] {
        println!("{query} {:?}", numbers.live(&info).unwrap());
    }
    // The compiler cannot know that this never happens.
    if std::env::args().count() > 100 {
        used();
    }
}
"#;

const LIBRARY: &str = r#"
frt::queries! {
    #![schema = "../schema.sql"]
    live_query! { OfLibrary() -> OfLibraryRow { key: (space, id) } = "SELECT space, id, c FROM others" }
    live_query! { UnusedOfLibrary() -> UnusedOfLibraryRow { key: (space, id) } = "SELECT space, id, d FROM others" }
}
"#;

fn write_app(folder: &Path) {
    let repository = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let repository = repository.canonicalize().unwrap();
    let frt = format!(
        "frt = {{ path = {:?}, default-features = false }}",
        repository.join("crates/frt")
    );
    let profile = "[profile.frt-package]\ninherits = \"release\"\nlto = \"fat\"\ncodegen-units = 1\nstrip = true\n\
                   # Only so that the test ends sooner.\nopt-level = 1\n";
    let manifest = |name: &str, more: &str| {
        format!("[package]\nname = \"{name}\"\nedition = \"2024\"\n\n[dependencies]\n{frt}\n{more}")
    };
    let more = format!("library = {{ path = \"library\" }}\n\n[workspace]\n\n{profile}");
    write(folder.join("Cargo.toml"), &manifest("variants", &more));
    write(folder.join("library/Cargo.toml"), &manifest("library", ""));
    write(folder.join("library/src/lib.rs"), LIBRARY);
    let lock = std::fs::read_to_string(repository.join("Cargo.lock")).unwrap();
    write(folder.join("Cargo.lock"), &lock);

    let columns = "(space BIGINT UNSIGNED, id BIGINT UNSIGNED, a VARCHAR(20) NOT NULL, b BIGINT, \
                   c BIGINT NOT NULL DEFAULT 0, d VARCHAR(20), e BOOLEAN, PRIMARY KEY (space, id));\n";
    let mut schema = format!("CREATE TABLE others {columns}");
    let (mut code, mut used) = (REST.to_owned(), String::new());
    for (no, variant) in variants().iter().enumerate() {
        _ = write!(schema, "CREATE TABLE t{no} {columns}");
        let of = |place: Place| {
            let parts = variant.iter().map(|&no| &PARTS[no]);
            let parts = parts.filter(|part| part.place == place);
            parts
                .map(|part| of_table(part.code, no))
                .collect::<String>()
        };
        _ = write!(
            code,
            "frt::queries! {{
                live_query! {{ Live{no}(space: u64) -> LiveRow{no} {{ key: id }}
                    = \"SELECT id{} FROM t{no} WHERE space = $space{}\" }}
                query! {{ Single{no}(space: u64) -> SingleRow{no}
                    = \"SELECT count(*) AS n FROM t{no} WHERE space = $space{}\" }}
            }}
            #[command]
            #[allow(unused_variables)]
            fn change{no}(tx: &mut Stage, id: T{no}Id) -> frt::Result {{ {} Ok(()) }}
            ",
            of(Column),
            of(Live),
            of(Single),
            of(Code),
        );
        _ = write!(
            used,
            "read(Live{no} {{ space: 1 }}.values()); read(Single{no} {{ space: 1 }}.values());
             read(Action::from(Change{no} {{ id: T{no}Id {{ space: 1, id: 1 }} }}));"
        );
    }
    _ = write!(
        code,
        "fn used() {{
            read(SameA {{ x: 1 }}.values()); read(SameB {{ x: 1 }}.values());
            read(library::OfLibrary {{}}.values());
            read(Action::from(Checked {{ id: OtherId {{ space: 1, id: 1 }} }}));
            {used}
        }}"
    );
    write(folder.join("schema.sql"), &schema);
    write(folder.join("src/main.rs"), &code);
}

fn build(folder: &Path, profile: &str) -> PathBuf {
    let arguments = ["build", "--offline", "--quiet", "--profile", profile];
    run(&mut cargo(folder), &arguments, "").success();
    let name = if profile == "dev" { "debug" } else { profile };
    // The next build writes to the same place.
    let program = folder.join(format!("{profile}-program"));
    std::fs::copy(common::target().join(name).join("variants"), &program).unwrap();
    program
}

#[test]
fn needs_and_numbers_are_exactly_those_of_the_program() {
    let folder = TempDir::new();
    let app = folder.0.join("one");
    write_app(&app);
    let path = build(&app, "frt-package");
    let program = read_items(&std::fs::read(&path).unwrap()).unwrap();
    assert!(program.has_library && !program.has_unused);
    let text = std::fs::read_to_string(app.join("schema.sql")).unwrap();
    // The library has another path to the same file.
    let [(id, database)] = &program.databases.iter().collect::<Vec<_>>()[..] else {
        panic!("{:?}", program.databases.keys());
    };
    assert_eq!(**id, schema_id(&text));
    let schema = AppSchema::parse(&text).unwrap();
    let found = needs(&schema, database, &program.commands).unwrap();

    let variants = variants();
    assert_eq!(variants.len(), 2 + 50);
    let mut wrong = String::new();
    for (no, variant) in variants.iter().enumerate() {
        let (found, expected) = (&found.tables[&format!("t{no}")], expected(variant));
        if *found != expected {
            _ = writeln!(wrong, "{no} {variant:?}\n  {found:?}\n  {expected:?}");
        }
    }
    assert!(wrong.is_empty(), "{wrong}");
    // What nobody can reach is not here: neither `a` and `d`, nor the right to delete.
    let others = &found.tables["others"];
    assert_eq!(others.read, ["space", "id", "b", "c"]);
    assert_eq!(others.update, ["b"]);
    assert!(others.insert.is_empty() && !others.delete);

    let numbered = database.numbered();
    let has = |list: &[Sql], text: &str| list.iter().filter(|sql| sql.text == text).count();
    // The same text with two types.
    assert_eq!(numbered.live.len(), variants.len() + 3);
    let same = "SELECT space, id FROM others WHERE b = $1";
    assert_eq!(has(&numbered.live, same), 2);
    assert_eq!(has(&numbered.live, "SELECT space, id, c FROM others"), 1);
    // Of a row, only the key and the columns that are read.
    let lookup = |columns: &str, table: &str| {
        format!("SELECT {columns} FROM \"{table}\" WHERE \"space\" = $1 AND \"id\" = $2")
    };
    let of_base = lookup("\"space\", \"id\", \"b\"", "t0");
    assert_eq!(has(&numbered.queries, &of_base), 1);
    let checked = lookup("\"space\", \"id\"", "others");
    assert_eq!(has(&numbered.queries, &checked), 1);

    // The program knows the same numbers.
    let own = run(&mut std::process::Command::new(&path), &[""; 0], "")
        .success()
        .out;
    let mut expected = String::new();
    let lists = [
        ("query", &numbered.queries),
        ("live", &numbered.live),
        ("statement", &numbered.statements),
    ];
    for (kind, list) in lists {
        for (no, sql) in list.iter().enumerate() {
            _ = writeln!(expected, "{kind} {no}: {sql:?}");
        }
    }
    let first = numbered
        .live
        .iter()
        .position(|sql| sql.text == same)
        .unwrap();
    // The order of the types decides, and i32 comes before i64.
    _ = writeln!(expected, "A {}\nB {first}", first + 1);
    assert_eq!(own, expected);

    // In another folder, everything is the same.
    let other = folder.0.join("a/longer/path/two");
    write_app(&other);
    let again = std::fs::read(build(&other, "frt-package")).unwrap();
    assert_same(&read_items(&again).unwrap(), &program);

    // Without the profile, `frt build` would notice it.
    let debug = std::fs::read(build(&app, "dev")).unwrap();
    assert!(read_items(&debug).unwrap().has_unused);
}

#[track_caller]
fn assert_same(found: &Program, expected: &Program) {
    let numbers = |program: &Program| -> BTreeMap<_, _> {
        let databases = program.databases.iter();
        databases
            .map(|(id, database)| (id.clone(), database.numbered()))
            .collect()
    };
    assert_eq!(numbers(found), numbers(expected));
    assert!(found == expected);
}
