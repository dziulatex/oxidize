//! `in-memory://` (Symfony's `InMemoryTransport`): for tests.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;

use super::{Receiver, Sender, Transport};
use crate::envelope::Envelope;
use crate::error::{MessengerError, Result};
use crate::serializer::Serializer;
use crate::stamps::{DelayStamp, InMemoryReceivedStamp, TransportMessageIdStamp};

#[derive(Default)]
struct State {
    next_id: u64,
    queue: Vec<(u64, Instant, Envelope)>,
    sent: Vec<Envelope>,
    acknowledged: Vec<Envelope>,
    rejected: Vec<Envelope>,
}

/// Keeps messages in memory; honours `DelayStamp`. With a serializer (`?serialize=true`),
/// every envelope goes through encode/decode, which catches non-serializable messages.
#[derive(Clone, Default)]
pub struct InMemoryTransport {
    state: Arc<Mutex<State>>,
    serializer: Option<Arc<dyn Serializer>>,
}

impl InMemoryTransport {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_serializer(serializer: Arc<dyn Serializer>) -> Self {
        InMemoryTransport {
            state: Arc::default(),
            serializer: Some(serializer),
        }
    }

    /// Everything sent so far.
    pub fn sent(&self) -> Vec<Envelope> {
        self.state.lock().unwrap().sent.clone()
    }
    pub fn acknowledged(&self) -> Vec<Envelope> {
        self.state.lock().unwrap().acknowledged.clone()
    }
    pub fn rejected(&self) -> Vec<Envelope> {
        self.state.lock().unwrap().rejected.clone()
    }
    /// Messages still queued (delayed ones included).
    pub fn queued(&self) -> Vec<Envelope> {
        self.state
            .lock()
            .unwrap()
            .queue
            .iter()
            .map(|(_, _, e)| e.clone())
            .collect()
    }

    fn roundtrip(&self, env: Envelope) -> Result<Envelope> {
        match &self.serializer {
            Some(s) => s.decode(&s.encode(&env)?),
            None => Ok(env),
        }
    }

    fn id_of(env: &Envelope) -> Result<u64> {
        env.last::<InMemoryReceivedStamp>()
            .map(|s| s.id)
            .ok_or_else(|| {
                MessengerError::transport("No InMemoryReceivedStamp found on the Envelope.")
            })
    }

    fn remove(&self, env: &Envelope, ack: bool) -> Result<()> {
        let id = Self::id_of(env)?;
        let mut st = self.state.lock().unwrap();
        st.queue.retain(|(i, _, _)| *i != id);
        if ack {
            st.acknowledged.push(env.clone());
        } else {
            st.rejected.push(env.clone());
        }
        Ok(())
    }
}

#[async_trait]
impl Sender for InMemoryTransport {
    async fn send(&self, envelope: Envelope) -> Result<Envelope> {
        let stored = self.roundtrip(envelope.clone())?;
        let delay = envelope
            .last::<DelayStamp>()
            .map_or(0, |d| d.delay.max(0) as u64);
        let mut st = self.state.lock().unwrap();
        st.next_id += 1;
        let id = st.next_id;
        let at = Instant::now() + Duration::from_millis(delay);
        let envelope = envelope.with(TransportMessageIdStamp { id: id.into() });
        st.queue.push((
            id,
            at,
            stored.with(TransportMessageIdStamp { id: id.into() }),
        ));
        st.sent.push(envelope.clone());
        Ok(envelope)
    }
}

#[async_trait]
impl Receiver for InMemoryTransport {
    async fn get(&self) -> Result<Vec<Envelope>> {
        let now = Instant::now();
        let st = self.state.lock().unwrap();
        Ok(st
            .queue
            .iter()
            .filter(|(_, at, _)| *at <= now)
            .take(1)
            .map(|(id, _, e)| e.clone().with(InMemoryReceivedStamp { id: *id }))
            .collect())
    }

    async fn ack(&self, envelope: &Envelope) -> Result<()> {
        self.remove(envelope, true)
    }

    async fn reject(&self, envelope: &Envelope) -> Result<()> {
        self.remove(envelope, false)
    }

    async fn message_count(&self) -> Result<Option<u64>> {
        Ok(Some(self.state.lock().unwrap().queue.len() as u64))
    }
}

#[async_trait]
impl Transport for InMemoryTransport {}
