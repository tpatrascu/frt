//! Random projects for `frt build`. Whoever writes the tables, queries and commands of an app here
//! also writes down which rights they need. The package must name exactly these.
//!
//! Each project has to be compiled, so only a few of them are part of the normal tests:
//!
//! ```text
//! cargo test -p frt-cli --test random -- --ignored
//! ```

mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use common::{TempDir, frt_build, kept, package, run, write_small_app};
use frt_package::parse_manifest;

struct Random(u64);

impl Random {
    fn new(seed: u64) -> Self {
        // Neighbouring seeds must not begin with the same choices.
        let mut random = Self(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
        (0..8).for_each(|_| _ = random.below(2));
        random
    }

    fn below(&mut self, end: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        ((self.0 >> 11) % end as u64) as usize
    }

    fn percent(&mut self, percent: usize) -> bool {
        self.below(100) < percent
    }

    fn one<'a, T>(&mut self, all: &'a [T]) -> &'a T {
        &all[self.below(all.len())]
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Type {
    Big,
    Unsigned,
    Small,
    Bool,
    Text,
    Float,
}

impl Type {
    const ALL: [Self; 6] = [
        Self::Big,
        Self::Unsigned,
        Self::Small,
        Self::Bool,
        Self::Text,
        Self::Float,
    ];

    fn sql(self) -> &'static str {
        match self {
            Self::Big => "BIGINT",
            Self::Unsigned => "BIGINT UNSIGNED",
            Self::Small => "INTEGER",
            Self::Bool => "BOOLEAN",
            Self::Text => "VARCHAR(50)",
            Self::Float => "DOUBLE",
        }
    }

    /// A value, in SQL and in Rust.
    fn value(self) -> (&'static str, &'static str) {
        match self {
            Self::Big | Self::Unsigned | Self::Small => ("3", "3"),
            Self::Bool => ("TRUE", "true"),
            Self::Text => ("'x'", "\"x\""),
            Self::Float => ("1.5", "1.5"),
        }
    }
}

struct Column {
    name: &'static str,
    ty: Type,
    is_nullable: bool,
    has_default: bool,
}

struct Table {
    name: &'static str,
    row: &'static str,
    /// Without `space` and `id`.
    columns: Vec<Column>,
}

impl Table {
    /// Some columns, also none.
    fn some(&self, random: &mut Random, percent: usize) -> Vec<&Column> {
        let columns = self.columns.iter();
        columns.filter(|_| random.percent(percent)).collect()
    }
}

/// The same names are in several tables, so that a wrong one would be noticed.
const NAMES: [&str; 9] = [
    "title", "done", "owner", "points", "list", "note", "due", "tasks", "name",
];
const TABLES: [(&str, &str); 4] = [
    ("tasks", "Task"),
    ("lists", "List"),
    ("notes", "Note"),
    ("people_seen", "PeopleSeen"),
];

/// Table, right and column. A table without any has an entry of its own.
type Uses = BTreeSet<(&'static str, &'static str, &'static str)>;

/// A query or a command.
#[derive(Default)]
struct Part {
    code: String,
    uses: Uses,
    /// The text of a `live_query!`, with `$1`, and its types.
    live: Option<(String, String)>,
    single: Option<String>,
    /// How the app reaches it.
    call: String,
}

impl Part {
    fn uses(&mut self, table: &Table, right: &'static str, column: &'static str) {
        self.uses.insert((table.name, right, column));
    }

    /// A condition with one column.
    fn condition(&mut self, random: &mut Random, prefix: &str, table: &Table) -> String {
        let column = random.one(&table.columns);
        self.uses(table, "read", column.name);
        let name = format!("{prefix}{}", column.name);
        let (value, _) = column.ty.value();
        match (random.below(4), column.ty) {
            (0, _) if column.is_nullable => format!("{name} IS NULL"),
            (1, _) => format!("coalesce({name}, {value}) = {value}"),
            (_, Type::Bool) if random.percent(50) => format!("NOT {name}"),
            (_, Type::Bool) => name,
            _ => format!("{name} > {value}"),
        }
    }
}

struct Project {
    seed: u64,
    schema: String,
    source: String,
    /// What each table must have, as in the manifest.
    needs: BTreeSet<String>,
    live: BTreeSet<(String, String)>,
    singles: BTreeSet<String>,
    /// Texts that must not be in the package.
    unused: BTreeSet<String>,
}

fn tables(random: &mut Random) -> Vec<Table> {
    let first = random.below(TABLES.len());
    let count = 2 + random.below(2);
    (0..count)
        .map(|no| {
            let (name, row) = TABLES[(first + no) % TABLES.len()];
            let from = random.below(NAMES.len());
            let columns = (0..2 + random.below(5)).map(|no| Column {
                name: NAMES[(from + no) % NAMES.len()],
                ty: *random.one(&Type::ALL),
                is_nullable: random.percent(50),
                has_default: random.percent(30),
            });
            let columns = columns.collect();
            Table { name, row, columns }
        })
        .collect()
}

fn schema(tables: &[Table]) -> String {
    let mut text = String::new();
    for table in tables {
        _ = write!(
            text,
            "CREATE TABLE {} (\n    space BIGINT UNSIGNED,\n    id BIGINT UNSIGNED,\n",
            table.name
        );
        for column in &table.columns {
            _ = write!(text, "    {} {}", column.name, column.ty.sql());
            if !column.is_nullable {
                text += " NOT NULL";
            }
            if column.has_default {
                _ = write!(text, " DEFAULT {}", column.ty.value().0);
            }
            text += ",\n";
        }
        text += "    PRIMARY KEY (space, id)\n);\n";
    }
    text
}

fn query(random: &mut Random, tables: &[Table], no: usize) -> Part {
    let mut part = Part::default();
    let is_live = random.percent(65);
    let at = random.below(tables.len());
    let table = &tables[at];
    let other = &tables[(at + 1) % tables.len()];
    let (name, second) = (table.name, other.name);
    for column in ["space", "id"] {
        // Every row has its key, so this changes nothing. It says that the table is there.
        part.uses(table, "read", column);
    }
    let mut columns = String::new();
    let mut key = "id";
    let mut text = match random.below(4) {
        0 => {
            // Only counted, and the name of the result can be that of a column.
            let named = random.one(&NAMES);
            columns = format!("count(*) AS {named}");
            if random.percent(50) {
                let column = random.one(&table.columns);
                part.uses(table, "read", column.name);
                _ = write!(columns, ", max({}) AS highest", column.name);
            }
            key = "()";
            format!("SELECT {columns} FROM {name} WHERE space = $space")
        }
        1 => {
            for (no, column) in other.some(random, 40).into_iter().enumerate() {
                part.uses(other, "read", column.name);
                _ = write!(columns, ", o.{} AS other{no}", column.name);
            }
            part.uses(other, "read", "id");
            format!(
                "SELECT t.id{columns} FROM {name} AS t JOIN {second} AS o \
                 ON o.space = t.space AND o.id = t.id WHERE t.space = $space"
            )
        }
        kind => {
            let shown = table.some(random, 40);
            let mut names: BTreeSet<_> = shown.iter().map(|column| column.name).collect();
            for column in shown {
                part.uses(table, "read", column.name);
                _ = write!(columns, ", {}", column.name);
                // It is called like another column, which is not used because of that.
                if random.percent(30)
                    && let Some(&named) = NAMES.iter().find(|name| !names.contains(*name))
                {
                    names.insert(named);
                    _ = write!(columns, " AS {named}");
                }
            }
            let mut text = format!("SELECT id{columns} FROM {name} WHERE space = $space");
            if kind == 3 {
                part.uses(other, "read", "id");
                let condition = part.condition(random, "x.", other);
                _ = write!(
                    text,
                    " AND EXISTS (SELECT 1 FROM {second} AS x \
                     WHERE x.space = {name}.space AND x.id = {name}.id AND {condition})"
                );
            }
            text
        }
    };
    // Columns that occur only in a condition.
    let prefix = if text.contains(" AS t ") { "t." } else { "" };
    for _ in 0..random.below(3) {
        let condition = part.condition(random, prefix, table);
        _ = write!(text, " AND {condition}");
    }
    let (mut params, mut values, mut types) = (
        "space: u64".to_owned(),
        "space: 1".to_owned(),
        "uint64".to_owned(),
    );
    if random.percent(30) {
        let is_number = |column: &&Column| column.ty == Type::Big;
        if let Some(column) = table.columns.iter().find(is_number) {
            part.uses(table, "read", column.name);
            _ = write!(text, " AND {prefix}{} < $most", column.name);
            params += ", most: i64";
            values += ", most: 1";
            types += ", int64";
        }
    }
    let numbered = |text: &str| text.replace("$space", "$1").replace("$most", "$2");
    if is_live {
        part.code = format!(
            "live_query! {{ Query{no}({params}) -> Row{no} {{ key: {key} }} = \"{text}\" }}"
        );
        part.live = Some((numbered(&text), types));
    } else {
        if key == "id" && random.percent(50) {
            let column = random.one(&table.columns);
            // A column of the result with this name comes before that of the table.
            if !text.contains(&format!(" AS {}", column.name)) {
                part.uses(table, "read", column.name);
            }
            _ = write!(text, " ORDER BY {prefix}{}", column.name);
        }
        part.code = format!("query! {{ Query{no}({params}) -> Row{no} = \"{text}\" }}");
        part.single = Some(numbered(&text));
    }
    part.code = format!("frt::queries! {{ {} }}\n", part.code);
    part.call = format!("black_box(Query{no} {{ {values} }}.values());");
    part
}

fn command(random: &mut Random, tables: &[Table], no: usize) -> Part {
    let mut part = Part::default();
    let at = random.below(tables.len());
    let table = &tables[at];
    let other = &tables[(at + 1) % tables.len()];
    let (name, row) = (table.name, table.row);
    let mut code = String::new();
    for _ in 0..1 + random.below(3) {
        let column = random.one(&table.columns);
        let value = |random: &mut Random, column: &Column| {
            let (_, value) = column.ty.value();
            match column.is_nullable {
                true if random.percent(50) => "None".to_owned(),
                true if column.ty == Type::Text => format!("Some({value}.into())"),
                true => format!("Some({value})"),
                false => value.to_owned(),
            }
        };
        match random.below(8) {
            0 | 1 => {
                part.uses(table, "read", column.name);
                _ = writeln!(
                    code,
                    "    black_box(tx.{name}().get(id)?.{}());",
                    column.name
                );
            }
            2 => {
                let (mut first, mut later) = (String::new(), String::new());
                for column in ["space", "id"] {
                    part.uses(table, "insert", column);
                }
                for column in &table.columns {
                    let is_needed = !column.is_nullable && !column.has_default;
                    if is_needed {
                        _ = write!(first, ", {}", column.ty.value().1);
                    } else if random.percent(50) {
                        _ = write!(later, ".{}({})", column.name, value(random, column));
                    } else {
                        continue;
                    }
                    part.uses(table, "insert", column.name);
                }
                _ = writeln!(
                    code,
                    "    tx.{name}().insert(New{row}::new(1, 2{first}){later})?;"
                );
            }
            3 | 4 => {
                let mut columns = table.some(random, 40);
                if columns.is_empty() {
                    columns.push(column);
                }
                let mut setters = String::new();
                for column in columns {
                    part.uses(table, "update", column.name);
                    _ = write!(setters, " t.{}({});", column.name, value(random, column));
                }
                let check = random.percent(30);
                if check {
                    _ = writeln!(code, "    tx.expect_unchanged(&id)?;");
                }
                _ = writeln!(code, "    tx.{name}().update(id, |t| {{{setters} }})?;");
            }
            5 => {
                part.uses(table, "delete", "");
                _ = writeln!(code, "    tx.{name}().delete(id)?;");
            }
            6 => {
                let mut condition = part.condition(random, "", table);
                if random.percent(40) {
                    part.uses(other, "read", "id");
                    let inner = part.condition(random, "", other);
                    _ = write!(
                        condition,
                        " AND id IN (SELECT id FROM {} WHERE {inner})",
                        other.name
                    );
                }
                if random.percent(50) {
                    part.uses(table, "delete", "");
                    _ = writeln!(
                        code,
                        "    tx.sql(\"DELETE FROM {name} WHERE {condition}\")?;"
                    );
                } else {
                    part.uses(table, "update", column.name);
                    let (value, _) = column.ty.value();
                    _ = writeln!(
                        code,
                        "    tx.sql(\"UPDATE {name} SET {} = {value} WHERE {condition}\")?;",
                        column.name
                    );
                }
            }
            _ if column.ty == Type::Big => {
                part.uses(table, "update", column.name);
                _ = writeln!(
                    code,
                    "    tx.{name}().add(id, |t| t.{}(), 1)?;",
                    column.name
                );
            }
            _ => _ = writeln!(code, "    ensure!(id.id > 0, \"it has a number\");"),
        }
        // Every row has its key. A command that only checks its values does not need the table.
        if code.contains(&format!("tx.{name}()")) || code.contains("tx.sql") {
            part.uses(table, "read", "id");
        }
    }
    // The macro knows `tx.sql` only directly in a command.
    let (body, helper) = match random.percent(45) && !code.contains("tx.sql") {
        // The command itself does nothing, but a function that it calls.
        true => (
            format!("    helper{no}(tx, id)?;\n"),
            format!(
                "fn helper{no}(tx: &mut Stage, id: {row}Id) -> frt::Result {{\n{code}    Ok(())\n}}\n"
            ),
        ),
        false => (code, String::new()),
    };
    part.code = format!(
        "{helper}#[command]\nfn change{no}(tx: &mut Stage, id: {row}Id) -> frt::Result {{\n{body}    Ok(())\n}}\n"
    );
    part.call =
        format!("black_box(Action::from(Change{no} {{ id: {row}Id {{ space: 1, id: 1 }} }}));");
    part
}

impl Project {
    fn new(seed: u64) -> Self {
        let random = &mut Random::new(seed);
        let tables = tables(random);
        let mut project = Self {
            seed,
            schema: schema(&tables),
            source: "#![allow(dead_code, unused_imports, unused_variables)]\n\
                     use std::hint::black_box;\n\n\
                     use frt::{Action, App, Query, Stage, command, ensure};\n\
                     use schema::*;\n\n\
                     mod schema {\n    frt::schema!(\"schema.sql\");\n}\n\n"
                .into(),
            needs: BTreeSet::new(),
            live: BTreeSet::new(),
            singles: BTreeSet::new(),
            unused: BTreeSet::new(),
        };
        let (mut uses, mut calls) = (Uses::new(), String::new());
        let (queries, commands) = (2 + random.below(4), 2 + random.below(4));
        for no in 0..queries + commands {
            let part = match no < queries {
                true => query(random, &tables, no),
                false => command(random, &tables, no),
            };
            project.source += &part.code;
            // Nobody can reach some of them. The first query makes sure that there is something.
            if no > 0 && random.percent(25) {
                let texts = part
                    .live
                    .map(|(text, _)| text)
                    .into_iter()
                    .chain(part.single);
                project.unused.extend(texts);
                continue;
            }
            _ = writeln!(calls, "    {}", part.call);
            uses.extend(part.uses);
            project.live.extend(part.live);
            project.singles.extend(part.single);
        }
        let used = |text: &String| {
            project.singles.contains(text) || project.live.iter().any(|(live, _)| live == text)
        };
        project.unused.retain(|text| !used(text));
        _ = write!(
            project.source,
            "\n#[frt::app]\nfn small(_: &mut App) {{\n{calls}}}\n"
        );
        // `expect_unchanged` needs an update, which is always right behind it.
        for table in &tables {
            project.needs.extend(needs_of(table, &uses));
        }
        project
    }

    /// Build it, and return what is wrong with the package.
    fn check(&self, config: &Path, app: &Path) -> Result<(), String> {
        for (name, text) in [("schema.sql", &self.schema), ("src/main.rs", &self.source)] {
            std::fs::write(app.join(name), text).unwrap();
        }
        let toml =
            "[app]\nname = \"Small\"\nversion = 1\n\n[database.tasks]\ndefines = \"schema.sql\"\n";
        std::fs::write(app.join("frt.toml"), toml).unwrap();
        _ = std::fs::remove_dir_all(app.join("target/frt"));
        _ = std::fs::remove_file(app.join("frt.lock"));
        let ran = run(&mut frt_build(config, app), &["build"], "");
        if !ran.ok {
            // The macros refuse the same as the installer. So whatever is refused only at the end is a
            // mistake in `frt build`, and must not have been signed by then.
            if app.join("target/frt").exists() {
                return Err(format!(
                    "it is refused, but there is a package:\n{}",
                    ran.err
                ));
            }
            return Err(format!("it is refused:\n{}\n{}", ran.out, ran.err));
        }
        let files = package(&app.join("target/frt/small-1.frt"));
        let text = |name: &str| String::from_utf8(files[name].clone()).unwrap();
        let manifest = parse_manifest(&text("manifest.toml")).unwrap();
        let needs = manifest.databases[0].needs.iter();
        let needs: BTreeSet<_> = needs.map(ToString::to_string).collect();
        if needs != self.needs {
            let expected = &self.needs;
            return Err(format!("needs {needs:#?}\ninstead of {expected:#?}"));
        }
        let queries = text("queries.sql");
        let mut live = String::new();
        for (no, (text, types)) in self.live.iter().enumerate() {
            _ = write!(live, "\n-- live {no}: {types}\n{text}\n");
        }
        // They are in one piece, and nothing else is among them.
        let count = queries.matches("\n-- live ").count();
        if !queries.contains(&live) || count != self.live.len() {
            return Err(format!("the live queries are not\n{live}\nin\n{queries}"));
        }
        for text in &self.singles {
            if !queries.contains(&format!("\n{text}\n")) {
                return Err(format!("this query is missing: {text}\n{queries}"));
            }
        }
        for text in &self.unused {
            if queries.contains(&format!("\n{text}\n")) {
                return Err(format!("nobody uses this query: {text}\n{queries}"));
            }
        }
        Ok(())
    }
}

/// The rules by hand: whoever changes a column can read it, and every row has its key.
fn needs_of(table: &Table, uses: &Uses) -> Vec<String> {
    let mut rights: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for (_, right, column) in uses.iter().filter(|(name, ..)| *name == table.name) {
        rights.entry(right).or_default().insert(column);
    }
    if rights.is_empty() {
        return Vec::new();
    }
    let has = |right: &str, column: &str| rights.get(right).is_some_and(|all| all.contains(column));
    let names = || {
        ["space", "id"]
            .into_iter()
            .chain(table.columns.iter().map(|c| c.name))
    };
    let mut needs = Vec::new();
    for right in ["read", "insert", "update"] {
        let fits = |name: &&str| match right {
            "read" => {
                ["space", "id"].contains(name)
                    || ["read", "insert", "update"]
                        .iter()
                        .any(|right| has(right, name))
            }
            _ => has(right, name),
        };
        let columns: Vec<_> = names().filter(fits).collect();
        if !columns.is_empty() {
            needs.push(format!("{right} {}({})", table.name, columns.join(", ")));
        }
    }
    if rights.contains_key("delete") {
        needs.push(format!("delete {}", table.name));
    }
    needs
}

/// Each worker has a folder of its own, where the libraries stay compiled.
fn check_all(seeds: std::ops::Range<u64>, workers: usize) {
    let next = AtomicU64::new(seeds.start);
    let failed: Vec<String> = std::thread::scope(|scope| {
        let threads: Vec<_> = (0..workers)
            .map(|no| {
                let (next, seeds) = (&next, &seeds);
                scope.spawn(move || {
                    // Another test program uses the first one too, but never at the same time.
                    let name = if no == 0 {
                        "broken".into()
                    } else {
                        format!("random{no}")
                    };
                    let (config, app) = (TempDir::new(), kept(&name));
                    write_small_app(&app);
                    let mut failed = Vec::new();
                    loop {
                        let seed = next.fetch_add(1, Ordering::Relaxed);
                        if !seeds.contains(&seed) {
                            return failed;
                        }
                        let project = Project::new(seed);
                        if let Err(err) = project.check(&config.0, &app) {
                            let Project {
                                seed,
                                schema,
                                source,
                                ..
                            } = &project;
                            failed.push(format!("project {seed}: {err}\n{schema}\n{source}"));
                        }
                    }
                })
            })
            .collect();
        threads
            .into_iter()
            .flat_map(|thread| thread.join().unwrap())
            .collect()
    });
    let count = failed.len();
    assert!(
        failed.is_empty(),
        "{count} failed\n{}",
        failed.join("\n=====\n")
    );
}

/// The projects themselves have to be interesting, which needs no compiler.
#[test]
fn random_projects_differ() {
    let projects: Vec<_> = (0..300).map(Project::new).collect();
    let count = |fits: &dyn Fn(&Project) -> bool| projects.iter().filter(|p| fits(p)).count();
    let schemas: BTreeSet<_> = projects.iter().map(|project| &project.schema).collect();
    assert_eq!(schemas.len(), 300);
    for (what, least) in [
        ("read ", 300),
        ("insert ", 60),
        ("update ", 120),
        ("delete ", 80),
    ] {
        let found = count(&|p| p.needs.iter().any(|need| need.starts_with(what)));
        assert!(found >= least, "{what} {found}");
    }
    for (what, least) in [
        ("EXISTS", 60),
        ("JOIN", 60),
        ("count(*)", 100),
        ("ORDER BY", 50),
        ("helper", 100),
        ("tx.sql", 80),
        ("expect_unchanged", 40),
        (".add(", 20),
        ("$most", 30),
    ] {
        let found = count(&|p| p.source.contains(what));
        assert!(found >= least, "{what} {found}");
    }
    let found = count(&|p| !p.unused.is_empty());
    assert!(found >= 100, "{found}");
}

#[test]
fn a_few_random_projects_need_exactly_what_they_use() {
    check_all(0..4, 1);
}

#[test]
#[ignore = "takes long"]
fn three_hundred_random_projects_need_exactly_what_they_use() {
    check_all(1_000..1_300, 4);
}
