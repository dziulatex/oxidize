//! The `Entity` contract implemented by `#[derive(Entity)]`, managed handles and the
//! association containers (`Ref`, `Collection`, `InverseRef`).

use crate::error::Result;
use crate::metadata::{Column, EntityMetadata, FieldMapping};
use crate::types::{DoctrineType, Value};
use futures_util::future::BoxFuture;
use parking_lot::{RwLock, RwLockReadGuard, RwLockWriteGuard};
use std::any::{Any, TypeId};
use std::fmt;
use std::sync::Arc;

/// Lifecycle callbacks (`#[pre_persist]`, `#[pre_update]`, `#[post_load]`).
///
/// `#[derive(Entity)]` implements it with empty bodies unless the struct is marked
/// `#[has_lifecycle_callbacks]`; then `#[lifecycle_callbacks]` on an `impl` block writes it.
pub trait Lifecycle {
    fn pre_persist(&mut self) {}
    fn pre_update(&mut self) {}
    fn post_load(&mut self) {}
}

/// A mapped entity. Implemented by `#[derive(Entity)]`; not meant to be written by hand.
pub trait Entity: Lifecycle + Send + Sync + Sized + 'static {
    /// The repository returned by `EntityManager::repository` (`#[entity(repository = ..)]`).
    type Repository: crate::repository::Repository<Self>;

    fn metadata() -> &'static EntityMetadata;
    /// The Doctrine type of the identifier (join columns pointing here use it).
    fn id_type() -> DoctrineType;
    /// The row layout (fields, then owning to-one join columns).
    fn columns() -> &'static [Column];
    /// The row, in [`Entity::columns`] order.
    fn to_columns(&self) -> Result<Vec<Value>>;
    /// Builds an entity from a row; associations hold only foreign keys.
    fn from_columns(values: Vec<Value>) -> Result<Self>;
    fn id_value(&self) -> Value;
    fn set_id_value(&mut self, value: Value) -> Result<()>;
    /// Owning to-one associations, in mapping order.
    fn to_one_refs(&self) -> Vec<RefState>;
    /// Owning many-to-many collections, in mapping order.
    fn owning_collections(&self) -> Vec<CollectionState>;
    /// Loads association `field` for `items`, then the `rest` of a dotted path.
    fn eager_load<'a>(
        em: &'a crate::EntityManager,
        items: &'a [Handle<Self>],
        field: &'a str,
        rest: Option<&'a str>,
    ) -> BoxFuture<'a, Result<()>>;
}

/// Part of an entity stored in columns of its owner (`#[derive(Embeddable)]`).
pub trait Embeddable: Sized + Send + Sync {
    /// The columns before prefixing.
    fn fields() -> Vec<FieldMapping>;
    fn to_values(&self, out: &mut Vec<Value>);
    fn from_values(values: &mut std::vec::IntoIter<Value>) -> Result<Self>;
}

/// The state of one owning to-one association, as seen by the unit of work.
pub struct RefState {
    pub field: &'static str,
    pub handle: Option<Obj>,
}

/// The state of one owning many-to-many collection.
pub struct CollectionState {
    pub field: &'static str,
    pub loaded: bool,
    pub items: Vec<Obj>,
}

/// A type-erased managed entity.
pub trait ManagedObject: Send + Sync {
    fn meta(&self) -> &'static EntityMetadata;
    fn row_columns(&self) -> &'static [Column];
    fn entity_type(&self) -> TypeId;
    fn to_columns(&self) -> Result<Vec<Value>>;
    fn id_value(&self) -> Value;
    fn set_id_value(&self, value: Value) -> Result<()>;
    fn refs(&self) -> Vec<RefState>;
    fn collections(&self) -> Vec<CollectionState>;
    fn pre_persist(&self);
    fn pre_update(&self);
    fn into_any(self: Arc<Self>) -> Arc<dyn Any + Send + Sync>;
}

/// A shared, type-erased handle.
pub type Obj = Arc<dyn ManagedObject>;

/// The address of a managed object: its identity in the unit of work.
pub(crate) fn addr(o: &Obj) -> usize {
    Arc::as_ptr(o) as *const () as usize
}

impl<T: Entity> ManagedObject for RwLock<T> {
    fn meta(&self) -> &'static EntityMetadata {
        T::metadata()
    }
    fn row_columns(&self) -> &'static [Column] {
        T::columns()
    }
    fn entity_type(&self) -> TypeId {
        TypeId::of::<T>()
    }
    fn to_columns(&self) -> Result<Vec<Value>> {
        self.read_recursive().to_columns()
    }
    fn id_value(&self) -> Value {
        self.read_recursive().id_value()
    }
    fn set_id_value(&self, value: Value) -> Result<()> {
        self.write().set_id_value(value)
    }
    fn refs(&self) -> Vec<RefState> {
        self.read_recursive().to_one_refs()
    }
    fn collections(&self) -> Vec<CollectionState> {
        self.read_recursive().owning_collections()
    }
    fn pre_persist(&self) {
        self.write().pre_persist()
    }
    fn pre_update(&self) {
        self.write().pre_update()
    }
    fn into_any(self: Arc<Self>) -> Arc<dyn Any + Send + Sync> {
        self
    }
}

/// A managed entity instance: what `find`, queries and `create` return. Cloning a handle
/// clones the pointer; the identity map guarantees one handle per row and manager.
///
/// Locks are synchronous (`parking_lot`): take them for short reads/writes and never hold a
/// guard across an `.await`.
pub struct Handle<T>(pub(crate) Arc<RwLock<T>>);

impl<T> Clone for Handle<T> {
    fn clone(&self) -> Self {
        Handle(Arc::clone(&self.0))
    }
}

impl<T: fmt::Debug> fmt::Debug for Handle<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.read_recursive().fmt(f)
    }
}

impl<T> Handle<T> {
    /// Wraps a new (not yet persisted) entity.
    pub fn new(value: T) -> Self {
        Handle(Arc::new(RwLock::new(value)))
    }
    pub fn read(&self) -> RwLockReadGuard<'_, T> {
        self.0.read_recursive()
    }
    pub fn write(&self) -> RwLockWriteGuard<'_, T> {
        self.0.write()
    }
    /// True when both handles point to the same instance.
    pub fn ptr_eq(a: &Self, b: &Self) -> bool {
        Arc::ptr_eq(&a.0, &b.0)
    }
}

impl<T: Entity> Handle<T> {
    pub fn id(&self) -> Value {
        self.read().id_value()
    }
    pub(crate) fn obj(&self) -> Obj {
        self.0.clone()
    }
    pub(crate) fn from_obj(obj: Obj) -> Option<Self> {
        obj.into_any().downcast::<RwLock<T>>().ok().map(Handle)
    }
}

/// The owning side of a to-one association (`#[many_to_one]`, owning `#[one_to_one]`):
/// always knows the foreign key, holds the target only when loaded or assigned.
pub struct Ref<T> {
    id: Value,
    handle: Option<Handle<T>>,
}

impl<T> Default for Ref<T> {
    fn default() -> Self {
        Ref {
            id: Value::Null,
            handle: None,
        }
    }
}

impl<T> Clone for Ref<T> {
    fn clone(&self) -> Self {
        Ref {
            id: self.id.clone(),
            handle: self.handle.clone(),
        }
    }
}

impl<T: Entity> fmt::Debug for Ref<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "Ref<{}>({}{})",
            T::metadata().name,
            self.id().describe(),
            if self.handle.is_some() {
                ", loaded"
            } else {
                ""
            }
        )
    }
}

impl<T: Entity> Ref<T> {
    /// No target (NULL foreign key).
    pub fn none() -> Self {
        Self::default()
    }
    /// Points to a managed or new entity.
    pub fn new(target: &Handle<T>) -> Self {
        Ref {
            id: Value::Null,
            handle: Some(target.clone()),
        }
    }
    /// Points to a row by identifier without loading it (Doctrine's `getReference`).
    pub fn from_id(id: impl Into<Value>) -> Self {
        Ref {
            id: id.into(),
            handle: None,
        }
    }
    /// The target's identifier (the foreign key value).
    pub fn id(&self) -> Value {
        match &self.handle {
            Some(h) => h.id(),
            None => self.id.clone(),
        }
    }
    pub fn is_none(&self) -> bool {
        self.handle.is_none() && self.id.is_null()
    }
    /// The target, when it was loaded (`with(..)`) or assigned.
    pub fn get(&self) -> Option<&Handle<T>> {
        self.handle.as_ref()
    }
    pub fn is_loaded(&self) -> bool {
        self.handle.is_some() || self.id.is_null()
    }
    pub fn set(&mut self, target: &Handle<T>) {
        self.handle = Some(target.clone());
        self.id = Value::Null;
    }
    pub fn clear(&mut self) {
        self.handle = None;
        self.id = Value::Null;
    }
    #[doc(hidden)]
    pub fn state(&self, field: &'static str) -> RefState {
        RefState {
            field,
            handle: self.handle.as_ref().map(Handle::obj),
        }
    }
    pub(crate) fn attach(&mut self, target: Handle<T>) {
        self.id = Value::Null;
        self.handle = Some(target);
    }
}

/// A to-many association (`#[one_to_many]`, `#[many_to_many]`). Hydrated entities start
/// with unloaded collections; `with("field")` loads them. A new collection is loaded.
pub struct Collection<T> {
    items: Vec<Handle<T>>,
    loaded: bool,
}

impl<T> Default for Collection<T> {
    fn default() -> Self {
        Collection {
            items: Vec::new(),
            loaded: true,
        }
    }
}

impl<T> Clone for Collection<T> {
    fn clone(&self) -> Self {
        Collection {
            items: self.items.clone(),
            loaded: self.loaded,
        }
    }
}

impl<T: Entity> fmt::Debug for Collection<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.loaded {
            let ids: Vec<String> = self.items.iter().map(|h| h.id().describe()).collect();
            write!(f, "Collection<{}>[{}]", T::metadata().name, ids.join(", "))
        } else {
            write!(f, "Collection<{}>(not loaded)", T::metadata().name)
        }
    }
}

impl<T: Entity> Collection<T> {
    pub fn new() -> Self {
        Self::default()
    }
    /// The state of a collection on a freshly hydrated entity.
    pub fn unloaded() -> Self {
        Collection {
            items: Vec::new(),
            loaded: false,
        }
    }
    pub fn is_loaded(&self) -> bool {
        self.loaded
    }
    pub fn len(&self) -> usize {
        self.items.len()
    }
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }
    pub fn iter(&self) -> std::slice::Iter<'_, Handle<T>> {
        self.items.iter()
    }
    pub fn contains(&self, item: &Handle<T>) -> bool {
        self.items.iter().any(|h| Handle::ptr_eq(h, item))
    }
    /// Adds an element (no-op when already present).
    pub fn add(&mut self, item: &Handle<T>) {
        if !self.contains(item) {
            self.items.push(item.clone());
        }
    }
    /// Removes an element; returns whether it was there.
    pub fn remove(&mut self, item: &Handle<T>) -> bool {
        let before = self.items.len();
        self.items.retain(|h| !Handle::ptr_eq(h, item));
        before != self.items.len()
    }
    pub fn clear(&mut self) {
        self.items.clear();
    }
    #[doc(hidden)]
    pub fn state(&self, field: &'static str) -> CollectionState {
        CollectionState {
            field,
            loaded: self.loaded,
            items: self.items.iter().map(Handle::obj).collect(),
        }
    }
    pub(crate) fn set_loaded(&mut self, items: Vec<Handle<T>>) {
        self.items = items;
        self.loaded = true;
    }
}

impl<'a, T> IntoIterator for &'a Collection<T> {
    type Item = &'a Handle<T>;
    type IntoIter = std::slice::Iter<'a, Handle<T>>;
    fn into_iter(self) -> Self::IntoIter {
        self.items.iter()
    }
}

/// The inverse side of a one-to-one (`#[one_to_one(mapped_by = "..")]`): filled by
/// `with("field")`, never written by flush.
pub struct InverseRef<T> {
    handle: Option<Handle<T>>,
    loaded: bool,
}

impl<T> Default for InverseRef<T> {
    fn default() -> Self {
        InverseRef {
            handle: None,
            loaded: false,
        }
    }
}

impl<T> Clone for InverseRef<T> {
    fn clone(&self) -> Self {
        InverseRef {
            handle: self.handle.clone(),
            loaded: self.loaded,
        }
    }
}

impl<T: Entity> fmt::Debug for InverseRef<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match (&self.handle, self.loaded) {
            (Some(h), _) => write!(
                f,
                "InverseRef<{}>({})",
                T::metadata().name,
                h.id().describe()
            ),
            (None, true) => write!(f, "InverseRef<{}>(none)", T::metadata().name),
            (None, false) => write!(f, "InverseRef<{}>(not loaded)", T::metadata().name),
        }
    }
}

impl<T: Entity> InverseRef<T> {
    pub fn get(&self) -> Option<&Handle<T>> {
        self.handle.as_ref()
    }
    pub fn is_loaded(&self) -> bool {
        self.loaded
    }
    pub(crate) fn set_loaded(&mut self, target: Option<Handle<T>>) {
        self.handle = target;
        self.loaded = true;
    }
}

/// Registration of an entity type, collected with `inventory` (see
/// [`registered_entities`]); `#[derive(Entity)]` submits one per entity.
pub struct EntityRegistration {
    pub metadata: fn() -> &'static EntityMetadata,
}

inventory::collect!(EntityRegistration);

/// Metadata of every `#[derive(Entity)]` type linked into the binary, sorted by name.
pub fn registered_entities() -> Vec<&'static EntityMetadata> {
    let mut all: Vec<_> = inventory::iter::<EntityRegistration>
        .into_iter()
        .map(|r| (r.metadata)())
        .collect();
    all.sort_by(|a, b| a.name.cmp(&b.name));
    all
}
