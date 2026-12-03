//! Mailer needs `Arc<dyn Transport>`, but no service implements Transport.
use std::sync::Arc;
use weld::service;

pub trait Transport: Send + Sync {}

pub struct Mailer;

#[service]
impl Mailer {
    pub fn new(transport: Arc<dyn Transport>) -> Self {
        let _ = transport;
        Mailer
    }
}

weld::include_container!();
