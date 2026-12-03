//! weld-orm: a data-mapper ORM in the spirit of Doctrine ORM that works on the same tables
//! as a Symfony application's Doctrine entities. See the crate README for the mapping table.

pub mod bundle;
pub mod codegen;
pub mod commit_order;
pub mod convert;
pub mod db;
pub mod em;
pub mod entity;
pub mod error;
mod flush;
pub mod loading;
pub mod metadata;
pub mod platform;
pub mod query;
pub mod repository;
pub mod schema_check;
mod sql;
pub mod types;
mod uow;

pub use convert::DbValue;
pub use db::{Database, Row, Statement};
pub use em::EntityManager;
pub use entity::{
    registered_entities, Collection, Embeddable, Entity, EntityRegistration, Handle, InverseRef,
    Lifecycle, Ref,
};
pub use error::{Error, Result};
pub use metadata::EntityMetadata;
pub use query::{Assoc, Condition, Direction, Field, QueryBuilder};
pub use repository::{Criteria, EntityRepository, Repository};
pub use types::{DoctrineType, Value};
pub use uow::changed_columns;
pub use weld_orm_macros::{lifecycle_callbacks, BackedEnum, Embeddable, Entity, Repository};

/// Re-exports used by generated code.
#[doc(hidden)]
pub mod __private {
    pub use futures_util::future::BoxFuture;
    pub use inventory;
    pub use std::sync::OnceLock;
}

pub use chrono;
pub use rust_decimal;
pub use serde_json;
pub use uuid;
