//! Transports (Symfony's `TransportInterface`): send, get, ack, reject.
//!
//! | DSN | Transport |
//! |---|---|
//! | `sync://` | handled immediately on the dispatching bus |
//! | `in-memory://` | [`InMemoryTransport`], for tests |
//! | `doctrine://<connection>?queue_name=..` | [`doctrine::DoctrineTransport`] (feature `doctrine`) |
//! | `redis://host:port/stream/group/consumer` | [`redis::RedisTransport`] (feature `redis`) |

pub mod dsn;
pub mod dsn_factory;
mod in_memory;

#[cfg(feature = "doctrine")]
pub mod doctrine;
#[cfg(feature = "redis")]
pub mod php_serialize;
#[cfg(feature = "redis")]
pub mod redis;

use std::sync::Arc;

use async_trait::async_trait;

use crate::envelope::Envelope;
use crate::error::Result;

pub use in_memory::InMemoryTransport;

/// Something that can send envelopes.
#[async_trait]
pub trait Sender: Send + Sync {
    /// Sends the envelope; returns it with transport stamps (e.g. `TransportMessageIdStamp`).
    async fn send(&self, envelope: Envelope) -> Result<Envelope>;
}

/// Something envelopes can be received from.
#[async_trait]
pub trait Receiver: Send + Sync {
    /// Zero or more envelopes ready now (non-blocking or briefly blocking).
    async fn get(&self) -> Result<Vec<Envelope>>;
    /// The envelope was handled: remove it.
    async fn ack(&self, envelope: &Envelope) -> Result<()>;
    /// The envelope failed for good (a retry is a new message): remove it.
    async fn reject(&self, envelope: &Envelope) -> Result<()>;
    /// Messages waiting, if the transport can tell (`MessageCountAwareInterface`).
    async fn message_count(&self) -> Result<Option<u64>> {
        Ok(None)
    }
}

/// A sender and a receiver.
#[async_trait]
pub trait Transport: Sender + Receiver {
    /// Creates tables, streams, consumer groups (`messenger:setup-transports`).
    async fn setup(&self) -> Result<()> {
        Ok(())
    }
    /// `sync://`: messages are handled on the bus instead of being stored.
    fn is_sync(&self) -> bool {
        false
    }
}

/// `sync://`: the send middleware hands such messages straight to the handlers.
#[derive(Debug, Default, Clone, Copy)]
pub struct SyncTransport;

#[async_trait]
impl Sender for SyncTransport {
    async fn send(&self, envelope: Envelope) -> Result<Envelope> {
        Ok(envelope)
    }
}

#[async_trait]
impl Receiver for SyncTransport {
    async fn get(&self) -> Result<Vec<Envelope>> {
        Err(crate::MessengerError::config(
            "You cannot receive messages from the Messenger SyncTransport.",
        ))
    }
    async fn ack(&self, _: &Envelope) -> Result<()> {
        Err(crate::MessengerError::config(
            "You cannot call ack() on the Messenger SyncTransport.",
        ))
    }
    async fn reject(&self, _: &Envelope) -> Result<()> {
        Err(crate::MessengerError::config(
            "You cannot call reject() on the Messenger SyncTransport.",
        ))
    }
}

#[async_trait]
impl Transport for SyncTransport {
    fn is_sync(&self) -> bool {
        true
    }
}

pub type SharedTransport = Arc<dyn Transport>;
