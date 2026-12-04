//! The middleware chain and Symfony's default middleware.

use std::collections::HashSet;
use std::sync::Arc;

use async_trait::async_trait;

use crate::envelope::Envelope;
use crate::error::{HandlerFailure, MessengerError, Result};
use crate::handler::HandlersLocator;
use crate::routing::Routing;
use crate::stamps::{BusNameStamp, HandledStamp, ReceivedStamp, SentStamp};
use crate::transport::SharedTransport;

/// A middleware (Symfony's `MiddlewareInterface`). Call `stack.next(envelope)` to continue.
#[async_trait]
pub trait Middleware: Send + Sync {
    async fn handle(&self, envelope: Envelope, stack: Stack<'_>) -> Result<Envelope>;
}

/// The rest of the chain.
#[derive(Clone, Copy)]
pub struct Stack<'a> {
    rest: &'a [Arc<dyn Middleware>],
}

impl<'a> Stack<'a> {
    pub fn new(middleware: &'a [Arc<dyn Middleware>]) -> Self {
        Stack { rest: middleware }
    }

    /// Runs the next middleware (or returns the envelope at the end of the chain).
    pub async fn next(self, envelope: Envelope) -> Result<Envelope> {
        match self.rest.split_first() {
            Some((m, rest)) => m.handle(envelope, Stack { rest }).await,
            None => Ok(envelope),
        }
    }
}

/// Adds a `BusNameStamp` so that workers dispatch received messages on the same bus.
pub struct AddBusNameStampMiddleware {
    pub bus_name: String,
}

#[async_trait]
impl Middleware for AddBusNameStampMiddleware {
    async fn handle(&self, envelope: Envelope, stack: Stack<'_>) -> Result<Envelope> {
        let envelope = if envelope.last::<BusNameStamp>().is_none() {
            envelope.with(BusNameStamp {
                bus_name: self.bus_name.clone(),
            })
        } else {
            envelope
        };
        stack.next(envelope).await
    }
}

/// Named transports.
pub type Transports = std::collections::HashMap<String, SharedTransport>;

/// Sends routed messages to their transports instead of handling them
/// (Symfony's `SendMessageMiddleware`). Received messages are never sent back.
pub struct SendMessageMiddleware {
    pub routing: Arc<Routing>,
    pub transports: Arc<Transports>,
}

#[async_trait]
impl Middleware for SendMessageMiddleware {
    async fn handle(&self, mut envelope: Envelope, stack: Stack<'_>) -> Result<Envelope> {
        if envelope.last::<ReceivedStamp>().is_some() {
            return stack.next(envelope).await;
        }
        let names = self.routing.transports_for(&envelope);
        if names.is_empty() {
            return stack.next(envelope).await;
        }
        let mut sync_alias = None;
        for name in names {
            let transport = self.transports.get(&name).ok_or_else(|| {
                MessengerError::config(format!(
                    "Invalid senders configuration: transport \"{name}\" does not exist."
                ))
            })?;
            let stamped = envelope.with(SentStamp {
                sender_class: transport_class(&**transport).into(),
                sender_alias: Some(name.clone()),
            });
            if transport.is_sync() {
                envelope = stamped;
                sync_alias.get_or_insert(name);
            } else {
                tracing::debug!(transport = %name, class = stamped.message().php_class(), "sending message");
                envelope = transport.send(stamped).await?;
            }
        }
        match sync_alias {
            // Symfony's SyncTransport dispatches again with a ReceivedStamp
            Some(alias) => {
                stack
                    .next(envelope.with(ReceivedStamp {
                        transport_name: alias,
                    }))
                    .await
            }
            None => Ok(envelope),
        }
    }
}

fn transport_class(t: &dyn crate::transport::Transport) -> &'static str {
    if t.is_sync() {
        "Symfony\\Component\\Messenger\\Transport\\Sync\\SyncTransport"
    } else {
        "weld_messenger::Transport"
    }
}

/// Calls the handlers (Symfony's `HandleMessageMiddleware`). Handlers already recorded in a
/// `HandledStamp` (a retry after a partial failure) are skipped.
pub struct HandleMessageMiddleware {
    pub handlers: Arc<HandlersLocator>,
    pub bus_name: String,
    pub allow_no_handlers: bool,
}

#[async_trait]
impl Middleware for HandleMessageMiddleware {
    async fn handle(&self, mut envelope: Envelope, stack: Stack<'_>) -> Result<Envelope> {
        let done: HashSet<String> = envelope
            .all::<HandledStamp>()
            .into_iter()
            .map(|s| s.handler_name.clone())
            .collect();
        let handlers: Vec<_> = self
            .handlers
            .handlers_for(&envelope, &self.bus_name)
            .cloned()
            .collect();
        let mut already_handled = false;
        let mut called = false;
        let mut failures = Vec::new();
        for d in handlers {
            if done.contains(&d.name) {
                already_handled = true;
                continue;
            }
            called = true;
            match d.handler.call(&envelope).await {
                Ok(result) => {
                    envelope = envelope.with(HandledStamp {
                        result,
                        handler_name: d.name.clone(),
                    })
                }
                Err(error) => failures.push(HandlerFailure {
                    handler: d.name.clone(),
                    error,
                }),
            }
        }
        if !failures.is_empty() {
            return Err(MessengerError::HandlerFailed {
                envelope: Box::new(envelope),
                failures,
            });
        }
        if !called && !already_handled && !self.allow_no_handlers {
            return Err(MessengerError::NoHandler {
                class: envelope.message().php_class().to_owned(),
            });
        }
        stack.next(envelope).await
    }
}
