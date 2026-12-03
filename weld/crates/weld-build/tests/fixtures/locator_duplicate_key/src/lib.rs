//! Two tagged services share the locator key "a".
use weld::{service, tag, ServiceLocator};

pub trait Handler: Send + Sync {}

#[service]
#[tag("handler", key = "a")]
pub struct One;
impl Handler for One {}

#[service]
#[tag("handler", key = "a")]
pub struct Two;
impl Handler for Two {}

pub struct Bus;
#[service]
impl Bus {
    pub fn new(#[autowire_locator("handler")] handlers: ServiceLocator<dyn Handler>) -> Self {
        let _ = handlers;
        Bus
    }
}

weld::include_container!();
