//! Repositories (Doctrine's `EntityRepository`): `find`, `find_by`, `find_one_by`,
//! `find_all`, `count`, and a query builder.

use crate::entity::{Entity, Handle};
use crate::error::{Error, Result};
use crate::query::{ColumnRef, Condition, Direction, Op, QueryBuilder};
use crate::sql;
use crate::types::Value;
use crate::EntityManager;
use std::marker::PhantomData;

/// Implemented by the default [`EntityRepository`] and by custom repositories
/// (`#[derive(Repository)]`).
pub trait Repository<T: Entity>: Send + Sync + Sized {
    fn from_entity_manager(em: EntityManager) -> Self;
}

/// `field => value` pairs, ANDed; a `Value::Null` means `IS NULL`. Field names are
/// property names (associations compare the foreign key).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Criteria(pub Vec<(String, Value)>);

impl Criteria {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn eq(mut self, field: &str, value: impl Into<Value>) -> Self {
        self.0.push((field.to_owned(), value.into()));
        self
    }
}

/// Builds [`Criteria`]: `criteria! { "status" => OrderStatus::Paid, "customer" => 3 }`.
#[macro_export]
macro_rules! criteria {
    () => { $crate::Criteria::new() };
    ($($field:literal => $value:expr),+ $(,)?) => {
        $crate::Criteria::new()$(.eq($field, $value))+
    };
}

/// The generic repository of `T`.
pub struct EntityRepository<T> {
    em: EntityManager,
    _p: PhantomData<fn() -> T>,
}

impl<T> Clone for EntityRepository<T> {
    fn clone(&self) -> Self {
        EntityRepository {
            em: self.em.clone(),
            _p: PhantomData,
        }
    }
}

impl<T: Entity> Repository<T> for EntityRepository<T> {
    fn from_entity_manager(em: EntityManager) -> Self {
        EntityRepository {
            em,
            _p: PhantomData,
        }
    }
}

/// Resolves a property or owning to-one association name to its column.
pub(crate) fn column_for<T: Entity>(field: &str) -> Result<ColumnRef> {
    let meta = T::metadata();
    let alias = meta.table.clone();
    if let Some(f) = meta.field(field) {
        return Ok(ColumnRef {
            alias,
            column: f.column.clone(),
            ty: f.ty,
        });
    }
    let k = meta.associations.iter().position(|a| a.field == field);
    if let Some(c) = T::columns()
        .iter()
        .find(|c| c.association.is_some() && c.association == k)
    {
        return Ok(ColumnRef {
            alias,
            column: c.name.clone(),
            ty: c.ty,
        });
    }
    Err(Error::Mapping(format!(
        "{} has no field or owning association named '{field}'",
        meta.name
    )))
}

impl<T: Entity> EntityRepository<T> {
    pub fn new(em: EntityManager) -> Self {
        Self::from_entity_manager(em)
    }

    pub fn entity_manager(&self) -> &EntityManager {
        &self.em
    }

    pub async fn find(&self, id: impl Into<Value>) -> Result<Option<Handle<T>>> {
        self.em.find::<T>(id).await
    }

    pub async fn find_all(&self) -> Result<Vec<Handle<T>>> {
        self.find_by(Criteria::new(), &[], None, None).await
    }

    /// `findBy(criteria, orderBy, limit, offset)`; results are ordered by identifier when
    /// no order is given.
    pub async fn find_by(
        &self,
        criteria: Criteria,
        order_by: &[(&str, Direction)],
        limit: Option<u64>,
        offset: Option<u64>,
    ) -> Result<Vec<Handle<T>>> {
        let q = self.filtered(criteria)?;
        let mut q = q;
        let (id, _) = sql::id_column(T::metadata())?;
        let mut order: Vec<(&str, Direction)> = order_by.to_vec();
        if order.is_empty() {
            let id_field = T::metadata()
                .id_field()
                .map(|f| f.field.as_str())
                .unwrap_or(id);
            order.push((id_field, Direction::Asc));
        }
        for (field, dir) in order {
            let c = column_for::<T>(field)?;
            q = q.order_by_column(c, dir);
        }
        if let Some(n) = limit {
            q = q.limit(n);
        }
        if let Some(n) = offset {
            q = q.offset(n);
        }
        q.get_result().await
    }

    pub async fn find_one_by(&self, criteria: Criteria) -> Result<Option<Handle<T>>> {
        Ok(self
            .find_by(criteria, &[], Some(1), None)
            .await?
            .into_iter()
            .next())
    }

    pub async fn count(&self, criteria: Criteria) -> Result<i64> {
        self.filtered(criteria)?.count().await
    }

    pub fn create_query_builder(&self) -> QueryBuilder<T> {
        self.em.query::<T>()
    }

    fn filtered(&self, criteria: Criteria) -> Result<QueryBuilder<T>> {
        let mut q = self.em.query::<T>();
        for (field, value) in criteria.0 {
            let c = column_for::<T>(&field)?;
            q = q.filter(Condition::Cmp(c, Op::Eq, value));
        }
        Ok(q)
    }
}

impl<T: Entity> QueryBuilder<T> {
    /// Orders by an already resolved column.
    pub fn order_by_column(self, c: ColumnRef, dir: Direction) -> Self {
        self.push_order(c, dir)
    }
}
