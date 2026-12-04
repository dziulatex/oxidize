//! Backend-specific storage of each Doctrine type, matching what DBAL writes so that PHP
//! and Rust read each other's rows (DBAL's `AbstractPlatform` + `Type::convertTo*`).
//!
//! | type | PostgreSQL | SQLite (DBAL stores) |
//! |---|---|---|
//! | decimal | NUMERIC | text bound into a NUMERIC column (read back as INTEGER/REAL/TEXT) |
//! | datetime(_immutable) | TIMESTAMP(0) | TEXT `Y-m-d H:i:s` |
//! | datetimetz(_immutable) | TIMESTAMP(0) WITH TIME ZONE | TEXT `Y-m-d H:i:s` (offset dropped, read as UTC) |
//! | date / time | DATE / TIME(0) | TEXT `Y-m-d` / `H:i:s` |
//! | json | JSON | TEXT |
//! | uuid (Symfony) | UUID | BLOB(16) (`Uuid::toBinary()`) |
//! | guid | UUID | CHAR(36) |
//! | simple_array | TEXT `a,b` (NULL for `[]`) | TEXT |
//! | boolean | BOOLEAN | INTEGER 0/1 |

use crate::convert::{decimal_from_f64, split_simple_array};
use crate::error::{conversion, Result};
use crate::types::{DoctrineType, TypeFamily, Value};
use chrono::{DateTime, NaiveDate, NaiveDateTime, NaiveTime, Utc};
use rust_decimal::Decimal;
use sea_query::Value as Sv;
use sqlx::postgres::PgRow;
use sqlx::sqlite::SqliteRow;
use sqlx::{Row as _, TypeInfo, ValueRef};
use std::str::FromStr;
use uuid::Uuid;

/// The database flavour.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Backend {
    Postgres,
    Sqlite,
}

const DATETIME: &str = "%Y-%m-%d %H:%M:%S";
const DATE: &str = "%Y-%m-%d";
const TIME: &str = "%H:%M:%S";

fn typed_null(ty: DoctrineType, backend: Backend) -> Sv {
    use TypeFamily as F;
    match (ty.family(), backend) {
        (F::Integer, Backend::Postgres) => match ty {
            DoctrineType::Smallint => Sv::SmallInt(None),
            DoctrineType::Integer => Sv::Int(None),
            _ => Sv::BigInt(None),
        },
        (F::Integer, Backend::Sqlite) => Sv::BigInt(None),
        (F::Boolean, _) => Sv::Bool(None),
        (F::Float, _) => Sv::Double(None),
        (F::Decimal, Backend::Postgres) => Sv::Decimal(None),
        (F::DateTime, Backend::Postgres) => Sv::ChronoDateTime(None),
        (F::DateTimeTz, Backend::Postgres) => Sv::ChronoDateTimeWithTimeZone(None),
        (F::Date, Backend::Postgres) => Sv::ChronoDate(None),
        (F::Time, Backend::Postgres) => Sv::ChronoTime(None),
        (F::Json, Backend::Postgres) => Sv::Json(None),
        (F::Uuid, Backend::Postgres) => Sv::Uuid(None),
        (F::Uuid, Backend::Sqlite) if ty == DoctrineType::Uuid => Sv::Bytes(None),
        (F::Bytes, _) => Sv::Bytes(None),
        _ => Sv::String(None),
    }
}

fn text(s: String) -> Sv {
    Sv::String(Some(Box::new(s)))
}

/// Converts a value to the parameter DBAL would bind for a column of type `ty`.
pub fn to_param(value: &Value, ty: DoctrineType, backend: Backend) -> Result<Sv> {
    use Backend::*;
    if value.is_null() {
        return Ok(typed_null(ty, backend));
    }
    let family = ty.family();
    Ok(match (family, value, backend) {
        (TypeFamily::Integer, Value::Int(i), Postgres) => match ty {
            DoctrineType::Smallint => Sv::SmallInt(Some(
                i16::try_from(*i).map_err(|_| conversion(format!("{i} overflows smallint")))?,
            )),
            DoctrineType::Integer => Sv::Int(Some(
                i32::try_from(*i).map_err(|_| conversion(format!("{i} overflows integer")))?,
            )),
            _ => Sv::BigInt(Some(*i)),
        },
        (TypeFamily::Integer, Value::Int(i), Sqlite) => Sv::BigInt(Some(*i)),
        (TypeFamily::Boolean, Value::Bool(b), _) => Sv::Bool(Some(*b)),
        (TypeFamily::Float, Value::Float(f), _) => Sv::Double(Some(*f)),
        (TypeFamily::Float, Value::Int(i), _) => Sv::Double(Some(*i as f64)),
        (TypeFamily::Decimal, Value::Decimal(d), Postgres) => Sv::Decimal(Some(Box::new(*d))),
        (TypeFamily::Decimal, Value::Decimal(d), Sqlite) => text(d.to_string()),
        (TypeFamily::Decimal, Value::Int(i), _) => {
            return to_param(&Value::Decimal(Decimal::from(*i)), ty, backend)
        }
        (TypeFamily::DateTime, Value::DateTime(t), Postgres) => {
            Sv::ChronoDateTime(Some(Box::new(*t)))
        }
        (TypeFamily::DateTime, Value::DateTime(t), Sqlite) => text(t.format(DATETIME).to_string()),
        (TypeFamily::DateTimeTz, Value::DateTimeTz(t), Postgres) => {
            Sv::ChronoDateTimeWithTimeZone(Some(Box::new(*t)))
        }
        // DBAL formats with `Y-m-d H:i:s`: the wall-clock time in the value's own zone.
        (TypeFamily::DateTimeTz, Value::DateTimeTz(t), Sqlite) => {
            text(t.naive_local().format(DATETIME).to_string())
        }
        (TypeFamily::Date, Value::Date(d), Postgres) => Sv::ChronoDate(Some(Box::new(*d))),
        (TypeFamily::Date, Value::Date(d), Sqlite) => text(d.format(DATE).to_string()),
        (TypeFamily::Time, Value::Time(t), Postgres) => Sv::ChronoTime(Some(Box::new(*t))),
        (TypeFamily::Time, Value::Time(t), Sqlite) => text(t.format(TIME).to_string()),
        (TypeFamily::Json, Value::Json(j), Postgres) => Sv::Json(Some(Box::new(j.clone()))),
        (TypeFamily::Json, Value::Json(j), Sqlite) => text(json_encode(j)),
        (TypeFamily::Uuid, Value::Uuid(u), Postgres) => Sv::Uuid(Some(Box::new(*u))),
        (TypeFamily::Uuid, Value::Uuid(u), Sqlite) if ty == DoctrineType::Uuid => {
            Sv::Bytes(Some(Box::new(u.as_bytes().to_vec())))
        }
        (TypeFamily::Uuid, Value::Uuid(u), Sqlite) => text(u.hyphenated().to_string()),
        (TypeFamily::SimpleArray, Value::Array(a), _) => text(a.join(",")),
        (TypeFamily::Text, Value::String(s), _) => text(s.clone()),
        (TypeFamily::Bytes, Value::Bytes(b), _) => Sv::Bytes(Some(Box::new(b.clone()))),
        (_, v, _) => {
            return Err(conversion(format!(
                "cannot store {} in a column of type {ty}",
                v.describe()
            )))
        }
    })
}

/// Like [`to_param`], as an SQL expression. On SQLite a Symfony `uuid` is written as
/// `CAST(<16 bytes> AS TEXT)`: PDO stores the binary string as TEXT, and SQLite never
/// considers a BLOB equal to a TEXT, so Rust must store and compare the same way.
pub fn to_expr(value: &Value, ty: DoctrineType, backend: Backend) -> Result<sea_query::SimpleExpr> {
    let param = to_param(value, ty, backend)?;
    if backend == Backend::Sqlite && ty == DoctrineType::Uuid && !value.is_null() {
        return Ok(sea_query::Expr::val(param).cast_as(sea_query::Alias::new("TEXT")));
    }
    Ok(param.into())
}

/// `json_encode($value, JSON_PRESERVE_ZERO_FRACTION)` equivalent for storage as text.
fn json_encode(j: &serde_json::Value) -> String {
    serde_json::to_string(j).unwrap_or_else(|_| "null".into())
}

fn db_err(index: usize, e: sqlx::Error) -> crate::Error {
    conversion(format!("column #{index}: {e}"))
}

/// Reads column `index` of a PostgreSQL row as a value of type `ty`.
pub fn decode_pg(row: &PgRow, index: usize, ty: DoctrineType) -> Result<Value> {
    macro_rules! get {
        ($t:ty) => {
            row.try_get::<Option<$t>, _>(index)
                .map_err(|e| db_err(index, e))?
        };
    }
    Ok(match ty.family() {
        TypeFamily::Integer => match ty {
            DoctrineType::Smallint => get!(i16).map(|v| Value::Int(v.into())),
            DoctrineType::Integer => get!(i32).map(|v| Value::Int(v.into())),
            _ => get!(i64).map(Value::Int),
        },
        TypeFamily::Boolean => get!(bool).map(Value::Bool),
        TypeFamily::Float => get!(f64).map(Value::Float),
        TypeFamily::Decimal => get!(Decimal).map(Value::Decimal),
        TypeFamily::DateTime => get!(NaiveDateTime).map(Value::DateTime),
        TypeFamily::DateTimeTz => get!(DateTime<Utc>).map(|t| Value::DateTimeTz(t.fixed_offset())),
        TypeFamily::Date => get!(NaiveDate).map(Value::Date),
        TypeFamily::Time => get!(NaiveTime).map(Value::Time),
        TypeFamily::Json => get!(serde_json::Value).map(Value::Json),
        TypeFamily::Uuid => get!(Uuid).map(Value::Uuid),
        TypeFamily::SimpleArray => get!(String).map(|s| Value::Array(split_simple_array(&s))),
        TypeFamily::Text => get!(String).map(Value::String),
        TypeFamily::Bytes => get!(Vec<u8>).map(Value::Bytes),
    }
    .unwrap_or(Value::Null))
}

/// The value as SQLite stored it (storage class decides, not the declared type).
enum Raw {
    Null,
    Int(i64),
    Real(f64),
    /// TEXT storage, kept as bytes: PDO stores Symfony's binary UUIDs as TEXT.
    Text(Vec<u8>),
    Str(String),
    Blob(Vec<u8>),
}

fn raw_sqlite(row: &SqliteRow, index: usize) -> Result<Raw> {
    let value = row.try_get_raw(index).map_err(|e| db_err(index, e))?;
    if value.is_null() {
        return Ok(Raw::Null);
    }
    let class = value.type_info().name().to_owned();
    Ok(match class.as_str() {
        "INTEGER" | "BOOLEAN" => {
            Raw::Int(row.try_get_unchecked(index).map_err(|e| db_err(index, e))?)
        }
        "REAL" => Raw::Real(row.try_get_unchecked(index).map_err(|e| db_err(index, e))?),
        "BLOB" => Raw::Blob(row.try_get_unchecked(index).map_err(|e| db_err(index, e))?),
        _ => Raw::Text(row.try_get_unchecked(index).map_err(|e| db_err(index, e))?),
        // (Vec<u8> decodes TEXT values byte for byte, valid UTF-8 or not.)
    })
}

fn parse_datetime(s: &str) -> Result<NaiveDateTime> {
    if let Ok(t) = DateTime::parse_from_str(s, "%Y-%m-%d %H:%M:%S%#z") {
        return Ok(t.naive_utc());
    }
    NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M:%S%.f")
        .or_else(|_| NaiveDateTime::parse_from_str(s, "%Y-%m-%dT%H:%M:%S%.f"))
        .map_err(|_| conversion(format!("'{s}' is not a datetime")))
}

/// Reads column `index` of a SQLite row as a value of type `ty`.
pub fn decode_sqlite(row: &SqliteRow, index: usize, ty: DoctrineType) -> Result<Value> {
    let raw = raw_sqlite(row, index)?;
    let bad = |what: &str| conversion(format!("column #{index}: unexpected {what} for {ty}"));
    let raw = match raw {
        // A 16-byte TEXT in a uuid column is a binary UUID written through PDO.
        Raw::Text(b) if ty == DoctrineType::Uuid && b.len() == 16 => Raw::Blob(b),
        Raw::Text(b) if ty.family() == TypeFamily::Bytes => Raw::Blob(b),
        Raw::Text(b) => Raw::Str(String::from_utf8(b).map_err(|_| bad("non UTF-8 text"))?),
        other => other,
    };
    Ok(match (ty.family(), raw) {
        (_, Raw::Null) => Value::Null,
        (TypeFamily::Integer, Raw::Int(i)) => Value::Int(i),
        (TypeFamily::Integer, Raw::Str(s)) => Value::Int(s.parse().map_err(|_| bad("text"))?),
        (TypeFamily::Boolean, Raw::Int(i)) => Value::Bool(i != 0),
        (TypeFamily::Float, Raw::Real(f)) => Value::Float(f),
        (TypeFamily::Float, Raw::Int(i)) => Value::Float(i as f64),
        (TypeFamily::Decimal, Raw::Int(i)) => Value::Decimal(Decimal::from(i)),
        (TypeFamily::Decimal, Raw::Real(f)) => Value::Decimal(decimal_from_f64(f)?),
        (TypeFamily::Decimal, Raw::Str(s)) => {
            Value::Decimal(Decimal::from_str(&s).map_err(|_| bad("text"))?)
        }
        (TypeFamily::DateTime, Raw::Str(s)) => Value::DateTime(parse_datetime(&s)?),
        (TypeFamily::DateTimeTz, Raw::Str(s)) => {
            Value::DateTimeTz(parse_datetime(&s)?.and_utc().fixed_offset())
        }
        (TypeFamily::Date, Raw::Str(s)) => {
            Value::Date(NaiveDate::parse_from_str(&s, DATE).map_err(|_| bad("text"))?)
        }
        (TypeFamily::Time, Raw::Str(s)) => {
            Value::Time(NaiveTime::parse_from_str(&s, "%H:%M:%S%.f").map_err(|_| bad("text"))?)
        }
        (TypeFamily::Json, Raw::Str(s)) => Value::Json(serde_json::from_str(&s)?),
        (TypeFamily::Uuid, Raw::Blob(b)) => {
            Value::Uuid(Uuid::from_slice(&b).map_err(|e| conversion(e.to_string()))?)
        }
        (TypeFamily::Uuid, Raw::Str(s)) => {
            Value::Uuid(Uuid::parse_str(&s).map_err(|_| bad("text"))?)
        }
        (TypeFamily::SimpleArray, Raw::Str(s)) => Value::Array(split_simple_array(&s)),
        (TypeFamily::Text, Raw::Str(s)) => Value::String(s),
        (TypeFamily::Text, Raw::Int(i)) => Value::String(i.to_string()),
        (TypeFamily::Text, Raw::Real(f)) => Value::String(f.to_string()),
        (TypeFamily::Bytes, Raw::Blob(b)) => Value::Bytes(b),
        (TypeFamily::Bytes, Raw::Str(s)) => Value::Bytes(s.into_bytes()),
        (_, Raw::Text(_)) => return Err(bad("text")),
        (_, Raw::Int(_)) => return Err(bad("integer")),
        (_, Raw::Real(_)) => return Err(bad("real")),
        (_, Raw::Str(_)) => return Err(bad("text")),
        (_, Raw::Blob(_)) => return Err(bad("blob")),
    })
}

/// SQLite NUMERIC affinity turns a decimal string into INTEGER or REAL; this applies the
/// same normalisation to a value so that tests can predict what reads back.
pub fn sqlite_numeric_affinity(d: Decimal) -> Decimal {
    if d.fract().is_zero() && d.abs() < Decimal::from(i64::MAX) {
        d.trunc()
    } else {
        let f: f64 = d.to_string().parse().unwrap_or(0.0);
        decimal_from_f64(f).unwrap_or(d)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nulls_are_typed_per_backend() {
        assert_eq!(
            to_param(&Value::Null, DoctrineType::Integer, Backend::Postgres).unwrap(),
            Sv::Int(None)
        );
        assert_eq!(
            to_param(&Value::Null, DoctrineType::Uuid, Backend::Sqlite).unwrap(),
            Sv::Bytes(None)
        );
        assert_eq!(
            to_param(&Value::Null, DoctrineType::Guid, Backend::Sqlite).unwrap(),
            Sv::String(None)
        );
    }

    #[test]
    fn sqlite_stores_dbal_text_formats() {
        let t = NaiveDate::from_ymd_opt(2026, 3, 29)
            .unwrap()
            .and_hms_opt(1, 30, 0)
            .unwrap();
        let tz = DateTime::parse_from_rfc3339("2026-03-29T01:30:00+02:00").unwrap();
        assert_eq!(
            to_param(&Value::DateTime(t), DoctrineType::Datetime, Backend::Sqlite).unwrap(),
            text("2026-03-29 01:30:00".into())
        );
        assert_eq!(
            to_param(
                &Value::DateTimeTz(tz),
                DoctrineType::Datetimetz,
                Backend::Sqlite
            )
            .unwrap(),
            text("2026-03-29 01:30:00".into())
        );
        assert_eq!(
            to_param(
                &Value::Array(vec!["a".into(), "b".into()]),
                DoctrineType::SimpleArray,
                Backend::Sqlite
            )
            .unwrap(),
            text("a,b".into())
        );
    }

    #[test]
    fn mismatched_values_are_rejected() {
        assert!(to_param(
            &Value::String("x".into()),
            DoctrineType::Integer,
            Backend::Postgres
        )
        .is_err());
        assert!(to_param(
            &Value::Int(70_000),
            DoctrineType::Smallint,
            Backend::Postgres
        )
        .is_err());
    }

    #[test]
    fn datetime_parsing_accepts_dbal_and_iso() {
        assert!(parse_datetime("2026-01-01 10:00:00").is_ok());
        assert!(parse_datetime("2026-01-01T10:00:00.5").is_ok());
        assert_eq!(
            parse_datetime("2026-01-01 10:00:00+0200").unwrap(),
            parse_datetime("2026-01-01 08:00:00").unwrap()
        );
    }

    #[test]
    fn numeric_affinity_matches_sqlite() {
        assert_eq!(
            sqlite_numeric_affinity(Decimal::from_str("12.50").unwrap()).to_string(),
            "12.5"
        );
        assert_eq!(
            sqlite_numeric_affinity(Decimal::from_str("3.00").unwrap()).to_string(),
            "3"
        );
    }
}
