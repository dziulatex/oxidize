//! PHP values read directly by serde: no intermediate `serde_json::Value`
//! tree, no type-erased dispatch per value. Strings (values and array keys)
//! are borrowed from PHP when the target type allows it.
//!
//! A zval is a [`Node`] of `oxidize::tree`, whose `NodeDeserializer` does the
//! mapping: null -> unit/None, bool, int -> i64, float -> f64, string -> str
//! (bytes when not UTF-8), list arrays (keys 0..n-1) -> seq, other arrays ->
//! map with string keys (integer keys as decimal text, non-UTF-8 keys decoded
//! lossily). An empty `[]` is both an empty seq and an empty map, whichever
//! the target asks for. Objects are rejected (the PHP side normalizes them).

use crate::zval_ht::{self, Key};
use ext_php_rs::types::Zval;
use oxidize::tree::{KeyRef, Node, NodeDeserializer, Scalar};

pub type DeError = oxidize::tree::Error;

/// A zval seen as a tree node (references resolved on access).
#[repr(transparent)]
pub struct ZNode(Zval);

impl ZNode {
    pub fn new(z: &Zval) -> &ZNode {
        // SAFETY: `ZNode` is a transparent wrapper of `Zval`.
        unsafe { &*(z as *const Zval as *const ZNode) }
    }
}

/// A serde deserializer over `z`.
pub fn deserializer(z: &Zval) -> NodeDeserializer<'_> {
    NodeDeserializer::new(ZNode::new(z))
}

impl<'a> Node<'a> for ZNode {
    fn get(&'a self) -> Scalar<'a> {
        let z = self.0.dereference();
        if z.is_null() {
            Scalar::Null
        } else if let Some(b) = z.bool() {
            Scalar::Bool(b)
        } else if let Some(i) = z.long() {
            Scalar::Long(i)
        } else if let Some(d) = z.double() {
            Scalar::Double(d)
        } else if let Some(s) = z.zend_str() {
            match std::str::from_utf8(s.as_bytes()) {
                Ok(t) => Scalar::Str(t),
                Err(_) => Scalar::Bytes(s.as_bytes()),
            }
        } else if z.is_array() {
            Scalar::Array
        } else {
            Scalar::Unsupported("object or resource")
        }
    }

    fn is_list(&'a self) -> bool {
        self.0.dereference().array().is_some_and(zval_ht::is_list)
    }

    fn next(&'a self, pos: &mut u32) -> Option<(KeyRef<'a>, &'a dyn Node<'a>)> {
        let (k, v) = zval_ht::entry_at(self.0.dereference().array()?, pos)?;
        let key = match k {
            Key::Long(i) => KeyRef::Long(i),
            Key::Str(s) => match std::str::from_utf8(s.as_bytes()) {
                Ok(t) => KeyRef::Str(t),
                Err(_) => KeyRef::Bytes(s.as_bytes()),
            },
        };
        Some((key, ZNode::new(v)))
    }
}

/// Arguments of a call from PHP, decoded straight from the zvals.
pub struct PhpArgs<'a>(pub Vec<&'a Zval>);

impl<'z> PhpArgs<'z> {
    pub fn from_array(args: &'z Zval) -> Result<Self, String> {
        match args.dereference().array() {
            Some(ht) => Ok(PhpArgs(zval_ht::values(ht).collect())),
            None => Err("Arguments must be a list".into()),
        }
    }
}

impl oxidize::services::ArgSource for PhpArgs<'_> {
    fn len(&self) -> usize {
        self.0.len()
    }
    fn deserializer<'a>(
        &'a mut self,
        i: usize,
    ) -> Option<Box<dyn erased_serde::Deserializer<'a> + 'a>> {
        let z: &'a Zval = self.0.get(i)?;
        Some(Box::new(<dyn erased_serde::Deserializer>::erase(
            deserializer(z),
        )))
    }
    fn node<'a>(&'a self, i: usize) -> Option<&'a dyn Node<'a>> {
        let z: &'a Zval = self.0.get(i)?;
        Some(ZNode::new(z))
    }
}
