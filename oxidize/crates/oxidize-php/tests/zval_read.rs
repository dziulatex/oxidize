//! PHP -> Rust: direct bucket reads (`zval_ht`) and the zval deserializer,
//! checked against the ext-php-rs iterator on arrays built by real PHP code.

mod common;

use common::{build, check, dump_key, eval, old_to_json, php, php_value, DumpKey};
use ext_php_rs::types::{ZendHashTable, Zval};
use oxidize_php::zval_de::deserializer;
use oxidize_php::zval_ht::{self, Key};
use oxidize_php::zval_json::zval_to_json;
use proptest::prelude::*;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};

fn de<'a, T: Deserialize<'a>>(z: &'a Zval) -> Result<T, String> {
    T::deserialize(deserializer(z)).map_err(|e| e.0)
}

fn key_of(k: Key<'_>) -> DumpKey {
    match k {
        Key::Long(i) => DumpKey::Long(i),
        Key::Str(s) => DumpKey::Str(s.as_bytes().to_vec()),
    }
}

/// Same keys, same slots, same order as the ext-php-rs iterator, at every level.
fn same_entries(ht: &ZendHashTable) -> Result<(), TestCaseError> {
    let mine: Vec<_> = zval_ht::entries(ht)
        .map(|(k, v)| (key_of(k), v as *const Zval))
        .collect();
    let theirs: Vec<_> = ht
        .iter()
        .map(|(k, v)| (dump_key(&k), v as *const Zval))
        .collect();
    prop_assert_eq!(&mine, &theirs);
    prop_assert_eq!(zval_ht::is_list(ht), ht.has_sequential_keys());
    for (_, v) in zval_ht::entries(ht) {
        if let Some(inner) = v.dereference().array() {
            same_entries(inner)?;
        }
    }
    Ok(())
}

#[test]
fn entries_and_list_detection_match_the_ext_php_rs_iterator() {
    check(400, php_value(false), |p| {
        let z = build(&p);
        if let Some(ht) = z.array() {
            same_entries(ht)?;
        }
        prop_assert_eq!(zval_to_json(&z).unwrap(), old_to_json(&z));
        Ok(())
    });
}

#[test]
fn deserializer_gives_what_the_old_conversion_gave() {
    // String values must be UTF-8 here (otherwise they are bytes, not text);
    // keys are arbitrary, including non-UTF-8 (decoded lossily, as before).
    check(400, php_value(true), |p| {
        let z = build(&p);
        prop_assert_eq!(de::<Value>(&z).unwrap(), old_to_json(&z));
        Ok(())
    });
}

#[test]
fn packed_arrays_with_holes_are_maps() {
    php(|| {
        let z = eval("(function () { $a = [10, 20, 30]; unset($a[1]); return $a; })()");
        assert_eq!(de::<Value>(&z).unwrap(), json!({"0": 10, "2": 30}));
        // Trailing holes are trimmed by the engine: still a list.
        let z = eval("(function () { $a = [10, 20, 30]; unset($a[2]); return $a; })()");
        assert_eq!(de::<Vec<i64>>(&z).unwrap(), vec![10, 20]);
        // A hash whose keys happen to be 0..n-1 in order is a list too.
        let z = eval(
            "(function () { $a = ['x' => 1, 0 => 'a', 1 => 'b']; unset($a['x']); return $a; })()",
        );
        assert_eq!(de::<Vec<String>>(&z).unwrap(), vec!["a", "b"]);
        // Out of order integer keys: a map.
        let z = eval("[1 => 'b', 0 => 'a']");
        assert_eq!(de::<Value>(&z).unwrap(), json!({"1": "b", "0": "a"}));
    });
}

#[test]
fn integer_keys_are_decimal_strings() {
    php(|| {
        let z = eval("[5 => 'a', -3 => 'b', PHP_INT_MIN => 'c', PHP_INT_MAX => 'd', '07' => 'e']");
        let m: Vec<(String, String)> = de::<indexmap_free::Pairs>(&z).unwrap().0;
        let keys: Vec<&str> = m.iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(
            keys,
            [
                "5",
                "-3",
                "-9223372036854775808",
                "9223372036854775807",
                "07"
            ]
        );
        // Keys are strings to the target, as before (no integer-keyed maps).
        let e = de::<HashMap<i64, String>>(&eval("[5 => 'a']")).unwrap_err();
        assert_eq!(e, "invalid type: string \"5\", expected i64");
    });
}

#[test]
fn non_utf8_keys_are_decoded_lossily_as_before() {
    php(|| {
        let z = eval("[\"a\\xff\" => 1, \"\\xc3\\xa9\" => 2]");
        let m: BTreeMap<String, i64> = de(&z).unwrap();
        assert_eq!(
            m,
            BTreeMap::from([("a\u{fffd}".to_string(), 1), ("\u{e9}".to_string(), 2)])
        );
        assert_eq!(de::<Value>(&z).unwrap(), old_to_json(&z));
    });
}

#[test]
fn utf8_keys_and_values_are_borrowed_from_php() {
    php(|| {
        let z = eval("['name' => 'Ann', 'city' => 'Gdańsk']");
        let m: HashMap<&str, &str> = de(&z).unwrap();
        assert_eq!(m["city"], "Gdańsk");
        let ht = z.array().unwrap();
        let (k, v) = zval_ht::entries(ht).next().unwrap();
        let Key::Str(k) = k else {
            panic!("string key expected")
        };
        // The deserialized key points into the bucket's own zend_string.
        let borrowed = m.keys().find(|s| **s == "name").unwrap();
        assert_eq!(borrowed.as_ptr(), k.as_bytes().as_ptr());
        assert_eq!(v.str(), Some("Ann"));
    });
}

#[test]
fn references_are_followed() {
    php(|| {
        let z = eval("(function () { $x = ['q' => 1]; $a = ['r' => &$x, 'n' => 2]; $b = [&$a]; return $b; })()");
        assert_eq!(de::<Value>(&z).unwrap(), json!([{"r": {"q": 1}, "n": 2}]));
    });
}

#[test]
fn an_array_containing_itself_is_an_error_not_a_stack_overflow() {
    // Found by the tree_de fuzz target (oxidize/fuzz): `$a[0] = &$a` passed
    // to a Rust service recursed until the php-fpm worker's stack overflowed.
    php(|| {
        let z = eval("(function () { $a = [1]; $a[] = &$a; return $a; })()");
        let e = de::<Value>(&z).unwrap_err();
        assert!(e.contains("nested more than 128 levels"), "{e}");
        assert!(de::<serde::de::IgnoredAny>(&z).is_err());
        let e = zval_to_json(&z).unwrap_err();
        assert!(e.0.contains("nested more than 128 levels"), "{e}");
        // Up to the limit (serde_json's own, so also of the JSON paths) is fine.
        let z = eval("json_decode(str_repeat('[', 128) . str_repeat(']', 128))");
        assert!(de::<Value>(&z).is_ok());
        assert!(zval_to_json(&z).is_ok());
        let z = eval("json_decode(str_repeat('[', 129) . str_repeat(']', 129))");
        assert!(de::<Value>(&z).is_err());
        assert!(zval_to_json(&z).is_err());
    });
}

#[derive(Deserialize, Debug, PartialEq)]
struct Line {
    price: f64,
    qty: u32,
}

#[derive(Deserialize, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
enum Color {
    Red,
    Green,
}

#[test]
fn structs_enums_and_nested_arrays() {
    php(|| {
        let z = eval(
            "[['price' => 1.5, 'qty' => 2], ['qty' => 1, 'price' => 3.0, 'extra' => [1, [2]]]]",
        );
        assert_eq!(
            de::<Vec<Line>>(&z).unwrap(),
            vec![Line { price: 1.5, qty: 2 }, Line { price: 3.0, qty: 1 }]
        );
        assert_eq!(de::<Color>(&eval("'Green'")).unwrap(), Color::Green);
        let m: BTreeMap<Color, i64> = de(&eval("['Red' => 1, 'Green' => 2]")).unwrap();
        assert_eq!(m[&Color::Red], 1);
        assert!(de::<BTreeMap<Color, i64>>(&eval("[0 => 1]"))
            .unwrap_err()
            .contains("unknown variant `0`"));
        assert!(de::<Color>(&eval("1"))
            .unwrap_err()
            .contains("expected a string"));
        assert!(de::<Value>(&eval("new stdClass"))
            .unwrap_err()
            .contains("normalize it first"));
    });
}

fn erased<T: serde::de::DeserializeOwned>(z: &Zval) -> Result<T, String> {
    let mut d = <dyn erased_serde::Deserializer>::erase(deserializer(z));
    erased_serde::deserialize::<T>(&mut d).map_err(|e| e.to_string())
}

/// `arg()` reads PHP arguments through `ArgSource::node` (no erased-serde);
/// results and error messages must be those of the erased path.
fn direct<T: serde::de::DeserializeOwned>(z: &Zval) -> Result<T, String> {
    let list = [z];
    let mut args = oxidize_php::zval_de::PhpArgs(list.to_vec());
    oxidize::services::arg::<T>(&mut args, 0, "x")
}

fn same_both_ways<T: serde::de::DeserializeOwned + PartialEq + std::fmt::Debug>(
    z: &Zval,
) -> Result<(), TestCaseError> {
    prop_assert_eq!(
        direct::<T>(z),
        erased::<T>(z).map_err(|e| format!("argument $x: {e}"))
    );
    Ok(())
}

#[test]
fn arguments_decode_directly_like_the_erased_path() {
    check(300, php_value(false), |p| {
        let z = build(&p);
        same_both_ways::<Value>(&z)?;
        same_both_ways::<Vec<Line>>(&z)?;
        same_both_ways::<BTreeMap<String, Option<i64>>>(&z)?;
        same_both_ways::<Option<Vec<String>>>(&z)?;
        same_both_ways::<(i64, f64)>(&z)?;
        Ok(())
    });
}

#[test]
fn arguments_use_the_node_path() {
    use oxidize::services::{arg, ArgSource};
    php(|| {
        let z = eval("[[['price' => 1.5, 'qty' => 2]], 'PL']");
        let mut args = oxidize_php::zval_de::PhpArgs::from_array(&z).unwrap();
        assert!(args.node(0).is_some() && args.node(2).is_none());
        assert_eq!(
            arg::<Vec<Line>>(&mut args, 0, "lines").unwrap(),
            vec![Line { price: 1.5, qty: 2 }]
        );
        assert_eq!(arg::<String>(&mut args, 1, "country").unwrap(), "PL");
        assert_eq!(arg::<Option<i64>>(&mut args, 2, "missing").unwrap(), None);
        assert_eq!(
            arg::<Vec<Line>>(&mut args, 1, "lines").unwrap_err(),
            "argument $lines: invalid type: string \"PL\", expected a sequence"
        );
    });
}

#[test]
fn indirect_slots_are_followed_and_undef_targets_skipped() {
    use ext_php_rs::ffi::{IS_INDIRECT, IS_UNDEF};
    php(|| {
        let mut target = Zval::new();
        target.set_long(7);
        let mut gone = Zval::new();
        let mut ht = ZendHashTable::new();
        ht.insert("a", 1i64).unwrap();
        ht.insert("b", 2i64).unwrap();
        ht.insert("c", 3i64).unwrap();
        // Turn "a" into an IS_INDIRECT slot pointing at `target` and "c" into
        // one pointing at an undefined zval, as in a symbol table. Neither is
        // refcounted, so destroying the array leaves them alone.
        unsafe {
            gone.u1.type_info = IS_UNDEF;
            let slots: Vec<*mut Zval> = zval_ht::entries(&ht)
                .map(|(_, v)| v as *const Zval as *mut Zval)
                .collect();
            let (a, c) = (slots[0], slots[2]);
            (*a).u1.type_info = IS_INDIRECT;
            (*a).value.zv = &mut target;
            (*c).u1.type_info = IS_INDIRECT;
            (*c).value.zv = &mut gone;
        }
        let got: Vec<(DumpKey, i64)> = zval_ht::entries(&ht)
            .map(|(k, v)| (key_of(k), v.long().unwrap()))
            .collect();
        assert_eq!(
            got,
            vec![
                (DumpKey::Str(b"a".to_vec()), 7),
                (DumpKey::Str(b"b".to_vec()), 2)
            ]
        );
        drop(ht);
        drop(target);
    });
}

/// Key/value pairs in PHP order (a `Value` map would reorder nothing either,
/// but this keeps the test independent of serde_json's map features).
mod indexmap_free {
    use serde::de::{Deserialize, Deserializer, MapAccess, Visitor};

    pub struct Pairs(pub Vec<(String, String)>);

    impl<'de> Deserialize<'de> for Pairs {
        fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
            struct V;
            impl<'de> Visitor<'de> for V {
                type Value = Pairs;
                fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                    f.write_str("a map")
                }
                fn visit_map<A: MapAccess<'de>>(self, mut m: A) -> Result<Pairs, A::Error> {
                    let mut out = Vec::new();
                    while let Some(kv) = m.next_entry()? {
                        out.push(kv);
                    }
                    Ok(Pairs(out))
                }
            }
            d.deserialize_map(V)
        }
    }
}
