//! The `EntityManager`: persist/remove/flush, find, references, transactions, repositories.

use crate::db::{self, Conn, Database, Row, Statement, Tx};
use crate::entity::{addr, Entity, Handle, Ref};
use crate::error::{Error, Result};
use crate::query::QueryBuilder;
use crate::repository::Repository;
use crate::types::Value;
use crate::uow::UnitOfWork;
use std::any::TypeId;
use std::future::Future;
use std::sync::Arc;

/// Doctrine's `EntityManager`: one unit of work (identity map + change tracking) over a
/// shared [`Database`]. Cloning shares the same unit of work; create one manager per
/// request or job with [`EntityManager::new`].
///
/// There is no lazy loading: associations are loaded explicitly with
/// `query().with("field")` or [`EntityManager::load`], so every database round trip is a
/// visible `.await`.
#[derive(Clone)]
pub struct EntityManager {
    pub(crate) inner: Arc<Inner>,
}

pub(crate) struct Inner {
    pub db: Database,
    pub uow: parking_lot::Mutex<UnitOfWork>,
    pub tx: tokio::sync::Mutex<Option<Tx>>,
    pub flush_lock: tokio::sync::Mutex<()>,
}

impl std::fmt::Debug for EntityManager {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "EntityManager({:?}, {} managed)",
            self.inner.db.backend(),
            self.inner.uow.lock().len()
        )
    }
}

impl EntityManager {
    /// A fresh unit of work over `db`.
    pub fn new(db: Database) -> Self {
        EntityManager {
            inner: Arc::new(Inner {
                db,
                uow: parking_lot::Mutex::new(UnitOfWork::default()),
                tx: tokio::sync::Mutex::new(None),
                flush_lock: tokio::sync::Mutex::new(()),
            }),
        }
    }

    pub fn database(&self) -> &Database {
        &self.inner.db
    }

    /// Schedules a new entity for insertion at the next flush (runs `#[pre_persist]`).
    pub fn persist<T: Entity>(&self, entity: &Handle<T>) -> Result<()> {
        let obj = entity.obj();
        let became_new = self.inner.uow.lock().persist(&obj)?;
        if became_new {
            obj.pre_persist();
        }
        Ok(())
    }

    /// Wraps a value in a handle and persists it.
    pub fn create<T: Entity>(&self, entity: T) -> Result<Handle<T>> {
        let handle = Handle::new(entity);
        self.persist(&handle)?;
        Ok(handle)
    }

    /// Schedules a managed entity for deletion (a new one is just forgotten).
    pub fn remove<T: Entity>(&self, entity: &Handle<T>) -> Result<()> {
        self.inner.uow.lock().remove(&entity.obj())
    }

    /// Stops tracking an entity; later changes are not flushed.
    pub fn detach<T: Entity>(&self, entity: &Handle<T>) {
        self.inner.uow.lock().forget(addr(&entity.obj()));
    }

    /// Detaches everything (Doctrine's `clear()`).
    pub fn clear(&self) {
        self.inner.uow.lock().clear();
    }

    /// Whether the handle is managed (new, loaded or scheduled for removal).
    pub fn contains<T: Entity>(&self, entity: &Handle<T>) -> bool {
        self.inner.uow.lock().contains(addr(&entity.obj()))
    }

    /// The managed instance of `T` with this identifier, if already loaded.
    pub fn managed<T: Entity>(&self, id: &Value) -> Option<Handle<T>> {
        let uow = self.inner.uow.lock();
        uow.lookup(TypeId::of::<T>(), id)
            .cloned()
            .and_then(Handle::from_obj)
    }

    /// Finds by identifier: the identity map first, then one SELECT.
    pub async fn find<T: Entity>(&self, id: impl Into<Value>) -> Result<Option<Handle<T>>> {
        let id = id.into();
        if let Some(h) = self.managed::<T>(&id) {
            return Ok(Some(h));
        }
        let meta = T::metadata();
        let (id_col, id_ty) = crate::sql::id_column(meta)?;
        let mut q = crate::sql::select_entity(meta, T::columns(), "t0");
        crate::sql::where_in(&mut q, self.inner.db.backend(), "t0", id_col, id_ty, &[id])?;
        let stmt = self.inner.db.build(&q);
        Ok(self.fetch_entities::<T>(&stmt).await?.into_iter().next())
    }

    /// Like [`find`](Self::find), failing when the row does not exist.
    pub async fn get<T: Entity>(&self, id: impl Into<Value>) -> Result<Handle<T>> {
        let id = id.into();
        self.find::<T>(id.clone()).await?.ok_or_else(|| {
            Error::NoResult(format!(
                "{} with identifier {} not found",
                T::metadata().name,
                id.describe()
            ))
        })
    }

    /// A reference usable in a to-one association without loading the row (Doctrine's
    /// `getReference`): the managed instance when there is one, else just the identifier.
    pub fn get_reference<T: Entity>(&self, id: impl Into<Value>) -> Ref<T> {
        let id = id.into();
        match self.managed::<T>(&id) {
            Some(h) => Ref::new(&h),
            None => Ref::from_id(id),
        }
    }

    /// The repository of `T` bound to this manager.
    pub fn repository<T: Entity>(&self) -> T::Repository {
        T::Repository::from_entity_manager(self.clone())
    }

    /// A typed query over `T`.
    pub fn query<T: Entity>(&self) -> QueryBuilder<T> {
        QueryBuilder::new(self.clone())
    }

    /// Loads an association path (`"customer"`, `"items.product"`) for entities already
    /// in memory. Already loaded associations are kept.
    pub async fn load<T: Entity>(&self, items: &[Handle<T>], path: &str) -> Result<()> {
        crate::loading::load_path(self, items, path).await
    }

    /// Starts an explicit transaction; flushes run inside it until commit/rollback.
    pub async fn begin_transaction(&self) -> Result<()> {
        let mut tx = self.inner.tx.lock().await;
        if tx.is_some() {
            return Err(Error::InvalidState(
                "a transaction is already active".into(),
            ));
        }
        *tx = Some(self.inner.db.begin().await?);
        Ok(())
    }

    pub async fn commit(&self) -> Result<()> {
        let tx = self.inner.tx.lock().await.take();
        tx.ok_or_else(|| Error::InvalidState("no active transaction".into()))?
            .commit()
            .await
    }

    /// Rolls back the database transaction. The unit of work is not reverted: call
    /// [`clear`](Self::clear) afterwards, like Doctrine's closed entity manager.
    pub async fn rollback(&self) -> Result<()> {
        let tx = self.inner.tx.lock().await.take();
        tx.ok_or_else(|| Error::InvalidState("no active transaction".into()))?
            .rollback()
            .await
    }

    pub async fn in_transaction(&self) -> bool {
        self.inner.tx.lock().await.is_some()
    }

    /// Doctrine's `wrapInTransaction`: begin, run `f`, flush, commit; roll back on error.
    pub async fn transactional<F, Fut, R>(&self, f: F) -> Result<R>
    where
        F: FnOnce(EntityManager) -> Fut,
        Fut: Future<Output = Result<R>>,
    {
        self.begin_transaction().await?;
        let result = match f(self.clone()).await {
            Ok(r) => self.flush().await.map(|_| r),
            Err(e) => Err(e),
        };
        match result {
            Ok(r) => {
                self.commit().await?;
                Ok(r)
            }
            Err(e) => {
                let _ = self.rollback().await;
                Err(e)
            }
        }
    }

    /// Runs a SELECT on the current transaction, or the pool when there is none.
    pub(crate) async fn fetch_rows(&self, stmt: &Statement) -> Result<Vec<Row>> {
        let mut tx = self.inner.tx.lock().await;
        match tx.as_mut() {
            Some(t) => db::fetch(Conn::Tx(t), stmt).await,
            None => db::fetch(Conn::Pool(&self.inner.db), stmt).await,
        }
    }

    /// Runs a statement through the manager's connection (transaction-aware).
    pub async fn execute(&self, stmt: &Statement) -> Result<u64> {
        let mut tx = self.inner.tx.lock().await;
        match tx.as_mut() {
            Some(t) => db::execute(Conn::Tx(t), stmt).await,
            None => db::execute(Conn::Pool(&self.inner.db), stmt).await,
        }
    }

    /// Runs a SELECT of `T::columns()` (from offset 0) and hydrates through the identity map.
    pub(crate) async fn fetch_entities<T: Entity>(
        &self,
        stmt: &Statement,
    ) -> Result<Vec<Handle<T>>> {
        let rows = self.fetch_rows(stmt).await?;
        rows.iter().map(|r| self.hydrate::<T>(r, 0)).collect()
    }

    /// One row → the managed handle (existing instances win, like Doctrine).
    pub(crate) fn hydrate<T: Entity>(&self, row: &Row, offset: usize) -> Result<Handle<T>> {
        let types: Vec<_> = T::columns().iter().map(|c| c.ty).collect();
        let values = row.values(offset, &types)?;
        let id_index = T::metadata()
            .id_column_index()
            .ok_or_else(|| Error::Mapping(format!("{} has no identifier", T::metadata().name)))?;
        if let Some(h) = self.managed::<T>(&values[id_index]) {
            return Ok(h);
        }
        let mut entity = T::from_columns(values)?;
        let snapshot = entity.to_columns()?;
        entity.post_load();
        let handle = Handle::new(entity);
        let mut uow = self.inner.uow.lock();
        // Another task may have hydrated the same row meanwhile.
        if let Some(existing) = uow.lookup(TypeId::of::<T>(), &snapshot[id_index]).cloned() {
            if let Some(h) = Handle::from_obj(existing) {
                return Ok(h);
            }
        }
        uow.register_loaded(handle.obj(), snapshot)?;
        Ok(handle)
    }
}
