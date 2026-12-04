//! Handlers: Weld services (dependencies injected) and one free function.

use std::sync::Arc;

use weld::service;
use weld_messenger::{as_message_handler, Envelope, HandlerError};

use crate::interop_log::InteropLog;
use crate::messages::{FailingTask, OrderPlaced};

/// Records the order in `interop_log`.
pub struct OrderPlacedHandler {
    log: Arc<InteropLog>,
}

#[service]
impl OrderPlacedHandler {
    pub fn new(log: Arc<InteropLog>) -> Self {
        OrderPlacedHandler { log }
    }
}

#[as_message_handler(from_transport = "interop_rust")]
impl OrderPlacedHandler {
    async fn __invoke(
        &self,
        msg: OrderPlaced,
        envelope: &Envelope,
    ) -> Result<String, HandlerError> {
        let payload = serde_json::to_value(&msg).map_err(HandlerError::from)?;
        self.log
            .record("OrderPlaced", &payload, envelope.retry_count())
            .await?;
        Ok(format!("rust handled order {}", msg.order_id))
    }
}

/// Records the attempt, then fails: exercises retries and the failure transport.
pub struct FailingTaskHandler {
    log: Arc<InteropLog>,
}

#[service]
impl FailingTaskHandler {
    pub fn new(log: Arc<InteropLog>) -> Self {
        FailingTaskHandler { log }
    }
}

#[as_message_handler]
impl FailingTaskHandler {
    async fn __invoke(&self, msg: FailingTask, envelope: &Envelope) -> Result<(), HandlerError> {
        let payload = serde_json::json!({ "id": msg.id });
        self.log
            .record("FailingTask", &payload, envelope.retry_count())
            .await?;
        Err(HandlerError::new(format!("rust handler failed for task \"{}\"", msg.id)).with_code(17))
    }
}

/// A dependency-free handler: registered through `inventory`, no container involved.
#[as_message_handler(priority = -10)]
fn audit_order(msg: OrderPlaced) {
    eprintln!(
        "[audit] order {} for {} cents",
        msg.order_id, msg.amount_cents
    );
}
