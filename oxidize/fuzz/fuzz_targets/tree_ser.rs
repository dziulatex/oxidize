//! `oxidize::tree::BuilderSerializer`, which writes Rust values into host
//! values (PHP zvals in the extension, `zval_ser.rs`), against
//! `serde_json::to_value` on arbitrary values of many shapes: every integer
//! width (u64 above i64::MAX, 128-bit), non-finite floats, chars, nested
//! options, enums of every variant kind, maps with string, integer, bool
//! and char keys, and arbitrary JSON documents.
//!
//! Oracles: no panic; the built value equals serde_json's (with u64 above
//! i64::MAX as a float, as no PHP integer holds it), and an error happens
//! exactly when serde_json errors; begin/end always balance.
#![no_main]

use arbitrary::Arbitrary;
use libfuzzer_sys::fuzz_target;
use oxidize::tree::{Builder, BuilderSerializer};
use serde::Serialize;
use serde_json::{json, Map, Number, Value};
use std::collections::BTreeMap;

#[derive(Default)]
struct JBuilder {
    stack: Vec<(Value, Option<String>)>,
    done: Option<Value>,
}

impl JBuilder {
    fn put(&mut self, v: Value) -> Result<(), String> {
        match self.stack.last_mut() {
            None if self.done.is_none() => self.done = Some(v),
            None => return Err("two root values".into()),
            Some((Value::Array(a), None)) => a.push(v),
            Some((Value::Object(m), key)) => {
                m.insert(key.take().ok_or("value without a key")?, v);
            }
            Some(_) => return Err("key inside a list".into()),
        }
        Ok(())
    }
}

impl Builder for JBuilder {
    fn null(&mut self) -> Result<(), String> {
        self.put(Value::Null)
    }
    fn bool(&mut self, v: bool) -> Result<(), String> {
        self.put(Value::Bool(v))
    }
    fn long(&mut self, v: i64) -> Result<(), String> {
        self.put(v.into())
    }
    fn double(&mut self, v: f64) -> Result<(), String> {
        assert!(v.is_finite(), "Builder::double got {v}");
        self.put(Value::Number(Number::from_f64(v).unwrap()))
    }
    fn str(&mut self, v: &str) -> Result<(), String> {
        self.put(v.into())
    }
    fn begin_list(&mut self, len_hint: usize) -> Result<(), String> {
        assert!(len_hint <= 1 << 16, "unbounded size hint {len_hint}");
        self.stack.push((Value::Array(Vec::new()), None));
        Ok(())
    }
    fn begin_map(&mut self, len_hint: usize) -> Result<(), String> {
        assert!(len_hint <= 1 << 16, "unbounded size hint {len_hint}");
        self.stack.push((Value::Object(Map::new()), None));
        Ok(())
    }
    fn key(&mut self, k: &str) -> Result<(), String> {
        match self.stack.last_mut() {
            Some((Value::Object(_), slot @ None)) => {
                *slot = Some(k.to_owned());
                Ok(())
            }
            _ => Err("key outside a map, or twice".into()),
        }
    }
    fn end(&mut self) -> Result<(), String> {
        let (v, key) = self.stack.pop().ok_or("end without begin")?;
        if key.is_some() {
            return Err("map ended after a key".into());
        }
        self.put(v)
    }
}

/// serde_json's value, with u64 above i64::MAX as a float.
fn widen(v: Value) -> Value {
    match v {
        Value::Number(n) if n.as_i64().is_none() && n.as_u64().is_some() => {
            json!(n.as_u64().unwrap() as f64)
        }
        Value::Array(a) => Value::Array(a.into_iter().map(widen).collect()),
        Value::Object(m) => Value::Object(m.into_iter().map(|(k, v)| (k, widen(v))).collect()),
        v => v,
    }
}

fn check<T: Serialize + std::fmt::Debug>(x: &T) {
    let mut b = JBuilder::default();
    let built = x.serialize(BuilderSerializer(&mut b));
    let expected = serde_json::to_value(x).map(widen);
    match (built, expected) {
        (Ok(()), Ok(expected)) => {
            assert!(b.stack.is_empty(), "unbalanced begin/end for {x:?}");
            assert_eq!(b.done.as_ref(), Some(&expected), "{x:?}");
        }
        (Err(_), Err(_)) => {}
        (built, expected) => panic!("{x:?}: built {built:?}, serde_json {expected:?}"),
    }
}

#[derive(Arbitrary, Serialize, Debug)]
struct Unit;

#[derive(Arbitrary, Serialize, Debug)]
struct Newtype(i32);

#[derive(Arbitrary, Serialize, Debug)]
struct Tuple(u8, Option<String>);

#[derive(Arbitrary, Serialize, Debug)]
enum Shape {
    Unit,
    Newtype(u64),
    Tuple(i8, f32),
    Struct { a: Option<Option<bool>>, b: char },
    Nested(Box<Option<Shape>>),
}

#[derive(Arbitrary, Serialize, Debug)]
struct Everything {
    i: (i8, i16, i32, i64, i128),
    u: (u8, u16, u32, u64, u128),
    f: (f32, f64),
    c: char,
    s: String,
    o: Option<Option<u64>>,
    unit: (),
    unit_struct: Unit,
    newtype: Newtype,
    tuple: Tuple,
    shapes: Vec<Shape>,
    by_str: BTreeMap<String, Shape>,
    by_int: BTreeMap<i64, u8>,
    by_u128: BTreeMap<u128, u8>,
    by_bool: BTreeMap<bool, ()>,
    by_char: BTreeMap<char, f64>,
    by_unit: BTreeMap<Shape2, u8>,
}

/// A map key that serde_json refuses unless it is a unit variant.
#[derive(Arbitrary, Serialize, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Shape2 {
    A,
    B(u8),
}

#[derive(Arbitrary, Debug)]
enum Input {
    Everything(Everything),
    Shapes(Vec<Shape>),
    Json(String),
}

fuzz_target!(|input: Input| {
    match input {
        Input::Everything(e) => check(&e),
        Input::Shapes(s) => check(&s),
        Input::Json(text) => {
            if let Ok(v) = serde_json::from_str::<Value>(&text) {
                check(&v);
            }
        }
    }
});
