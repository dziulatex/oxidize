//! Weld integration: the factories behind the services that `weld-orm-bundle` registers.
//!
//! The application's `build.rs` adds `.bundle(weld_orm_bundle::OrmBundle::default())`; the
//! generated container calls these functions by path. The container then autowires
//! `Arc<Database>` (shared pool) and `Arc<EntityManager>` (a fresh unit of work per
//! injection, `shared = false`).

use crate::{Database, EntityManager};
use std::sync::Arc;

/// Factory of the shared [`Database`] (lazy pool: connects on first use).
pub fn database(url: String) -> Database {
    Database::connect_lazy(&url).unwrap_or_else(|e| panic!("weld-orm: invalid database URL: {e}"))
}

/// Factory of an [`EntityManager`] over the shared pool.
pub fn entity_manager(db: Arc<Database>) -> EntityManager {
    EntityManager::new((*db).clone())
}
