//! Handlers and how they are found (Symfony's `HandlersLocator` and `#[AsMessageHandler]`).
//!
//! Two sources, merged by [`HandlersLocator`]:
//! - free functions marked `#[as_message_handler]`: no dependencies, registered at link time
//!   through `inventory` ([`HandlerRegistration`]);
//! - services marked `#[as_message_handler]` on an `impl` block: they implement
//!   [`HandlerProvider`] and come from the Weld container (tag `messenger.message_handler`),
//!   so they get their dependencies injected.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use serde::Serialize;
use serde_json::Value;

use crate::envelope::Envelope;
use crate::error::HandlerError;
use crate::message::Message;

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// The tag Weld services carry to be collected as handlers.
pub const HANDLER_TAG: &str = "messenger.message_handler";

/// A type-erased handler call. The envelope's message is guaranteed to be of the handled type.
pub trait ErasedHandler: Send + Sync {
    fn call<'a>(&'a self, envelope: &'a Envelope) -> BoxFuture<'a, Result<Value, HandlerError>>;
}

impl<F> ErasedHandler for F
where
    F: for<'a> Fn(&'a Envelope) -> BoxFuture<'a, Result<Value, HandlerError>> + Send + Sync,
{
    fn call<'a>(&'a self, envelope: &'a Envelope) -> BoxFuture<'a, Result<Value, HandlerError>> {
        self(envelope)
    }
}

/// One handler: what it handles and where (Symfony's `HandlerDescriptor` + tag options).
#[derive(Clone)]
pub struct HandlerDescriptor {
    /// `module::function` or `Type::method`; recorded in `HandledStamp`s.
    pub name: String,
    /// PHP class of the handled message.
    pub handles: &'static str,
    /// Only for messages received from this transport (`fromTransport`).
    pub from_transport: Option<String>,
    /// Only on this bus (`bus`).
    pub bus: Option<String>,
    /// Higher runs first (`priority`).
    pub priority: i32,
    pub handler: Arc<dyn ErasedHandler>,
}

impl std::fmt::Debug for HandlerDescriptor {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HandlerDescriptor")
            .field("name", &self.name)
            .field("handles", &self.handles)
            .field("from_transport", &self.from_transport)
            .field("bus", &self.bus)
            .field("priority", &self.priority)
            .finish()
    }
}

impl HandlerDescriptor {
    /// A handler from an async closure taking the message.
    pub fn new<M, F, Fut, R>(name: impl Into<String>, f: F) -> Self
    where
        M: Message,
        F: Fn(M) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = R> + Send + 'static,
        R: IntoHandlerResult,
    {
        let f = Arc::new(f);
        HandlerDescriptor {
            name: name.into(),
            handles: M::PHP_CLASS,
            from_transport: None,
            bus: None,
            priority: 0,
            handler: erase(move |env| {
                let f = Arc::clone(&f);
                let msg = env.message_as::<M>().cloned();
                Box::pin(async move {
                    let msg = msg.ok_or_else(|| {
                        HandlerError::new("handler received another message type")
                    })?;
                    f(msg).await.into_handler_result()
                })
            }),
        }
    }

    /// A handler from an already type-erased call (used by `#[as_message_handler]`).
    pub fn erased(
        name: impl Into<String>,
        handles: &'static str,
        handler: Arc<dyn ErasedHandler>,
    ) -> Self {
        HandlerDescriptor {
            name: name.into(),
            handles,
            from_transport: None,
            bus: None,
            priority: 0,
            handler,
        }
    }

    pub fn from_transport(mut self, t: impl Into<String>) -> Self {
        self.from_transport = Some(t.into());
        self
    }

    pub fn bus(mut self, b: impl Into<String>) -> Self {
        self.bus = Some(b.into());
        self
    }

    pub fn priority(mut self, p: i32) -> Self {
        self.priority = p;
        self
    }
}

/// What a handler may return: `()`, or `Result<T, E>` with a serializable `T` (stored in the
/// `HandledStamp` for synchronous callers) and an error convertible to [`HandlerError`].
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
        serde_json::to_value(v).map_err(|e| HandlerError::new(format!("handler result: {e}")))
    }
}

/// Erases a handler closure; the bound gives the closure its higher-ranked signature.
pub fn erase<F>(f: F) -> Arc<dyn ErasedHandler>
where
    F: for<'a> Fn(&'a Envelope) -> BoxFuture<'a, Result<Value, HandlerError>>
        + Send
        + Sync
        + 'static,
{
    Arc::new(f)
}

/// A service exposing handlers (generated by `#[as_message_handler]` on an `impl` block).
pub trait HandlerProvider: Send + Sync + 'static {
    fn message_handlers(self: Arc<Self>) -> Vec<HandlerDescriptor>;
}

/// A free-function handler submitted by `#[as_message_handler]`.
pub struct HandlerRegistration {
    pub build: fn() -> HandlerDescriptor,
}

inventory::collect!(HandlerRegistration);

/// Finds handlers for an envelope (Symfony's `HandlersLocator`).
#[derive(Clone, Default, Debug)]
pub struct HandlersLocator {
    handlers: Vec<HandlerDescriptor>,
}

impl HandlersLocator {
    pub fn new() -> Self {
        Self::default()
    }

    /// Every free function marked `#[as_message_handler]` in the binary.
    pub fn from_inventory() -> Self {
        let mut l = Self::new();
        for r in inventory::iter::<HandlerRegistration> {
            l.add((r.build)());
        }
        l
    }

    /// Adds the handlers of services (e.g. Weld's `messenger.message_handler` iterator).
    pub fn with_providers(
        mut self,
        providers: impl IntoIterator<Item = Arc<dyn HandlerProvider>>,
    ) -> Self {
        for p in providers {
            for d in p.message_handlers() {
                self.add(d);
            }
        }
        self
    }

    pub fn add(&mut self, d: HandlerDescriptor) -> &mut Self {
        self.handlers.push(d);
        // stable: equal priorities keep registration order
        self.handlers.sort_by_key(|d| std::cmp::Reverse(d.priority));
        self
    }

    pub fn with(mut self, d: HandlerDescriptor) -> Self {
        self.add(d);
        self
    }

    /// Handlers for this envelope on `bus`, honouring `from_transport` against the
    /// `ReceivedStamp`, by descending priority.
    pub fn handlers_for<'a>(
        &'a self,
        envelope: &'a Envelope,
        bus: &'a str,
    ) -> impl Iterator<Item = &'a HandlerDescriptor> + 'a {
        let class = envelope.message().php_class().to_owned();
        let received = envelope
            .last::<crate::stamps::ReceivedStamp>()
            .map(|s| s.transport_name.clone());
        self.handlers.iter().filter(move |d| {
            d.handles == class
                && d.bus.as_deref().is_none_or(|b| b == bus)
                && match &d.from_transport {
                    None => true,
                    Some(t) => received.as_deref() == Some(t.as_str()),
                }
        })
    }

    pub fn all(&self) -> &[HandlerDescriptor] {
        &self.handlers
    }
}
