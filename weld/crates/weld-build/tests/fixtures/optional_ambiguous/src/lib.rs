//! `Option<Arc<dyn Transport>>` with two implementations: still an error, not `None`.
use std::sync::Arc;
use weld::service;

pub trait Transport: Send + Sync {}

#[service]
pub struct Smtp;
impl Transport for Smtp {}

#[service]
pub struct Null;
impl Transport for Null {}

pub struct Mailer;

#[service]
impl Mailer {
    pub fn new(transport: Option<Arc<dyn Transport>>) -> Self {
        let _ = transport;
        Mailer
    }
}

weld::include_container!();
