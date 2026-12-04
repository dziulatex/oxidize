//! Stamps: typed metadata on an envelope, keyed by their PHP class name.
//!
//! On the wire every stamp class becomes one header,
//! `X-Message-Stamp-<FQCN>: [<stamp>, <stamp>, ...]`, in the order classes were first added
//! (Symfony's `Envelope::all()`). Stamps Rust does not know are kept as [`RawStamp`] and
//! written back unchanged, so a Rust worker never drops PHP metadata when it retries or
//! moves a message to the failure transport.

use std::any::Any;
use std::fmt;
use std::sync::Arc;

use crate::error::Result;
use serde::de::DeserializeOwned;
use serde::Serialize;

/// A stamp type. `CLASS` must be the PHP FQCN: PHP refuses headers naming unknown classes.
pub trait Stamp: Serialize + DeserializeOwned + Clone + fmt::Debug + Send + Sync + 'static {
    const CLASS: &'static str;
    /// `false` for `NonSendableStampInterface` stamps: they are dropped when encoding.
    const SENDABLE: bool = true;
}

/// Object-safe view of a stamp.
pub trait AnyStamp: fmt::Debug + Send + Sync + 'static {
    fn class(&self) -> &str;
    fn sendable(&self) -> bool;
    /// The normalized stamp, as PHP-style JSON.
    fn to_json(&self) -> Result<String>;
    fn as_any(&self) -> &dyn Any;
}

impl<S: Stamp> AnyStamp for S {
    fn class(&self) -> &str {
        S::CLASS
    }
    fn sendable(&self) -> bool {
        S::SENDABLE
    }
    fn to_json(&self) -> Result<String> {
        Ok(crate::json::to_php_json(self)?)
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// A stamp of a class this crate has no Rust type for, kept as the exact JSON text PHP wrote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawStamp {
    pub class: String,
    pub json: String,
}

impl AnyStamp for RawStamp {
    fn class(&self) -> &str {
        &self.class
    }
    fn sendable(&self) -> bool {
        !crate::stamps::is_non_sendable(&self.class)
    }
    fn to_json(&self) -> Result<String> {
        Ok(self.json.clone())
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// A shared, type-erased stamp (cheap to clone).
#[derive(Clone, Debug)]
pub struct StampBox(pub Arc<dyn AnyStamp>);

impl<S: Stamp> From<S> for StampBox {
    fn from(s: S) -> Self {
        StampBox(Arc::new(s))
    }
}

impl From<RawStamp> for StampBox {
    fn from(s: RawStamp) -> Self {
        StampBox(Arc::new(s))
    }
}

/// Stamps grouped by class, in first-insertion order of the classes.
#[derive(Clone, Debug, Default)]
pub struct Stamps {
    groups: Vec<(String, Vec<StampBox>)>,
}

impl Stamps {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&mut self, stamp: StampBox) {
        let class = stamp.0.class().to_owned();
        match self.groups.iter_mut().find(|(c, _)| *c == class) {
            Some((_, v)) => v.push(stamp),
            None => self.groups.push((class, vec![stamp])),
        }
    }

    /// The last stamp of type `S`.
    pub fn last<S: Stamp>(&self) -> Option<&S> {
        self.group(S::CLASS)?
            .iter()
            .rev()
            .find_map(|s| s.0.as_any().downcast_ref::<S>())
    }

    /// Every stamp of type `S`, oldest first.
    pub fn all<S: Stamp>(&self) -> Vec<&S> {
        self.group(S::CLASS)
            .map(|v| {
                v.iter()
                    .filter_map(|s| s.0.as_any().downcast_ref::<S>())
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Every stamp of a class, typed or raw.
    pub fn group(&self, class: &str) -> Option<&[StampBox]> {
        self.groups
            .iter()
            .find(|(c, _)| c == class)
            .map(|(_, v)| v.as_slice())
    }

    pub fn remove_class(&mut self, class: &str) {
        self.groups.retain(|(c, _)| c != class);
    }

    pub fn retain(&mut self, mut keep: impl FnMut(&StampBox) -> bool) {
        for (_, v) in &mut self.groups {
            v.retain(&mut keep);
        }
        self.groups.retain(|(_, v)| !v.is_empty());
    }

    /// `(class, stamps)` in header order.
    pub fn groups(&self) -> impl Iterator<Item = (&str, &[StampBox])> {
        self.groups.iter().map(|(c, v)| (c.as_str(), v.as_slice()))
    }

    pub fn len(&self) -> usize {
        self.groups.iter().map(|(_, v)| v.len()).sum()
    }

    pub fn is_empty(&self) -> bool {
        self.groups.is_empty()
    }
}
