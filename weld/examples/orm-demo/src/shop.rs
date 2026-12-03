//! A service using the entity manager and a repository, both injected by the container.

use crate::entity::OrderStatus;
use crate::repository::OrderRepository;
use std::sync::Arc;
use weld::service;
use weld_orm::{EntityManager, Result};

pub struct Shop {
    em: Arc<EntityManager>,
    orders: Arc<OrderRepository>,
}

#[service(public = true, shared = false)]
impl Shop {
    pub fn new(em: Arc<EntityManager>, orders: Arc<OrderRepository>) -> Self {
        Shop { em, orders }
    }
}

impl Shop {
    /// Marks an order as shipped; returns false when there is no such order.
    pub async fn ship(&self, number: &str) -> Result<bool> {
        let Some(order) = self.orders.by_number(number).await? else {
            return Ok(false);
        };
        // The repository has its own unit of work: flush through it.
        order.write().status = OrderStatus::Shipped;
        self.orders.entity_manager().flush().await?;
        let _ = &self.em;
        Ok(true)
    }

    pub async fn paid_count(&self) -> Result<usize> {
        Ok(self.orders.with_status(OrderStatus::Paid).await?.len())
    }
}
