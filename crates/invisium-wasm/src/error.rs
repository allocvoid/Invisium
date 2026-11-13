//! The one error type of the decoder and validator.

use std::fmt;

/// What class of failure stopped decoding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorKind {
    /// Not a well-formed binary (a `CompileError` in script).
    Malformed,
    /// Well formed but fails validation (a `CompileError` in script).
    Invalid,
    /// Over one of the [`crate::Limits`] bounds.
    Limit,
    /// Uses a proposal this engine rejects; the message names it.
    Unsupported,
}

/// A decoding or validation failure, with the byte offset in the module where it was found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error {
    pub kind: ErrorKind,
    pub offset: usize,
    pub message: String,
}

impl Error {
    pub(crate) fn new(kind: ErrorKind, offset: usize, message: impl Into<String>) -> Error {
        Error { kind, offset, message: message.into() }
    }
    pub(crate) fn malformed(offset: usize, message: impl Into<String>) -> Error {
        Error::new(ErrorKind::Malformed, offset, message)
    }
    pub(crate) fn invalid(offset: usize, message: impl Into<String>) -> Error {
        Error::new(ErrorKind::Invalid, offset, message)
    }
    pub(crate) fn limit(offset: usize, message: impl Into<String>) -> Error {
        Error::new(ErrorKind::Limit, offset, message)
    }
    pub(crate) fn unsupported(offset: usize, proposal: &str) -> Error {
        Error::new(
            ErrorKind::Unsupported,
            offset,
            format!("the {proposal} proposal is not supported"),
        )
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let kind = match self.kind {
            ErrorKind::Malformed => "malformed",
            ErrorKind::Invalid => "invalid",
            ErrorKind::Limit => "over limit",
            ErrorKind::Unsupported => "unsupported",
        };
        write!(f, "{kind} module at byte {}: {}", self.offset, self.message)
    }
}

impl std::error::Error for Error {}

pub(crate) type Result<T> = std::result::Result<T, Error>;
