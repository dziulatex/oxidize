//! Conversions between Rust field types and [`Value`] (Doctrine's `convertToPHPValue` /
//! `convertToDatabaseValue`, minus the platform part which lives in `platform`).

use crate::error::{conversion, Result};
use crate::types::{DoctrineType, Value};
use chrono::{DateTime, FixedOffset, NaiveDate, NaiveDateTime, NaiveTime, Timelike, Utc};
use rust_decimal::Decimal;
use std::str::FromStr;
use uuid::Uuid;

/// A Rust type that can be stored in a column.
///
/// `DOCTRINE_TYPE` is the type used when `#[column]` does not name one (Doctrine infers it
/// from the PHP property type the same way), `NULLABLE` is true for `Option<T>`.
pub trait DbValue: Sized {
    const DOCTRINE_TYPE: DoctrineType;
    const NULLABLE: bool = false;
    /// For backed enums: the Rust enum name, exported as Doctrine's `enumType`.
    const ENUM_TYPE: Option<&'static str> = None;
    fn to_value(&self) -> Value;
    fn from_value(value: Value) -> Result<Self>;
}

fn mismatch<T>(expected: &str, got: &Value) -> Result<T> {
    Err(conversion(format!("expected {expected}, got {got:?}")))
}

macro_rules! int_impl {
    ($t:ty, $dt:ident) => {
        impl DbValue for $t {
            const DOCTRINE_TYPE: DoctrineType = DoctrineType::$dt;
            fn to_value(&self) -> Value {
                Value::Int(i64::from(*self))
            }
            fn from_value(value: Value) -> Result<Self> {
                match value {
                    Value::Int(i) => <$t>::try_from(i).map_err(|_| {
                        conversion(format!("{i} is out of range for {}", stringify!($t)))
                    }),
                    Value::String(ref s) => s
                        .parse()
                        .map_err(|_| conversion(format!("'{s}' is not an integer"))),
                    Value::Bool(b) => Ok(<$t>::from(b)),
                    ref other => mismatch("an integer", other),
                }
            }
        }
    };
}

int_impl!(i16, Smallint);
int_impl!(i32, Integer);
int_impl!(i64, Bigint);

impl DbValue for bool {
    const DOCTRINE_TYPE: DoctrineType = DoctrineType::Boolean;
    fn to_value(&self) -> Value {
        Value::Bool(*self)
    }
    fn from_value(value: Value) -> Result<Self> {
        match value {
            Value::Bool(b) => Ok(b),
            Value::Int(i) => Ok(i != 0),
            ref other => mismatch("a boolean", other),
        }
    }
}

impl DbValue for f64 {
    const DOCTRINE_TYPE: DoctrineType = DoctrineType::Float;
    fn to_value(&self) -> Value {
        Value::Float(*self)
    }
    fn from_value(value: Value) -> Result<Self> {
        match value {
            Value::Float(f) => Ok(f),
            Value::Int(i) => Ok(i as f64),
            Value::Decimal(d) => d
                .to_string()
                .parse()
                .map_err(|_| conversion(format!("{d} is not a float"))),
            ref other => mismatch("a float", other),
        }
    }
}

impl DbValue for String {
    const DOCTRINE_TYPE: DoctrineType = DoctrineType::String;
    fn to_value(&self) -> Value {
        Value::String(self.clone())
    }
    fn from_value(value: Value) -> Result<Self> {
        match value {
            Value::String(s) => Ok(s),
            Value::Int(i) => Ok(i.to_string()),
            Value::Decimal(d) => Ok(d.to_string()),
            Value::Uuid(u) => Ok(u.to_string()),
            ref other => mismatch("a string", other),
        }
    }
}

impl DbValue for Decimal {
    const DOCTRINE_TYPE: DoctrineType = DoctrineType::Decimal;
    fn to_value(&self) -> Value {
        Value::Decimal(*self)
    }
    fn from_value(value: Value) -> Result<Self> {
        match value {
            Value::Decimal(d) => Ok(d),
            Value::Int(i) => Ok(Decimal::from(i)),
            Value::Float(f) => decimal_from_f64(f),
            Value::String(ref s) => {
                Decimal::from_str(s).map_err(|_| conversion(format!("'{s}' is not a decimal")))
            }
            ref other => mismatch("a decimal", other),
        }
    }
}

/// The shortest decimal that reads back as `f` (SQLite stores NUMERIC columns as REAL).
pub fn decimal_from_f64(f: f64) -> Result<Decimal> {
    let text = format!("{f}");
    Decimal::from_str(&text)
        .or_else(|_| Decimal::from_scientific(&text))
        .map_err(|_| conversion(format!("{f} is not representable as a decimal")))
}

/// Doctrine stores date/time columns with second precision (`Y-m-d H:i:s`).
fn whole_seconds(t: NaiveDateTime) -> NaiveDateTime {
    t.with_nanosecond(0).unwrap_or(t)
}

impl DbValue for NaiveDateTime {
    const DOCTRINE_TYPE: DoctrineType = DoctrineType::DatetimeImmutable;
    fn to_value(&self) -> Value {
        Value::DateTime(whole_seconds(*self))
    }
    fn from_value(value: Value) -> Result<Self> {
        match value {
            Value::DateTime(t) => Ok(t),
            Value::DateTimeTz(t) => Ok(t.naive_local()),
            ref other => mismatch("a datetime", other),
        }
    }
}

impl DbValue for DateTime<FixedOffset> {
    const DOCTRINE_TYPE: DoctrineType = DoctrineType::DatetimetzImmutable;
    fn to_value(&self) -> Value {
        Value::DateTimeTz(self.with_nanosecond(0).unwrap_or(*self))
    }
    fn from_value(value: Value) -> Result<Self> {
        match value {
            Value::DateTimeTz(t) => Ok(t),
            Value::DateTime(t) => Ok(t.and_utc().fixed_offset()),
            ref other => mismatch("a datetime with time zone", other),
        }
    }
}

impl DbValue for DateTime<Utc> {
    const DOCTRINE_TYPE: DoctrineType = DoctrineType::DatetimetzImmutable;
    fn to_value(&self) -> Value {
        Value::DateTimeTz(self.with_nanosecond(0).unwrap_or(*self).fixed_offset())
    }
    fn from_value(value: Value) -> Result<Self> {
        DateTime::<FixedOffset>::from_value(value).map(|t| t.with_timezone(&Utc))
    }
}

impl DbValue for NaiveDate {
    const DOCTRINE_TYPE: DoctrineType = DoctrineType::DateImmutable;
    fn to_value(&self) -> Value {
        Value::Date(*self)
    }
    fn from_value(value: Value) -> Result<Self> {
        match value {
            Value::Date(d) => Ok(d),
            Value::DateTime(t) => Ok(t.date()),
            ref other => mismatch("a date", other),
        }
    }
}

impl DbValue for NaiveTime {
    const DOCTRINE_TYPE: DoctrineType = DoctrineType::TimeImmutable;
    fn to_value(&self) -> Value {
        Value::Time(self.with_nanosecond(0).unwrap_or(*self))
    }
    fn from_value(value: Value) -> Result<Self> {
        match value {
            Value::Time(t) => Ok(t),
            ref other => mismatch("a time", other),
        }
    }
}

impl DbValue for serde_json::Value {
    const DOCTRINE_TYPE: DoctrineType = DoctrineType::Json;
    fn to_value(&self) -> Value {
        Value::Json(self.clone())
    }
    fn from_value(value: Value) -> Result<Self> {
        match value {
            Value::Json(j) => Ok(j),
            Value::String(ref s) => serde_json::from_str(s).map_err(|e| conversion(e.to_string())),
            ref other => mismatch("json", other),
        }
    }
}

impl DbValue for Uuid {
    const DOCTRINE_TYPE: DoctrineType = DoctrineType::Uuid;
    fn to_value(&self) -> Value {
        Value::Uuid(*self)
    }
    fn from_value(value: Value) -> Result<Self> {
        match value {
            Value::Uuid(u) => Ok(u),
            Value::String(ref s) => {
                Uuid::parse_str(s).map_err(|_| conversion(format!("'{s}' is not a uuid")))
            }
            Value::Bytes(ref b) => Uuid::from_slice(b).map_err(|e| conversion(e.to_string())),
            ref other => mismatch("a uuid", other),
        }
    }
}

/// `simple_array`: Doctrine stores `[]` as NULL and reads NULL back as `[]`.
impl DbValue for Vec<String> {
    const DOCTRINE_TYPE: DoctrineType = DoctrineType::SimpleArray;
    fn to_value(&self) -> Value {
        if self.is_empty() {
            Value::Null
        } else {
            Value::Array(self.clone())
        }
    }
    fn from_value(value: Value) -> Result<Self> {
        match value {
            Value::Null => Ok(Vec::new()),
            Value::Array(a) => Ok(a),
            Value::String(s) => Ok(split_simple_array(&s)),
            ref other => mismatch("a simple_array", other),
        }
    }
}

/// `explode(',', $value)`, with `''` read as `[]` like DBAL.
pub fn split_simple_array(s: &str) -> Vec<String> {
    if s.is_empty() {
        Vec::new()
    } else {
        s.split(',').map(str::to_owned).collect()
    }
}

impl DbValue for Vec<u8> {
    const DOCTRINE_TYPE: DoctrineType = DoctrineType::Blob;
    fn to_value(&self) -> Value {
        Value::Bytes(self.clone())
    }
    fn from_value(value: Value) -> Result<Self> {
        match value {
            Value::Bytes(b) => Ok(b),
            Value::String(s) => Ok(s.into_bytes()),
            ref other => mismatch("bytes", other),
        }
    }
}

impl<T: DbValue> DbValue for Option<T> {
    const DOCTRINE_TYPE: DoctrineType = T::DOCTRINE_TYPE;
    const NULLABLE: bool = true;
    const ENUM_TYPE: Option<&'static str> = T::ENUM_TYPE;
    fn to_value(&self) -> Value {
        match self {
            Some(v) => v.to_value(),
            None => Value::Null,
        }
    }
    fn from_value(value: Value) -> Result<Self> {
        match value {
            Value::Null => Ok(None),
            v => T::from_value(v).map(Some),
        }
    }
}

impl From<&str> for Value {
    fn from(s: &str) -> Self {
        Value::String(s.to_owned())
    }
}

macro_rules! value_from {
    ($($t:ty),*) => {$(
        impl From<$t> for Value {
            fn from(v: $t) -> Self {
                v.to_value()
            }
        }
    )*};
}

value_from!(
    i16,
    i32,
    i64,
    bool,
    f64,
    String,
    Decimal,
    NaiveDateTime,
    DateTime<FixedOffset>,
    DateTime<Utc>,
    NaiveDate,
    NaiveTime,
    serde_json::Value,
    Uuid
);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn integers_are_range_checked() {
        assert_eq!(i16::from_value(Value::Int(7)).unwrap(), 7);
        assert!(i16::from_value(Value::Int(40_000)).is_err());
        assert_eq!(i64::from_value(Value::String("12".into())).unwrap(), 12);
    }

    #[test]
    fn simple_array_empty_is_null() {
        assert_eq!(Vec::<String>::new().to_value(), Value::Null);
        assert_eq!(
            Vec::<String>::from_value(Value::Null).unwrap(),
            Vec::<String>::new()
        );
        assert_eq!(split_simple_array("a,b"), vec!["a", "b"]);
    }

    #[test]
    fn decimals_read_from_sqlite_reals() {
        assert_eq!(decimal_from_f64(12.5).unwrap().to_string(), "12.5");
        assert_eq!(
            Decimal::from_value(Value::Float(0.1)).unwrap().to_string(),
            "0.1"
        );
    }

    #[test]
    fn options_map_null() {
        assert_eq!(Option::<i32>::from_value(Value::Null).unwrap(), None);
        assert_eq!(Some(3i32).to_value(), Value::Int(3));
        const { assert!(<Option<i32> as DbValue>::NULLABLE) };
    }

    #[test]
    fn datetimes_drop_sub_seconds() {
        let t = NaiveDate::from_ymd_opt(2026, 1, 2)
            .unwrap()
            .and_hms_nano_opt(3, 4, 5, 999)
            .unwrap();
        assert_eq!(t.to_value(), Value::DateTime(t.with_nanosecond(0).unwrap()));
    }
}
