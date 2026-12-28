//! `frt.toml`: what is accepted, and what the errors say.

use frt_package::{Only, ProjectSource, Reason, Right, parse_project};

const SPEC: &str = r#"[app]
name    = "Tasks"
version = 14

[database.tasks]
defines = "schema.sql"

[database.tasks.only]                 # narrower than the queries: a condition for reading
tasks = "not archived"

[rights]
optional = ["notifications"]

[reasons]                             # shown as a quotation in the prompt
"delete tasks" = "Removes finished tasks when you press Clean up"
"#;

#[test]
fn the_example_of_the_plan_is_read() {
    let project = parse_project(SPEC.as_bytes()).unwrap();
    assert_eq!((&project.name[..], project.version), ("Tasks", 14));
    let [database] = &project.databases[..] else {
        panic!("{project:?}");
    };
    assert_eq!(database.name, "tasks");
    assert_eq!(database.source, ProjectSource::Defines);
    assert_eq!(database.schema, "schema.sql");
    let only = Only {
        table: "tasks".into(),
        condition: "not archived".into(),
        line: 9,
    };
    assert_eq!(database.only, [only]);
    assert_eq!(project.rights.optional, [Right::Notifications]);
    let reason = Reason {
        need: "delete tasks".into(),
        text: "Removes finished tasks when you press Clean up".into(),
    };
    assert_eq!(project.reasons, [(reason, 15)]);
}

#[test]
fn a_database_of_another_app_has_a_copy_of_its_schema() {
    let key = format!("ed25519:{}", "ab".repeat(32));
    let more = format!(
        "[database.people]\nuses = \"{key}/Contacts/people\"\nschema = \"schemas/people.sql\"\n"
    );
    let project = parse_project(format!("{SPEC}{more}").as_bytes()).unwrap();
    let people = &project.databases[1];
    assert_eq!(people.schema, "schemas/people.sql");
    let ProjectSource::Uses(database) = &people.source else {
        panic!("{people:?}");
    };
    assert_eq!(database.app_name, "Contacts");
}

/// A change of the example, the line of the error, and a part of its text.
#[test]
fn errors_name_the_line_and_what_would_be_right() {
    let cases = [
        (
            "name    = \"Tasks\"\n",
            "",
            1,
            "missing required key 'name'",
        ),
        ("version = 14", "version = 0", 3, "the first version is 1"),
        ("version = 14", "version = \"14\"", 3, "whole number"),
        ("version = 14", "version = 1.4", 3, ""),
        (
            "version = 14",
            "versoin = 14",
            3,
            "only `name` and `version`",
        ),
        (
            "version = 14",
            "version = 14\npublisher = \"a\"",
            4,
            "takes it from your key",
        ),
        ("[app]", "[apps]", 1, "Possible are [app]"),
        ("[app]", "[[app]]", 1, "write [app] with one bracket"),
        ("[rights]", "[[rights]]", 11, "with one bracket"),
        ("[rights]", "[wants]", 11, "write [[wants]]"),
        ("[database.tasks]", "[database]", 5, "[database.<name>]"),
        (
            "[database.tasks.only]",
            "[database.tasks.where]",
            8,
            "[database.<name>.only]",
        ),
        (
            "[database.tasks.only]",
            "[database.task.only]",
            8,
            "there is no [database.task]",
        ),
        (
            "[database.tasks.only]",
            "[database.tasks.only.more]",
            8,
            "three levels",
        ),
        (
            "defines = \"schema.sql\"",
            "defines = \"schema.sql\"\nneeds = [\"read tasks(id)\"]",
            7,
            "finds them in the program",
        ),
        (
            "defines = \"schema.sql\"",
            "defines = \"../schema.sql\"",
            6,
            "no path in the folder",
        ),
        (
            "defines = \"schema.sql\"",
            "uses = \"schema.sql\"",
            5,
            "for one of another app",
        ),
        ("\"not archived\"", "\"\"", 9, "one line of at most"),
        ("\"not archived\"", "true", 9, "such as \"not done\""),
        ("notifications", "notification", 12, "expected one of"),
        (
            "\"delete tasks\" =",
            "\"remove tasks\" =",
            15,
            "\"delete tasks\"",
        ),
        ("\"delete tasks\" =", "delete tasks =", 15, ""),
        ("\"Removes", "\" Removes", 15, "without spaces around it"),
        ("Clean up\"", "Clean up", 15, "unterminated"),
        (
            "[rights]",
            "\"a b\" = \"c\"\n[rights]",
            11,
            "quoted keys are not allowed",
        ),
        (
            "[rights]",
            "[app]\n[rights]",
            11,
            "duplicate table header [app]",
        ),
        (
            "[rights]",
            "[database.tasks.only]\n[rights]",
            11,
            "duplicate table header [database.tasks.only]",
        ),
        (
            "[rights]",
            "[database.b]\ndefines = \"b.sql\"\n[rights]",
            11,
            "only one database",
        ),
        ("# narrower", "# \u{1}narrower", 8, "control character"),
    ];
    for (from, to, line, reason) in cases {
        assert!(SPEC.contains(from), "{from}");
        let text = SPEC.replacen(from, to, 1);
        let err = parse_project(text.as_bytes()).unwrap_err();
        let shown = err.to_string();
        assert!(
            shown.starts_with(&format!("frt.toml line {line}: ")) && shown.contains(reason),
            "{to}: {shown}"
        );
    }
    let mut bytes = SPEC.as_bytes().to_vec();
    bytes[20] = 0xff;
    let err = parse_project(&bytes).unwrap_err().to_string();
    assert_eq!(err, "frt.toml line 2: the file is not UTF-8");
}

/// Whatever is in the file, it is an error or a project, and always the same one.
#[test]
fn changed_files_never_panic() {
    let mut random = 0x9e37_79b9_7f4a_7c15_u64;
    let mut next = |end: usize| {
        random ^= random << 13;
        random ^= random >> 7;
        random ^= random << 17;
        (random % end as u64) as usize
    };
    let parts = [
        "[",
        "]",
        "[[",
        "\"",
        "=",
        ".",
        "\n",
        "\\u12",
        "only",
        "[database.tasks]",
        "'",
        "{",
        "#",
    ];
    let mut accepted = 0;
    for _ in 0..20_000 {
        let mut bytes = SPEC.as_bytes().to_vec();
        for _ in 0..=next(3) {
            let at = next(bytes.len().max(1));
            match next(4) {
                0 => bytes.splice(at..at, [next(256) as u8]).for_each(drop),
                1 => _ = bytes.drain(at..(at + 1).min(bytes.len())),
                2 => bytes.truncate(at.max(1)),
                _ => bytes
                    .splice(at..at, parts[next(parts.len())].bytes())
                    .for_each(drop),
            }
        }
        accepted += usize::from(match parse_project(&bytes) {
            Ok(_) => true,
            Err(err) => {
                let lines = bytes.iter().filter(|&&byte| byte == b'\n').count() + 1;
                assert!(err.line <= lines && err.file == "frt.toml", "{err}");
                false
            }
        });
    }
    // Many changes are in comments and texts.
    assert!((1_000..19_000).contains(&accepted), "{accepted}");
}
