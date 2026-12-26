//! Rules for file names and entry ordering inside an FRT package.

use std::cmp::Ordering;
use std::collections::HashSet;
use std::fmt;

/// Maximum UTF-8 byte length of a single entry path.
pub const MAX_PATH_BYTES: usize = 240;

/// Maximum number of `/`-separated components in a path.
pub const MAX_PATH_DEPTH: usize = 12;

pub const MANIFEST_PATH: &str = "manifest.toml";
pub const SCHEMA_PATH: &str = "schema.sql";
pub const QUERIES_PATH: &str = "queries.sql";
pub const BIN_APP_PATH: &str = "bin/app";

/// Why a single package path is invalid.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PathError {
    Empty,
    InvalidUtf8,
    TooLong {
        len: usize,
        max: usize,
    },
    ControlChar {
        path: String,
    },
    Backslash {
        path: String,
    },
    EmptyComponent {
        path: String,
    },
    DotComponent {
        path: String,
    },
    TooDeep {
        path: String,
        depth: usize,
        max: usize,
    },
    DisallowedPath {
        path: String,
    },
}

impl fmt::Display for PathError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => write!(f, "package path must not be empty"),
            Self::InvalidUtf8 => write!(f, "package path is not valid UTF-8"),
            Self::TooLong { len, max } => {
                write!(f, "package path too long: {len} bytes (max {max})")
            }
            Self::ControlChar { path } => {
                write!(
                    f,
                    "package path contains NUL or control character: {path:?}"
                )
            }
            Self::Backslash { path } => {
                write!(f, "package path contains backslash: {path:?}")
            }
            Self::EmptyComponent { path } => {
                write!(f, "package path has an empty component: {path:?}")
            }
            Self::DotComponent { path } => {
                write!(f, "package path has '.' or '..' component: {path:?}")
            }
            Self::TooDeep { path, depth, max } => {
                write!(f, "package path too deep ({depth} > {max}): {path:?}")
            }
            Self::DisallowedPath { path } => {
                write!(f, "package path is not in an allowed location: {path:?}")
            }
        }
    }
}

impl std::error::Error for PathError {}

/// Why the ordered list of entry paths in a package index is invalid.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PathListError {
    MissingManifest,
    FirstEntryNotManifest { got: String },
    DuplicateManifest,
    DuplicatePath { path: String },
    UnsortedPaths { prev: String, next: String },
    MissingBinApp,
    FileDirConflict { file: String, child: String },
}

impl fmt::Display for PathListError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingManifest => {
                write!(f, "package index has no entries (missing manifest.toml)")
            }
            Self::FirstEntryNotManifest { got } => {
                write!(f, "entry 0 must be \"manifest.toml\", got {got:?}")
            }
            Self::DuplicateManifest => write!(f, "duplicate \"manifest.toml\" entry"),
            Self::DuplicatePath { path } => write!(f, "duplicate package path: {path:?}"),
            Self::UnsortedPaths { prev, next } => {
                write!(
                    f,
                    "package entries are not sorted in ascending byte order: {prev:?} before {next:?}"
                )
            }
            Self::MissingBinApp => write!(f, "required entry \"bin/app\" is missing"),
            Self::FileDirConflict { file, child } => {
                write!(
                    f,
                    "package path {file:?} is both a file and a parent folder of {child:?}"
                )
            }
        }
    }
}

impl std::error::Error for PathListError {}

fn validate_raw_components(path: &str, max_depth: usize) -> Result<(&str, usize), PathError> {
    if path.is_empty() {
        return Err(PathError::Empty);
    }
    if path.len() > MAX_PATH_BYTES {
        return Err(PathError::TooLong {
            len: path.len(),
            max: MAX_PATH_BYTES,
        });
    }
    for ch in path.chars() {
        if ch == '\0' || ch.is_control() {
            return Err(PathError::ControlChar {
                path: path.to_owned(),
            });
        }
        if ch == '\\' {
            return Err(PathError::Backslash {
                path: path.to_owned(),
            });
        }
    }

    let mut depth = 0usize;
    let mut first = "";
    for comp in path.split('/') {
        if comp.is_empty() {
            return Err(PathError::EmptyComponent {
                path: path.to_owned(),
            });
        }
        if comp == "." || comp == ".." {
            return Err(PathError::DotComponent {
                path: path.to_owned(),
            });
        }
        if depth == 0 {
            first = comp;
        }
        depth += 1;
        if depth > max_depth {
            return Err(PathError::TooDeep {
                path: path.to_owned(),
                depth,
                max: max_depth,
            });
        }
    }
    Ok((first, depth))
}

/// Validate a single file path inside a package.
///
/// Allowed locations:
/// - depth 1: `manifest.toml`, `schema.sql`, `queries.sql`
/// - under `bin/`: only the exact path `bin/app`
/// - under `migrations/`, `interfaces/`, `assets/`: depth 2..=12
pub fn validate_path(path: &str) -> Result<(), PathError> {
    let (first, depth) = validate_raw_components(path, MAX_PATH_DEPTH)?;
    if depth == 1 {
        if matches!(path, MANIFEST_PATH | SCHEMA_PATH | QUERIES_PATH) {
            Ok(())
        } else {
            Err(PathError::DisallowedPath {
                path: path.to_owned(),
            })
        }
    } else {
        match first {
            "bin" if path == BIN_APP_PATH => Ok(()),
            "migrations" | "interfaces" | "assets" => Ok(()),
            _ => Err(PathError::DisallowedPath {
                path: path.to_owned(),
            }),
        }
    }
}

/// Validate a relative directory path encountered while packing a source directory.
///
/// Only `bin` (depth 1, no subdirectories) and `migrations`/`interfaces`/`assets`
/// (depth 1..12, since files inside must be at depth <= 12) are allowed.
pub fn validate_source_dir_path(rel_dir: &str) -> Result<(), PathError> {
    let (first, depth) = validate_raw_components(rel_dir, MAX_PATH_DEPTH - 1)?;
    match first {
        "bin" if depth == 1 => Ok(()),
        "migrations" | "interfaces" | "assets" => Ok(()),
        _ => Err(PathError::DisallowedPath {
            path: rel_dir.to_owned(),
        }),
    }
}

/// Validate the complete ordered list of entry paths from a package index.
///
/// Enforces:
/// - Entry 0 is `manifest.toml`.
/// - Every path satisfies [`validate_path`].
/// - Entries `1..` are strictly ascending by UTF-8 bytes (no duplicates, no second `manifest.toml`).
/// - `bin/app` is present.
/// - No file path is also a parent directory prefix of another path (checked against the full set,
///   not only adjacent sorted entries, since ASCII `'-'` and `'.'` sort before `'/'`).
pub fn validate_entry_paths<'a>(paths: &[&'a str]) -> Result<(), crate::PackageError> {
    let Some(&first) = paths.first() else {
        return Err(PathListError::MissingManifest.into());
    };
    if first != MANIFEST_PATH {
        return Err(PathListError::FirstEntryNotManifest {
            got: first.to_owned(),
        }
        .into());
    }

    let mut has_bin_app = false;
    let mut file_set: HashSet<&'a str> = HashSet::with_capacity(paths.len());
    file_set.insert(first);

    for (i, &p) in paths.iter().enumerate().skip(1) {
        validate_path(p)?;
        if p == MANIFEST_PATH {
            return Err(PathListError::DuplicateManifest.into());
        }
        if i > 1 {
            let prev = paths[i - 1];
            match prev.as_bytes().cmp(p.as_bytes()) {
                Ordering::Less => {}
                Ordering::Equal => {
                    return Err(PathListError::DuplicatePath { path: p.to_owned() }.into());
                }
                Ordering::Greater => {
                    return Err(PathListError::UnsortedPaths {
                        prev: prev.to_owned(),
                        next: p.to_owned(),
                    }
                    .into());
                }
            }
        }
        if p == BIN_APP_PATH {
            has_bin_app = true;
        }
        file_set.insert(p);
    }

    if !has_bin_app {
        return Err(PathListError::MissingBinApp.into());
    }

    for &p in paths {
        for (slash_idx, _) in p.match_indices('/') {
            let prefix = &p[..slash_idx];
            if file_set.contains(prefix) {
                return Err(PathListError::FileDirConflict {
                    file: prefix.to_owned(),
                    child: p.to_owned(),
                }
                .into());
            }
        }
    }

    Ok(())
}
