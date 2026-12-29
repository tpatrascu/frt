//! Writes a `manifest.toml`, for the build tool.

use std::fmt::{Display, Write as _};

use crate::format_publisher_key;
use crate::manifest::{
    DatabaseSource, InterfaceDecl, Manifest, ManifestError, ManifestErrorKind, parse_manifest,
};

/// Write a manifest. [`parse_manifest`] has read it again, and found the same.
pub fn write_manifest(manifest: &Manifest) -> Result<String, ManifestError> {
    let text = text(manifest);
    if parse_manifest(&text)? == *manifest {
        return Ok(text);
    }
    let text = "this manifest cannot be written so that it stays the same";
    Err(ManifestError::new(1, ManifestErrorKind::InvalidValue, text))
}

fn text(manifest: &Manifest) -> String {
    let mut out = String::new();
    let app = &manifest.app;
    // Writing into a String cannot fail.
    _ = write!(
        out,
        "[app]\nname = {}\npublisher = {}\nversion = {}\nruntime = {}\n",
        quoted(&app.name),
        quoted(&format_publisher_key(&app.publisher)),
        app.version,
        app.runtime
    );
    for database in &manifest.databases {
        _ = writeln!(out, "\n[database.{}]", database.name);
        _ = match &database.source {
            DatabaseSource::Defines { schema_path } => {
                writeln!(out, "defines = {}", quoted(schema_path))
            }
            DatabaseSource::Uses(other) => writeln!(out, "uses = {}", quoted(&other.to_string())),
        };
        list(&mut out, "needs", &database.needs);
        list(&mut out, "optional", &database.optional);
    }
    interfaces(&mut out, "provides", &manifest.provides);
    interfaces(&mut out, "wants", &manifest.wants);
    let rights = &manifest.rights;
    if !(rights.needs.is_empty() && rights.optional.is_empty()) {
        out.push_str("\n[rights]\n");
        list(&mut out, "needs", &rights.needs);
        list(&mut out, "optional", &rights.optional);
    }
    for outside in &manifest.outside {
        _ = writeln!(
            out,
            "\n[[outside]]\nserver = {}",
            quoted(&outside.server.to_string())
        );
        optional(&mut out, outside.optional);
    }
    if !manifest.reasons.is_empty() {
        out.push_str("\n[reasons]\n");
        for reason in &manifest.reasons {
            _ = writeln!(out, "{} = {}", quoted(&reason.need), quoted(&reason.text));
        }
    }
    out
}

fn list(out: &mut String, name: &str, items: &[impl Display]) {
    if items.is_empty() {
        return;
    }
    _ = writeln!(out, "{name} = [");
    for item in items {
        _ = writeln!(out, "    {},", quoted(&item.to_string()));
    }
    out.push_str("]\n");
}

fn interfaces(out: &mut String, kind: &str, list: &[InterfaceDecl]) {
    for item in list {
        _ = writeln!(out, "\n[[{kind}]]\ninterface = {}", quoted(&item.interface));
        optional(out, item.optional);
    }
}

fn optional(out: &mut String, is_optional: bool) {
    if is_optional {
        out.push_str("optional = true\n");
    }
}

fn quoted(text: &str) -> String {
    let mut out = String::from("\"");
    for char in text.chars() {
        match char {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            char if char.is_control() => _ = write!(out, "\\u{:04x}", u32::from(char)),
            char => out.push(char),
        }
    }
    out.push('"');
    out
}
