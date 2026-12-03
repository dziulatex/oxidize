//! Messages and the registry that maps PHP class names to Rust types.

use std::any::Any;
use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, OnceLock};

use serde::de::DeserializeOwned;
use serde::Serialize;

use crate::error::{MessengerError, Result};

/// A message: a serde struct mapped to a PHP class.
///
/// Implemented by `#[message(php = "App\\Message\\OrderPlaced")]`, which also registers the
/// type so that receivers can decode it from the `type` header. Field names must match the
/// PHP properties as Symfony's `ObjectNormalizer` writes them (use `#[serde(rename_all =
/// "camelCase")]` for camelCase PHP properties).
pub trait Message: Serialize + DeserializeOwned + Clone + Send + Sync + 'static {
    /// The PHP FQCN written in the `type` header.
    const PHP_CLASS: &'static str;
}

/// Object-safe view of a message inside an [`Envelope`](crate::Envelope).
pub trait AnyMessage: Send + Sync + 'static {
    fn php_class(&self) -> &str;
    /// The body, in the JSON flavour PHP's `json_encode` writes.
    fn to_json(&self) -> Result<String>;
    fn as_any(&self) -> &dyn Any;
    fn rust_type(&self) -> &'static str;
}

impl<M: Message> AnyMessage for M {
    fn php_class(&self) -> &str {
        M::PHP_CLASS
    }
    fn to_json(&self) -> Result<String> {
        crate::json::to_php_json(self).map_err(|e| MessengerError::Decoding(e.to_string()))
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
    fn rust_type(&self) -> &'static str {
        std::any::type_name::<M>()
    }
}

impl fmt::Debug for dyn AnyMessage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}({})", self.rust_type(), self.php_class())
    }
}

type DecodeFn = fn(&str) -> Result<Arc<dyn AnyMessage>>;

/// A message type submitted by `#[message]` (collected with `inventory`).
pub struct MessageType {
    pub php_class: &'static str,
    pub rust_type: &'static str,
    pub decode: DecodeFn,
}

inventory::collect!(MessageType);

/// Decodes `body` as `M` (used by `#[message]` and [`MessageRegistry::register`]).
pub fn decode_as<M: Message>(body: &str) -> Result<Arc<dyn AnyMessage>> {
    let m: M = serde_json::from_str(body)?;
    Ok(Arc::new(m))
}

/// PHP class → decoder. Built from every `#[message]` type in the binary, plus manual
/// registrations.
#[derive(Clone, Default)]
pub struct MessageRegistry {
    types: HashMap<String, (&'static str, DecodeFn)>,
}

impl MessageRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Every type declared with `#[message]` in the binary.
    ///
    /// # Panics
    /// If two Rust types claim the same PHP class.
    pub fn from_inventory() -> Self {
        let mut r = Self::new();
        for t in inventory::iter::<MessageType> {
            r.insert(t.php_class, t.rust_type, t.decode);
        }
        r
    }

    /// The process-wide registry built from the inventory.
    pub fn global() -> &'static MessageRegistry {
        static GLOBAL: OnceLock<MessageRegistry> = OnceLock::new();
        GLOBAL.get_or_init(Self::from_inventory)
    }

    /// Registers `M` by hand (types without `#[message]`).
    pub fn register<M: Message>(&mut self) -> &mut Self {
        self.insert(M::PHP_CLASS, std::any::type_name::<M>(), decode_as::<M>);
        self
    }

    fn insert(&mut self, php: &'static str, rust: &'static str, decode: DecodeFn) {
        if let Some((other, _)) = self.types.get(php) {
            if *other != rust {
                panic!("PHP class \"{php}\" is mapped to two Rust types: {other} and {rust}");
            }
        }
        self.types.insert(php.to_owned(), (rust, decode));
    }

    pub fn contains(&self, php_class: &str) -> bool {
        self.types.contains_key(php_class)
    }

    /// Decodes a body of the given PHP class.
    pub fn decode(&self, php_class: &str, body: &str) -> Result<Arc<dyn AnyMessage>> {
        let (_, decode) = self.types.get(php_class).ok_or_else(|| {
            MessengerError::Decoding(format!(
                "no Rust message type is mapped to PHP class \"{php_class}\" \
                 (declare one with #[message(php = \"{}\")])",
                php_class.replace('\\', "\\\\")
            ))
        })?;
        decode(body)
    }

    pub fn php_classes(&self) -> impl Iterator<Item = &str> {
        self.types.keys().map(String::as_str)
    }
}

impl fmt::Debug for MessageRegistry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_map()
            .entries(self.types.iter().map(|(k, (r, _))| (k, r)))
            .finish()
    }
}
