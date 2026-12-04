//! Values crossing a language boundary without `erased-serde`.
//!
//! The generated wrappers of `#[rust_service]` / `#[rust_fn]` know the Rust
//! types; the host (the PHP extension) knows its value representation. With
//! `erased-serde` every nested value pays several virtual calls and moves of
//! type-erased results. Here the serde (de)serializer is concrete (so serde
//! code is monomorphized in the wrapper) and only the host's primitive
//! operations are virtual: one call per value read ([`Node`]) or written
//! ([`Builder`]).
//!
//! Mapping (the one PHP arrays need, equal to going through `serde_json`):
//! null -> unit/None, list -> seq, other arrays -> map with string keys,
//! integers that fit `i64` -> long, larger -> float, non-finite floats -> null,
//! bytes -> list of integers, enums tagged externally.

mod de;
mod ser;

pub use de::{NodeDeserializer, MAX_DEPTH};
pub use ser::BuilderSerializer;

/// What a [`Node`] holds. References are already resolved by the host.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Scalar<'a> {
    Null,
    Bool(bool),
    Long(i64),
    Double(f64),
    /// A UTF-8 string.
    Str(&'a str),
    /// A string that is not valid UTF-8.
    Bytes(&'a [u8]),
    /// An array: a list or a map, see [`Node::is_list`].
    Array,
    /// Something with no data mapping (objects, resources); the text names it.
    Unsupported(&'static str),
}

/// An array key as the host stores it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum KeyRef<'a> {
    Long(i64),
    Str(&'a str),
    /// A key that is not valid UTF-8 (decoded lossily).
    Bytes(&'a [u8]),
}

/// A read-only value in the host's memory, borrowed for `'a`.
pub trait Node<'a> {
    fn get(&'a self) -> Scalar<'a>;
    /// For arrays: whether the keys are exactly 0..n-1 in order.
    fn is_list(&'a self) -> bool;
    /// For arrays: the next element at or after slot `*pos`, advancing `*pos`
    /// past it; `None` at the end (or for non-arrays).
    fn next(&'a self, pos: &mut u32) -> Option<(KeyRef<'a>, &'a dyn Node<'a>)>;
}

/// Receives a value depth-first. Containers are opened with `begin_*` and
/// closed with `end`; in a map each value is preceded by its `key`.
pub trait Builder {
    fn null(&mut self) -> Result<(), String>;
    fn bool(&mut self, v: bool) -> Result<(), String>;
    fn long(&mut self, v: i64) -> Result<(), String>;
    /// Always finite.
    fn double(&mut self, v: f64) -> Result<(), String>;
    fn str(&mut self, v: &str) -> Result<(), String>;
    fn begin_list(&mut self, len_hint: usize) -> Result<(), String>;
    fn begin_map(&mut self, len_hint: usize) -> Result<(), String>;
    fn key(&mut self, k: &str) -> Result<(), String>;
    /// A key that lives for the whole program (struct field and variant
    /// names), which the host may prepare once and reuse.
    fn field(&mut self, k: &'static str) -> Result<(), String> {
        self.key(k)
    }
    fn end(&mut self) -> Result<(), String>;
}

/// Error of [`NodeDeserializer`] and [`BuilderSerializer`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error(pub String);

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Error {}

impl serde::de::Error for Error {
    fn custom<T: std::fmt::Display>(msg: T) -> Self {
        Error(msg.to_string())
    }
}

impl serde::ser::Error for Error {
    fn custom<T: std::fmt::Display>(msg: T) -> Self {
        Error(msg.to_string())
    }
}

#[cfg(test)]
mod tests;
