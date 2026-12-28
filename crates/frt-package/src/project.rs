//! `frt.toml`, which a developer writes. It has the same strict grammar as `manifest.toml`, and
//! `frt build` makes the one from the other.
//!
//! There is no list of needs in it. They come from the program.

use std::collections::HashSet;

use crate::manifest::{
    MAX_CONDITION_BYTES, ManifestError, ManifestErrorKind, OutsideDecl, REASONS, Reason,
    RightsDecl, SectionHeader, Spanned, TomlSection, TomlValue, check_allowed_keys,
    parse_database_ref, parse_interface_sections, parse_outside_sections, parse_reasons_section,
    parse_rights_section, parse_toml_subset, take_opt_str, take_req_int, take_req_str,
    validate_app_name, validate_db_name, validate_sql_ident,
};
use crate::{DatabaseRef, InterfaceDecl};

/// The file in the folder of the project.
pub const PROJECT_PATH: &str = "frt.toml";
pub const MAX_PROJECT_BYTES: usize = 256 << 10;

/// A `frt.toml` that has been checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Project {
    pub name: String,
    pub version: u64,
    /// The line of `version`, which grows with each package.
    pub version_line: usize,
    pub databases: Vec<ProjectDatabase>,
    pub provides: Vec<InterfaceDecl>,
    pub wants: Vec<InterfaceDecl>,
    pub rights: RightsDecl,
    pub outside: Vec<OutsideDecl>,
    /// Each with its line.
    pub reasons: Vec<(Reason, usize)>,
}

/// `[database.<name>]` and `[database.<name>.only]`
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectDatabase {
    pub name: String,
    pub source: ProjectSource,
    /// The path of its `schema.sql` in the project, as the macros of the app name it.
    pub schema: String,
    pub only: Vec<Only>,
    pub line: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProjectSource {
    /// The database belongs to this app.
    Defines,
    /// It belongs to another app, and `schema` is a copy of its tables.
    Uses(DatabaseRef),
}

/// The app sees only the rows of a table for which the condition is true.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Only {
    pub table: String,
    pub condition: String,
    pub line: usize,
}

type Result<T> = std::result::Result<T, ManifestError>;

fn wrong<T>(line: usize, kind: ManifestErrorKind, text: impl Into<String>) -> Result<T> {
    Err(ManifestError::new(line, kind, text))
}

/// Read a `frt.toml`. Errors name the line and what would be right.
pub fn parse_project(bytes: &[u8]) -> Result<Project> {
    parse(bytes).map_err(|err| err.in_file(PROJECT_PATH))
}

fn parse(bytes: &[u8]) -> Result<Project> {
    if bytes.len() > MAX_PROJECT_BYTES {
        let text = format!("the file is longer than {MAX_PROJECT_BYTES} bytes");
        return wrong(1, ManifestErrorKind::TooLarge, text);
    }
    let text = std::str::from_utf8(bytes).or_else(|err| {
        let before = &bytes[..err.valid_up_to()];
        let line = before.iter().filter(|&&byte| byte == b'\n').count() + 1;
        wrong(
            line,
            ManifestErrorKind::InvalidUtf8,
            "the file is not UTF-8",
        )
    })?;
    let mut app = None;
    let mut rights = RightsDecl::default();
    let mut reasons = Vec::new();
    let mut databases = Vec::new();
    let mut only = Vec::new();
    let (mut provides, mut wants, mut outside) = (Vec::new(), Vec::new(), Vec::new());
    for section in parse_toml_subset(text, true)?.sections {
        let line = section.line;
        let unknown = |text: String| wrong(line, ManifestErrorKind::UnknownSection, text);
        match &section.header {
            SectionHeader::Standard {
                first,
                second,
                third,
            } => match (first.as_str(), second.clone(), third.as_deref()) {
                ("app", None, _) => app = Some(section),
                ("rights", None, _) => rights = parse_rights_section(section)?,
                (REASONS, None, _) => reasons = parse_reasons_section(section)?,
                ("database", Some(name), None) => databases.push(database(name, &section)?),
                ("database", Some(name), Some("only")) => only.push((name, section)),
                ("database", ..) => {
                    return unknown(
                        "write [database.<name>], and [database.<name>.only] for conditions".into(),
                    );
                }
                ("provides" | "wants" | "outside", None, _) => {
                    return unknown(format!("write [[{first}]] with two brackets"));
                }
                _ => {
                    return unknown(format!(
                        "there is no section [{first}...]. Possible are [app], [database.<name>], \
                         [database.<name>.only], [rights], [reasons], [[provides]], [[wants]] and \
                         [[outside]]"
                    ));
                }
            },
            SectionHeader::ArrayOfTables(name) => match name.as_str() {
                "provides" => provides.push(section),
                "wants" => wants.push(section),
                "outside" => outside.push(section),
                other => return unknown(format!("write [{other}] with one bracket")),
            },
        }
    }

    let Some(app) = app else {
        let text = "the section [app] with `name` and `version` is missing";
        return wrong(1, ManifestErrorKind::MissingSection, text);
    };
    if let Some(publisher) = app.entries.get("publisher") {
        let text = "the publisher is not written here. `frt build` takes it from your key";
        return wrong(publisher.line, ManifestErrorKind::UnknownKey, text);
    }
    check_allowed_keys(
        &app,
        "[app], only `name` and `version`",
        &["name", "version"],
    )?;
    let (name, line) = take_req_str(&app, "[app]", "name")?;
    validate_app_name(name, line)?;
    let (version, version_line) = take_req_int(&app, "[app]", "version")?;
    if version == 0 {
        let text = "the first version is 1";
        return wrong(version_line, ManifestErrorKind::InvalidValue, text);
    }

    for (name, section) in only {
        let line = section.line;
        let Some(database) = databases.iter_mut().find(|database| database.name == name) else {
            let text = format!("there is no [database.{name}] for these conditions");
            return wrong(line, ManifestErrorKind::MissingSection, text);
        };
        database.only = conditions(section)?;
    }
    one_of_each(&databases)?;
    Ok(Project {
        name: name.into(),
        version,
        version_line,
        databases,
        provides: parse_interface_sections(provides, "provides")?,
        wants: parse_interface_sections(wants, "wants")?,
        rights,
        outside: parse_outside_sections(outside)?,
        reasons: (reasons.into_iter())
            .map(|Spanned { value, line }| (value, line))
            .collect(),
    })
}

fn database(name: String, section: &TomlSection) -> Result<ProjectDatabase> {
    let line = section.line;
    validate_db_name(&name, line)?;
    let label = format!("[database.{name}]");
    for key in ["needs", "optional"] {
        if let Some(entry) = section.entries.get(key) {
            let text = "needs are not written here. `frt build` finds them in the program, and \
                        [database.<name>.only] can make them narrower";
            return wrong(entry.line, ManifestErrorKind::UnknownKey, text);
        }
    }
    check_allowed_keys(section, &label, &["defines", "uses", "schema"])?;
    let defines = take_opt_str(section, &label, "defines")?;
    let uses = take_opt_str(section, &label, "uses")?;
    let schema = take_opt_str(section, &label, "schema")?;
    let (source, (schema, schema_line)) = match (defines, uses, schema) {
        (Some(path), None, None) => (ProjectSource::Defines, path),
        (None, Some((database, line)), Some(path)) => {
            let database = parse_database_ref(database, line)?;
            (ProjectSource::Uses(database), path)
        }
        _ => {
            let text = format!(
                "{label} needs `defines = \"schema.sql\"` for a database of this app, or `uses = \
                 \"ed25519:<key>/<app>/<database>\"` and `schema = \"<path>\"` for one of another app"
            );
            return wrong(line, ManifestErrorKind::InvalidValue, text);
        }
    };
    let is_name = |part: &str| !matches!(part, "" | "." | "..");
    if !schema.split('/').all(is_name) || schema.contains(['\\', '\0']) {
        let text = format!("{schema:?} is no path in the folder of the project");
        return wrong(schema_line, ManifestErrorKind::InvalidValue, text);
    }
    Ok(ProjectDatabase {
        name,
        source,
        schema: schema.into(),
        only: Vec::new(),
        line,
    })
}

fn conditions(section: TomlSection) -> Result<Vec<Only>> {
    let mut found = Vec::new();
    for (table, Spanned { value, line }) in section.entries {
        validate_sql_ident(&table, "table", line)?;
        let TomlValue::Str(condition) = value else {
            let text =
                format!("the condition for '{table}' must be a string, such as \"not done\"");
            return wrong(line, ManifestErrorKind::TypeMismatch, text);
        };
        // The manifest has it in one line.
        let is_line = condition.trim() == condition && !condition.chars().any(char::is_control);
        if condition.is_empty() || !is_line || condition.len() > MAX_CONDITION_BYTES {
            let text = format!(
                "the condition for '{table}' must be one line of at most {MAX_CONDITION_BYTES} \
                 bytes, without spaces around it"
            );
            return wrong(line, ManifestErrorKind::InvalidValue, text);
        }
        found.push(Only {
            table,
            condition,
            line,
        });
    }
    found.sort_by_key(|only| only.line);
    Ok(found)
}

/// The macros name a database only by the path of its schema.
fn one_of_each(databases: &[ProjectDatabase]) -> Result<()> {
    let mut paths = HashSet::new();
    let mut has_own = false;
    for database in databases {
        if !paths.insert(&database.schema) {
            let text = format!("two databases have the schema {:?}", database.schema);
            return wrong(database.line, ManifestErrorKind::InvalidValue, text);
        }
        if database.source == ProjectSource::Defines && std::mem::replace(&mut has_own, true) {
            let text = "an app can define only one database";
            return wrong(
                database.line,
                ManifestErrorKind::MultipleDefiningDatabases,
                text,
            );
        }
    }
    Ok(())
}
