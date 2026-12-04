//! Rust values written straight into PHP values: no intermediate
//! `serde_json::Value` tree, no type-erased dispatch per value.
//!
//! `oxidize::tree::BuilderSerializer` does the mapping and [`ZvalBuilder`]
//! builds the zvals. The result is the PHP value
//! `json_to_zval(&serde_json::to_value(x))` gives (the tests check this):
//! integers that fit `i64` -> int, larger `u64` -> float, non-finite floats ->
//! null, bytes -> list of ints, maps and structs -> arrays with string keys
//! (numeric strings become integer keys, as in PHP), enums tagged externally.

use ext_php_rs::boxed::ZBox;
use ext_php_rs::ffi::zend_hash_update;
use ext_php_rs::types::{ArrayKey, ZendHashTable, ZendStr, Zval};
use oxidize::services::ResultSink;
use oxidize::tree::{Builder, BuilderSerializer};
use serde::Serialize;

pub type SerError = oxidize::tree::Error;

/// Serializes `value` into a new PHP value.
pub fn to_zval<T: Serialize + ?Sized>(value: &T) -> Result<Zval, SerError> {
    let mut b = ZvalBuilder::default();
    value.serialize(BuilderSerializer(&mut b))?;
    b.finish().map_err(oxidize::tree::Error)
}

/// The pending key of a map value.
enum Pending {
    None,
    /// In the frame's `key` buffer.
    Text,
    /// `ZvalBuilder::fields[i]`.
    Field(usize),
}

/// An array under construction.
struct Frame {
    ht: ZBox<ZendHashTable>,
    map: bool,
    key: String,
    pending: Pending,
}

/// A struct field or variant name, prepared once per value: its PHP key
/// (numeric names are integer keys, as `json_to_zval` makes them) with the
/// hash cached in the zend_string, shared by every array that uses it.
struct Field {
    name: &'static str,
    key: FieldKey,
}

enum FieldKey {
    Long(i64),
    Str(ZBox<ZendStr>),
}

/// Distinct names prepared per value; more fall back to plain keys.
const MAX_FIELDS: usize = 64;

/// Builds one PHP value from [`Builder`] calls.
#[derive(Default)]
pub struct ZvalBuilder {
    stack: Vec<Frame>,
    done: Option<Zval>,
    /// Key buffers of closed frames, reused so keys cost no allocation.
    spare: Vec<String>,
    fields: Vec<Field>,
}

fn err(e: ext_php_rs::error::Error) -> String {
    e.to_string()
}

fn field_key(name: &'static str) -> FieldKey {
    match ArrayKey::from(name) {
        ArrayKey::Long(i) => FieldKey::Long(i),
        _ => FieldKey::Str(ZendStr::new(name, false)),
    }
}

impl ZvalBuilder {
    /// The finished value (a half-built one after an error is an error).
    pub fn finish(mut self) -> Result<Zval, String> {
        match (self.stack.is_empty(), self.done.take()) {
            (true, Some(z)) => Ok(z),
            _ => Err("incomplete value".into()),
        }
    }

    fn put(&mut self, z: Zval) -> Result<(), String> {
        match self.stack.last_mut() {
            None if self.done.is_none() => {
                self.done = Some(z);
                Ok(())
            }
            None => Err("more than one top-level value".into()),
            Some(f) if f.map => match std::mem::replace(&mut f.pending, Pending::None) {
                Pending::None => Err("map value without a key".into()),
                // The `&str` insert turns numeric keys into integer keys, as
                // `json_to_zval` and PHP do.
                Pending::Text => f.ht.insert(f.key.as_str(), z).map_err(err),
                Pending::Field(i) => match &mut self.fields[i].key {
                    FieldKey::Long(n) => f.ht.insert(*n, z).map_err(err),
                    FieldKey::Str(name) => {
                        let mut z = std::mem::ManuallyDrop::new(z);
                        // SAFETY: both pointers are valid; zend_hash_update
                        // copies the zval into the array (which now owns it,
                        // hence ManuallyDrop) and takes its own reference to
                        // the non-interned key when it adds a bucket.
                        unsafe { zend_hash_update(&mut *f.ht, &mut **name, &mut *z) };
                        Ok(())
                    }
                },
            },
            Some(f) => f.ht.push(z).map_err(err),
        }
    }

    fn begin(&mut self, map: bool, len_hint: usize) {
        let key = self.spare.pop().unwrap_or_default();
        // The hint is already capped by the serializer.
        let size = u32::try_from(len_hint).unwrap_or(u32::MAX).max(8);
        self.stack.push(Frame {
            ht: ZendHashTable::with_capacity(size),
            map,
            key,
            pending: Pending::None,
        });
    }
}

impl Builder for ZvalBuilder {
    fn null(&mut self) -> Result<(), String> {
        self.put(Zval::null())
    }
    fn bool(&mut self, v: bool) -> Result<(), String> {
        let mut z = Zval::new();
        z.set_bool(v);
        self.put(z)
    }
    fn long(&mut self, v: i64) -> Result<(), String> {
        let mut z = Zval::new();
        z.set_long(v);
        self.put(z)
    }
    fn double(&mut self, v: f64) -> Result<(), String> {
        let mut z = Zval::new();
        z.set_double(v);
        self.put(z)
    }
    fn str(&mut self, v: &str) -> Result<(), String> {
        let mut z = Zval::new();
        z.set_string(v, false).map_err(err)?;
        self.put(z)
    }
    fn begin_list(&mut self, len_hint: usize) -> Result<(), String> {
        self.begin(false, len_hint);
        Ok(())
    }
    fn begin_map(&mut self, len_hint: usize) -> Result<(), String> {
        self.begin(true, len_hint);
        Ok(())
    }
    fn key(&mut self, k: &str) -> Result<(), String> {
        match self.stack.last_mut() {
            Some(f) if f.map => {
                f.key.clear();
                f.key.push_str(k);
                f.pending = Pending::Text;
                Ok(())
            }
            _ => Err("key outside a map".into()),
        }
    }
    fn field(&mut self, k: &'static str) -> Result<(), String> {
        let same = |f: &Field| f.name.as_ptr() == k.as_ptr() && f.name.len() == k.len();
        let i = match self.fields.iter().position(same) {
            Some(i) => i,
            None if self.fields.len() < MAX_FIELDS => {
                self.fields.push(Field {
                    name: k,
                    key: field_key(k),
                });
                self.fields.len() - 1
            }
            None => return self.key(k),
        };
        match self.stack.last_mut() {
            Some(f) if f.map => {
                f.pending = Pending::Field(i);
                Ok(())
            }
            _ => Err("key outside a map".into()),
        }
    }
    fn end(&mut self) -> Result<(), String> {
        let f = self.stack.pop().ok_or("end without begin")?;
        self.spare.push(f.key);
        let mut z = Zval::new();
        z.set_hashtable(f.ht);
        self.put(z)
    }
}

/// A [`ResultSink`] that writes the result straight into a PHP value.
#[derive(Default)]
pub struct ZvalSink(ZvalBuilder);

impl ZvalSink {
    /// The result (null if nothing was written).
    pub fn into_zval(self) -> Result<Zval, String> {
        if self.0.stack.is_empty() && self.0.done.is_none() {
            return Ok(Zval::null());
        }
        self.0.finish()
    }
}

impl ResultSink for ZvalSink {
    fn put(&mut self, value: &dyn erased_serde::Serialize) -> Result<(), String> {
        value
            .serialize(BuilderSerializer(&mut self.0))
            .map_err(|e| format!("result encoding failed: {e}"))
    }

    fn builder(&mut self) -> Option<&mut dyn Builder> {
        Some(&mut self.0)
    }
}
