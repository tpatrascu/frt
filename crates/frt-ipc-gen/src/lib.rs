//! Interface definition parser, validator, canonical BLAKE3 hasher, and Rust code generator.
//!
//! Usable directly from `build.rs` scripts (to emit Rust client/server/codec modules) and by the
//! broker (to parse and compare interface hashes from package manifests).

pub mod ast;
pub mod check;
pub mod emit;
pub mod hash;
pub mod parse;

use std::fmt;
use std::path::Path;

pub use ast::Schema;
pub use check::{CheckError, ValidatedSchema};
pub use parse::ParseError;

/// Combined error returned by high-level compile/generate entry points.
#[derive(Debug)]
pub enum GenError {
    Io(std::io::Error),
    Parse(ParseError),
    Check(CheckError),
}

impl fmt::Display for GenError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => write!(f, "I/O error: {e}"),
            Self::Parse(e) => write!(f, "{e}"),
            Self::Check(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for GenError {}

impl From<std::io::Error> for GenError {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e)
    }
}

impl From<ParseError> for GenError {
    fn from(e: ParseError) -> Self {
        Self::Parse(e)
    }
}

impl From<CheckError> for GenError {
    fn from(e: CheckError) -> Self {
        Self::Check(e)
    }
}

/// Parse and validate an interface definition string.
pub fn compile(src: &str) -> Result<ValidatedSchema, GenError> {
    let ast = parse::parse(src)?;
    let validated = check::check(&ast)?;
    Ok(validated)
}

/// Parse, validate, and emit Rust source code for an interface definition string.
pub fn generate(src: &str) -> Result<String, GenError> {
    let validated = compile(src)?;
    Ok(emit::emit(&validated))
}

/// Parse, validate, and compute the canonical BLAKE3 hash of the named interface.
pub fn interface_hash(src: &str, interface_name: &str) -> Result<Option<[u8; 32]>, GenError> {
    let validated = compile(src)?;
    Ok(validated
        .interfaces
        .iter()
        .find(|i| i.name == interface_name)
        .map(|i| hash::hash_interface(&validated, i)))
}

/// Helper for `build.rs`: read an `.frt` interface file and write generated Rust code to `out_path`.
pub fn generate_file(
    in_path: impl AsRef<Path>,
    out_path: impl AsRef<Path>,
) -> Result<(), GenError> {
    let src = std::fs::read_to_string(in_path.as_ref())?;
    let code = generate(&src)?;
    if let Some(parent) = out_path.as_ref().parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(out_path.as_ref(), code)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonical_hash_ignores_formatting_and_comments_and_catches_any_edit() {
        let base = r#"
            // Leading comment
            record Item {
                id: u64,
                digest: bytes32,
                tag: u32 = 0 @since 2,
                note: text? @since 2,
            }
            interface Demo @2 {
                Get(id: u64) -> Item
                event Changed() @coalesce
            }
        "#;
        let reformatted = r#"
            record Item { id: u64 digest: bytes<32> tag: u32 = 0 @since 2 note: text? @since 2 }
            interface Demo @2 { Get(id: u64) -> Item; event Changed() @coalesce }
        "#;
        assert_eq!(
            interface_hash(base, "Demo").unwrap(),
            interface_hash(reformatted, "Demo").unwrap()
        );

        let mutations = [
            // Field renamed
            base.replace("digest:", "hash:"),
            // Default changed
            base.replace("= 0", "= 1"),
            // @since changed
            base.replace("note: text? @since 2", "note: text? @since 3")
                .replace("interface Demo @2", "interface Demo @3"),
            // @coalesce removed
            base.replace("@coalesce", ""),
            // Field type changed
            base.replace("id: u64,", "id: i64,"),
            // bytes32 -> bytes16
            base.replace("bytes32", "bytes16"),
            // The same bytes, but they may not be printed
            base.replace("bytes32", "secret32"),
        ];
        let base_hash = interface_hash(base, "Demo").unwrap().unwrap();
        for (i, m) in mutations.iter().enumerate() {
            let h = interface_hash(m, "Demo").unwrap().unwrap();
            assert_ne!(h, base_hash, "mutation {i} did not change canonical hash");
        }
    }

    #[test]
    fn check_rejects_invalid_versioning_defaults_and_cycles() {
        // Version 0
        assert!(compile("interface Bad @0 { Ping() }").is_err());

        // Non-monotonic @since on record fields
        assert!(
            compile("record R { a: u32 = 0 @since 2, b: u32 @since 1 } interface I @2 { F(r: R) }")
                .is_err()
        );

        // Missing default on @since 2 non-optional field
        assert!(
            compile("record R { a: u32, b: u32 @since 2 } interface I @2 { F(r: R) }").is_err()
        );

        // Mismatched default literal type
        assert!(
            compile("record R { a: u32, b: u32 = \"hi\" @since 2 } interface I @2 { F(r: R) }")
                .is_err()
        );

        // @since exceeds interface version
        assert!(compile("interface I @1 { F() @since 2 }").is_err());
        assert!(
            compile("record R { a: u32, b: u32 = 0 @since 2 } interface I @1 { F(r: R) }").is_err()
        );

        // Direct record cycle rejected
        assert!(compile("record A { b: B } record B { a: A }").is_err());

        // Indirect cycles via list, option, and union accepted
        let ok = compile(
            r#"
            record Col { children: [Col] }
            record Node { next: Node? }
            union Expr { Leaf(u32), Wrap(Expr) }
            interface I @1 { F(c: Col, n: Node, e: Expr) }
            "#,
        )
        .unwrap();
        assert!(ok.records[1].fields[0].boxed);
        assert!(!ok.records[0].fields[0].boxed);

        // Uninhabited recursive union rejected
        assert!(compile("union Bad { Loop(Bad) }").is_err());

        // Coalesced event carrying handle rejected
        assert!(compile("interface I @1 { event Bad(h: handle<region>) @coalesce }").is_err());

        // Unknown handle kind rejected
        assert!(compile("interface I @1 { F(h: handle<socket>) }").is_err());
    }
}
