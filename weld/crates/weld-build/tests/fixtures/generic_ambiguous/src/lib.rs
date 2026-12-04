//! Two services implement Handler<Order>; a third implements only Handler<User>,
//! so it is not a candidate for Arc<dyn Handler<Order>>.
use std::sync::Arc;
use weld::service;

pub mod events {
    pub struct Order;
    pub struct User;
}

pub trait Handler<E>: Send + Sync {}

pub mod handlers {
    use super::Handler;
    use crate::events::{Order, User};
    use weld::service;

    #[service]
    pub struct Email;
    impl Handler<Order> for Email {}

    #[service]
    pub struct Audit;
    impl Handler<Order> for Audit {}

    #[service]
    pub struct Welcome;
    impl Handler<User> for Welcome {}
}

pub struct Checkout;

#[service]
impl Checkout {
    pub fn new(handler: Arc<dyn Handler<events::Order>>) -> Self {
        let _ = handler;
        Checkout
    }
}

weld::include_container!();
