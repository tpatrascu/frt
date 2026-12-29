//! Golden manifests, strict TOML subset & need grammar refusal tests (with line numbers),
//! `TableGrant` conversion, update need comparison, runtime support, and 100k seeded fuzz tests.

use std::io::Cursor;

use frt_package::write::write_manifest;
use frt_package::{
    DatabaseNeed, DatabaseRef, DatabaseSource, MAX_APP_NAME_CHARS, MAX_DB_NAME_LEN,
    MAX_MANIFEST_BYTES, ManifestErrorKind, NeedDelta, NeedVerb, NeedsChange, OutsideDecl,
    OutsideServer, PackageReader, Right, SigningKey, TableGrant, UnsupportedItem, compare_needs,
    format_publisher_key, pack_entries_to_vec, parse_database_need, parse_manifest,
    parse_manifest_bytes,
};

struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self(seed)
    }

    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn usize(&mut self, bound: usize) -> usize {
        (self.next() as usize) % bound
    }
}

fn test_key(seed: u8) -> SigningKey {
    SigningKey::from_bytes(&[seed; 32])
}

fn pub_str(key: &SigningKey) -> String {
    format_publisher_key(&key.verifying_key().to_bytes())
}

fn base_app_header(key: &SigningKey) -> String {
    format!(
        "[app]\nname = \"Tasks\"\npublisher = \"{}\"\nversion = 1\nruntime = 1\n",
        pub_str(key)
    )
}

fn expect_err(
    toml: &str,
    expected_line: usize,
    expected_kind: ManifestErrorKind,
    expected_substr: &str,
) {
    let err = match parse_manifest(toml) {
        Ok(m) => panic!(
            "expected manifest error ({expected_kind:?} on line {expected_line}), got Ok({m:#?})\n--- manifest ---\n{toml}"
        ),
        Err(e) => e,
    };
    assert_eq!(
        err.line, expected_line,
        "wrong error line for error: {err}\n--- manifest ---\n{toml}"
    );
    assert_eq!(
        err.kind, expected_kind,
        "wrong error kind for error: {err}\n--- manifest ---\n{toml}"
    );
    let rendered = err.to_string();
    assert!(
        rendered.contains(&format!("line {expected_line}:")),
        "Display must name line {expected_line}: {rendered}"
    );
    assert!(
        rendered
            .to_ascii_lowercase()
            .contains(&expected_substr.to_ascii_lowercase()),
        "error message {rendered:?} did not mention {expected_substr:?}"
    );
}

// ============================================================================
// 1. Golden manifests
// ============================================================================

#[test]
fn golden_spec_tasks_manifest_in_d4_syntax() {
    let key = test_key(0x11);
    let pk = pub_str(&key);
    let text = format!(
        r#"# Spec 3.1 example in D4 need syntax
[app]
name      = "Tasks"
publisher = "{pk}"
version   = 14                       # whole numbers, only upward
runtime   = 1

[database.tasks]
defines  = "schema.sql"
needs    = [
    # active task columns
    "read tasks(space, id, title, done) where not archived",
    "insert tasks(space, id, title, done)",
    "update tasks(title, done)",
    "delete tasks",
    "read lists(space, id, name)",
]
optional = ["own queries"]

[[provides]]
interface = "share.Receive"

[[wants]]
interface = "select.Object"
optional  = true

[rights]
optional = ["3d", "notifications"]   # also possible: "jit", "background"
"#
    );

    let m = parse_manifest(&text).expect("spec Tasks manifest must parse");
    let written = format!(
        r#"[app]
name = "Tasks"
publisher = "{pk}"
version = 14
runtime = 1

[database.tasks]
defines = "schema.sql"
needs = [
    "read tasks(space, id, title, done) where not archived",
    "insert tasks(space, id, title, done)",
    "update tasks(title, done)",
    "delete tasks",
    "read lists(space, id, name)",
]
optional = [
    "own queries",
]

[[provides]]
interface = "share.Receive"

[[wants]]
interface = "select.Object"
optional = true

[rights]
optional = [
    "3d",
    "notifications",
]
"#
    );
    assert_eq!(write_manifest(&m).unwrap(), written);
    assert_eq!(m.app.name, "Tasks");
    assert_eq!(m.app.publisher, key.verifying_key().to_bytes());
    assert_eq!(m.app.version, 14);
    assert_eq!(m.app.runtime, 1);

    assert_eq!(m.databases.len(), 1);
    let db = &m.databases[0];
    assert_eq!(db.name, "tasks");
    assert_eq!(
        db.source,
        DatabaseSource::Defines {
            schema_path: "schema.sql".into()
        }
    );
    assert_eq!(
        db.target,
        DatabaseRef {
            publisher: key.verifying_key().to_bytes(),
            app_name: "Tasks".into(),
            db_name: "tasks".into(),
        }
    );
    assert_eq!(db.optional, vec![DatabaseNeed::OwnQueries]);

    assert_eq!(
        db.needed_table_grants(),
        vec![
            TableGrant {
                table: "tasks".into(),
                read: vec!["space".into(), "id".into(), "title".into(), "done".into()],
                insert: vec!["space".into(), "id".into(), "title".into(), "done".into()],
                update: vec!["title".into(), "done".into()],
                delete: true,
                condition: Some("not archived".into()),
            },
            TableGrant {
                table: "lists".into(),
                read: vec!["space".into(), "id".into(), "name".into()],
                insert: vec![],
                update: vec![],
                delete: false,
                condition: None,
            },
        ]
    );

    assert_eq!(m.provides.len(), 1);
    assert_eq!(m.provides[0].interface, "share.Receive");
    assert!(!m.provides[0].optional);

    assert_eq!(m.wants.len(), 1);
    assert_eq!(m.wants[0].interface, "select.Object");
    assert!(m.wants[0].optional);

    assert_eq!(m.rights.needs, vec![]);
    assert_eq!(m.rights.optional, vec![Right::ThreeD, Right::Notifications]);

    // Runtime support: `share.Receive` is needed (blocks installation); optional items are
    // reported as unavailable.
    let support = m.check_runtime_support();
    assert!(!support.is_installable());
    assert_eq!(
        support.unsupported_needed,
        vec![UnsupportedItem::ProvidedInterface {
            interface: "share.Receive".into()
        }]
    );
    let reason = support.ensure_installable().unwrap_err();
    assert!(reason.contains("share.Receive"), "{reason}");
    assert_eq!(
        support.unavailable_optional,
        vec![
            UnsupportedItem::OwnQueries {
                database: "tasks".into()
            },
            UnsupportedItem::WantedInterface {
                interface: "select.Object".into()
            },
            UnsupportedItem::Right(Right::ThreeD),
            UnsupportedItem::Right(Right::Notifications),
        ]
    );
}

#[test]
fn golden_reports_multi_database_and_outside_connectors() {
    let eva = test_key(0x22);
    let alice = test_key(0x33);
    let eva_pub = pub_str(&eva);
    let alice_pub = pub_str(&alice);

    let text = format!(
        r#"[app]
name = "Reports"
publisher = "{eva_pub}"
version = 3
runtime = 1

[database.reports]
defines = "schema.sql"
needs = [
    "read reports(space, id, body)",
    "insert reports(space, id, body)",
    "update reports(body)",
]
optional = [
    "delete reports",
    "read reports(draft)",
]

[database.tasks]
uses = "{alice_pub}/My Tasks/tasks"
needs = [
    "read tasks(space, id, title, done) where (not archived) and (priority >= 0)",
    "read lists(space, id, name)",
]
optional = [
    "read tasks(due) where (not archived) and (priority >= 0)",
    "update tasks(done)",
]

[database.notes]
uses = "{alice_pub}/Notes/notes"
needs = ["read notes(space, id, title)"]

[rights]
needs = ["jit"]
optional = ["3d", "background"]

[[outside]]
server = "https://calendar.example.com"
optional = true

[[outside]]
server = "https://sync.example.com:8443"
optional = true

[[outside]]
server = "ask"
optional = true
"#
    );

    let m = parse_manifest(&text).expect("Reports manifest must parse");
    assert_eq!(m.databases.len(), 3);
    assert_eq!(m.defining_database().unwrap().name, "reports");
    assert_eq!(
        m.database_by_name("tasks").unwrap().target.app_name,
        "My Tasks"
    );
    assert_eq!(m.database_by_name("tasks").unwrap().target.db_name, "tasks");
    assert_eq!(
        m.database_by_name("tasks").unwrap().target.publisher,
        alice.verifying_key().to_bytes()
    );
    assert_ne!(m.databases[0].target.id(), m.databases[1].target.id());

    assert_eq!(
        m.outside,
        vec![
            OutsideDecl {
                server: OutsideServer::Origin("https://calendar.example.com".into()),
                optional: true,
            },
            OutsideDecl {
                server: OutsideServer::Origin("https://sync.example.com:8443".into()),
                optional: true,
            },
            OutsideDecl {
                server: OutsideServer::Ask,
                optional: true,
            },
        ]
    );

    // Every needed item is supported (`jit` + database table needs); optional unavailable items
    // are listed without blocking installation.
    let support = m.check_runtime_support();
    assert!(support.is_installable(), "{:?}", support.unsupported_needed);
    assert!(support.ensure_installable().is_ok());
    assert_eq!(
        support.unavailable_optional,
        vec![
            UnsupportedItem::Right(Right::ThreeD),
            UnsupportedItem::OutsideConnector {
                server: OutsideServer::Origin("https://calendar.example.com".into())
            },
            UnsupportedItem::OutsideConnector {
                server: OutsideServer::Origin("https://sync.example.com:8443".into())
            },
            UnsupportedItem::OutsideConnector {
                server: OutsideServer::Ask
            },
        ]
    );
}

#[test]
fn golden_minimal_escapes_crlf_and_package_header_validation() {
    let key = test_key(0x44);
    let pk = pub_str(&key);

    // Minimal manifest with escapes (\uXXXX, \", \\), CRLF line endings, and exact 64-char name.
    let name_64 = "T\u{00e2}che \"quoted\" \\ 12345678901234567890123456789012345678901234567";
    assert_eq!(name_64.chars().count(), MAX_APP_NAME_CHARS);
    let manifest_toml = format!(
        "[app]\r\nname = \"T\\u00e2che \\\"quoted\\\" \\\\ 12345678901234567890123456789012345678901234567\"\r\npublisher = \"{pk}\"\r\nversion = 1\r\nruntime = 1\r\n"
    );
    let m = parse_manifest(&manifest_toml).expect("escaped CRLF manifest must parse");
    assert_eq!(m.app.name, name_64);
    assert!(m.databases.is_empty());
    assert!(m.check_runtime_support().is_installable());

    // Exact 64-byte database name passes.
    let db64 = format!("a{}", "b0_-".repeat(15) + "xyz");
    assert_eq!(db64.len(), MAX_DB_NAME_LEN);
    let with_db64 = format!(
        "[app]\nname = \"App\"\npublisher = \"{pk}\"\nversion = 1\nruntime = 1\n\n[database.{db64}]\ndefines = \"schema.sql\"\nneeds = []\n"
    );
    let m_db64 = parse_manifest(&with_db64).expect("64-char db name must pass");
    assert_eq!(m_db64.databases[0].name, db64);

    // VerifiedHeader::parse_manifest requires schema.sql when defines = "schema.sql".
    let (pkg_with_schema, _) = pack_entries_to_vec(
        &[
            ("manifest.toml", with_db64.as_bytes()),
            ("bin/app", b"app"),
            (
                "schema.sql",
                b"CREATE TABLE t (space UINT64, id UINT64, PRIMARY KEY (space, id));",
            ),
        ],
        &key,
    )
    .unwrap();
    let reader = PackageReader::open(Cursor::new(&pkg_with_schema)).unwrap();
    let parsed = reader.header().parse_manifest().unwrap();
    assert_eq!(parsed, m_db64);

    let (pkg_without_schema, _) = pack_entries_to_vec(
        &[("manifest.toml", with_db64.as_bytes()), ("bin/app", b"app")],
        &key,
    )
    .unwrap();
    let reader = PackageReader::open(Cursor::new(&pkg_without_schema)).unwrap();
    let err = reader.header().parse_manifest().unwrap_err();
    assert_eq!(err.kind, ManifestErrorKind::MissingPackageFile);
    assert!(err.to_string().contains("schema.sql"), "{err}");
}

#[test]
fn database_need_display_round_trips() {
    let cases = [
        "read tasks(space, id, title)",
        "read tasks(space, id, title) where not archived",
        "insert tasks(space, id, title)",
        "update tasks(title, done)",
        "delete tasks",
        "own queries",
    ];
    for raw in cases {
        let parsed = parse_database_need(raw, 1).unwrap();
        let printed = parsed.to_string();
        assert_eq!(printed, raw);
        assert_eq!(parse_database_need(&printed, 1).unwrap(), parsed);
    }
}

// ============================================================================
// 2. Strict TOML subset refusals (every form checks line number & message)
// ============================================================================

#[test]
fn toml_subset_refusals_report_exact_line_numbers() {
    let key = test_key(0x55);
    let base = base_app_header(&key);

    // Dotted keys (D3 + Exit check)
    expect_err(
        &format!("{base}a.b = 1\n"),
        6,
        ManifestErrorKind::Syntax,
        "dotted",
    );
    expect_err(
        &format!("app.name = \"Tasks\"\n{base}"),
        1,
        ManifestErrorKind::Syntax,
        "dotted",
    );

    // Inline tables
    expect_err(
        &format!("{base}extra = {{ a = 1 }}\n"),
        6,
        ManifestErrorKind::Syntax,
        "inline table",
    );
    expect_err(
        &format!(
            "{base}\n[database.t]\ndefines = \"schema.sql\"\nneeds = [\n    {{ a = 1 }},\n]\n"
        ),
        10,
        ManifestErrorKind::Syntax,
        "inline table",
    );

    // Floats
    for bad in ["1.0", "1.5", "1e5", "1E+2", "1e-5"] {
        let toml = format!(
            "[app]\nname = \"Tasks\"\npublisher = \"{}\"\nversion = {bad}\nruntime = 1\n",
            pub_str(&key)
        );
        expect_err(&toml, 4, ManifestErrorKind::Syntax, "floating-point");
    }

    // Dates and times
    for bad in ["2026-12-26", "2026-12-26T10:00:00Z", "10:00:00"] {
        let toml = format!(
            "[app]\nname = \"Tasks\"\npublisher = \"{}\"\nversion = {bad}\nruntime = 1\n",
            pub_str(&key)
        );
        expect_err(&toml, 4, ManifestErrorKind::Syntax, "dates and times");
    }

    // Signed, hex/octal/binary, leading zero, underscores, overflow
    expect_err(
        &format!(
            "[app]\nname = \"T\"\npublisher = \"{}\"\nversion = -1\nruntime = 1\n",
            pub_str(&key)
        ),
        4,
        ManifestErrorKind::Syntax,
        "negative",
    );
    expect_err(
        &format!(
            "[app]\nname = \"T\"\npublisher = \"{}\"\nversion = +1\nruntime = 1\n",
            pub_str(&key)
        ),
        4,
        ManifestErrorKind::Syntax,
        "signed",
    );
    for bad in ["0x10", "0o7", "0b10"] {
        let toml = format!(
            "[app]\nname = \"T\"\npublisher = \"{}\"\nversion = {bad}\nruntime = 1\n",
            pub_str(&key)
        );
        expect_err(&toml, 4, ManifestErrorKind::Syntax, "decimal");
    }
    expect_err(
        &format!(
            "[app]\nname = \"T\"\npublisher = \"{}\"\nversion = 01\nruntime = 1\n",
            pub_str(&key)
        ),
        4,
        ManifestErrorKind::Syntax,
        "leading zero",
    );
    expect_err(
        &format!(
            "[app]\nname = \"T\"\npublisher = \"{}\"\nversion = 1_000\nruntime = 1\n",
            pub_str(&key)
        ),
        4,
        ManifestErrorKind::Syntax,
        "whole number",
    );
    expect_err(
        &format!(
            "[app]\nname = \"T\"\npublisher = \"{}\"\nversion = 99999999999999999999999\nruntime = 1\n",
            pub_str(&key)
        ),
        4,
        ManifestErrorKind::Syntax,
        "overflow",
    );

    // Literal and multi-line strings
    expect_err(
        &format!(
            "[app]\nname = 'Tasks'\npublisher = \"{}\"\nversion = 1\nruntime = 1\n",
            pub_str(&key)
        ),
        2,
        ManifestErrorKind::Syntax,
        "literal",
    );
    expect_err(
        &format!(
            "[app]\nname = \"\"\"Tasks\"\"\"\npublisher = \"{}\"\nversion = 1\nruntime = 1\n",
            pub_str(&key)
        ),
        2,
        ManifestErrorKind::Syntax,
        "multi-line",
    );
    expect_err(
        &format!(
            "[app]\nname = '''Tasks'''\npublisher = \"{}\"\nversion = 1\nruntime = 1\n",
            pub_str(&key)
        ),
        2,
        ManifestErrorKind::Syntax,
        "literal",
    );
    expect_err(
        &format!("{base}\n[rights]\noptional = [\n    '3d',\n]\n"),
        9,
        ManifestErrorKind::Syntax,
        "literal",
    );

    // Escapes: unsupported, incomplete, surrogate, raw control, bare CR
    for bad in [
        r#""bad\r""#,
        r#""bad\b""#,
        r#""bad\f""#,
        r#""bad\U00000041""#,
        r#""bad\0""#,
        r#""bad\'""#,
        r#""bad\u123""#,
        r#""bad\uZZZZ""#,
        r#""bad\uD800""#,
    ] {
        let toml = format!(
            "[app]\nname = {bad}\npublisher = \"{}\"\nversion = 1\nruntime = 1\n",
            pub_str(&key)
        );
        expect_err(&toml, 2, ManifestErrorKind::Syntax, "escape");
    }
    expect_err(
        &format!(
            "[app]\nname = \"a\x07b\"\npublisher = \"{}\"\nversion = 1\nruntime = 1\n",
            pub_str(&key)
        ),
        2,
        ManifestErrorKind::Syntax,
        "control character",
    );
    expect_err(
        "[app]\rname = \"T\"\n",
        1,
        ManifestErrorKind::Syntax,
        "carriage return",
    );
    expect_err(
        &format!("{base}# bad \x01 comment\n"),
        6,
        ManifestErrorKind::Syntax,
        "control character",
    );

    // Duplicate keys and duplicate tables
    expect_err(
        &format!("{base}version = 2\n"),
        6,
        ManifestErrorKind::DuplicateKey,
        "duplicate key",
    );
    expect_err(
        &format!("{base}\n[app]\nname = \"Dup\"\n"),
        7,
        ManifestErrorKind::DuplicateTable,
        "duplicate table",
    );
    expect_err(
        &format!(
            "{base}\n[database.tasks]\ndefines = \"schema.sql\"\n\n[database.tasks]\ndefines = \"schema.sql\"\n"
        ),
        10,
        ManifestErrorKind::DuplicateTable,
        "duplicate table",
    );
    expect_err(
        &format!("{base}\n[rights]\n\n[rights]\n"),
        9,
        ManifestErrorKind::DuplicateTable,
        "duplicate table",
    );

    // Bad table headers & unknown sections/keys
    expect_err(
        &format!("{base}\n[database]\n"),
        7,
        ManifestErrorKind::UnknownSection,
        "[database.<name>]",
    );
    expect_err(
        &format!("{base}\n[database.a.b]\n"),
        7,
        ManifestErrorKind::Syntax,
        "two levels",
    );
    expect_err(
        &format!("{base}\n[[provides.sub]]\n"),
        7,
        ManifestErrorKind::Syntax,
        "dotted",
    );
    expect_err(
        &format!("{base}\n[provides]\ninterface = \"a.B\"\n"),
        7,
        ManifestErrorKind::UnknownSection,
        "[[provides]]",
    );
    expect_err(
        &format!("{base}\n[[app]]\n"),
        7,
        ManifestErrorKind::UnknownSection,
        "[app]",
    );
    expect_err(
        &format!("{base}\n[secret]\nx = 1\n"),
        7,
        ManifestErrorKind::UnknownSection,
        "unknown section",
    );
    expect_err(
        &format!("{base}\n[[secret]]\nx = 1\n"),
        7,
        ManifestErrorKind::UnknownSection,
        "unknown array-of-tables",
    );
    expect_err(
        &format!("{base}extra = \"nope\"\n"),
        6,
        ManifestErrorKind::UnknownKey,
        "unknown key 'extra'",
    );
    expect_err(
        &format!("name = \"Top\"\n{base}"),
        1,
        ManifestErrorKind::Syntax,
        "before any section",
    );
    expect_err(
        "[app]\n\"name\" = \"Quoted\"\n",
        2,
        ManifestErrorKind::Syntax,
        "quoted keys",
    );

    // Array syntax errors
    expect_err(
        &format!("{base}\n[rights]\nneeds = [1]\n"),
        8,
        ManifestErrorKind::Syntax,
        "only contain double-quoted strings",
    );
    expect_err(
        &format!("{base}\n[rights]\nneeds = [[\"jit\"]]\n"),
        8,
        ManifestErrorKind::Syntax,
        "nested arrays",
    );
    expect_err(
        &format!("{base}\n[rights]\nneeds = [, \"jit\"]\n"),
        8,
        ManifestErrorKind::Syntax,
        "unexpected ','",
    );
    expect_err(
        &format!("{base}\n[rights]\nneeds = [\"jit\" \"3d\"]\n"),
        8,
        ManifestErrorKind::Syntax,
        "expected ',' or ']'",
    );
    expect_err(
        &format!("{base}\n[rights]\nneeds = [\"jit\"\n"),
        9,
        ManifestErrorKind::Syntax,
        "unterminated",
    );

    // Size cap & invalid UTF-8
    let huge = "a".repeat(MAX_MANIFEST_BYTES as usize + 1);
    assert_eq!(
        parse_manifest(&huge).unwrap_err().kind,
        ManifestErrorKind::TooLarge
    );
    assert_eq!(
        parse_manifest_bytes(b"[app]\nname = \"\xff\"\n")
            .unwrap_err()
            .kind,
        ManifestErrorKind::InvalidUtf8
    );
}

// ============================================================================
// 3. Section & value validation refusals
// ============================================================================

#[test]
fn app_section_refusals_report_line_numbers() {
    let key = test_key(0x66);
    let pk = pub_str(&key);
    let upper_pk = format!(
        "ed25519:{}",
        pk.strip_prefix("ed25519:").unwrap().to_uppercase()
    );

    // Missing [app]
    expect_err("# empty\n", 1, ManifestErrorKind::MissingSection, "[app]");

    // Missing required keys point at [app] header line
    expect_err(
        &format!("\n[app]\npublisher = \"{pk}\"\nversion = 1\nruntime = 1\n"),
        2,
        ManifestErrorKind::MissingKey,
        "name",
    );
    expect_err(
        "[app]\nname = \"T\"\nversion = 1\nruntime = 1\n",
        1,
        ManifestErrorKind::MissingKey,
        "publisher",
    );
    expect_err(
        &format!("[app]\nname = \"T\"\npublisher = \"{pk}\"\nruntime = 1\n"),
        1,
        ManifestErrorKind::MissingKey,
        "version",
    );
    expect_err(
        &format!("[app]\nname = \"T\"\npublisher = \"{pk}\"\nversion = 1\n"),
        1,
        ManifestErrorKind::MissingKey,
        "runtime",
    );

    // Invalid names: empty, too long, '/', leading/trailing space, control, non-ASCII space, bidi/format
    let bad_names: [(&str, &str); 15] = [
        ("", "empty"),
        (&"a".repeat(MAX_APP_NAME_CHARS + 1), "too long"),
        ("bad/name", "'/'"),
        (" leading", "leading or trailing"),
        ("trailing ", "leading or trailing"),
        (r"tab\there", "control"),
        (r"line\nbreak", "control"),
        (r"del\u007f", "control"),
        (r"nbsp\u00a0here", "whitespace"),
        (r"rlo\u202eexe", "bidi or format"),
        (r"lri\u2066x\u2069", "bidi or format"),
        (r"rlm\u200f", "bidi or format"),
        (r"zwsp\u200b", "bidi or format"),
        (r"alm\u061c", "bidi or format"),
        (r"bom\ufeff", "bidi or format"),
    ];
    for (raw_name, expected_msg) in bad_names {
        let toml = format!(
            "[app]\nname = \"{raw_name}\"\npublisher = \"{pk}\"\nversion = 1\nruntime = 1\n"
        );
        expect_err(&toml, 2, ManifestErrorKind::InvalidValue, expected_msg);
    }

    // Uppercase hex & bad publisher formats
    expect_err(
        &format!("[app]\nname = \"T\"\npublisher = \"{upper_pk}\"\nversion = 1\nruntime = 1\n"),
        3,
        ManifestErrorKind::InvalidValue,
        "lowercase hex",
    );
    expect_err(
        "[app]\nname = \"T\"\npublisher = \"ed25519:abcd\"\nversion = 1\nruntime = 1\n",
        3,
        ManifestErrorKind::InvalidValue,
        "64 lowercase hex",
    );
    expect_err(
        &format!(
            "[app]\nname = \"T\"\npublisher = \"sha256:{}\"\nversion = 1\nruntime = 1\n",
            "0".repeat(64)
        ),
        3,
        ManifestErrorKind::InvalidValue,
        "ed25519:",
    );

    // Version 0 and unsupported runtime
    expect_err(
        &format!("[app]\nname = \"T\"\npublisher = \"{pk}\"\nversion = 0\nruntime = 1\n"),
        4,
        ManifestErrorKind::InvalidValue,
        "at least 1",
    );
    expect_err(
        &format!("[app]\nname = \"T\"\npublisher = \"{pk}\"\nversion = 1\nruntime = 2\n"),
        5,
        ManifestErrorKind::InvalidValue,
        "runtime version 2",
    );
    expect_err(
        &format!("[app]\nname = \"T\"\npublisher = \"{pk}\"\nversion = 1\nruntime = 0\n"),
        5,
        ManifestErrorKind::InvalidValue,
        "runtime version 0",
    );
}

#[test]
fn database_interface_rights_and_outside_refusals() {
    let key = test_key(0x77);
    let pk = pub_str(&key);
    let base = base_app_header(&key);

    // Database name rules
    expect_err(
        &format!("{base}\n[database.Tasks]\ndefines = \"schema.sql\"\n"),
        7,
        ManifestErrorKind::InvalidValue,
        "lowercase ASCII",
    );
    let db65 = "a".repeat(MAX_DB_NAME_LEN + 1);
    expect_err(
        &format!("{base}\n[database.{db65}]\ndefines = \"schema.sql\"\n"),
        7,
        ManifestErrorKind::InvalidValue,
        "1 to 64",
    );

    // defines / uses rules
    expect_err(
        &format!("{base}\n[database.tasks]\nneeds = []\n"),
        7,
        ManifestErrorKind::MissingKey,
        "defines",
    );
    expect_err(
        &format!(
            "{base}\n[database.tasks]\ndefines = \"schema.sql\"\nuses = \"{pk}/Other/tasks\"\n"
        ),
        9,
        ManifestErrorKind::InvalidValue,
        "both 'defines' and 'uses'",
    );
    expect_err(
        &format!("{base}\n[database.tasks]\ndefines = \"other.sql\"\n"),
        8,
        ManifestErrorKind::InvalidValue,
        "schema.sql",
    );
    expect_err(
        &format!(
            "{base}\n[database.a]\ndefines = \"schema.sql\"\n\n[database.b]\ndefines = \"schema.sql\"\n"
        ),
        10,
        ManifestErrorKind::MultipleDefiningDatabases,
        "at most one database",
    );
    expect_err(
        &format!(
            "{base}\n[database.a]\nuses = \"{pk}/Other/db\"\n\n[database.b]\nuses = \"{pk}/Other/db\"\n"
        ),
        10,
        ManifestErrorKind::DuplicateDatabaseTarget,
        "duplicate database target",
    );
    expect_err(
        &format!(
            "{base}\n[database.tasks]\ndefines = \"schema.sql\"\n\n[database.self_use]\nuses = \"{pk}/Tasks/tasks\"\n"
        ),
        10,
        ManifestErrorKind::DuplicateDatabaseTarget,
        "duplicate database target",
    );

    // Bad `uses` strings
    for bad_uses in [
        format!("{pk}/OnlyApp"),
        format!("{pk}/App/db/extra"),
        format!("{pk}/App/BadDb"),
        format!("{pk}/Bad\\u202eApp/db"),
        format!("ed25519:{}/App/db", "A".repeat(64)),
    ] {
        expect_err(
            &format!("{base}\n[database.x]\nuses = \"{bad_uses}\"\n"),
            8,
            ManifestErrorKind::InvalidValue,
            "",
        );
    }

    // Interfaces
    expect_err(
        &format!("{base}\n[[provides]]\noptional = true\n"),
        7,
        ManifestErrorKind::MissingKey,
        "interface",
    );
    for bad_iface in ["", ".a", "a.", "a..b", "1bad", "a/b", "a b"] {
        expect_err(
            &format!("{base}\n[[wants]]\ninterface = \"{bad_iface}\"\n"),
            8,
            ManifestErrorKind::InvalidValue,
            "interface",
        );
    }
    expect_err(
        &format!("{base}\n[[wants]]\ninterface = \"a.B\"\n\n[[wants]]\ninterface = \"a.B\"\n"),
        11,
        ManifestErrorKind::DuplicateKey,
        "duplicate interface",
    );

    // Rights
    expect_err(
        &format!("{base}\n[rights]\nneeds = [\n    \"camera\",\n]\n"),
        9,
        ManifestErrorKind::InvalidValue,
        "unknown right",
    );
    expect_err(
        &format!("{base}\n[rights]\nneeds = [\"jit\", \"jit\"]\n"),
        8,
        ManifestErrorKind::DuplicateKey,
        "duplicate right",
    );
    expect_err(
        &format!("{base}\n[rights]\nneeds = [\"jit\"]\noptional = [\"jit\"]\n"),
        9,
        ManifestErrorKind::DuplicateKey,
        "both",
    );

    // Outside connectors
    for bad_srv in [
        "http://calendar.example.com",
        "HTTPS://calendar.example.com",
        "https://",
        "https://calendar.example.com/path",
        "https://calendar.example.com?q=1",
        "https://user:pass@calendar.example.com",
        "https://calendar.example.com:0",
        "https://calendar.example.com:99999",
        "https://-bad.example.com",
        "ftp://example.com",
        "",
    ] {
        expect_err(
            &format!("{base}\n[[outside]]\nserver = \"{bad_srv}\"\n"),
            8,
            ManifestErrorKind::InvalidValue,
            "",
        );
    }
    expect_err(
        &format!("{base}\n[[outside]]\nserver = \"ask\"\n\n[[outside]]\nserver = \"ask\"\n"),
        11,
        ManifestErrorKind::DuplicateKey,
        "duplicate server",
    );
}

// ============================================================================
// 4. Grammar of needs & TableGrant construction
// ============================================================================

#[test]
fn need_grammar_refusals_report_exact_line_in_multiline_arrays() {
    let key = test_key(0x88);
    let base = base_app_header(&key);

    let wrap_need = |need_line: &str| {
        format!(
            "{base}\n[database.tasks]\ndefines = \"schema.sql\"\nneeds = [\n    \"read lists(space, id)\",\n    \"{need_line}\",\n]\n"
        )
    };

    // Line 11 is the second item inside `needs = [ ... ]`.
    let cases: [(&str, &str); 22] = [
        ("", "empty"),
        ("READ tasks(id)", "unknown need verb"),
        ("change tasks(id)", "unknown need verb"),
        ("read tasks", "column list"),
        ("insert tasks", "column list"),
        ("update tasks", "column list"),
        ("read tasks()", "must not be empty"),
        ("read tasks(   )", "must not be empty"),
        ("insert tasks()", "must not be empty"),
        ("update tasks()", "must not be empty"),
        ("read tasks(id,)", "empty column"),
        ("read tasks(,id)", "empty column"),
        ("read tasks(id, id)", "duplicate column"),
        ("read tasks (id)", "invalid table name"),
        ("read 1bad(id)", "invalid table name"),
        ("delete tasks(id)", "must not have a column list"),
        ("delete tasks where done", "only 'read'"),
        ("insert tasks(id) where true", "only 'read'"),
        ("update tasks(id) where true", "only 'read'"),
        ("read tasks(id) where", "must not be empty"),
        ("read tasks(id) where   ", "whitespace"),
        ("read tasks(id) WHERE done", "lowercase"),
    ];
    for (bad, substr) in cases {
        expect_err(&wrap_need(bad), 11, ManifestErrorKind::InvalidNeed, substr);
    }

    // Empty `where` with non-ASCII whitespace (`\u00A0`) fails on exact line too.
    expect_err(
        &wrap_need(r"read tasks(id) where \u00a0"),
        11,
        ManifestErrorKind::InvalidNeed,
        "whitespace",
    );
    expect_err(
        &wrap_need("own queries extra"),
        11,
        ManifestErrorKind::InvalidNeed,
        "own queries",
    );

    // Duplicate verbs in `needs`
    expect_err(
        &format!(
            "{base}\n[database.tasks]\ndefines = \"schema.sql\"\nneeds = [\n    \"read tasks(space, id)\",\n    \"read tasks(title)\",\n]\n"
        ),
        11,
        ManifestErrorKind::InvalidNeed,
        "duplicate 'read'",
    );
    expect_err(
        &format!(
            "{base}\n[database.tasks]\ndefines = \"schema.sql\"\nneeds = [\n    \"read tasks(space, id, title)\",\n    \"update tasks(title)\",\n    \"update tasks(title)\",\n]\n"
        ),
        12,
        ManifestErrorKind::InvalidNeed,
        "duplicate 'update'",
    );
    expect_err(
        &format!(
            "{base}\n[database.tasks]\ndefines = \"schema.sql\"\nneeds = [\n    \"read tasks(space, id)\",\n    \"delete tasks\",\n    \"delete tasks\",\n]\n"
        ),
        12,
        ManifestErrorKind::InvalidNeed,
        "duplicate 'delete'",
    );
    expect_err(
        &format!(
            "{base}\n[database.tasks]\ndefines = \"schema.sql\"\nneeds = [\n    \"own queries\",\n    \"own queries\",\n]\n"
        ),
        11,
        ManifestErrorKind::InvalidNeed,
        "duplicate \"own queries\"",
    );

    // Write without read & write column not in read
    expect_err(
        &format!(
            "{base}\n[database.tasks]\ndefines = \"schema.sql\"\nneeds = [\n    \"update tasks(title)\",\n]\n"
        ),
        10,
        ManifestErrorKind::InvalidNeed,
        "requires 'read'",
    );
    expect_err(
        &format!(
            "{base}\n[database.tasks]\ndefines = \"schema.sql\"\nneeds = [\n    \"delete tasks\",\n]\n"
        ),
        10,
        ManifestErrorKind::InvalidNeed,
        "requires 'read'",
    );
    expect_err(
        &format!(
            "{base}\n[database.tasks]\ndefines = \"schema.sql\"\nneeds = [\n    \"read tasks(space, id)\",\n    \"update tasks(done)\",\n]\n"
        ),
        11,
        ManifestErrorKind::InvalidNeed,
        "not in 'read'",
    );

    // Optional cannot widen or change an existing `where` clause
    expect_err(
        &format!(
            "{base}\n[database.tasks]\ndefines = \"schema.sql\"\nneeds = [\"read tasks(space, id, title) where not archived\"]\noptional = [\n    \"read tasks(due)\",\n]\n"
        ),
        11,
        ManifestErrorKind::InvalidNeed,
        "cannot widen or change",
    );
    expect_err(
        &format!(
            "{base}\n[database.tasks]\ndefines = \"schema.sql\"\nneeds = [\"read tasks(space, id, title) where not archived\"]\noptional = [\n    \"read tasks(due) where true\",\n]\n"
        ),
        11,
        ManifestErrorKind::InvalidNeed,
        "cannot widen or change",
    );
    expect_err(
        &format!(
            "{base}\n[database.tasks]\ndefines = \"schema.sql\"\nneeds = [\"read tasks(space, id, title)\"]\noptional = [\n    \"read tasks(due) where not archived\",\n]\n"
        ),
        11,
        ManifestErrorKind::InvalidNeed,
        "cannot widen or change",
    );
    expect_err(
        &format!(
            "{base}\n[database.tasks]\ndefines = \"schema.sql\"\nneeds = [\"read tasks(space, id)\"]\noptional = [\n    \"delete lists\",\n]\n"
        ),
        11,
        ManifestErrorKind::InvalidNeed,
        "requires 'read'",
    );
    // Redundant / duplicate / conflicting optional items
    expect_err(
        &format!(
            "{base}\n[database.tasks]\ndefines = \"schema.sql\"\nneeds = [\"read tasks(space, id)\", \"delete tasks\"]\noptional = [\n    \"delete tasks\",\n]\n"
        ),
        11,
        ManifestErrorKind::InvalidNeed,
        "already in",
    );
    expect_err(
        &format!(
            "{base}\n[database.tasks]\ndefines = \"schema.sql\"\nneeds = [\"read tasks(space, id)\"]\noptional = [\n    \"read tasks(space)\",\n]\n"
        ),
        11,
        ManifestErrorKind::InvalidNeed,
        "adds no columns",
    );
    expect_err(
        &format!(
            "{base}\n[database.tasks]\ndefines = \"schema.sql\"\nneeds = [\"read tasks(space, id)\"]\noptional = [\n    \"read lists(space, id) where a\",\n    \"read lists(name) where b\",\n]\n"
        ),
        12,
        ManifestErrorKind::InvalidNeed,
        "conflicting 'where'",
    );
    expect_err(
        &format!(
            "{base}\n[database.tasks]\ndefines = \"schema.sql\"\nneeds = [\"read tasks(space, id)\"]\noptional = [\n    \"delete tasks\",\n    \"delete tasks\",\n]\n"
        ),
        12,
        ManifestErrorKind::InvalidNeed,
        "duplicate optional",
    );
}

#[test]
fn table_grants_merge_optional_items_and_validate_partial_choices() {
    let key = test_key(0x99);
    let toml = format!(
        r#"{}
[database.tasks]
defines = "schema.sql"
needs = [
    "read tasks(space, id, title) where not archived",
    "update tasks(title)",
]
optional = [
    "read tasks(due, notes) where not archived",
    "update tasks(due)",
    "insert tasks(space, id, title, due)",
    "delete tasks",
    "read lists(space, id, name) where active",
    "delete lists",
    "own queries",
]
"#,
        base_app_header(&key)
    );

    let m = parse_manifest(&toml).unwrap();
    let db = &m.databases[0];

    // Needs only.
    assert_eq!(
        db.needed_table_grants(),
        vec![TableGrant {
            table: "tasks".into(),
            read: vec!["space".into(), "id".into(), "title".into()],
            insert: vec![],
            update: vec!["title".into()],
            delete: false,
            condition: Some("not archived".into()),
        }]
    );

    // Accepting `update tasks(due)` without `read tasks(due, notes)` is refused cleanly.
    let only_update_due = parse_database_need("update tasks(due)", 1).unwrap();
    assert!(
        db.table_grants(std::slice::from_ref(&only_update_due))
            .is_err()
    );

    // Accepting `delete lists` without `read lists(...)` is refused cleanly.
    let only_del_lists = parse_database_need("delete lists", 1).unwrap();
    assert!(
        db.table_grants(std::slice::from_ref(&only_del_lists))
            .is_err()
    );

    // Accepting an undeclared optional item is refused cleanly.
    let fake = parse_database_need("read tasks(secret) where not archived", 1).unwrap();
    assert!(db.table_grants(&[fake]).is_err());

    // Accepting consistent optional items merges cleanly and is independent of input order.
    let read_extra = parse_database_need("read tasks(due, notes) where not archived", 1).unwrap();
    let insert_tasks = parse_database_need("insert tasks(space, id, title, due)", 1).unwrap();
    let del_tasks = parse_database_need("delete tasks", 1).unwrap();
    let read_lists = parse_database_need("read lists(space, id, name) where active", 1).unwrap();

    let grants_a = db
        .table_grants(&[
            only_del_lists.clone(),
            del_tasks.clone(),
            read_lists.clone(),
            only_update_due.clone(),
            insert_tasks.clone(),
            read_extra.clone(),
        ])
        .unwrap();
    let grants_b = db
        .table_grants(&[
            read_extra.clone(),
            only_update_due.clone(),
            insert_tasks,
            del_tasks,
            read_lists.clone(),
            only_del_lists,
        ])
        .unwrap();
    assert_eq!(grants_a, grants_b);
    assert_eq!(
        grants_a,
        vec![
            TableGrant {
                table: "tasks".into(),
                read: vec![
                    "space".into(),
                    "id".into(),
                    "title".into(),
                    "due".into(),
                    "notes".into(),
                ],
                insert: vec!["space".into(), "id".into(), "title".into(), "due".into()],
                update: vec!["title".into(), "due".into()],
                delete: true,
                condition: Some("not archived".into()),
            },
            TableGrant {
                table: "lists".into(),
                read: vec!["space".into(), "id".into(), "name".into()],
                insert: vec![],
                update: vec![],
                delete: true,
                condition: Some("active".into()),
            },
        ]
    );

    // `preserve_accepted_optional` keeps only items still present in the newer manifest.
    let preserved = db.preserve_accepted_optional(&[
        read_lists.clone(),
        parse_database_need("delete obsolete", 1).unwrap(),
        read_extra.clone(),
    ]);
    assert_eq!(preserved, vec![read_extra, read_lists]);
}

// ============================================================================
// 5. Update need comparison
// ============================================================================

#[test]
fn update_need_comparison_unchanged_narrowed_and_grown() {
    let key = test_key(0xaa);
    let other = test_key(0xbb);
    let pk = pub_str(&key);
    let other_pk = pub_str(&other);

    let v1 = parse_manifest(&format!(
        r#"[app]
name = "Tasks"
publisher = "{pk}"
version = 1
runtime = 1

[database.tasks]
defines = "schema.sql"
needs = [
    "read tasks(space, id, title, done) where not archived",
    "update tasks(title, done)",
    "delete tasks",
    "read lists(space, id, name)",
]

[database.shared]
uses = "{other_pk}/Notes/notes"
needs = ["read notes(space, id, title)"]

[rights]
needs = ["jit"]
"#
    ))
    .unwrap();

    // Unchanged: reordered columns/statements, renamed `uses` local alias, added optional items.
    let v2_same = parse_manifest(&format!(
        r#"[app]
name = "Tasks"
publisher = "{pk}"
version = 2
runtime = 1

[database.notes_alias]
uses = "{other_pk}/Notes/notes"
needs = ["read notes(title, id, space)"]
optional = ["read notes(body)"]

[database.tasks]
defines = "schema.sql"
needs = [
    "read lists(name, space, id)",
    "delete tasks",
    "update tasks(done, title)",
    "read tasks(done, title, id, space) where not archived",
]
optional = ["own queries"]

[rights]
needs = ["jit"]
optional = ["3d"]

[[outside]]
server = "https://example.com"
optional = true
"#
    ))
    .unwrap();
    let diff = compare_needs(&v1, &v2_same);
    assert_eq!(diff.change, NeedsChange::Unchanged);
    assert!(diff.added.is_empty());
    assert!(diff.dropped.is_empty());

    // Narrowed: drop column `title` from update, drop `delete tasks`, add `where active` to lists,
    // drop `shared` database, drop `jit` right.
    let v2_narrow = parse_manifest(&format!(
        r#"[app]
name = "Tasks"
publisher = "{pk}"
version = 2
runtime = 1

[database.tasks]
defines = "schema.sql"
needs = [
    "read tasks(space, id, title, done) where not archived",
    "update tasks(done)",
    "read lists(space, id, name) where active",
]
"#
    ))
    .unwrap();
    let diff = compare_needs(&v1, &v2_narrow);
    assert_eq!(diff.change, NeedsChange::Narrowed);
    assert!(diff.added.is_empty());
    assert!(diff.dropped.contains(&NeedDelta::Right(Right::Jit)));
    assert!(diff.dropped.iter().any(|d| matches!(
        d,
        NeedDelta::Column { table, verb: NeedVerb::Update, column, .. }
            if table == "tasks" && column == "title"
    )));
    assert!(diff.dropped.iter().any(|d| matches!(
        d,
        NeedDelta::Delete { table, .. } if table == "tasks"
    )));
    assert!(diff.dropped.iter().any(|d| matches!(
        d,
        NeedDelta::WhereAdded { table, new, .. } if table == "lists" && new == "active"
    )));
    assert!(diff.dropped.iter().any(|d| matches!(
        d,
        NeedDelta::Database(db) if db.db_name == "notes"
    )));

    // Grown: `where` removed (`Some("not archived") -> None`) — Exit check!
    let v2_where_removed = parse_manifest(&format!(
        r#"[app]
name = "Tasks"
publisher = "{pk}"
version = 2
runtime = 1

[database.tasks]
defines = "schema.sql"
needs = [
    "read tasks(space, id, title, done)",
    "update tasks(title, done)",
    "delete tasks",
    "read lists(space, id, name)",
]

[database.shared]
uses = "{other_pk}/Notes/notes"
needs = ["read notes(space, id, title)"]

[rights]
needs = ["jit"]
"#
    ))
    .unwrap();
    let diff = compare_needs(&v1, &v2_where_removed);
    assert_eq!(diff.change, NeedsChange::Grew);
    assert!(diff.added.iter().any(|d| matches!(
        d,
        NeedDelta::WhereRemoved { table, old, .. } if table == "tasks" && old == "not archived"
    )));

    // Grown: `where` changed (`Some("not archived") -> Some("true")` or any non-identical expr) — Exit check!
    for new_cond in ["true", "not archived and not deleted", "NOT archived"] {
        let v2_where_changed = parse_manifest(&format!(
            r#"[app]
name = "Tasks"
publisher = "{pk}"
version = 2
runtime = 1

[database.tasks]
defines = "schema.sql"
needs = [
    "read tasks(space, id, title, done) where {new_cond}",
    "update tasks(title, done)",
    "delete tasks",
    "read lists(space, id, name)",
]

[database.shared]
uses = "{other_pk}/Notes/notes"
needs = ["read notes(space, id, title)"]

[rights]
needs = ["jit"]
"#
        ))
        .unwrap();
        let diff = compare_needs(&v1, &v2_where_changed);
        assert_eq!(diff.change, NeedsChange::Grew, "cond={new_cond}");
        assert!(diff.added.iter().any(|d| matches!(
            d,
            NeedDelta::WhereChanged { table, old, new, .. }
                if table == "tasks" && old == "not archived" && new == new_cond
        )));
    }

    // Grown even when other needs are simultaneously dropped (drop `delete`, add column `due`).
    let v2_mixed = parse_manifest(&format!(
        r#"[app]
name = "Tasks"
publisher = "{pk}"
version = 2
runtime = 1

[database.tasks]
defines = "schema.sql"
needs = [
    "read tasks(space, id, title, done, due) where not archived",
    "update tasks(title, done)",
    "read lists(space, id, name)",
]

[database.shared]
uses = "{other_pk}/Notes/notes"
needs = ["read notes(space, id, title)"]

[rights]
needs = ["jit"]
"#
    ))
    .unwrap();
    let diff = compare_needs(&v1, &v2_mixed);
    assert_eq!(diff.change, NeedsChange::Grew);
    assert!(!diff.added.is_empty());
    assert!(!diff.dropped.is_empty());

    // Grown: adding a database, table, `own queries`, right, interface, or connector.
    let v2_more = parse_manifest(&format!(
        r#"[app]
name = "Tasks"
publisher = "{pk}"
version = 2
runtime = 1

[database.tasks]
defines = "schema.sql"
needs = [
    "read tasks(space, id, title, done) where not archived",
    "update tasks(title, done)",
    "delete tasks",
    "read lists(space, id, name)",
    "read tags(space, id)",
    "own queries",
]

[database.shared]
uses = "{other_pk}/Notes/notes"
needs = ["read notes(space, id, title)"]

[database.extra]
uses = "{other_pk}/Calendar/events"
needs = ["read events(space, id)"]

[rights]
needs = ["jit", "3d"]

[[provides]]
interface = "share.Receive"

[[wants]]
interface = "select.Object"

[[outside]]
server = "https://api.example.com"
"#
    ))
    .unwrap();
    let diff = compare_needs(&v1, &v2_more);
    assert_eq!(diff.change, NeedsChange::Grew);
    assert!(diff.added.contains(&NeedDelta::Right(Right::ThreeD)));
    assert!(
        diff.added
            .contains(&NeedDelta::ProvidedInterface("share.Receive".into()))
    );
    assert!(
        diff.added
            .contains(&NeedDelta::WantedInterface("select.Object".into()))
    );
    assert!(
        diff.added
            .contains(&NeedDelta::OutsideConnector(OutsideServer::Origin(
                "https://api.example.com".into()
            )))
    );
    assert!(
        diff.added
            .iter()
            .any(|d| matches!(d, NeedDelta::OwnQueries { .. }))
    );
    assert!(
        diff.added
            .iter()
            .any(|d| matches!(d, NeedDelta::Table { table, .. } if table == "tags"))
    );
    assert!(
        diff.added
            .iter()
            .any(|d| matches!(d, NeedDelta::Database(db) if db.db_name == "events"))
    );

    // Moving a needed capability to optional narrows; moving optional to needed grows.
    let diff_narrow_from_more = compare_needs(&v2_more, &v2_same);
    assert_eq!(diff_narrow_from_more.change, NeedsChange::Narrowed);
    assert!(diff_narrow_from_more.added.is_empty());
    assert!(
        diff_narrow_from_more
            .dropped
            .contains(&NeedDelta::Right(Right::ThreeD))
    );
    assert!(
        diff_narrow_from_more
            .dropped
            .contains(&NeedDelta::ProvidedInterface("share.Receive".into()))
    );
    assert!(
        diff_narrow_from_more
            .dropped
            .contains(&NeedDelta::WantedInterface("select.Object".into()))
    );
    assert!(
        diff_narrow_from_more
            .dropped
            .contains(&NeedDelta::OutsideConnector(OutsideServer::Origin(
                "https://api.example.com".into()
            )))
    );

    // Renaming a defining database is a new database target -> Grew.
    let v2_renamed_def = parse_manifest(&format!(
        r#"[app]
name = "Tasks"
publisher = "{pk}"
version = 2
runtime = 1

[database.items]
defines = "schema.sql"
needs = ["read tasks(space, id, title, done) where not archived"]

[database.shared]
uses = "{other_pk}/Notes/notes"
needs = ["read notes(space, id, title)"]

[rights]
needs = ["jit"]
"#
    ))
    .unwrap();
    let diff_renamed = compare_needs(&v1, &v2_renamed_def);
    assert_eq!(diff_renamed.change, NeedsChange::Grew);
    assert!(
        diff_renamed
            .added
            .iter()
            .any(|d| matches!(d, NeedDelta::Database(db) if db.db_name == "items"))
    );
    assert!(
        diff_renamed
            .dropped
            .iter()
            .any(|d| matches!(d, NeedDelta::Database(db) if db.db_name == "tasks"))
    );
}

// ============================================================================
// 6. Runtime capability reporting
// ============================================================================

#[test]
fn runtime_support_reports_every_needed_and_optional_unavailable_capability() {
    let key = test_key(0xcc);
    let base = base_app_header(&key);

    // Needed unsupported items each individually block installation.
    let blocking_snippets = [
        (
            "[database.d]\ndefines = \"schema.sql\"\nneeds = [\"own queries\"]\n",
            "own queries",
        ),
        ("[[provides]]\ninterface = \"a.B\"\n", "a.B"),
        ("[[wants]]\ninterface = \"c.D\"\n", "c.D"),
        (
            "[[outside]]\nserver = \"https://example.com\"\n",
            "example.com",
        ),
        ("[[outside]]\nserver = \"ask\"\n", "ask"),
        ("[rights]\nneeds = [\"3d\"]\n", "3d"),
        ("[rights]\nneeds = [\"notifications\"]\n", "notifications"),
    ];
    for (snippet, expected) in blocking_snippets {
        let m = parse_manifest(&format!("{base}\n{snippet}")).unwrap();
        let support = m.check_runtime_support();
        assert!(!support.is_installable(), "snippet must block: {snippet}");
        let err = support.ensure_installable().unwrap_err();
        assert!(err.contains(expected), "err={err:?}, expected={expected:?}");
    }

    // These are supported, needed or optional, and never reported unavailable.
    for right in ["jit", "background"] {
        for list in ["needs", "optional"] {
            let text = format!("{base}\n[rights]\n{list} = [\"{right}\"]\n");
            let support = parse_manifest(&text).unwrap().check_runtime_support();
            assert!(support.is_installable());
            assert!(support.unavailable_optional.is_empty());
        }
    }
}

// ============================================================================
// 7. 100,000 seeded random text & mutated manifest tests (must never panic)
// ============================================================================

#[test]
fn seeded_random_text_and_mutated_manifests_100k_never_panic() {
    let mut rng = Rng::new(0x5eed_f00d_b2b0_0001);
    let key = test_key(0xdd);
    let pk = pub_str(&key);

    let golden = format!(
        r#"[app]
name = "Tasks"
publisher = "{pk}"
version = 7
runtime = 1

[database.tasks]
defines = "schema.sql"
needs = [
    "read tasks(space, id, title, done) where not archived",
    "insert tasks(space, id, title, done)",
    "update tasks(title, done)",
    "delete tasks",
]
optional = [
    "read tasks(due) where not archived",
    "own queries",
]

[[provides]]
interface = "share.Receive"
optional = true

[[wants]]
interface = "select.Object"
optional = true

[rights]
needs = ["jit"]
optional = ["3d", "notifications", "background"]

[[outside]]
server = "https://calendar.example.com"
optional = true

[reasons]
"delete tasks" = "Removes \"finished\" tasks \\ \u00e4"
"jit" = "Runs your formulas"
"#
    );
    let golden_parsed = parse_manifest(&golden).expect("golden seed must parse");

    const TOKENS: &[&str] = &[
        "[app]",
        "[database.tasks]",
        "[[provides]]",
        "[[wants]]",
        "[[outside]]",
        "[rights]",
        "name",
        "publisher",
        "version",
        "runtime",
        "defines",
        "uses",
        "needs",
        "optional",
        "interface",
        "server",
        "=",
        ".",
        ",",
        "[",
        "]",
        "{",
        "}",
        "\"",
        "'",
        "\"\"\"",
        "#",
        "\\",
        "\\u",
        "\\n",
        "\\t",
        "\n",
        "\r\n",
        "\r",
        " ",
        "\t",
        "true",
        "false",
        "0",
        "1",
        "-1",
        "1.5",
        "read ",
        "insert ",
        "update ",
        "delete ",
        "own queries",
        "where ",
        "tasks(",
        "space, id",
        ")",
        "https://a.b",
        "ask",
        "ed25519:",
        "\u{202e}",
        "\u{00a0}",
        "\x00",
    ];

    // 50,000 random raw byte & token-soup inputs.
    let mut raw_buf = Vec::with_capacity(512);
    let mut str_buf = String::with_capacity(512);
    for case in 0..50_000usize {
        if case % 2 == 0 {
            raw_buf.clear();
            let len = rng.usize(256);
            raw_buf.resize(len, 0);
            for b in &mut raw_buf {
                *b = (rng.next() & 0xff) as u8;
            }
            let _ = parse_manifest_bytes(&raw_buf);
        } else {
            str_buf.clear();
            let parts = 1 + rng.usize(32);
            for _ in 0..parts {
                str_buf.push_str(TOKENS[rng.usize(TOKENS.len())]);
            }
            if let Ok(m) = parse_manifest(&str_buf) {
                write_manifest(&m).unwrap();
                let _ = m.check_runtime_support();
                for db in &m.databases {
                    let _ = db.needed_table_grants();
                }
            }
        }
    }

    // 50,000 seeded mutations of the golden manifest (flips, deletions, insertions, truncations,
    // line swaps) — must never panic, and any mutant that still parses must work cleanly across
    // all downstream operations.
    let golden_bytes = golden.as_bytes();
    let golden_lines: Vec<&str> = golden.lines().collect();
    let mut mutated = Vec::with_capacity(golden_bytes.len() + 64);

    for case in 0..50_000usize {
        mutated.clear();
        match case % 5 {
            0 => {
                // Random 1..=4 byte flips.
                mutated.extend_from_slice(golden_bytes);
                let flips = 1 + rng.usize(4);
                for _ in 0..flips {
                    let pos = rng.usize(mutated.len());
                    mutated[pos] ^= 1u8.wrapping_add((rng.next() % 255) as u8);
                }
            }
            1 => {
                // Random slice deletion.
                let a = rng.usize(golden_bytes.len());
                let b = a + rng.usize((golden_bytes.len() - a).min(64) + 1);
                mutated.extend_from_slice(&golden_bytes[..a]);
                mutated.extend_from_slice(&golden_bytes[b..]);
            }
            2 => {
                // Random token insertion at an arbitrary byte offset.
                let pos = rng.usize(golden_bytes.len() + 1);
                let tok = TOKENS[rng.usize(TOKENS.len())].as_bytes();
                mutated.extend_from_slice(&golden_bytes[..pos]);
                mutated.extend_from_slice(tok);
                mutated.extend_from_slice(&golden_bytes[pos..]);
            }
            3 => {
                // Random truncation.
                let cut = rng.usize(golden_bytes.len());
                mutated.extend_from_slice(&golden_bytes[..cut]);
            }
            _ => {
                // Random line swap / duplication / omission.
                let mut lines = golden_lines.clone();
                let ops = 1 + rng.usize(3);
                for _ in 0..ops {
                    if lines.is_empty() {
                        break;
                    }
                    match rng.usize(3) {
                        0 => {
                            let i = rng.usize(lines.len());
                            let j = rng.usize(lines.len());
                            lines.swap(i, j);
                        }
                        1 => {
                            let i = rng.usize(lines.len());
                            let line = lines[i];
                            lines.insert(i, line);
                        }
                        _ => {
                            let i = rng.usize(lines.len());
                            lines.remove(i);
                        }
                    }
                }
                for l in lines {
                    mutated.extend_from_slice(l.as_bytes());
                    mutated.push(b'\n');
                }
            }
        }

        if let Ok(parsed) = parse_manifest_bytes(&mutated) {
            write_manifest(&parsed).unwrap();
            let _ = parsed.check_runtime_support();
            let _ = compare_needs(&golden_parsed, &parsed);
            for db in &parsed.databases {
                let _ = db.needed_table_grants();
            }
        }
    }
}
