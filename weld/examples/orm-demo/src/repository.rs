//! Custom repositories, autowired by Weld.

use crate::entity::{Order, OrderStatus};
use std::sync::Arc;
use weld::service;
use weld_orm::{criteria, Direction, EntityManager, EntityRepository, Handle, Repository, Result};

/// Doctrine's `App\Repository\OrderRepository`, in Rust.
#[derive(weld_orm::Repository)]
#[repository(entity = Order)]
pub struct OrderRepository(EntityRepository<Order>);

#[service(public = true, shared = false)]
impl OrderRepository {
    pub fn new(em: Arc<EntityManager>) -> Self {
        Self::from_entity_manager((*em).clone())
    }
}

impl OrderRepository {
    /// Orders with a status, newest first, with their customer loaded.
    pub async fn with_status(&self, status: OrderStatus) -> Result<Vec<Handle<Order>>> {
        let f = Order::fields();
        self.create_query_builder()
            .filter(f.status.eq(status))
            .order_by(f.placed_at, Direction::Desc)
            .with("customer")
            .get_result()
            .await
    }

    pub async fn by_number(&self, number: &str) -> Result<Option<Handle<Order>>> {
        self.find_one_by(criteria! { "number" => number }).await
    }
}
