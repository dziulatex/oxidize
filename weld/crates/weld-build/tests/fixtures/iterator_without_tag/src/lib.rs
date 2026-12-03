//! `#[autowire_iterator]` without a tag name on a trait that has no #[autoconfigure_tag].
use std::sync::Arc;
use weld::service;

pub trait Handler: Send + Sync {}

pub struct Bus;
#[service]
impl Bus {
    pub fn new(#[autowire_iterator] handlers: Vec<Arc<dyn Handler>>) -> Self {
        let _ = handlers;
        Bus
    }
}

weld::include_container!();
