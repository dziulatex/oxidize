//! serde `Deserializer` over a [`Node`].

use super::{Error, KeyRef, Node, Scalar};
use serde::de::value::{BorrowedStrDeserializer, StrDeserializer, StringDeserializer};
use serde::de::{self, DeserializeSeed, MapAccess, SeqAccess, Visitor};
use serde::forward_to_deserialize_any;

/// Strings and keys are borrowed from the host when the target allows it.
/// An empty array is both an empty seq and an empty map, whichever the
/// target asks for; any array asked for as a map is a map. Arrays nested
/// deeper than [`MAX_DEPTH`] are refused (an error, not a stack overflow):
/// a PHP array can hold a reference to itself.
pub struct NodeDeserializer<'a> {
    node: &'a dyn Node<'a>,
    /// Arrays around `node`.
    depth: usize,
}

/// How deeply arrays may nest in a value read from the host: serde_json's
/// own recursion limit, so the same values pass as on the JSON paths
/// (php-fpm replies, Messenger), and well within any thread's stack.
pub const MAX_DEPTH: usize = 128;

impl<'a> NodeDeserializer<'a> {
    pub fn new(node: &'a dyn Node<'a>) -> Self {
        Self { node, depth: 0 }
    }

    /// The depth of this array's elements, or the error past [`MAX_DEPTH`].
    fn enter(&self) -> Result<usize, Error> {
        if self.depth >= MAX_DEPTH {
            return Err(Error(format!(
                "arrays nested more than {MAX_DEPTH} levels deep (an array that contains itself?)"
            )));
        }
        Ok(self.depth + 1)
    }
}

/// Decimal text of an integer key, in a stack buffer (no allocation).
fn format_long(i: i64, buf: &mut [u8; 20]) -> &str {
    let mut n = i.unsigned_abs();
    let mut at = buf.len();
    loop {
        at -= 1;
        buf[at] = b'0' + (n % 10) as u8;
        n /= 10;
        if n == 0 {
            break;
        }
    }
    if i < 0 {
        at -= 1;
        buf[at] = b'-';
    }
    // SAFETY: only ASCII digits and '-' were written to `buf[at..]`.
    unsafe { std::str::from_utf8_unchecked(&buf[at..]) }
}

fn lossy(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

impl<'de> de::Deserializer<'de> for NodeDeserializer<'de> {
    type Error = Error;

    fn deserialize_any<V: Visitor<'de>>(self, v: V) -> Result<V::Value, Error> {
        match self.node.get() {
            Scalar::Null => v.visit_unit(),
            Scalar::Bool(b) => v.visit_bool(b),
            Scalar::Long(i) => v.visit_i64(i),
            Scalar::Double(d) => v.visit_f64(d),
            Scalar::Str(s) => v.visit_borrowed_str(s),
            Scalar::Bytes(b) => v.visit_borrowed_bytes(b),
            Scalar::Array if self.node.is_list() => v.visit_seq(Seq {
                node: self.node,
                pos: 0,
                depth: self.enter()?,
            }),
            Scalar::Array => v.visit_map(Map {
                node: self.node,
                pos: 0,
                value: None,
                depth: self.enter()?,
            }),
            Scalar::Unsupported(what) => Err(Error(format!(
                "cannot convert a PHP {what} to a Rust value (normalize it first)"
            ))),
        }
    }

    fn deserialize_option<V: Visitor<'de>>(self, v: V) -> Result<V::Value, Error> {
        match self.node.get() {
            Scalar::Null => v.visit_none(),
            _ => v.visit_some(self),
        }
    }

    fn deserialize_map<V: Visitor<'de>>(self, v: V) -> Result<V::Value, Error> {
        match self.node.get() {
            Scalar::Array => v.visit_map(Map {
                node: self.node,
                pos: 0,
                value: None,
                depth: self.enter()?,
            }),
            _ => self.deserialize_any(v),
        }
    }

    fn deserialize_struct<V: Visitor<'de>>(
        self,
        _name: &'static str,
        _fields: &'static [&'static str],
        v: V,
    ) -> Result<V::Value, Error> {
        self.deserialize_map(v)
    }

    fn deserialize_newtype_struct<V: Visitor<'de>>(
        self,
        _name: &'static str,
        v: V,
    ) -> Result<V::Value, Error> {
        v.visit_newtype_struct(self)
    }

    fn deserialize_enum<V: Visitor<'de>>(
        self,
        name: &'static str,
        variants: &'static [&'static str],
        v: V,
    ) -> Result<V::Value, Error> {
        // Unit variants as strings (also PHP backed enums after normalization).
        match self.node.get() {
            Scalar::Str(s) => BorrowedStrDeserializer::new(s).deserialize_enum(name, variants, v),
            Scalar::Bytes(b) => {
                StringDeserializer::new(lossy(b)).deserialize_enum(name, variants, v)
            }
            _ => Err(Error("expected a string for an enum value".into())),
        }
    }

    forward_to_deserialize_any! {
        bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char str string
        bytes byte_buf unit unit_struct seq tuple tuple_struct identifier ignored_any
    }
}

/// A map key, always seen as a string (like a JSON object key).
struct KeyDeserializer<'a>(KeyRef<'a>);

impl<'de> de::Deserializer<'de> for KeyDeserializer<'de> {
    type Error = Error;

    fn deserialize_any<V: Visitor<'de>>(self, v: V) -> Result<V::Value, Error> {
        match self.0 {
            KeyRef::Str(s) => v.visit_borrowed_str(s),
            KeyRef::Bytes(b) => v.visit_string(lossy(b)),
            KeyRef::Long(i) => v.visit_str(format_long(i, &mut [0; 20])),
        }
    }

    fn deserialize_enum<V: Visitor<'de>>(
        self,
        name: &'static str,
        variants: &'static [&'static str],
        v: V,
    ) -> Result<V::Value, Error> {
        match self.0 {
            KeyRef::Str(s) => BorrowedStrDeserializer::new(s).deserialize_enum(name, variants, v),
            KeyRef::Bytes(b) => {
                StringDeserializer::new(lossy(b)).deserialize_enum(name, variants, v)
            }
            KeyRef::Long(i) => StrDeserializer::new(format_long(i, &mut [0; 20]))
                .deserialize_enum(name, variants, v),
        }
    }

    forward_to_deserialize_any! {
        bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char str string
        bytes byte_buf option unit unit_struct newtype_struct seq tuple
        tuple_struct map struct identifier ignored_any
    }
}

struct Seq<'a> {
    node: &'a dyn Node<'a>,
    pos: u32,
    /// Depth of the elements.
    depth: usize,
}

impl<'de> SeqAccess<'de> for Seq<'de> {
    type Error = Error;
    fn next_element_seed<T: DeserializeSeed<'de>>(
        &mut self,
        seed: T,
    ) -> Result<Option<T::Value>, Error> {
        match self.node.next(&mut self.pos) {
            Some((_, node)) => seed
                .deserialize(NodeDeserializer {
                    node,
                    depth: self.depth,
                })
                .map(Some),
            None => Ok(None),
        }
    }
}

struct Map<'a> {
    node: &'a dyn Node<'a>,
    pos: u32,
    value: Option<&'a dyn Node<'a>>,
    /// Depth of the values.
    depth: usize,
}

impl<'de> MapAccess<'de> for Map<'de> {
    type Error = Error;
    fn next_key_seed<K: DeserializeSeed<'de>>(
        &mut self,
        seed: K,
    ) -> Result<Option<K::Value>, Error> {
        match self.node.next(&mut self.pos) {
            Some((k, child)) => {
                self.value = Some(child);
                seed.deserialize(KeyDeserializer(k)).map(Some)
            }
            None => Ok(None),
        }
    }
    fn next_value_seed<V: DeserializeSeed<'de>>(&mut self, seed: V) -> Result<V::Value, Error> {
        let node = self
            .value
            .take()
            .ok_or_else(|| Error("value requested before key".into()))?;
        seed.deserialize(NodeDeserializer {
            node,
            depth: self.depth,
        })
    }
}
