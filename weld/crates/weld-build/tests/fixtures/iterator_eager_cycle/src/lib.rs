//! An eager tagged iterator (`Vec`) whose element needs the consumer: Bus -> Audit -> Bus.
//! The same wiring with `weld::ServiceIterator` builds (examples/blog/src/dispatcher.rs).
use std::sync::Arc;
use weld::{service, tag};

pub trait Handler: Send + Sync {}

pub struct Audit;
#[service]
#[tag("handler")]
impl Audit {
    pub fn new(bus: Arc<Bus>) -> Self {
        let _ = bus;
        Audit
    }
}
impl Handler for Audit {}

pub struct Bus;
#[service]
impl Bus {
    pub fn new(#[autowire_iterator("handler")] handlers: Vec<Arc<dyn Handler>>) -> Self {
        let _ = handlers;
        Bus
    }
}

weld::include_container!();
