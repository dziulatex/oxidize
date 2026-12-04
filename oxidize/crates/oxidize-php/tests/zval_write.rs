//! Rust -> PHP: the direct zval serializer must build exactly the PHP value
//! the JSON path (`json_to_zval(serde_json::to_value(x))`) built, errors
//! included, and read back through the deserializer as PHP would show it.

mod common;

use common::{check, dump, php};
use ext_php_rs::types::{ArrayKey, Zval};
use oxidize::services::ResultSink;
use oxidize_php::zval_de::deserializer;
use oxidize_php::zval_json::json_to_zval;
use oxidize_php::zval_ser::{to_zval, ZvalSink};
use proptest::prelude::*;
use serde::ser::{SerializeMap, Serializer};
use serde::{Deserialize, Serialize};
use serde_json::{json, Number, Value};

fn via_json<T: Serialize>(x: &T) -> Result<Zval, String> {
    let v = serde_json::to_value(x).map_err(|e| e.to_string())?;
    json_to_zval(&v).map_err(|e| e.0)
}

fn same_as_json_path<T: Serialize>(x: &T) -> Result<(), TestCaseError> {
    match (via_json(x), to_zval(x).map_err(|e| e.0)) {
        (Ok(a), Ok(b)) => prop_assert_eq!(dump(&a), dump(&b)),
        (Err(a), Err(b)) => prop_assert_eq!(a, b),
        (a, b) => prop_assert!(
            false,
            "JSON path {:?}, direct {:?}",
            a.map(|z| dump(&z)),
            b.map(|z| dump(&z))
        ),
    }
    Ok(())
}

fn json_value() -> impl Strategy<Value = Value> {
    let leaf = prop_oneof![
        Just(Value::Null),
        any::<bool>().prop_map(Value::Bool),
        any::<i64>().prop_map(|i| json!(i)),
        any::<u64>().prop_map(|u| json!(u)),
        any::<f64>()
            .prop_filter_map("finite", Number::from_f64)
            .prop_map(Value::Number),
        ".{0,4}".prop_map(Value::String),
    ];
    leaf.prop_recursive(4, 80, 8, |inner| {
        prop_oneof![
            prop::collection::vec(inner.clone(), 0..6).prop_map(Value::Array),
            // Numeric strings become integer keys in PHP ("5"), others stay strings ("05").
            prop::collection::vec(("(-?[0-9]{1,2}|[a-c]{0,2}|.{0,3})", inner), 0..6)
                .prop_map(|kv| Value::Object(kv.into_iter().collect())),
        ]
    })
}

#[test]
fn json_values_build_the_same_php_value() {
    check(500, json_value(), |v| same_as_json_path(&v));
}

/// What PHP gives back for `v`: integer-like keys 0..n-1 in order make a
/// list, u64 above i64::MAX became a float.
fn as_php_sees_it(v: &Value) -> Value {
    match v {
        Value::Number(n) if n.as_i64().is_none() && n.as_u64().is_some() => {
            json!(n.as_u64().unwrap() as f64)
        }
        Value::Array(items) => Value::Array(items.iter().map(as_php_sees_it).collect()),
        Value::Object(m) => {
            let list = m.keys().enumerate().all(
                |(i, k)| matches!(ArrayKey::from(k.as_str()), ArrayKey::Long(n) if n == i as i64),
            );
            if list {
                Value::Array(m.values().map(as_php_sees_it).collect())
            } else {
                Value::Object(
                    m.iter()
                        .map(|(k, v)| (k.clone(), as_php_sees_it(v)))
                        .collect(),
                )
            }
        }
        other => other.clone(),
    }
}

#[test]
fn values_round_trip_through_php() {
    check(500, json_value(), |v| {
        let z = to_zval(&v).unwrap();
        prop_assert_eq!(
            Value::deserialize(deserializer(&z)).unwrap(),
            as_php_sees_it(&v)
        );
        Ok(())
    });
}

#[derive(Serialize, Debug, Clone)]
struct Unit;

#[derive(Serialize, Debug, Clone)]
struct Newtype(i64);

/// Serialized with `serialize_bytes` (a `Vec<u8>` would be a seq).
#[derive(Debug, Clone)]
struct Raw(Vec<u8>);

impl Serialize for Raw {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_bytes(&self.0)
    }
}

#[derive(Serialize, Debug, Clone)]
enum E {
    A,
    B(i32),
    C(u8, String),
    D { x: i32, y: Option<String> },
}

/// Every kind of map key serde can produce, valid in JSON or not.
#[derive(Debug, Clone)]
enum K {
    Str(String),
    Int(i64),
    Big(u128),
    Bool(bool),
    Char(char),
    F32(f32),
    F64(f64),
    UnitVariant,
    Newtype(String),
    Unit,
    Bytes,
    Seq,
    Some(String),
}

impl Serialize for K {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self {
            K::Str(v) => s.serialize_str(v),
            K::Int(v) => s.serialize_i64(*v),
            K::Big(v) => s.serialize_u128(*v),
            K::Bool(v) => s.serialize_bool(*v),
            K::Char(v) => s.serialize_char(*v),
            K::F32(v) => s.serialize_f32(*v),
            K::F64(v) => s.serialize_f64(*v),
            K::UnitVariant => s.serialize_unit_variant("K", 7, "UnitVariant"),
            K::Newtype(v) => s.serialize_newtype_struct("N", v),
            K::Unit => s.serialize_unit(),
            K::Bytes => s.serialize_bytes(b"k"),
            K::Seq => [1u8].serialize(s),
            K::Some(v) => s.serialize_some(v),
        }
    }
}

/// A map in the given order, duplicates included.
#[derive(Debug, Clone)]
struct Keys(Vec<(K, i32)>);

impl Serialize for Keys {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        let mut m = s.serialize_map(Some(self.0.len()))?;
        for (k, v) in &self.0 {
            m.serialize_entry(k, v)?;
        }
        m.end()
    }
}

#[derive(Serialize, Debug, Clone)]
struct Row {
    a: u64,
    b: i128,
    c: u128,
    f: f32,
    d: f64,
    ch: char,
    s: String,
    o: Option<i32>,
    raw: Raw,
    e: E,
    t: (u8, String),
    unit: (),
    us: Unit,
    nt: Newtype,
    #[serde(rename = "7")]
    seven: bool,
    keys: Keys,
    nested: Vec<Option<Vec<E>>>,
}

fn key() -> impl Strategy<Value = K> {
    prop_oneof![
        "(-?[0-9]{1,2}|[a-c]{0,2}|.{0,3})".prop_map(K::Str),
        any::<i64>().prop_map(K::Int),
        any::<u128>().prop_map(K::Big),
        any::<bool>().prop_map(K::Bool),
        any::<char>().prop_map(K::Char),
        any::<f32>().prop_map(K::F32),
        any::<f64>().prop_map(K::F64),
        Just(K::UnitVariant),
        "[a-c0-9]{0,2}".prop_map(K::Newtype),
        Just(K::Unit),
        Just(K::Bytes),
        Just(K::Seq),
        "[a-c]".prop_map(K::Some),
    ]
}

fn e() -> impl Strategy<Value = E> {
    prop_oneof![
        Just(E::A),
        any::<i32>().prop_map(E::B),
        (any::<u8>(), ".{0,3}").prop_map(|(a, b)| E::C(a, b)),
        (any::<i32>(), proptest::option::of(".{0,3}")).prop_map(|(x, y)| E::D { x, y }),
    ]
}

fn row() -> impl Strategy<Value = Row> {
    let wide_ints = prop_oneof![
        (-5i128..5),
        any::<i64>().prop_map(i128::from),
        any::<u64>().prop_map(i128::from),
        any::<i128>()
    ];
    let wide_uints = prop_oneof![(0u128..5), any::<u64>().prop_map(u128::from), any::<u128>()];
    let numbers = (
        any::<u64>(),
        wide_ints,
        wide_uints,
        any::<f32>(),
        any::<f64>(),
        any::<char>(),
    );
    let rest = (
        ".{0,4}",
        proptest::option::of(any::<i32>()),
        prop::collection::vec(any::<u8>(), 0..4),
        e(),
        (any::<u8>(), ".{0,2}"),
        any::<bool>(),
        prop::collection::vec((key(), any::<i32>()), 0..4),
        prop::collection::vec(proptest::option::of(prop::collection::vec(e(), 0..3)), 0..3),
        any::<i64>(),
    );
    (numbers, rest).prop_map(
        |((a, b, c, f, d, ch), (s, o, raw, e, t, seven, keys, nested, nt))| Row {
            a,
            b,
            c,
            f,
            d,
            ch,
            s,
            o,
            raw: Raw(raw),
            e,
            t,
            unit: (),
            us: Unit,
            nt: Newtype(nt),
            seven,
            keys: Keys(keys),
            nested,
        },
    )
}

#[test]
fn typed_values_build_the_same_php_value_or_the_same_error() {
    check(1000, row(), |r| same_as_json_path(&r));
}

#[test]
fn edge_values() {
    php(|| {
        let z = to_zval(&(u64::MAX, f64::NAN, f32::INFINITY, -0.0f64, i64::MIN)).unwrap();
        assert_eq!(
            dump(&z),
            dump(&via_json(&(u64::MAX, f64::NAN, f32::INFINITY, -0.0f64, i64::MIN)).unwrap()),
        );
        let v: Value = Value::deserialize(deserializer(&z)).unwrap();
        assert_eq!(v, json!([u64::MAX as f64, null, null, -0.0, i64::MIN]));
        assert_eq!(to_zval(&u128::MAX).unwrap_err().0, "number out of range");
        assert_eq!(
            to_zval(&Keys(vec![(K::Bytes, 1)])).unwrap_err().0,
            "key must be a string"
        );
    });
}

/// Rows of a struct with `n` fields named "f0".., "7" among them; more
/// distinct names than the builder prepares, so both key paths are used.
struct Wide(Vec<&'static str>, usize);

impl Serialize for Wide {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        use serde::ser::{SerializeSeq, SerializeStruct};
        let mut rows = s.serialize_seq(Some(self.1))?;
        for r in 0..self.1 {
            struct Row<'a>(&'a [&'static str], usize);
            impl Serialize for Row<'_> {
                fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
                    let mut st = s.serialize_struct("Row", self.0.len())?;
                    for (i, name) in self.0.iter().enumerate() {
                        st.serialize_field(name, &(i + self.1))?;
                    }
                    st.end()
                }
            }
            rows.serialize_element(&Row(&self.0, r))?;
        }
        rows.end()
    }
}

#[test]
fn struct_fields_beyond_the_prepared_ones_and_numeric_names() {
    php(|| {
        let mut names: Vec<&'static str> = (0..100)
            .map(|i| &*Box::leak(format!("f{i}").into_boxed_str()))
            .collect();
        names[3] = "7";
        names[4] = "-1";
        names[5] = "07";
        names[99] = "7x";
        let wide = Wide(names, 3);
        assert_eq!(
            dump(&to_zval(&wide).unwrap()),
            dump(&via_json(&wide).unwrap())
        );
        let mut emitted = ZvalSink::default();
        oxidize::services::emit(&mut emitted, &wide).unwrap();
        assert_eq!(
            dump(&emitted.into_zval().unwrap()),
            dump(&via_json(&wide).unwrap())
        );
    });
}

#[test]
fn the_sink_reports_encoding_errors_like_the_json_sink() {
    php(|| {
        let bad = Keys(vec![(K::F64(f64::NAN), 1)]);
        let mut zs = ZvalSink::default();
        let mut js = oxidize::services::JsonSink::default();
        let (a, b) = (zs.put(&bad).unwrap_err(), js.put(&bad).unwrap_err());
        assert_eq!(a, b);
        assert_eq!(
            a,
            "result encoding failed: float key must be finite (got NaN or +/-inf)"
        );
        // What generated code calls: the builder path, same message.
        let mut zs2 = ZvalSink::default();
        assert_eq!(oxidize::services::emit(&mut zs2, &bad).unwrap_err(), a);
        // A half-built value is never handed out.
        assert_eq!(zs.into_zval().unwrap_err(), "incomplete value");
        assert_eq!(
            dump(&ZvalSink::default().into_zval().unwrap()),
            dump(&Zval::null())
        );

        let good = json!({"ok": [1, 2], "7": null});
        let mut put = ZvalSink::default();
        put.put(&good).unwrap();
        let mut emitted = ZvalSink::default();
        oxidize::services::emit(&mut emitted, &good).unwrap();
        let expected = dump(&via_json(&good).unwrap());
        assert_eq!(dump(&put.into_zval().unwrap()), expected);
        assert_eq!(dump(&emitted.into_zval().unwrap()), expected);
    });
}
