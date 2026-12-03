//! The envelope: a message plus its stamps (Symfony's `Envelope`).

use std::sync::Arc;

use crate::message::{AnyMessage, Message};
use crate::stamp::{Stamp, StampBox, Stamps};

/// A message wrapped with stamps. Cheap to clone (the message is shared).
#[derive(Clone, Debug)]
pub struct Envelope {
    message: Arc<dyn AnyMessage>,
    stamps: Stamps,
    /// The body the message was decoded from. Re-encoding reuses it (Symfony's
    /// `SerializedMessageStamp`), so properties the Rust type ignores survive a retry or a
    /// move to the failure transport.
    serialized: Option<Arc<str>>,
}

impl Envelope {
    pub fn new<M: Message>(message: M) -> Self {
        Self::from_any(Arc::new(message))
    }

    pub fn from_any(message: Arc<dyn AnyMessage>) -> Self {
        Envelope {
            message,
            stamps: Stamps::new(),
            serialized: None,
        }
    }

    pub(crate) fn with_serialized(mut self, body: &str) -> Self {
        self.serialized = Some(body.into());
        self
    }

    pub(crate) fn serialized_body(&self) -> Option<&str> {
        self.serialized.as_deref()
    }

    pub fn message(&self) -> &dyn AnyMessage {
        &*self.message
    }

    pub fn message_arc(&self) -> Arc<dyn AnyMessage> {
        Arc::clone(&self.message)
    }

    /// The message as `M`, if it is one.
    pub fn message_as<M: Message>(&self) -> Option<&M> {
        self.message.as_any().downcast_ref::<M>()
    }

    /// Adds a stamp (Symfony's `with()`; this one consumes and returns the envelope).
    pub fn with(mut self, stamp: impl Into<StampBox>) -> Self {
        self.stamps.push(stamp.into());
        self
    }

    pub fn with_all(mut self, stamps: impl IntoIterator<Item = StampBox>) -> Self {
        for s in stamps {
            self.stamps.push(s);
        }
        self
    }

    /// Removes every stamp of type `S` (Symfony's `withoutAll()`).
    pub fn without_all<S: Stamp>(mut self) -> Self {
        self.stamps.remove_class(S::CLASS);
        self
    }

    pub fn last<S: Stamp>(&self) -> Option<&S> {
        self.stamps.last::<S>()
    }

    pub fn all<S: Stamp>(&self) -> Vec<&S> {
        self.stamps.all::<S>()
    }

    pub fn stamps(&self) -> &Stamps {
        &self.stamps
    }

    pub fn stamps_mut(&mut self) -> &mut Stamps {
        &mut self.stamps
    }

    /// `RedeliveryStamp::getRetryCountFromEnvelope()`.
    pub fn retry_count(&self) -> u32 {
        self.last::<crate::stamps::RedeliveryStamp>()
            .map_or(0, |s| s.retry_count)
    }
}

impl<M: Message> From<M> for Envelope {
    fn from(m: M) -> Self {
        Envelope::new(m)
    }
}
