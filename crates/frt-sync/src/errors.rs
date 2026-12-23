//! What can go wrong apart from the change itself.

use std::fmt;

/// A failure that says nothing about the change.
///
/// There is deliberately no case for "the change does not apply". That is a result, see
/// [`Outcome`](crate::apply::Outcome), and all devices agree on it. If a failure of one device
/// were recorded like that, this device would differ from all others from then on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// A problem of this device, such as a full disk. Record nothing and try again later.
    Device(String),
    /// A mistake in our code. Stop the space and report it.
    Bug(String),
}

pub type Result<T> = std::result::Result<T, Error>;

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Device(text) => write!(f, "problem of this device: {text}"),
            Error::Bug(text) => write!(f, "mistake in the code: {text}"),
        }
    }
}

impl std::error::Error for Error {}
