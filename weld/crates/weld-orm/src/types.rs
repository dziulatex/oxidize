//! Doctrine DBAL type names and the database-neutral [`Value`] carried between entities,
//! snapshots and SQL parameters.

use chrono::{DateTime, FixedOffset, NaiveDate, NaiveDateTime, NaiveTime};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use std::fmt;
use uuid::Uuid;

/// A Doctrine DBAL mapping type (`#[ORM\Column(type: ...)]`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DoctrineType {
    String,
    AsciiString,
    Text,
    Integer,
    Bigint,
    Smallint,
    Boolean,
    Decimal,
    Float,
    Datetime,
    DatetimeImmutable,
    Datetimetz,
    DatetimetzImmutable,
    Date,
    DateImmutable,
    Time,
    TimeImmutable,
    Json,
    Uuid,
    Guid,
    SimpleArray,
    Binary,
    Blob,
}

impl DoctrineType {
    /// Every type, in declaration order.
    pub const ALL: [DoctrineType; 23] = [
        Self::String,
        Self::AsciiString,
        Self::Text,
        Self::Integer,
        Self::Bigint,
        Self::Smallint,
        Self::Boolean,
        Self::Decimal,
        Self::Float,
        Self::Datetime,
        Self::DatetimeImmutable,
        Self::Datetimetz,
        Self::DatetimetzImmutable,
        Self::Date,
        Self::DateImmutable,
        Self::Time,
        Self::TimeImmutable,
        Self::Json,
        Self::Uuid,
        Self::Guid,
        Self::SimpleArray,
        Self::Binary,
        Self::Blob,
    ];

    /// The Doctrine name (`datetime_immutable`, `simple_array`, ...).
    pub fn name(self) -> &'static str {
        match self {
            Self::String => "string",
            Self::AsciiString => "ascii_string",
            Self::Text => "text",
            Self::Integer => "integer",
            Self::Bigint => "bigint",
            Self::Smallint => "smallint",
            Self::Boolean => "boolean",
            Self::Decimal => "decimal",
            Self::Float => "float",
            Self::Datetime => "datetime",
            Self::DatetimeImmutable => "datetime_immutable",
            Self::Datetimetz => "datetimetz",
            Self::DatetimetzImmutable => "datetimetz_immutable",
            Self::Date => "date",
            Self::DateImmutable => "date_immutable",
            Self::Time => "time",
            Self::TimeImmutable => "time_immutable",
            Self::Json => "json",
            Self::Uuid => "uuid",
            Self::Guid => "guid",
            Self::SimpleArray => "simple_array",
            Self::Binary => "binary",
            Self::Blob => "blob",
        }
    }

    /// Parses a Doctrine type name.
    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|t| t.name() == name)
    }

    /// The value family the type maps to, ignoring mutability and storage details.
    pub fn family(self) -> TypeFamily {
        use DoctrineType::*;
        match self {
            String | AsciiString | Text => TypeFamily::Text,
            Integer | Bigint | Smallint => TypeFamily::Integer,
            Boolean => TypeFamily::Boolean,
            Decimal => TypeFamily::Decimal,
            Float => TypeFamily::Float,
            Datetime | DatetimeImmutable => TypeFamily::DateTime,
            Datetimetz | DatetimetzImmutable => TypeFamily::DateTimeTz,
            Date | DateImmutable => TypeFamily::Date,
            Time | TimeImmutable => TypeFamily::Time,
            Json => TypeFamily::Json,
            Uuid | Guid => TypeFamily::Uuid,
            SimpleArray => TypeFamily::SimpleArray,
            Binary | Blob => TypeFamily::Bytes,
        }
    }
}

impl fmt::Display for DoctrineType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// Groups of types that share a Rust representation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TypeFamily {
    Text,
    Integer,
    Boolean,
    Decimal,
    Float,
    DateTime,
    DateTimeTz,
    Date,
    Time,
    Json,
    Uuid,
    SimpleArray,
    Bytes,
}

/// A column value, independent of the database. Entities convert to and from it, snapshots
/// are made of it, and the platform layer turns it into backend-specific parameters.
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Decimal(Decimal),
    String(String),
    Bytes(Vec<u8>),
    Json(serde_json::Value),
    Uuid(Uuid),
    DateTime(NaiveDateTime),
    DateTimeTz(DateTime<FixedOffset>),
    Date(NaiveDate),
    Time(NaiveTime),
    /// A `simple_array` value (never empty: Doctrine stores an empty array as NULL).
    Array(Vec<String>),
}

impl Value {
    pub fn is_null(&self) -> bool {
        matches!(self, Value::Null)
    }

    /// A string key, stable for equal values, used by the identity map and collection
    /// snapshots (`Int(1)` and `String("1")` stay distinct).
    pub fn key(&self) -> String {
        match self {
            Value::Int(i) => format!("i:{i}"),
            Value::String(s) => format!("s:{s}"),
            Value::Uuid(u) => format!("u:{u}"),
            other => format!("{other:?}"),
        }
    }

    /// A short human-readable rendering, used in error messages.
    pub fn describe(&self) -> String {
        match self {
            Value::Null => "NULL".into(),
            Value::Int(i) => i.to_string(),
            Value::String(s) => format!("'{s}'"),
            Value::Uuid(u) => u.to_string(),
            other => format!("{other:?}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_type_name_parses_back() {
        for t in DoctrineType::ALL {
            assert_eq!(DoctrineType::parse(t.name()), Some(t));
            let json = serde_json::to_string(&t).unwrap();
            assert_eq!(json, format!("\"{}\"", t.name()));
        }
        assert_eq!(DoctrineType::parse("array"), None);
    }

    #[test]
    fn keys_distinguish_int_and_string() {
        assert_ne!(Value::Int(1).key(), Value::String("1".into()).key());
        assert_eq!(Value::Int(7).key(), Value::Int(7).key());
    }
}
