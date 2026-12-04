//! serde `Serializer` into a [`Builder`].

use super::{Builder, Error};
use serde::ser::{self, Impossible, Serialize};

type Result<T = ()> = std::result::Result<T, Error>;

/// Writes a value into `builder`, with the same result as building it from
/// `serde_json::to_value` (map keys as serde_json writes them).
pub struct BuilderSerializer<'a>(pub &'a mut dyn Builder);

fn host(r: std::result::Result<(), String>) -> Result {
    r.map_err(Error)
}

/// The size hint only sizes a first allocation; cap it.
fn hint(len: Option<usize>) -> usize {
    len.unwrap_or(0).min(1 << 16)
}

impl<'a> BuilderSerializer<'a> {
    fn double(self, d: f64) -> Result {
        // Non-finite floats have no JSON number: null, as serde_json does.
        host(if d.is_finite() {
            self.0.double(d)
        } else {
            self.0.null()
        })
    }

    fn tagged<T: Serialize + ?Sized>(self, variant: &'static str, value: &T) -> Result {
        host(self.0.begin_map(1))?;
        host(self.0.field(variant))?;
        value.serialize(BuilderSerializer(&mut *self.0))?;
        host(self.0.end())
    }
}

impl<'a> ser::Serializer for BuilderSerializer<'a> {
    type Ok = ();
    type Error = Error;
    type SerializeSeq = Compound<'a>;
    type SerializeTuple = Compound<'a>;
    type SerializeTupleStruct = Compound<'a>;
    type SerializeTupleVariant = Compound<'a>;
    type SerializeMap = Compound<'a>;
    type SerializeStruct = Compound<'a>;
    type SerializeStructVariant = Compound<'a>;

    fn serialize_bool(self, v: bool) -> Result {
        host(self.0.bool(v))
    }
    fn serialize_i8(self, v: i8) -> Result {
        host(self.0.long(v.into()))
    }
    fn serialize_i16(self, v: i16) -> Result {
        host(self.0.long(v.into()))
    }
    fn serialize_i32(self, v: i32) -> Result {
        host(self.0.long(v.into()))
    }
    fn serialize_i64(self, v: i64) -> Result {
        host(self.0.long(v))
    }
    fn serialize_i128(self, v: i128) -> Result {
        match (i64::try_from(v), u64::try_from(v)) {
            (Ok(i), _) => host(self.0.long(i)),
            (_, Ok(u)) => self.double(u as f64),
            _ => Err(Error("number out of range".into())),
        }
    }
    fn serialize_u8(self, v: u8) -> Result {
        host(self.0.long(v.into()))
    }
    fn serialize_u16(self, v: u16) -> Result {
        host(self.0.long(v.into()))
    }
    fn serialize_u32(self, v: u32) -> Result {
        host(self.0.long(v.into()))
    }
    fn serialize_u64(self, v: u64) -> Result {
        match i64::try_from(v) {
            Ok(i) => host(self.0.long(i)),
            Err(_) => self.double(v as f64),
        }
    }
    fn serialize_u128(self, v: u128) -> Result {
        match u64::try_from(v) {
            Ok(u) => self.serialize_u64(u),
            Err(_) => Err(Error("number out of range".into())),
        }
    }
    fn serialize_f32(self, v: f32) -> Result {
        self.double(v.into())
    }
    fn serialize_f64(self, v: f64) -> Result {
        self.double(v)
    }
    fn serialize_char(self, v: char) -> Result {
        host(self.0.str(v.encode_utf8(&mut [0; 4])))
    }
    fn serialize_str(self, v: &str) -> Result {
        host(self.0.str(v))
    }
    fn serialize_bytes(self, v: &[u8]) -> Result {
        host(self.0.begin_list(v.len()))?;
        for b in v {
            host(self.0.long((*b).into()))?;
        }
        host(self.0.end())
    }
    fn serialize_none(self) -> Result {
        host(self.0.null())
    }
    fn serialize_some<T: Serialize + ?Sized>(self, value: &T) -> Result {
        value.serialize(self)
    }
    fn serialize_unit(self) -> Result {
        host(self.0.null())
    }
    fn serialize_unit_struct(self, _name: &'static str) -> Result {
        host(self.0.null())
    }
    fn serialize_unit_variant(
        self,
        _name: &'static str,
        _index: u32,
        variant: &'static str,
    ) -> Result {
        host(self.0.str(variant))
    }
    fn serialize_newtype_struct<T: Serialize + ?Sized>(
        self,
        _name: &'static str,
        value: &T,
    ) -> Result {
        value.serialize(self)
    }
    fn serialize_newtype_variant<T: Serialize + ?Sized>(
        self,
        _name: &'static str,
        _index: u32,
        variant: &'static str,
        value: &T,
    ) -> Result {
        self.tagged(variant, value)
    }
    fn serialize_seq(self, len: Option<usize>) -> Result<Compound<'a>> {
        host(self.0.begin_list(hint(len)))?;
        Ok(Compound {
            b: self.0,
            closes: 1,
        })
    }
    fn serialize_tuple(self, len: usize) -> Result<Compound<'a>> {
        self.serialize_seq(Some(len))
    }
    fn serialize_tuple_struct(self, _name: &'static str, len: usize) -> Result<Compound<'a>> {
        self.serialize_seq(Some(len))
    }
    fn serialize_tuple_variant(
        self,
        _name: &'static str,
        _index: u32,
        variant: &'static str,
        len: usize,
    ) -> Result<Compound<'a>> {
        host(self.0.begin_map(1))?;
        host(self.0.field(variant))?;
        host(self.0.begin_list(hint(Some(len))))?;
        Ok(Compound {
            b: self.0,
            closes: 2,
        })
    }
    fn serialize_map(self, len: Option<usize>) -> Result<Compound<'a>> {
        host(self.0.begin_map(hint(len)))?;
        Ok(Compound {
            b: self.0,
            closes: 1,
        })
    }
    fn serialize_struct(self, _name: &'static str, len: usize) -> Result<Compound<'a>> {
        self.serialize_map(Some(len))
    }
    fn serialize_struct_variant(
        self,
        _name: &'static str,
        _index: u32,
        variant: &'static str,
        len: usize,
    ) -> Result<Compound<'a>> {
        host(self.0.begin_map(1))?;
        host(self.0.field(variant))?;
        host(self.0.begin_map(hint(Some(len))))?;
        Ok(Compound {
            b: self.0,
            closes: 2,
        })
    }
}

/// An open list or map (`closes`: containers to end, 2 for variants).
pub struct Compound<'a> {
    b: &'a mut dyn Builder,
    closes: u8,
}

impl Compound<'_> {
    fn value<T: Serialize + ?Sized>(&mut self, value: &T) -> Result {
        value.serialize(BuilderSerializer(&mut *self.b))
    }
    fn field<T: Serialize + ?Sized>(&mut self, key: &'static str, value: &T) -> Result {
        host(self.b.field(key))?;
        self.value(value)
    }
    fn close(self) -> Result {
        for _ in 0..self.closes {
            host(self.b.end())?;
        }
        Ok(())
    }
}

impl ser::SerializeSeq for Compound<'_> {
    type Ok = ();
    type Error = Error;
    fn serialize_element<T: Serialize + ?Sized>(&mut self, value: &T) -> Result {
        self.value(value)
    }
    fn end(self) -> Result {
        self.close()
    }
}

impl ser::SerializeTuple for Compound<'_> {
    type Ok = ();
    type Error = Error;
    fn serialize_element<T: Serialize + ?Sized>(&mut self, value: &T) -> Result {
        self.value(value)
    }
    fn end(self) -> Result {
        self.close()
    }
}

impl ser::SerializeTupleStruct for Compound<'_> {
    type Ok = ();
    type Error = Error;
    fn serialize_field<T: Serialize + ?Sized>(&mut self, value: &T) -> Result {
        self.value(value)
    }
    fn end(self) -> Result {
        self.close()
    }
}

impl ser::SerializeTupleVariant for Compound<'_> {
    type Ok = ();
    type Error = Error;
    fn serialize_field<T: Serialize + ?Sized>(&mut self, value: &T) -> Result {
        self.value(value)
    }
    fn end(self) -> Result {
        self.close()
    }
}

impl ser::SerializeMap for Compound<'_> {
    type Ok = ();
    type Error = Error;
    fn serialize_key<T: Serialize + ?Sized>(&mut self, key: &T) -> Result {
        let k = key.serialize(KeySer)?;
        host(self.b.key(&k))
    }
    fn serialize_value<T: Serialize + ?Sized>(&mut self, value: &T) -> Result {
        self.value(value)
    }
    fn end(self) -> Result {
        self.close()
    }
}

impl ser::SerializeStruct for Compound<'_> {
    type Ok = ();
    type Error = Error;
    fn serialize_field<T: Serialize + ?Sized>(&mut self, key: &'static str, value: &T) -> Result {
        self.field(key, value)
    }
    fn end(self) -> Result {
        self.close()
    }
}

impl ser::SerializeStructVariant for Compound<'_> {
    type Ok = ();
    type Error = Error;
    fn serialize_field<T: Serialize + ?Sized>(&mut self, key: &'static str, value: &T) -> Result {
        self.field(key, value)
    }
    fn end(self) -> Result {
        self.close()
    }
}

fn key_must_be_a_string() -> Error {
    Error("key must be a string".into())
}

fn float_key(v: impl Serialize, finite: bool) -> Result<String> {
    if finite {
        // serde_json's own float text (the shortest form it writes).
        serde_json::to_string(&v).map_err(|e| Error(e.to_string()))
    } else {
        Err(Error("float key must be finite (got NaN or +/-inf)".into()))
    }
}

/// Map keys as serde_json's `MapKeySerializer` writes them: strings, chars,
/// bools and numbers as text; anything else is an error.
struct KeySer;

impl ser::Serializer for KeySer {
    type Ok = String;
    type Error = Error;
    type SerializeSeq = Impossible<String, Error>;
    type SerializeTuple = Impossible<String, Error>;
    type SerializeTupleStruct = Impossible<String, Error>;
    type SerializeTupleVariant = Impossible<String, Error>;
    type SerializeMap = Impossible<String, Error>;
    type SerializeStruct = Impossible<String, Error>;
    type SerializeStructVariant = Impossible<String, Error>;

    fn serialize_bool(self, v: bool) -> Result<String> {
        Ok(if v { "true" } else { "false" }.to_owned())
    }
    fn serialize_i8(self, v: i8) -> Result<String> {
        Ok(v.to_string())
    }
    fn serialize_i16(self, v: i16) -> Result<String> {
        Ok(v.to_string())
    }
    fn serialize_i32(self, v: i32) -> Result<String> {
        Ok(v.to_string())
    }
    fn serialize_i64(self, v: i64) -> Result<String> {
        Ok(v.to_string())
    }
    fn serialize_i128(self, v: i128) -> Result<String> {
        Ok(v.to_string())
    }
    fn serialize_u8(self, v: u8) -> Result<String> {
        Ok(v.to_string())
    }
    fn serialize_u16(self, v: u16) -> Result<String> {
        Ok(v.to_string())
    }
    fn serialize_u32(self, v: u32) -> Result<String> {
        Ok(v.to_string())
    }
    fn serialize_u64(self, v: u64) -> Result<String> {
        Ok(v.to_string())
    }
    fn serialize_u128(self, v: u128) -> Result<String> {
        Ok(v.to_string())
    }
    fn serialize_f32(self, v: f32) -> Result<String> {
        float_key(v, v.is_finite())
    }
    fn serialize_f64(self, v: f64) -> Result<String> {
        float_key(v, v.is_finite())
    }
    fn serialize_char(self, v: char) -> Result<String> {
        Ok(v.to_string())
    }
    fn serialize_str(self, v: &str) -> Result<String> {
        Ok(v.to_owned())
    }
    fn serialize_bytes(self, _v: &[u8]) -> Result<String> {
        Err(key_must_be_a_string())
    }
    fn serialize_none(self) -> Result<String> {
        Err(key_must_be_a_string())
    }
    fn serialize_some<T: Serialize + ?Sized>(self, _value: &T) -> Result<String> {
        Err(key_must_be_a_string())
    }
    fn serialize_unit(self) -> Result<String> {
        Err(key_must_be_a_string())
    }
    fn serialize_unit_struct(self, _name: &'static str) -> Result<String> {
        Err(key_must_be_a_string())
    }
    fn serialize_unit_variant(
        self,
        _name: &'static str,
        _index: u32,
        variant: &'static str,
    ) -> Result<String> {
        Ok(variant.to_owned())
    }
    fn serialize_newtype_struct<T: Serialize + ?Sized>(
        self,
        _name: &'static str,
        value: &T,
    ) -> Result<String> {
        value.serialize(self)
    }
    fn serialize_newtype_variant<T: Serialize + ?Sized>(
        self,
        _name: &'static str,
        _index: u32,
        _variant: &'static str,
        _value: &T,
    ) -> Result<String> {
        Err(key_must_be_a_string())
    }
    fn serialize_seq(self, _len: Option<usize>) -> Result<Self::SerializeSeq> {
        Err(key_must_be_a_string())
    }
    fn serialize_tuple(self, _len: usize) -> Result<Self::SerializeTuple> {
        Err(key_must_be_a_string())
    }
    fn serialize_tuple_struct(
        self,
        _name: &'static str,
        _len: usize,
    ) -> Result<Self::SerializeTupleStruct> {
        Err(key_must_be_a_string())
    }
    fn serialize_tuple_variant(
        self,
        _name: &'static str,
        _index: u32,
        _variant: &'static str,
        _len: usize,
    ) -> Result<Self::SerializeTupleVariant> {
        Err(key_must_be_a_string())
    }
    fn serialize_map(self, _len: Option<usize>) -> Result<Self::SerializeMap> {
        Err(key_must_be_a_string())
    }
    fn serialize_struct(self, _name: &'static str, _len: usize) -> Result<Self::SerializeStruct> {
        Err(key_must_be_a_string())
    }
    fn serialize_struct_variant(
        self,
        _name: &'static str,
        _index: u32,
        _variant: &'static str,
        _len: usize,
    ) -> Result<Self::SerializeStructVariant> {
        Err(key_must_be_a_string())
    }
}
