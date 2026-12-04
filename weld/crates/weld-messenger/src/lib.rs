//! # weld-messenger
//!
//! Symfony Messenger for Rust, **wire-compatible** with PHP: a Rust worker and a Symfony app
//! can share the same queues while an application moves from PHP to Rust one handler at a
//! time.
//!
//! ```ignore
//! use weld_messenger::prelude::*;
//!
//! #[message(php = "App\\Message\\OrderPlaced")]
//! #[derive(Clone, Serialize, Deserialize)]
//! #[serde(rename_all = "camelCase")]
//! pub struct OrderPlaced { pub order_id: String, pub amount_cents: i64 }
//!
//! #[as_message_handler(from_transport = "orders")]
//! async fn charge(msg: OrderPlaced) -> Result<(), HandlerError> {
//!     println!("charging {}", msg.order_id);
//!     Ok(())
//! }
//!
//! # async fn run() -> Result<(), MessengerError> {
//! let messenger = std::sync::Arc::new(
//!     Messenger::builder()
//!         .doctrine_connection("default", "sqlite:///var/app.db")
//!         .transport_dsn("orders", "doctrine://default?queue_name=orders")
//!         .transport_dsn("failed", "doctrine://default?queue_name=failed")
//!         .failure_transport("failed")
//!         .route_type::<OrderPlaced, _, _>(["orders"])
//!         .build()?,
//! );
//! messenger.dispatch(OrderPlaced { order_id: "o-1".into(), amount_cents: 4250 }, vec![]).await?;
//! Worker::new(messenger, ["orders"], WorkerOptions::default()).run_until_signal().await?;
//! # Ok(()) }
//! ```
//!
//! ## Wire format
//!
//! Exactly what `messenger.transport.symfony_serializer` writes with the `json` format
//! ([`serializer`]): body = the message normalized by `ObjectNormalizer`, headers = `type`
//! (the PHP FQCN), one `X-Message-Stamp-<FQCN>` per stamp class, and `Content-Type`.
//! **The PHP app must use that serializer** (`framework.messenger.serializer.default_serializer:
//! messenger.transport.symfony_serializer`): Symfony's default `PhpSerializer` stores PHP
//! `serialize()` output, which nothing but PHP can read.
//!
//! ## Transports
//!
//! `sync://`, `in-memory://`, `doctrine://` (the `messenger_messages` table, SQLite and
//! PostgreSQL, same locking as DBAL) and `redis://` (Symfony's stream + delayed sorted set).
//! See [`transport`].
//!
//! ## Weld
//!
//! [`weld`] explains how handlers that need services come from a Weld container.

extern crate self as weld_messenger;

pub mod bus;
pub mod envelope;
pub mod error;
pub mod handler;
pub mod json;
pub mod message;
pub mod middleware;
pub mod retry;
pub mod routing;
pub mod serializer;
pub mod stamp;
pub mod stamps;
pub mod transport;
pub mod weld;
pub mod worker;

pub use bus::{MessageBus, Messenger, MessengerBuilder, DEFAULT_BUS};
pub use envelope::Envelope;
pub use error::{HandlerError, HandlerFailure, MessengerError, RetryHint};
pub use handler::{
    HandlerDescriptor, HandlerProvider, HandlersLocator, IntoHandlerResult, HANDLER_TAG,
};
pub use message::{AnyMessage, Message, MessageRegistry};
pub use middleware::{Middleware, Stack};
pub use retry::{MultiplierRetryStrategy, RetryStrategy};
pub use routing::Routing;
pub use serializer::{EncodedEnvelope, Serializer, SymfonySerializer};
pub use stamp::{AnyStamp, RawStamp, Stamp, StampBox, Stamps};
pub use stamps::*;
pub use transport::{InMemoryTransport, Receiver, Sender, SyncTransport, Transport};
pub use weld_messenger_macros::{as_message_handler, message};
pub use worker::{StopHandle, Worker, WorkerOptions, WorkerStats};

/// Everything a typical application needs.
pub mod prelude {
    pub use crate::{
        as_message_handler, message, DelayStamp, Envelope, HandlerError, Message, MessageBus,
        Messenger, MessengerError, MultiplierRetryStrategy, TransportNamesStamp, Worker,
        WorkerOptions,
    };
    pub use serde::{Deserialize, Serialize};
}

/// Used by the macros; not public API.
#[doc(hidden)]
pub mod __private {
    pub use crate::handler::{erase, BoxFuture, HandlerRegistration};
    pub use crate::message::{decode_as, MessageType};
    pub use inventory;
    pub use serde_json;
}
