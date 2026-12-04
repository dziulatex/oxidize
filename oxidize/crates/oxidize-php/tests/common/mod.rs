//! Shared helpers for the zval tests: an in-process PHP engine, random PHP
//! arrays built by real PHP code, and reference implementations to compare
//! against.
#![allow(dead_code)]

use ext_php_rs::embed::Embed;
use ext_php_rs::types::{ArrayKey, ZendHashTable, Zval};
use proptest::prelude::*;
use proptest::test_runner::{Config, TestRunner};
use serde_json::{Map, Number, Value};

/// Runs `f` inside a PHP request (embed SAPI); panics propagate.
pub fn php<R: Default>(f: impl FnOnce() -> R) -> R {
    Embed::run(std::panic::AssertUnwindSafe(f))
}

/// Runs a property inside one PHP request.
pub fn check<S: Strategy>(
    cases: u32,
    strategy: S,
    test: impl Fn(S::Value) -> Result<(), TestCaseError>,
) where
    S::Value: std::fmt::Debug,
{
    php(|| {
        let mut runner = TestRunner::new(Config {
            cases,
            failure_persistence: None,
            ..Config::default()
        });
        if let Err(e) = runner.run(&strategy, test) {
            panic!("{e}");
        }
    })
}

pub fn eval(code: &str) -> Zval {
    match Embed::eval(code) {
        Ok(z) => z,
        Err(e) => panic!("PHP eval failed: {e:?}\n{code}"),
    }
}

/// A PHP value as PHP code builds it: arrays are a sequence of appends,
/// assignments (optionally by reference) and unsets, so they come out packed,
/// packed with holes, or hashed, with integer, numeric-string and non-UTF-8
/// keys, exactly as the engine stores them.
#[derive(Debug, Clone)]
pub enum Php {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(Vec<u8>),
    Arr(Vec<Op>),
}

#[derive(Debug, Clone)]
pub enum Op {
    Push(Php, bool),
    Set(Key, Php, bool),
    Unset(Key),
}

#[derive(Debug, Clone)]
pub enum Key {
    Int(i64),
    Str(Vec<u8>),
}

fn key() -> impl Strategy<Value = Key> {
    prop_oneof![
        (-2i64..6).prop_map(Key::Int),
        any::<i64>().prop_map(Key::Int),
        // Numeric-looking strings: PHP turns "5" into the integer key 5, not "05".
        "(-?[0-9]{1,2}|[a-c]{0,2})".prop_map(|s| Key::Str(s.into_bytes())),
        prop::collection::vec(any::<u8>(), 0..4).prop_map(Key::Str),
    ]
}

/// `utf8_values`: string values are valid UTF-8 (keys are always arbitrary).
pub fn php_value(utf8_values: bool) -> impl Strategy<Value = Php> {
    let string = if utf8_values {
        ".{0,4}".prop_map(String::into_bytes).boxed()
    } else {
        prop::collection::vec(any::<u8>(), 0..4).boxed()
    };
    let leaf = prop_oneof![
        Just(Php::Null),
        any::<bool>().prop_map(Php::Bool),
        any::<i64>().prop_map(Php::Int),
        (-3i64..3).prop_map(Php::Int),
        any::<f64>().prop_map(Php::Float),
        string.prop_map(Php::Str),
    ];
    leaf.prop_recursive(4, 96, 10, |inner| {
        let op = prop_oneof![
            3 => (inner.clone(), any::<bool>()).prop_map(|(v, r)| Op::Push(v, r)),
            3 => (key(), inner, any::<bool>()).prop_map(|(k, v, r)| Op::Set(k, v, r)),
            1 => key().prop_map(Op::Unset),
        ];
        prop::collection::vec(op, 0..10).prop_map(Php::Arr)
    })
}

fn str_lit(b: &[u8]) -> String {
    let mut s = String::from("\"");
    for byte in b {
        s.push_str(&format!("\\x{byte:02x}"));
    }
    s.push('"');
    s
}

fn int_lit(i: i64) -> String {
    // "-9223372036854775808" would parse as a float in PHP.
    if i == i64::MIN {
        "PHP_INT_MIN".into()
    } else {
        format!("({i})")
    }
}

fn key_lit(k: &Key) -> String {
    match k {
        Key::Int(i) => int_lit(*i),
        Key::Str(b) => str_lit(b),
    }
}

/// PHP expression that evaluates to `p`.
pub fn render(p: &Php) -> String {
    match p {
        Php::Null => "null".into(),
        Php::Bool(b) => b.to_string(),
        Php::Int(i) => int_lit(*i),
        Php::Float(f) if f.is_nan() => "NAN".into(),
        Php::Float(f) if f.is_infinite() => if *f > 0.0 { "INF" } else { "-INF" }.into(),
        Php::Float(f) => format!("({f:?})"),
        Php::Str(b) => str_lit(b),
        Php::Arr(ops) => {
            let mut code = String::from("(function () { $a = [];");
            for op in ops {
                code.push_str(&match op {
                    // `$a[] =` throws once the next index is taken (after PHP_INT_MAX).
                    Op::Push(v, false) => {
                        format!(" try {{ $a[] = {}; }} catch (\\Error $e) {{}}", render(v))
                    }
                    Op::Push(v, true) => format!(
                        " $t = {}; try {{ $a[] = &$t; }} catch (\\Error $e) {{}} unset($t);",
                        render(v)
                    ),
                    Op::Set(k, v, false) => format!(" $a[{}] = {};", key_lit(k), render(v)),
                    Op::Set(k, v, true) => {
                        format!(" $t = {}; $a[{}] = &$t; unset($t);", render(v), key_lit(k))
                    }
                    Op::Unset(k) => format!(" unset($a[{}]);", key_lit(k)),
                });
            }
            code.push_str(" return $a; })()");
            code
        }
    }
}

pub fn build(p: &Php) -> Zval {
    eval(&render(p))
}

/// The conversion as it was before the direct bucket reads: the ext-php-rs
/// iterator and `has_sequential_keys`. The reference for the new code.
pub fn old_to_json(z: &Zval) -> Value {
    let z = z.dereference();
    if z.is_null() {
        return Value::Null;
    }
    if let Some(b) = z.bool() {
        return Value::Bool(b);
    }
    if let Some(n) = z.long() {
        return Value::Number(n.into());
    }
    if let Some(d) = z.double() {
        return Number::from_f64(d).map_or(Value::Null, Value::Number);
    }
    if let Some(s) = z.zend_str() {
        return Value::String(String::from_utf8_lossy(s.as_bytes()).into_owned());
    }
    let ht = z.array().expect("only scalars and arrays are generated");
    if ht.has_sequential_keys() {
        return Value::Array(ht.values().map(old_to_json).collect());
    }
    let mut map = Map::new();
    for (key, val) in ht {
        let k = match key {
            ArrayKey::Long(i) => i.to_string(),
            ArrayKey::String(s) => s,
            ArrayKey::Str(s) => s.to_string(),
            ArrayKey::ZendString(s) => String::from_utf8_lossy(s.as_bytes()).into_owned(),
        };
        map.insert(k, old_to_json(val));
    }
    Value::Object(map)
}

/// A PHP value in full detail (integer vs string keys, key order, int vs
/// float, raw bytes), read with the ext-php-rs iterator.
#[derive(Debug, PartialEq)]
pub enum Dump {
    Null,
    Bool(bool),
    Long(i64),
    Double(u64),
    Str(Vec<u8>),
    Arr(Vec<(DumpKey, Dump)>),
    Other(String),
}

#[derive(Debug, PartialEq)]
pub enum DumpKey {
    Long(i64),
    Str(Vec<u8>),
}

pub fn dump_key(k: &ArrayKey<'_>) -> DumpKey {
    match k {
        ArrayKey::Long(i) => DumpKey::Long(*i),
        ArrayKey::String(s) => DumpKey::Str(s.as_bytes().to_vec()),
        ArrayKey::Str(s) => DumpKey::Str(s.as_bytes().to_vec()),
        ArrayKey::ZendString(s) => DumpKey::Str(s.as_bytes().to_vec()),
    }
}

pub fn dump(z: &Zval) -> Dump {
    let z = z.dereference();
    if z.is_null() {
        Dump::Null
    } else if let Some(b) = z.bool() {
        Dump::Bool(b)
    } else if let Some(i) = z.long() {
        Dump::Long(i)
    } else if let Some(d) = z.double() {
        Dump::Double(d.to_bits())
    } else if let Some(s) = z.zend_str() {
        Dump::Str(s.as_bytes().to_vec())
    } else if let Some(ht) = z.array() {
        Dump::Arr(dump_array(ht))
    } else {
        Dump::Other(format!("{:?}", z.get_type()))
    }
}

fn dump_array(ht: &ZendHashTable) -> Vec<(DumpKey, Dump)> {
    ht.iter().map(|(k, v)| (dump_key(&k), dump(v))).collect()
}
