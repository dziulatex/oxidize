//! Conversion between PHP values and `serde_json::Value`.
//!
//! Objects are not converted: the PHP side (`ServiceBridge`) normalizes them
//! to arrays first, so Rust only ever sees plain data.

use crate::zval_ht::{self, Key};
use ext_php_rs::flags::DataType;
use ext_php_rs::types::{ZendHashTable, Zval};
use serde_json::{Map, Number, Value};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConvertError(pub String);

impl std::fmt::Display for ConvertError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// Arrays nested deeper than `oxidize::tree::MAX_DEPTH` (an array holding a
/// reference to itself) are an error, not a stack overflow.
pub fn zval_to_json(z: &Zval) -> Result<Value, ConvertError> {
    to_json(z, 0)
}

fn to_json(z: &Zval, depth: usize) -> Result<Value, ConvertError> {
    let z = z.dereference();
    if z.is_null() {
        return Ok(Value::Null);
    }
    if let Some(b) = z.bool() {
        return Ok(Value::Bool(b));
    }
    if let Some(n) = z.long() {
        return Ok(Value::Number(n.into()));
    }
    if let Some(d) = z.double() {
        return Ok(Number::from_f64(d).map_or(Value::Null, Value::Number));
    }
    if let Some(s) = z.zend_str() {
        return Ok(Value::String(
            String::from_utf8_lossy(s.as_bytes()).into_owned(),
        ));
    }
    if let Some(ht) = z.array() {
        if depth >= oxidize::tree::MAX_DEPTH {
            return Err(ConvertError(format!(
                "arrays nested more than {} levels deep (an array that contains itself?)",
                oxidize::tree::MAX_DEPTH
            )));
        }
        return hashtable_to_json(ht, depth + 1);
    }
    Err(ConvertError(format!(
        "cannot convert a PHP {} to a Rust value (normalize objects to arrays first)",
        type_name(z.get_type())
    )))
}

/// `depth`: of the array's elements.
fn hashtable_to_json(ht: &ZendHashTable, depth: usize) -> Result<Value, ConvertError> {
    if zval_ht::is_list(ht) {
        return zval_ht::values(ht)
            .map(|v| to_json(v, depth))
            .collect::<Result<Vec<_>, _>>()
            .map(Value::Array);
    }
    let mut map = Map::with_capacity(zval_ht::len(ht));
    for (key, val) in zval_ht::entries(ht) {
        let k = match key {
            Key::Long(i) => i.to_string(),
            Key::Str(s) => String::from_utf8_lossy(s.as_bytes()).into_owned(),
        };
        map.insert(k, to_json(val, depth)?);
    }
    Ok(Value::Object(map))
}

pub fn json_to_zval(v: &Value) -> Result<Zval, ConvertError> {
    let mut z = Zval::new();
    match v {
        Value::Null => z.set_null(),
        Value::Bool(b) => z.set_bool(*b),
        Value::Number(n) => match n.as_i64() {
            Some(i) => z.set_long(i),
            None => z.set_double(n.as_f64().unwrap_or(f64::NAN)),
        },
        Value::String(s) => z
            .set_string(s, false)
            .map_err(|e| ConvertError(e.to_string()))?,
        Value::Array(items) => {
            let mut ht = ZendHashTable::new();
            for item in items {
                ht.push(json_to_zval(item)?)
                    .map_err(|e| ConvertError(e.to_string()))?;
            }
            z.set_hashtable(ht);
        }
        Value::Object(map) => {
            let mut ht = ZendHashTable::new();
            for (k, item) in map {
                ht.insert(k.as_str(), json_to_zval(item)?)
                    .map_err(|e| ConvertError(e.to_string()))?;
            }
            z.set_hashtable(ht);
        }
    }
    Ok(z)
}

fn type_name(t: DataType) -> &'static str {
    match t {
        DataType::Object(_) => "object",
        DataType::Resource => "resource",
        DataType::Callable => "callable",
        _ => "value of unsupported type",
    }
}
