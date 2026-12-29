//! 200 projects with one mistake each. Every error says where the mistake is, and there is no package.

mod common;

use std::collections::BTreeMap;
use std::path::PathBuf;

use common::{Ran, TempDir, frt_build, kept, run, write_small_app};

/// A folder with an app that is right.
struct Project {
    app: PathBuf,
    config: TempDir,
    files: BTreeMap<&'static str, String>,
}

impl Project {
    fn new() -> Self {
        let app = kept("broken");
        write_small_app(&app);
        let read = |name| (name, std::fs::read_to_string(app.join(name)));
        let names = ["frt.toml", "schema.sql", "src/main.rs"];
        let files = names.map(read).map(|(name, text)| (name, text.unwrap()));
        Self {
            files: files.into(),
            config: TempDir::new(),
            app,
        }
    }

    fn build(&self) -> Ran {
        run(&mut frt_build(&self.config.0, &self.app), &["build"], "")
    }

    /// Build with other contents of a file, and return the errors.
    fn broken(&self, file: &str, text: &str) -> Result<String, String> {
        let before = &self.files[file];
        assert_ne!(text, before);
        std::fs::write(self.app.join(file), text).unwrap();
        let ran = self.build();
        std::fs::write(self.app.join(file), before).unwrap();
        let packages = self.app.join("target/frt");
        if ran.ok || packages.exists() || self.app.join("frt.lock").exists() {
            _ = std::fs::remove_dir_all(packages);
            _ = std::fs::remove_file(self.app.join("frt.lock"));
            return Err("it is accepted".into());
        }
        Ok(ran.err)
    }

    /// Replace something that occurs once.
    fn replaced(&self, file: &str, from: &str, to: &str) -> (String, usize) {
        let before = &self.files[file];
        assert_eq!(before.matches(from).count(), 1, "{file}: {from}");
        let line = before[..before.find(from).unwrap()].matches('\n').count() + 1;
        (before.replace(from, to), line)
    }
}

/// Mistakes that can be in any line `key = value`.
fn in_any_entry(line: &str) -> [String; 9] {
    let (key, value) = line.split_once(" = ").unwrap();
    [
        format!("{key} {value}"),
        format!("{key} = "),
        format!("{key} = {value} {value}"),
        format!("{key} = 'x'"),
        format!("{key} = [{value}, 3"),
        format!("{key} = 1.5"),
        format!("{key} = \"never closed"),
        format!("{key} = {{ value = {value} }}"),
        format!("{key}.more = {value}"),
    ]
}

#[test]
fn every_mistake_has_a_place_and_no_package() {
    let project = Project::new();
    let (mut count, mut wrong) = (0, String::new());
    let mut check = |file: &str, text: &str, places: &[String], says: &str| {
        count += 1;
        let result = project.broken(file, text);
        let is_placed = |err: &String| places.iter().any(|place| err.contains(place));
        let is_right = |err: &String| is_placed(err) && err.contains(says);
        if !result.as_ref().is_ok_and(is_right) {
            let before = project.files[file].lines().collect::<Vec<_>>();
            let changed = text.lines().filter(|line| !before.contains(line));
            let changed: Vec<_> = changed.collect();
            let (Ok(result) | Err(result)) = result;
            wrong += &format!("{file} {changed:?}\n  expected {places:?} {says}\n  {result}\n");
        }
    };

    // Any line of frt.toml.
    let toml = &project.files["frt.toml"];
    let lines: Vec<_> = toml.lines().collect();
    for (no, line) in lines.iter().enumerate() {
        let place = [format!("frt.toml line {}", no + 1)];
        let with = |changed: &str| {
            let mut lines = lines.clone();
            lines[no] = changed;
            lines.join("\n")
        };
        if line.starts_with('[') {
            // Its name can be wrong, or what is below it.
            let place = [&place[..], &[format!("frt.toml line {}", no + 2)]].concat();
            for changed in [
                &line[..line.len() - 1],
                &format!("{line} x"),
                "[other]",
                "[app.x]",
            ] {
                check("frt.toml", &with(changed), &place, "");
            }
        } else if line.contains(" = ") {
            for changed in in_any_entry(line) {
                check("frt.toml", &with(&changed), &place, "");
            }
            // The second one is wrong.
            let place = [format!("frt.toml line {}", no + 2)];
            check("frt.toml", &with(&format!("{line}\n{line}")), &place, "");
        }
    }

    // What only this file can have. The place is that of the text that is replaced.
    let toml = [
        ("version = 1", "version = 0", "the first version is 1"),
        ("version = 1", "version = -1", ""),
        ("version = 1", "version = 1\npublisher = \"x\"", ""),
        ("name = \"Small\"", "name = \"\"", ""),
        ("name = \"Small\"", "name = \" Small\"", ""),
        ("name = \"Small\"", "titel = \"Small\"", ""),
        (
            "defines = \"schema.sql\"",
            "defines = \"other.sql\"",
            "cannot read other.sql",
        ),
        ("defines = \"schema.sql\"", "uses = \"Tasks/tasks\"", ""),
        ("defines = \"schema.sql\"", "needs = [\"delete tasks\"]", ""),
        (
            "tasks = \"not done\"",
            "taks = \"not done\"",
            "no table 'taks'",
        ),
        (
            "tasks = \"not done\"",
            "tasks = \"not finished\"",
            "finished",
        ),
        ("tasks = \"not done\"", "tasks = \"title\"", ""),
        ("tasks = \"not done\"", "tasks = \"not done and\"", ""),
        ("tasks = \"not done\"", "tasks = \"done = 5\"", ""),
        ("tasks = \"not done\"", "tasks = \"id = (SELECT 1)\"", ""),
        ("tasks = \"not done\"", "tasks = \"random() > 0.5\"", ""),
        ("tasks = \"not done\"", "tasks = \"id = $1\"", ""),
        ("tasks = \"not done\"", "tasks = \"\"", ""),
        ("tasks = \"not done\"", "tasks = \"count(*) > 1\"", ""),
        (
            "tasks = \"not done\"",
            "unread = \"id > 1\"",
            "does not read 'unread'",
        ),
        (
            "optional = [\"notifications\"]",
            "optional = [\"notification\"]",
            "",
        ),
        (
            "optional = [\"notifications\"]",
            "optional = [\"jit\", \"jit\"]",
            "",
        ),
        ("optional = [\"notifications\"]", "needs = \"jit\"", ""),
        ("optional = [\"notifications\"]", "wants = [\"jit\"]", ""),
        (
            "\"delete tasks\" = ",
            "\"delete unread\" = ",
            "does not need \"delete unread\"",
        ),
        (
            "\"delete tasks\" = ",
            "\"read unread\" = ",
            "It needs: read tasks,",
        ),
        ("\"delete tasks\" = ", "\"tasks\" = ", ""),
        ("\"delete tasks\" = ", "\"jit\" = ", ""),
    ];
    for (from, to, says) in toml {
        let (text, line) = project.replaced("frt.toml", from, to);
        // Something that is missing is named with its section, or with the line after it.
        let places: Vec<_> = (line - 1..=line + 1)
            .map(|line| format!("frt.toml line {line}:"))
            .collect();
        check("frt.toml", &text, &places, says);
    }

    // Any column of schema.sql.
    let schema = &project.files["schema.sql"];
    let lines: Vec<_> = schema.lines().collect();
    for (no, line) in lines.iter().enumerate() {
        let Some((name, ty)) = line
            .strip_prefix("    ")
            .and_then(|line| line.split_once(' '))
        else {
            continue;
        };
        if name == "PRIMARY" {
            continue;
        }
        let of = |no| format!("schema.sql line {no}:");
        for changed in [
            format!("    {name} BIGNIT,"),
            format!("    {name} {ty} {ty}"),
            format!("    {name} {ty}\n    {name} {ty}"),
            format!("    {name}{ty}"),
            format!("    \"{name} {ty}"),
            format!("    {name} {ty} REFERENCES nothing,"),
            format!("    {name} {} DEFAULT now(),", ty.trim_end_matches(',')),
        ] {
            let mut lines = lines.clone();
            lines[no] = &changed;
            let places = [of(no + 1), of(no + 2), "frt.toml line 5: schema.sql".into()];
            check("schema.sql", &lines.join("\n"), &places, "");
        }
    }
    for (from, to) in [
        ("CREATE TABLE tasks", "CREATE TABEL tasks"),
        ("CREATE TABLE tasks", "CREATE VIEW tasks"),
        ("CREATE TABLE unread", "CREATE TABLE tasks"),
        ("CREATE TABLE tasks (", "CREATE TABLE tasks"),
        (
            "done BOOLEAN NOT NULL DEFAULT FALSE",
            "done BOOLEAN NOT NULL DEFAULT 'maybe'",
        ),
    ] {
        let (text, line) = project.replaced("schema.sql", from, to);
        let of = |no| format!("schema.sql line {no}:");
        let places = [of(line), of(line + 1), "frt.toml line 5: schema.sql".into()];
        check("schema.sql", &text, &places, "");
    }

    // The source.
    for (from, to, says) in SOURCE {
        let (text, line) = project.replaced("src/main.rs", from, to);
        let places: Vec<_> = (line - 1..=line + 2)
            .map(|line| format!("src/main.rs:{line}:"))
            .collect();
        check("src/main.rs", &text, &places, says);
    }
    assert!(wrong.is_empty(), "{count} projects\n{wrong}");
    assert!(count >= 200, "only {count}");

    // The app itself is right, so nothing above failed for another reason.
    project.build().success();
    assert!(project.app.join("target/frt/small-1.frt").exists());
}

const SOURCE: &[(&str, &str, &str)] = &[
    ("SELECT id, title FROM", "SELECT id, titel FROM", "'titel'"),
    (
        "SELECT id, title FROM",
        "SELECT * FROM",
        "`*` is not possible here",
    ),
    ("SELECT id, title FROM", "SELECT id title FROM", ""),
    ("SELECT id, title FROM", "SELECT title FROM", "id"),
    (
        "SELECT id, title FROM",
        "SELECT id, title, now() AS t FROM",
        "",
    ),
    ("SELECT id, title FROM", "SELECT id, title || 1 FROM", ""),
    ("SELECT id, title FROM", "SELCT id, title FROM", ""),
    ("title FROM tasks WHERE", "title FROM taks WHERE", "'taks'"),
    ("AND NOT done", "AND NOT", ""),
    ("AND NOT done", "AND NOT title", ""),
    ("AND NOT done", "AND done = 'x'", ""),
    ("AND NOT done", "AND NOT done ORDER BY title", "order:"),
    ("space = $space AND NOT", "space = $spce AND NOT", "spce"),
    ("space = $space AND NOT", "space = 1 AND NOT", "space"),
    ("space = $space AND NOT", "space = ? AND NOT", ""),
    ("OpenTasks(space: u64)", "OpenTasks(space: u46)", ""),
    ("OpenTasks(space: u64)", "OpenTasks(space: String)", ""),
    ("{ key: id }", "{ key: title }", ""),
    ("{ key: id }", "{ key: number }", "number"),
    ("{ key: id }", "{ }", "key"),
    (
        "SELECT count(*) AS tasks",
        "SELECT count(*) AS tasks, id",
        "",
    ),
    ("\"DELETE FROM tasks", "\"DELETE tasks", ""),
    ("\"DELETE FROM tasks", "\"SELECT id FROM tasks", ""),
    ("id = $id.id AND done", "id = $id.number AND done", "number"),
    ("id = $id.id AND done", "id = $di.id AND done", "di"),
    (
        "id = $id.id AND done",
        "id = $id.id AND finished",
        "finished",
    ),
    ("t.done(true)", "t.done(1)", ""),
    ("t.done(true)", "t.finished(true)", "finished"),
    ("t.done(true)", "t.id(4)", "id"),
    (
        "NewTask::new(id.space, id.id, title)",
        "NewTask::new(id.space, id.id)",
        "",
    ),
    (
        "NewTask::new(id.space, id.id, title)",
        "NewTask::new(id.space, id.id, 5)",
        "",
    ),
    (
        "NewTask::new(id.space, id.id, title)",
        "NewTasks::new(id.space, id.id, title)",
        "",
    ),
    ("task.owner().is_none()", "task.owner.is_none()", ""),
    ("fn create(", "fn create<T>(", ""),
    ("title: String) -> frt::Result", "title: String)", ""),
    (
        "task.owner().is_none()",
        "task.owners().is_none()",
        "owners",
    ),
    (
        "#[command]\nfn finish",
        "#[command(retries)]\nfn finish",
        "",
    ),
    ("fn finish(tx: &mut Stage,", "fn finish(", ""),
    (
        "#[frt::app]\nfn small(_: &mut App)",
        "#[frt::app]\nfn small()",
        "",
    ),
];
