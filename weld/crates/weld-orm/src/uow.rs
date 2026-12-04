//! Unit of work state: managed entries, snapshots and the identity map (synchronous; the
//! asynchronous parts live in `flush` and `em`).

use crate::entity::{addr, Obj};
use crate::error::{Error, Result};
use crate::types::Value;
use std::any::TypeId;
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum State {
    /// Persisted, not yet inserted.
    New,
    /// Loaded or inserted; compared with its snapshot at flush.
    Managed,
    /// Scheduled for deletion.
    Removed,
}

pub(crate) struct Entry {
    pub obj: Obj,
    pub state: State,
    /// The row as of the last load/flush (`None` while new).
    pub snapshot: Option<Vec<Value>>,
    /// Owning many-to-many collections: field → identifier keys at the last load/flush.
    /// Absent when the collection was never loaded.
    pub collections: HashMap<&'static str, Vec<String>>,
}

#[derive(Default)]
pub(crate) struct UnitOfWork {
    entries: HashMap<usize, Entry>,
    /// Addresses in the order entities became known (persist order for inserts).
    order: Vec<usize>,
    identity: HashMap<(TypeId, String), usize>,
}

/// Positions whose values differ (the change set of an update).
pub fn changed_columns(snapshot: &[Value], current: &[Value]) -> Vec<usize> {
    (0..current.len().max(snapshot.len()))
        .filter(|&i| snapshot.get(i) != current.get(i))
        .collect()
}

impl UnitOfWork {
    pub fn entry(&self, address: usize) -> Option<&Entry> {
        self.entries.get(&address)
    }

    pub fn lookup(&self, ty: TypeId, id: &Value) -> Option<&Obj> {
        let a = self.identity.get(&(ty, id.key()))?;
        self.entries.get(a).map(|e| &e.obj)
    }

    /// Entries in a given state, in the order they became known.
    pub fn in_state(&self, state: State) -> Vec<Obj> {
        self.order
            .iter()
            .filter_map(|a| self.entries.get(a))
            .filter(|e| e.state == state)
            .map(|e| e.obj.clone())
            .collect()
    }

    /// Registers an entity read from the database.
    pub fn register_loaded(&mut self, obj: Obj, snapshot: Vec<Value>) -> Result<()> {
        let id = obj.id_value();
        if id.is_null() {
            return Err(Error::InvalidState(format!(
                "a loaded {} has a NULL identifier",
                obj.meta().name
            )));
        }
        let a = addr(&obj);
        self.identity.insert((obj.entity_type(), id.key()), a);
        self.order.push(a);
        self.entries.insert(
            a,
            Entry {
                obj,
                state: State::Managed,
                snapshot: Some(snapshot),
                collections: HashMap::new(),
            },
        );
        Ok(())
    }

    /// `persist()`: schedules a new entity for insertion; re-persisting a removed entity
    /// cancels the removal. Returns true when the entity became new (pre_persist must run).
    pub fn persist(&mut self, obj: &Obj) -> Result<bool> {
        let a = addr(obj);
        if let Some(e) = self.entries.get_mut(&a) {
            if e.state == State::Removed {
                e.state = State::Managed;
            }
            return Ok(false);
        }
        let id = obj.id_value();
        if !id.is_null() {
            if let Some(existing) = self.identity.get(&(obj.entity_type(), id.key())) {
                if *existing != a {
                    return Err(Error::InvalidState(format!(
                        "another {} with identifier {} is already managed",
                        obj.meta().name,
                        id.describe()
                    )));
                }
            }
        }
        self.order.push(a);
        self.entries.insert(
            a,
            Entry {
                obj: obj.clone(),
                state: State::New,
                snapshot: None,
                collections: HashMap::new(),
            },
        );
        Ok(true)
    }

    /// `remove()`: a new entity is simply forgotten, a managed one is scheduled for deletion.
    pub fn remove(&mut self, obj: &Obj) -> Result<()> {
        let a = addr(obj);
        match self.entries.get(&a).map(|e| e.state) {
            Some(State::New) => {
                self.forget(a);
                Ok(())
            }
            Some(_) => {
                self.entries.get_mut(&a).expect("entry exists").state = State::Removed;
                Ok(())
            }
            None => Err(Error::InvalidState(format!(
                "cannot remove a {} that is not managed by this entity manager",
                obj.meta().name
            ))),
        }
    }

    /// `detach()`: stops tracking an entity.
    pub fn forget(&mut self, a: usize) {
        if let Some(e) = self.entries.remove(&a) {
            let id = e.obj.id_value();
            let key = (e.obj.entity_type(), id.key());
            if self.identity.get(&key) == Some(&a) {
                self.identity.remove(&key);
            }
            self.order.retain(|x| *x != a);
        }
    }

    /// Marks an entity inserted or updated by a successful flush.
    pub fn mark_managed(&mut self, obj: &Obj, snapshot: Vec<Value>) {
        let a = addr(obj);
        let id = obj.id_value();
        self.identity.insert((obj.entity_type(), id.key()), a);
        if let Some(e) = self.entries.get_mut(&a) {
            e.state = State::Managed;
            e.snapshot = Some(snapshot);
        }
    }

    pub fn set_collection_snapshot(&mut self, a: usize, field: &'static str, keys: Vec<String>) {
        if let Some(e) = self.entries.get_mut(&a) {
            e.collections.insert(field, keys);
        }
    }

    pub fn contains(&self, a: usize) -> bool {
        self.entries.contains_key(&a)
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn clear(&mut self) {
        *self = UnitOfWork::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn value() -> impl Strategy<Value = Value> {
        prop_oneof![
            Just(Value::Null),
            any::<i64>().prop_map(Value::Int),
            any::<bool>().prop_map(Value::Bool),
            "[a-z]{0,4}".prop_map(Value::String),
        ]
    }

    proptest! {
        /// Comparing a row with itself yields no change; applying the reported positions
        /// of `current` onto `snapshot` reproduces `current` (nothing is missed).
        #[test]
        fn change_sets_are_exact(
            snapshot in prop::collection::vec(value(), 0..8),
            edits in prop::collection::vec((0usize..8, value()), 0..8),
        ) {
            prop_assert!(changed_columns(&snapshot, &snapshot).is_empty());
            let mut current = snapshot.clone();
            for (i, v) in edits {
                if i < current.len() { current[i] = v; }
            }
            let changed = changed_columns(&snapshot, &current);
            let mut rebuilt = snapshot.clone();
            for &i in &changed { rebuilt[i] = current[i].clone(); }
            prop_assert_eq!(&rebuilt, &current);
            for &i in &changed { prop_assert_ne!(&snapshot[i], &current[i]); }
        }
    }
}
