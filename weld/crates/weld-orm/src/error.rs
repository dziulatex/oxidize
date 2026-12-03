//! The ORM's error type.

use std::fmt;

/// Everything that can go wrong in weld-orm.
#[derive(Debug)]
pub enum Error {
    /// The database driver failed (connection, SQL, constraint violation, ...).
    Database(sqlx::Error),
    /// A column value could not be converted to or from the Rust type.
    Conversion(String),
    /// The mapping is invalid or something asked for an unknown field/association.
    Mapping(String),
    /// A unit-of-work rule was broken (unpersisted entity in a relation, unloaded
    /// collection mutated, ...). Mirrors Doctrine's `ORMInvalidArgumentException`.
    InvalidState(String),
    /// A query expected one result and found none or several.
    NoResult(String),
    /// Anything else (I/O in the CLI, JSON, ...).
    Other(String),
}

pub type Result<T, E = Error> = std::result::Result<T, E>;

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Database(e) => write!(f, "database error: {e}"),
            Error::Conversion(m) => write!(f, "conversion error: {m}"),
            Error::Mapping(m) => write!(f, "mapping error: {m}"),
            Error::InvalidState(m) => write!(f, "invalid state: {m}"),
            Error::NoResult(m) => write!(f, "no result: {m}"),
            Error::Other(m) => f.write_str(m),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Database(e) => Some(e),
            _ => None,
        }
    }
}

impl From<sqlx::Error> for Error {
    fn from(e: sqlx::Error) -> Self {
        Error::Database(e)
    }
}

impl From<serde_json::Error> for Error {
    fn from(e: serde_json::Error) -> Self {
        Error::Other(format!("json: {e}"))
    }
}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Error::Other(format!("io: {e}"))
    }
}

pub(crate) fn conversion(msg: impl Into<String>) -> Error {
    Error::Conversion(msg.into())
}
