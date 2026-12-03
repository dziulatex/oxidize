//! A serde `Deserializer` that reads PHP values directly: no intermediate
//! `serde_json::Value` tree, and strings are borrowed from PHP when the
//! target type allows it.
//!
//! Mapping: null -> unit/None, bool, int -> i64, float -> f64, string -> str
//! (bytes for `serde_bytes`-style targets), list arrays (keys 0..n-1) -> seq,
//! other arrays -> map with string keys. An empty `[]` is both an empty seq and
//! an empty map, whichever the target asks for. Objects are rejected (the PHP
//! side normalizes them first).

use ext_php_rs::types::{ArrayKey, ZendHashTable, Zval};
use serde::de::{self, DeserializeSeed, IntoDeserializer, MapAccess, SeqAccess, Visitor};
use serde::forward_to_deserialize_any;

#[derive(Debug)]
pub struct DeError(pub String);

impl std::fmt::Display for DeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for DeError {}

impl de::Error for DeError {
    fn custom<T: std::fmt::Display>(msg: T) -> Self {
        DeError(msg.to_string())
    }
}

pub struct ZvalDeserializer<'a>(pub &'a Zval);

/// Takes the key by value: ext-php-rs already owns UTF-8 keys as `String`, so
/// they are moved, not copied again.
fn key_string(k: ArrayKey<'_>) -> String {
    match k {
        ArrayKey::Long(i) => i.to_string(),
        ArrayKey::String(s) => s,
        ArrayKey::Str(s) => s.to_string(),
        ArrayKey::ZendString(s) => String::from_utf8_lossy(s.as_bytes()).into_owned(),
    }
}

impl<'de> de::Deserializer<'de> for ZvalDeserializer<'de> {
    type Error = DeError;

    fn deserialize_any<V: Visitor<'de>>(self, v: V) -> Result<V::Value, DeError> {
        let z = self.0.dereference();
        if z.is_null() {
            return v.visit_unit();
        }
        if let Some(b) = z.bool() {
            return v.visit_bool(b);
        }
        if let Some(i) = z.long() {
            return v.visit_i64(i);
        }
        if let Some(d) = z.double() {
            return v.visit_f64(d);
        }
        if let Some(s) = z.zend_str() {
            return match std::str::from_utf8(s.as_bytes()) {
                Ok(text) => v.visit_borrowed_str(text),
                Err(_) => v.visit_borrowed_bytes(s.as_bytes()),
            };
        }
        if let Some(ht) = z.array() {
            return if ht.has_sequential_keys() {
                v.visit_seq(Seq { iter: ht.values() })
            } else {
                v.visit_map(Map { iter: ht.iter(), value: None })
            };
        }
        Err(DeError("cannot convert a PHP object or resource to a Rust value (normalize it first)".into()))
    }

    fn deserialize_option<V: Visitor<'de>>(self, v: V) -> Result<V::Value, DeError> {
        if self.0.dereference().is_null() {
            v.visit_none()
        } else {
            v.visit_some(self)
        }
    }

    fn deserialize_map<V: Visitor<'de>>(self, v: V) -> Result<V::Value, DeError> {
        match self.0.dereference().array() {
            // Any array asked for as a map is a map (so `[]` is an empty map).
            Some(ht) => v.visit_map(Map { iter: ht.iter(), value: None }),
            None => self.deserialize_any(v),
        }
    }

    fn deserialize_struct<V: Visitor<'de>>(
        self,
        _name: &'static str,
        _fields: &'static [&'static str],
        v: V,
    ) -> Result<V::Value, DeError> {
        self.deserialize_map(v)
    }

    fn deserialize_newtype_struct<V: Visitor<'de>>(self, _name: &'static str, v: V) -> Result<V::Value, DeError> {
        v.visit_newtype_struct(self)
    }

    fn deserialize_enum<V: Visitor<'de>>(
        self,
        _name: &'static str,
        _variants: &'static [&'static str],
        v: V,
    ) -> Result<V::Value, DeError> {
        // Unit variants as strings (also PHP backed enums after normalization).
        match self.0.dereference().zend_str() {
            Some(s) => v.visit_enum(String::from_utf8_lossy(s.as_bytes()).into_owned().into_deserializer()),
            None => Err(DeError("expected a string for an enum value".into())),
        }
    }

    forward_to_deserialize_any! {
        bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char str string
        bytes byte_buf unit unit_struct seq tuple tuple_struct identifier ignored_any
    }
}

struct Seq<'a> {
    iter: ext_php_rs::types::array::Values<'a>,
}

impl<'de> SeqAccess<'de> for Seq<'de> {
    type Error = DeError;
    fn next_element_seed<T: DeserializeSeed<'de>>(&mut self, seed: T) -> Result<Option<T::Value>, DeError> {
        self.iter.next().map(|z| seed.deserialize(ZvalDeserializer(z))).transpose()
    }
}

struct Map<'a> {
    iter: ext_php_rs::types::array::Iter<'a>,
    value: Option<&'a Zval>,
}

impl<'de> MapAccess<'de> for Map<'de> {
    type Error = DeError;
    fn next_key_seed<K: DeserializeSeed<'de>>(&mut self, seed: K) -> Result<Option<K::Value>, DeError> {
        match self.iter.next() {
            Some((k, v)) => {
                self.value = Some(v);
                seed.deserialize(key_string(k).into_deserializer()).map(Some)
            }
            None => Ok(None),
        }
    }
    fn next_value_seed<V: DeserializeSeed<'de>>(&mut self, seed: V) -> Result<V::Value, DeError> {
        let v = self.value.take().ok_or_else(|| DeError("value requested before key".into()))?;
        seed.deserialize(ZvalDeserializer(v))
    }
}

/// Arguments of a call from PHP, decoded straight from the zvals.
pub struct PhpArgs<'a>(pub Vec<&'a Zval>);

impl<'z> PhpArgs<'z> {
    pub fn from_array(args: &'z Zval) -> Result<Self, String> {
        match args.dereference().array() {
            Some(ht) => Ok(PhpArgs(list_values(ht))),
            None => Err("Arguments must be a list".into()),
        }
    }
}

fn list_values(ht: &ZendHashTable) -> Vec<&Zval> {
    ht.values().collect()
}

impl oxidize::services::ArgSource for PhpArgs<'_> {
    fn len(&self) -> usize {
        self.0.len()
    }
    fn deserializer<'a>(&'a mut self, i: usize) -> Option<Box<dyn erased_serde::Deserializer<'a> + 'a>> {
        let z: &'a Zval = self.0.get(i)?;
        Some(Box::new(<dyn erased_serde::Deserializer>::erase(ZvalDeserializer(z))))
    }
}
