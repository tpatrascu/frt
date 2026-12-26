//! What is wrong with the SQL of an app, for its developer.

use std::fmt;

use sqlparser::parser::ParserError;
use sqlparser::tokenizer::{Location, Span, TokenizerError};

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error {
    pub text: String,
    /// Line and column in the text that the developer wrote, both counted from 1. `None` if only
    /// the text says where it is.
    pub at: Option<(u64, u64)>,
}

impl Error {
    pub(crate) fn new(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            at: None,
        }
    }

    pub(crate) fn at(span: Span, text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            at: position(span.start),
        }
    }

    /// In front of the text, name what it is about.
    pub(crate) fn about(self, what: impl fmt::Display) -> Self {
        Self {
            text: format!("{what}: {}", self.text),
            ..self
        }
    }

    /// Use this position if there is none yet.
    pub(crate) fn or_at(self, span: Span) -> Self {
        Self {
            at: self.at.or(position(span.start)),
            ..self
        }
    }
}

/// The parser gives syntax that has no position the line 0.
fn position(location: Location) -> Option<(u64, u64)> {
    (location.line > 0).then_some((location.line, location.column))
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some((line, column)) = self.at {
            write!(f, "line {line}, column {column}: ")?;
        }
        f.write_str(&self.text)
    }
}

impl std::error::Error for Error {}

impl From<TokenizerError> for Error {
    fn from(err: TokenizerError) -> Self {
        Self {
            text: err.message,
            at: position(err.location),
        }
    }
}

impl From<ParserError> for Error {
    fn from(err: ParserError) -> Self {
        let text = match err {
            ParserError::TokenizerError(text) | ParserError::ParserError(text) => text,
            ParserError::RecursionLimitExceeded => "it is nested too deeply".into(),
        };
        // The parser only has the position in its text.
        let found = text.rsplit_once(" at Line: ").and_then(|(before, place)| {
            let (line, column) = place.split_once(", Column: ")?;
            Some((before.to_owned(), line.parse().ok()?, column.parse().ok()?))
        });
        match found {
            Some((text, line, column)) => Self {
                text: text.trim_end_matches(',').into(),
                at: Some((line, column)),
            },
            None => Self::new(text),
        }
    }
}

impl From<fdb_query::error::Error> for Error {
    fn from(err: fdb_query::error::Error) -> Self {
        use fdb_query::error::Error as Fdb;
        match err {
            // Without "SQL plan error", which tells the developer nothing.
            Fdb::SqlPlan(text) | Fdb::SqlParse(text) | Fdb::SqlExec(text) => Self::new(text),
            Fdb::TableNotFound(name) => Self::new(format!("there is no table '{name}'")),
            err => Self::new(err.to_string()),
        }
    }
}
