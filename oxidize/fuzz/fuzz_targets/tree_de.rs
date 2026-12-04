//! `oxidize::tree::NodeDeserializer`, which turns host values (PHP zvals in
//! the extension, `zval_de.rs`) into Rust types, over arbitrary host trees:
//! every scalar kind, list and map arrays with integer, string and
//! non-UTF-8 keys, duplicate keys, objects/resources, and arrays that
//! contain themselves (a PHP array holding a reference to itself) or nest
//! deeply.
//!
//! Oracles: no panic, no stack overflow (nesting is bounded); into
//! `serde_json::Value` the result equals an independent reference
//! conversion with the documented mapping, and fails exactly when the
//! reference does.
#![no_main]

use arbitrary::Arbitrary;
use libfuzzer_sys::fuzz_target;
use oxidize::tree::{KeyRef, Node, NodeDeserializer, Scalar, MAX_DEPTH};
use serde::Deserialize;
use serde_json::{Map, Number, Value};
use std::collections::{BTreeMap, HashMap};

#[derive(Arbitrary, Debug, Clone)]
enum KeyIn {
    Long(i64),
    Str(String),
    Bytes(Vec<u8>),
}

#[derive(Arbitrary, Debug, Clone)]
enum Kind {
    Null,
    Bool(bool),
    Long(i64),
    Double(f64),
    Str(String),
    Bytes(Vec<u8>),
    /// Children by index into the arena (any node, so cycles happen).
    Array(Vec<(KeyIn, u8)>),
    Object,
}

/// One node of the arena; `all` points at the arena (never resized).
struct TNode {
    kind: Kind,
    all: *const TNode,
    len: usize,
}

impl TNode {
    fn child(&self, i: u8) -> &TNode {
        // SAFETY: `all` is the arena of `len` nodes, alive while any node is borrowed.
        unsafe { &*self.all.add(i as usize % self.len) }
    }
}

impl<'a> Node<'a> for TNode {
    fn get(&'a self) -> Scalar<'a> {
        match &self.kind {
            Kind::Null => Scalar::Null,
            Kind::Bool(b) => Scalar::Bool(*b),
            Kind::Long(i) => Scalar::Long(*i),
            Kind::Double(d) => Scalar::Double(*d),
            Kind::Str(s) => Scalar::Str(s),
            Kind::Bytes(b) => match std::str::from_utf8(b) {
                Ok(s) => Scalar::Str(s),
                Err(_) => Scalar::Bytes(b),
            },
            Kind::Array(_) => Scalar::Array,
            Kind::Object => Scalar::Unsupported("object"),
        }
    }
    fn is_list(&'a self) -> bool {
        match &self.kind {
            Kind::Array(e) => e
                .iter()
                .enumerate()
                .all(|(i, (k, _))| matches!(k, KeyIn::Long(n) if *n == i as i64)),
            _ => false,
        }
    }
    fn next(&'a self, pos: &mut u32) -> Option<(KeyRef<'a>, &'a dyn Node<'a>)> {
        let Kind::Array(entries) = &self.kind else {
            return None;
        };
        let (k, c) = entries.get(*pos as usize)?;
        *pos += 1;
        let key = match k {
            KeyIn::Long(i) => KeyRef::Long(*i),
            KeyIn::Str(s) => KeyRef::Str(s),
            KeyIn::Bytes(b) => match std::str::from_utf8(b) {
                Ok(s) => KeyRef::Str(s),
                Err(_) => KeyRef::Bytes(b),
            },
        };
        Some((key, self.child(*c) as &dyn Node<'a>))
    }
}

/// The documented mapping, written independently; `Err` where the
/// deserializer must fail (objects, bytes into JSON, nesting too deep).
fn reference(n: &TNode, depth: usize) -> Result<Value, ()> {
    Ok(match &n.kind {
        Kind::Null => Value::Null,
        Kind::Bool(b) => Value::Bool(*b),
        Kind::Long(i) => Value::from(*i),
        Kind::Double(d) => Number::from_f64(*d).map_or(Value::Null, Value::Number),
        Kind::Str(s) => Value::String(s.clone()),
        Kind::Bytes(b) => match std::str::from_utf8(b) {
            Ok(s) => Value::String(s.to_string()),
            Err(_) => return Err(()),
        },
        Kind::Object => return Err(()),
        Kind::Array(entries) => {
            if depth >= MAX_DEPTH {
                return Err(());
            }
            if n.is_list() {
                let mut out = Vec::new();
                for (_, c) in entries {
                    out.push(reference(n.child(*c), depth + 1)?);
                }
                Value::Array(out)
            } else {
                let mut out = Map::new();
                for (k, c) in entries {
                    let k = match k {
                        KeyIn::Long(i) => i.to_string(),
                        KeyIn::Str(s) => s.clone(),
                        KeyIn::Bytes(b) => String::from_utf8_lossy(b).into_owned(),
                    };
                    let v = reference(n.child(*c), depth + 1)?;
                    out.insert(k, v);
                }
                Value::Object(out)
            }
        }
    })
}

#[allow(dead_code)]
#[derive(Deserialize, Debug)]
enum Choice {
    A,
    B(i64),
    C { x: Option<String> },
}

#[allow(dead_code)]
#[derive(Deserialize, Debug)]
struct Typed {
    id: i64,
    name: Option<String>,
    tags: Vec<String>,
    bytes: Vec<u8>,
    by_id: HashMap<i64, String>,
    nested: Option<Box<Typed>>,
    choice: Option<Choice>,
    pair: Option<(u8, f32)>,
}

#[derive(Arbitrary, Debug)]
struct Input {
    nodes: Vec<Kind>,
}

fuzz_target!(|input: Input| {
    if input.nodes.is_empty() {
        return;
    }
    let mut arena: Vec<TNode> = input
        .nodes
        .into_iter()
        .take(64)
        .map(|kind| TNode {
            kind,
            all: std::ptr::null(),
            len: 0,
        })
        .collect();
    let (all, len) = (arena.as_ptr(), arena.len());
    for n in &mut arena {
        n.all = all;
        n.len = len;
    }
    let root = &arena[0];

    let got = Value::deserialize(NodeDeserializer::new(root));
    match reference(root, 0) {
        Ok(expected) => assert_eq!(got.as_ref().ok(), Some(&expected)),
        Err(()) => assert!(got.is_err(), "{got:?}"),
    }
    let _ = Typed::deserialize(NodeDeserializer::new(root));
    let _ = Vec::<Typed>::deserialize(NodeDeserializer::new(root));
    let _ = BTreeMap::<String, Choice>::deserialize(NodeDeserializer::new(root));
    let _ = <(i32, String, Vec<u8>)>::deserialize(NodeDeserializer::new(root));
    let _ = serde::de::IgnoredAny::deserialize(NodeDeserializer::new(root));
});
