//! Messenger handlers declared with `#[message_handler]`.

use crate::{Ctx, ServiceBackend};
use serde::Serialize;
use serde_json::Value;
use std::panic::{catch_unwind, AssertUnwindSafe};

pub type MessageHandlerFn = fn(Value, &Ctx<'_>) -> Result<Value, HandlerError>;

/// A handler for one PHP message class.
pub struct MessageHandler {
    /// Unique handler id (the Rust function name unless overridden).
    pub name: &'static str,
    /// FQCN of the PHP message class.
    pub message: &'static str,
    pub handler: MessageHandlerFn,
}

inventory::collect!(MessageHandler);

/// A handler failure; becomes an exception on the PHP side (so Messenger can retry).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HandlerError(pub String);

impl HandlerError {
    pub fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

impl std::fmt::Display for HandlerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for HandlerError {}

impl From<crate::ServiceError> for HandlerError {
    fn from(e: crate::ServiceError) -> Self {
        Self(e.to_string())
    }
}

impl From<String> for HandlerError {
    fn from(s: String) -> Self {
        Self(s)
    }
}

impl From<&str> for HandlerError {
    fn from(s: &str) -> Self {
        Self(s.to_string())
    }
}

/// What a message handler may return: `()`, any `Serialize` value wrapped in
/// `Ok`, or a `Result` whose error converts into `HandlerError`.
pub trait IntoHandlerResult {
    fn into_handler_result(self) -> Result<Value, HandlerError>;
}

impl IntoHandlerResult for () {
    fn into_handler_result(self) -> Result<Value, HandlerError> {
        Ok(Value::Null)
    }
}

impl<T: Serialize, E: Into<HandlerError>> IntoHandlerResult for Result<T, E> {
    fn into_handler_result(self) -> Result<Value, HandlerError> {
        let v = self.map_err(Into::into)?;
        serde_json::to_value(v).map_err(|e| HandlerError(format!("result encoding failed: {e}")))
    }
}

/// All handlers, sorted by name.
pub fn message_handlers() -> Vec<&'static MessageHandler> {
    let mut all: Vec<_> = inventory::iter::<MessageHandler>.into_iter().collect();
    all.sort_by_key(|h| h.name);
    all
}

/// Runs handler `name` on a normalized message. Panics become `HandlerError`s.
pub fn dispatch_message(
    name: &str,
    message: Value,
    backend: &dyn ServiceBackend,
) -> Result<Value, HandlerError> {
    let h = inventory::iter::<MessageHandler>
        .into_iter()
        .find(|h| h.name == name)
        .ok_or_else(|| HandlerError(format!("No Rust message handler named \"{name}\"")))?;
    let ctx = Ctx::new(backend);
    catch_unwind(AssertUnwindSafe(|| (h.handler)(message, &ctx))).unwrap_or_else(|p| {
        Err(HandlerError(format!(
            "Rust message handler \"{name}\" panicked: {}",
            crate::registry::panic_message(p.as_ref())
        )))
    })
}
