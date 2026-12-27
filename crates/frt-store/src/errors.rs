//! What the host learns. Apps only get an [`Answer`](crate::answer::Answer).

use std::fmt;

use crate::grant::AppId;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// The database. After [`Unknown`](frt_sync::errors::Error::Unknown) or
    /// [`RecoveryRequired`](frt_sync::errors::Error::RecoveryRequired), reopen before writing.
    Database(frt_sync::errors::Error),
    /// The tables cannot be used.
    Schema(String),
    /// The grant cannot be used. The rights are as before.
    Grant(String),
    /// A query of the app does not work with its rights. The text names nothing that is hidden
    /// from the app, so its developer may see it.
    Query {
        number: usize,
        reason: String,
    },
    /// The same for a live query.
    Live {
        number: usize,
        reason: String,
    },
    /// The same for a statement.
    Statement {
        number: usize,
        reason: String,
    },
    /// The same for an index.
    Index {
        number: usize,
        reason: String,
    },
    Installed(AppId),
    NotInstalled(AppId),
}

pub type Result<T> = std::result::Result<T, Error>;

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Database(err) => err.fmt(f),
            Error::Schema(text) => write!(f, "the tables cannot be used: {text}"),
            Error::Grant(text) => write!(f, "the grant cannot be used: {text}"),
            Error::Query { number, reason } => write!(f, "query {number}: {reason}"),
            Error::Live { number, reason } => write!(f, "live query {number}: {reason}"),
            Error::Statement { number, reason } => write!(f, "statement {number}: {reason}"),
            Error::Index { number, reason } => write!(f, "index {number}: {reason}"),
            Error::Installed(app) => write!(f, "{app} is already installed"),
            Error::NotInstalled(app) => write!(f, "{app} is not installed"),
        }
    }
}

impl std::error::Error for Error {}

impl From<frt_sync::errors::Error> for Error {
    fn from(err: frt_sync::errors::Error) -> Self {
        Error::Database(err)
    }
}

impl From<fdb::Error> for Error {
    fn from(err: fdb::Error) -> Self {
        Error::Database(err.into())
    }
}
