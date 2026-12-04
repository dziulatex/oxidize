//! The tree (de)serializers against serde_json, with a JSON-backed host.

use super::{Builder, BuilderSerializer, KeyRef, Node, NodeDeserializer, Scalar};
use proptest::prelude::*;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Number, Value};
use std::collections::BTreeMap;

/// A JSON value seen as a host value.
#[repr(transparent)]
struct J(Value);

fn j(v: &Value) -> &J {
    // SAFETY: `J` is a transparent wrapper of `Value`.
    unsafe { &*(v as *const Value as *const J) }
}

impl<'a> Node<'a> for J {
    fn get(&'a self) -> Scalar<'a> {
        match &self.0 {
            Value::Null => Scalar::Null,
            Value::Bool(b) => Scalar::Bool(*b),
            Value::Number(n) => n
                .as_i64()
                .map_or_else(|| Scalar::Double(n.as_f64().unwrap()), Scalar::Long),
            Value::String(s) => Scalar::Str(s),
            Value::Array(_) | Value::Object(_) => Scalar::Array,
        }
    }
    fn is_list(&'a self) -> bool {
        matches!(self.0, Value::Array(_))
    }
    fn next(&'a self, pos: &mut u32) -> Option<(KeyRef<'a>, &'a dyn Node<'a>)> {
        let i = *pos as usize;
        *pos += 1;
        match &self.0 {
            Value::Array(a) => a
                .get(i)
                .map(|v| (KeyRef::Long(i as i64), j(v) as &dyn Node<'a>)),
            Value::Object(m) => m
                .iter()
                .nth(i)
                .map(|(k, v)| (KeyRef::Str(k), j(v) as &dyn Node<'a>)),
            _ => None,
        }
    }
}

/// Builds a JSON value (keys kept as given).
#[derive(Default)]
struct JBuilder {
    stack: Vec<(Value, Option<String>)>,
    done: Option<Value>,
}

impl JBuilder {
    fn put(&mut self, v: Value) -> Result<(), String> {
        match self.stack.last_mut() {
            None => self.done = Some(v),
            Some((Value::Array(a), _)) => a.push(v),
            Some((Value::Object(m), key)) => {
                m.insert(key.take().ok_or("value without a key")?, v);
            }
            Some(_) => unreachable!(),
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
        self.put(Value::Number(
            Number::from_f64(v).ok_or("non-finite double")?,
        ))
    }
    fn str(&mut self, v: &str) -> Result<(), String> {
        self.put(v.into())
    }
    fn begin_list(&mut self, _len_hint: usize) -> Result<(), String> {
        self.stack.push((Value::Array(Vec::new()), None));
        Ok(())
    }
    fn begin_map(&mut self, _len_hint: usize) -> Result<(), String> {
        self.stack.push((Value::Object(Map::new()), None));
        Ok(())
    }
    fn key(&mut self, k: &str) -> Result<(), String> {
        self.stack.last_mut().ok_or("key outside a map")?.1 = Some(k.to_owned());
        Ok(())
    }
    fn end(&mut self) -> Result<(), String> {
        let (v, _) = self.stack.pop().ok_or("end without begin")?;
        self.put(v)
    }
}

fn build<T: Serialize>(x: &T) -> Result<Value, String> {
    let mut b = JBuilder::default();
    x.serialize(BuilderSerializer(&mut b)).map_err(|e| e.0)?;
    assert!(b.stack.is_empty(), "unbalanced begin/end");
    Ok(b.done.expect("no value built"))
}

/// serde_json's value, with u64 above i64::MAX as a float (no PHP integer holds it).
fn expected<T: Serialize>(x: &T) -> Result<Value, String> {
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
    serde_json::to_value(x)
        .map(widen)
        .map_err(|e| e.to_string())
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
enum E {
    A,
    B(i32),
    C(u8, String),
    D { x: i32, y: Option<String> },
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
struct Row {
    a: u64,
    b: i64,
    f: f64,
    ch: char,
    s: String,
    o: Option<i32>,
    t: (u8, String),
    e: Vec<E>,
    m: BTreeMap<String, Vec<bool>>,
    unit: (),
}

fn row() -> impl Strategy<Value = Row> {
    let e = prop_oneof![
        Just(E::A),
        any::<i32>().prop_map(E::B),
        (any::<u8>(), ".{0,3}").prop_map(|(a, b)| E::C(a, b)),
        (any::<i32>(), proptest::option::of(".{0,3}")).prop_map(|(x, y)| E::D { x, y }),
    ];
    (
        any::<u64>(),
        any::<i64>(),
        any::<f64>().prop_filter("finite", |f| f.is_finite()),
        any::<char>(),
        ".{0,4}",
        proptest::option::of(any::<i32>()),
        (any::<u8>(), ".{0,2}"),
        prop::collection::vec(e, 0..4),
        prop::collection::btree_map(".{0,3}", prop::collection::vec(any::<bool>(), 0..3), 0..3),
    )
        .prop_map(|(a, b, f, ch, s, o, t, e, m)| Row {
            a,
            b,
            f,
            ch,
            s,
            o,
            t,
            e,
            m,
            unit: (),
        })
}

fn json_value() -> impl Strategy<Value = Value> {
    let leaf = prop_oneof![
        Just(Value::Null),
        any::<bool>().prop_map(Value::Bool),
        any::<i64>().prop_map(|i| json!(i)),
        any::<f64>()
            .prop_filter_map("finite", Number::from_f64)
            .prop_map(Value::Number),
        ".{0,4}".prop_map(Value::String),
    ];
    leaf.prop_recursive(4, 64, 8, |inner| {
        prop_oneof![
            prop::collection::vec(inner.clone(), 0..5).prop_map(Value::Array),
            prop::collection::vec((".{0,3}", inner), 0..5)
                .prop_map(|kv| Value::Object(kv.into_iter().collect())),
        ]
    })
}

proptest! {
    #[test]
    fn building_matches_serde_json(r in row(), v in json_value()) {
        prop_assert_eq!(build(&r), expected(&r));
        prop_assert_eq!(build(&v), expected(&v));
    }

    #[test]
    fn reading_matches_serde_json(r in row(), v in json_value()) {
        // Enums are read from strings only (unit variants), and PHP has no
        // integers above i64::MAX.
        let r = Row { a: r.a >> 1, e: r.e.iter().map(|_| E::A).collect(), ..r };
        let rv = serde_json::to_value(&r).unwrap();
        prop_assert_eq!(Row::deserialize(NodeDeserializer::new(j(&rv))).unwrap(), r);
        prop_assert_eq!(Value::deserialize(NodeDeserializer::new(j(&v))).unwrap(), v);
    }
}

#[test]
fn edge_values_and_errors() {
    assert_eq!(
        build(&(f64::NAN, f32::INFINITY, u64::MAX, -1i128)).unwrap(),
        json!([null, null, u64::MAX as f64, -1])
    );
    assert_eq!(
        build(&(u64::MAX as u128 + 1)).unwrap_err(),
        "number out of range"
    );
    assert_eq!(build(&i128::MIN).unwrap_err(), "number out of range");
    assert_eq!(build(&serde_bytes_like()).unwrap(), json!([1, 2]));
    let float_keys = BTreeMap::from([(1u8, 2u8)]);
    assert_eq!(build(&float_keys).unwrap(), json!({"1": 2}));
    let bad: BTreeMap<Vec<u8>, u8> = BTreeMap::from([(vec![1], 2)]);
    assert_eq!(build(&bad).unwrap_err(), "key must be a string");
    assert_eq!(
        build(&bad).unwrap_err(),
        serde_json::to_value(&bad).unwrap_err().to_string()
    );
    // Any array asked for as a map is a map; lists are maps with "0", "1".. keys.
    let list = json!(["a", "b"]);
    let m: BTreeMap<String, String> =
        BTreeMap::deserialize(NodeDeserializer::new(j(&list))).unwrap();
    assert_eq!(
        m,
        BTreeMap::from([("0".into(), "a".into()), ("1".into(), "b".into())])
    );
    let e = E::deserialize(NodeDeserializer::new(j(&json!(1)))).unwrap_err();
    assert_eq!(e.0, "expected a string for an enum value");
}

/// An array holding itself, like `$a = []; $a[0] = &$a;` in PHP.
struct SelfRef;

impl<'a> Node<'a> for SelfRef {
    fn get(&'a self) -> Scalar<'a> {
        Scalar::Array
    }
    fn is_list(&'a self) -> bool {
        true
    }
    fn next(&'a self, pos: &mut u32) -> Option<(KeyRef<'a>, &'a dyn Node<'a>)> {
        *pos += 1;
        (*pos == 1).then_some((KeyRef::Long(0), self as &dyn Node<'a>))
    }
}

#[test]
fn an_array_containing_itself_is_refused_not_a_stack_overflow() {
    // Found by the tree_de fuzz target (oxidize/fuzz): before, the
    // deserializer recursed until the thread's stack overflowed (SIGSEGV of
    // the php-fpm worker), here and for any value nested deeper than the stack.
    let e = Value::deserialize(NodeDeserializer::new(&SelfRef)).unwrap_err();
    assert!(e.0.contains("nested more than 128 levels"), "{e}");
    let e = serde::de::IgnoredAny::deserialize(NodeDeserializer::new(&SelfRef)).unwrap_err();
    assert!(e.0.contains("nested"), "{e}");
}

#[test]
fn nesting_up_to_the_limit_is_read_within_a_test_thread_stack() {
    let nested = |depth: usize| {
        let mut v = json!("leaf");
        for i in 0..depth {
            v = if i % 2 == 0 {
                json!([v])
            } else {
                json!({ "k": v })
            };
        }
        v
    };
    let deepest = nested(super::MAX_DEPTH);
    assert_eq!(
        Value::deserialize(NodeDeserializer::new(j(&deepest))).unwrap(),
        deepest
    );
    let too_deep = nested(super::MAX_DEPTH + 1);
    assert!(Value::deserialize(NodeDeserializer::new(j(&too_deep))).is_err());
}

fn serde_bytes_like() -> impl Serialize {
    struct B;
    impl Serialize for B {
        fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
            s.serialize_bytes(&[1, 2])
        }
    }
    B
}
