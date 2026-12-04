//! `EntityManager::flush`: inserts in commit order, updates from snapshot diffs, owning
//! many-to-many collection changes, then deletes in reverse dependency order, all inside
//! one transaction (Doctrine's `UnitOfWork::commit`).

use crate::commit_order::{self, Edge};
use crate::db::{self, Conn, Tx};
use crate::entity::{addr, registered_entities, Obj};
use crate::error::{Error, Result};
use crate::metadata::{AssociationKind, AssociationMapping, IdGenerator, JoinTable};
use crate::platform::Backend;
use crate::sql;
use crate::types::{DoctrineType, Value};
use crate::uow::{changed_columns, State};
use crate::EntityManager;
use std::collections::HashMap;

/// What a successful flush applies to the unit of work after commit.
#[derive(Default)]
struct Outcome {
    managed: Vec<Obj>,
    collections: Vec<(usize, &'static str, Vec<String>)>,
    deleted: Vec<usize>,
    generated: Vec<Obj>,
}

struct Plan {
    inserts: Vec<Obj>,
    updates: Vec<(Obj, Vec<crate::types::Value>)>,
    removals: Vec<Obj>,
    collection_snapshots: HashMap<usize, HashMap<&'static str, Vec<String>>>,
}

fn invalid(msg: String) -> Error {
    Error::InvalidState(msg)
}

/// Join table and (owner column, other column) for a many-to-many seen from `assoc`'s side.
pub(crate) fn join_table_for(
    owner: &str,
    assoc: &AssociationMapping,
) -> Result<(JoinTable, String, String)> {
    let (jt, flipped) = if assoc.owning {
        (assoc.join_table.clone(), false)
    } else {
        let mapped_by = assoc.mapped_by.as_deref().unwrap_or_default();
        let target = registered_entities()
            .into_iter()
            .find(|m| m.name == assoc.target_name)
            .ok_or_else(|| Error::Mapping(format!("unknown entity {}", assoc.target_name)))?;
        (
            target
                .association(mapped_by)
                .and_then(|a| a.join_table.clone()),
            true,
        )
    };
    let jt =
        jt.ok_or_else(|| Error::Mapping(format!("{owner}#{} has no join table", assoc.field)))?;
    let (a, b) = (
        jt.join_columns[0].name.clone(),
        jt.inverse_join_columns[0].name.clone(),
    );
    Ok(if flipped { (jt, b, a) } else { (jt, a, b) })
}

/// The identifier type of an association's target, from the entity registry.
pub(crate) fn target_id_type(assoc: &AssociationMapping) -> Result<DoctrineType> {
    registered_entities()
        .into_iter()
        .find(|m| m.name == assoc.target_name)
        .and_then(|m| m.id_field().map(|f| f.ty))
        .ok_or_else(|| Error::Mapping(format!("unknown entity {}", assoc.target_name)))
}

impl EntityManager {
    /// Writes every pending change in one transaction (the explicit one when active).
    /// On failure the transaction is rolled back, generated identifiers are reset and the
    /// unit of work keeps its pending changes.
    pub async fn flush(&self) -> Result<()> {
        let _serial = self.inner.flush_lock.lock().await;
        let plan = self.plan()?;
        if plan.inserts.is_empty()
            && plan.updates.is_empty()
            && plan.removals.is_empty()
            && !self.has_collection_work(&plan)?
        {
            return Ok(());
        }
        let mut tx_slot = self.inner.tx.lock().await;
        let own = tx_slot.is_none();
        if own {
            *tx_slot = Some(self.inner.db.begin().await?);
        }
        let mut outcome = Outcome::default();
        let result = self
            .execute_plan(tx_slot.as_mut().expect("transaction"), &plan, &mut outcome)
            .await;
        let result = match (result, own) {
            (Ok(()), true) => tx_slot.take().expect("transaction").commit().await,
            (Ok(()), false) => Ok(()),
            (Err(e), true) => {
                let _ = tx_slot.take().expect("transaction").rollback().await;
                Err(e)
            }
            (Err(e), false) => Err(e),
        };
        if let Err(e) = result {
            for obj in &outcome.generated {
                let _ = obj.set_id_value(Value::Null);
            }
            return Err(e);
        }
        let mut uow = self.inner.uow.lock();
        for obj in &outcome.managed {
            uow.mark_managed(obj, obj.to_columns()?);
        }
        for (a, field, keys) in outcome.collections {
            uow.set_collection_snapshot(a, field, keys);
        }
        for a in outcome.deleted {
            uow.forget(a);
        }
        Ok(())
    }

    fn has_collection_work(&self, plan: &Plan) -> Result<bool> {
        let uow = self.inner.uow.lock();
        for obj in uow.in_state(State::Managed) {
            for c in obj.collections() {
                if !c.loaded {
                    continue;
                }
                let current: Vec<String> = c.items.iter().map(|o| o.id_value().key()).collect();
                let before = plan
                    .collection_snapshots
                    .get(&addr(&obj))
                    .and_then(|m| m.get(c.field));
                if before.map(|b| !same_set(b, &current)).unwrap_or(true) {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }

    /// Collects the work under the unit-of-work lock and validates relations.
    fn plan(&self) -> Result<Plan> {
        let uow = self.inner.uow.lock();
        let inserts = uow.in_state(State::New);
        let managed = uow.in_state(State::Managed);
        let removals = uow.in_state(State::Removed);
        for obj in inserts.iter().chain(&managed) {
            for r in obj.refs() {
                if let Some(target) = &r.handle {
                    if !uow.contains(addr(target)) && target.id_value().is_null() {
                        return Err(invalid(format!(
                            "a new entity was found through the relationship '{}#{}' that was not \
                             persisted; call persist() on the {} first",
                            obj.meta().name,
                            r.field,
                            target.meta().name
                        )));
                    }
                }
            }
            for c in obj.collections() {
                for item in &c.items {
                    if !uow.contains(addr(item)) && item.id_value().is_null() {
                        return Err(invalid(format!(
                            "a new entity was found in the collection '{}#{}' that was not persisted",
                            obj.meta().name, c.field
                        )));
                    }
                }
            }
        }
        let mut collection_snapshots = HashMap::new();
        let mut updates = Vec::new();
        for obj in managed {
            let entry = uow.entry(addr(&obj)).expect("managed entry");
            collection_snapshots.insert(addr(&obj), entry.collections.clone());
            updates.push((obj.clone(), entry.snapshot.clone().unwrap_or_default()));
        }
        Ok(Plan {
            inserts,
            updates,
            removals,
            collection_snapshots,
        })
    }

    async fn execute_plan(&self, tx: &mut Tx, plan: &Plan, out: &mut Outcome) -> Result<()> {
        let backend = self.inner.db.backend();
        self.run_inserts(tx, backend, &plan.inserts, out).await?;
        for (obj, snapshot) in &plan.updates {
            run_update(tx, backend, obj, snapshot, out).await?;
        }
        for obj in plan
            .inserts
            .iter()
            .chain(plan.updates.iter().map(|(o, _)| o))
        {
            let before = plan.collection_snapshots.get(&addr(obj));
            sync_collections(tx, backend, obj, before, out).await?;
        }
        run_deletes(tx, backend, &plan.removals, out).await
    }

    async fn run_inserts(
        &self,
        tx: &mut Tx,
        backend: Backend,
        news: &[Obj],
        out: &mut Outcome,
    ) -> Result<()> {
        let index: HashMap<usize, usize> =
            news.iter().enumerate().map(|(i, o)| (addr(o), i)).collect();
        let mut edges = Vec::new();
        let mut edge_info = Vec::new();
        for (i, obj) in news.iter().enumerate() {
            for r in obj.refs() {
                let Some(j) = r.handle.as_ref().and_then(|t| index.get(&addr(t))) else {
                    continue;
                };
                let assoc = obj.meta().association(r.field).expect("mapped association");
                let nullable = assoc.join_column().map(|jc| jc.nullable).unwrap_or(true);
                edges.push(Edge {
                    before: *j,
                    after: i,
                    nullable,
                });
                edge_info.push((i, r.field));
            }
        }
        let order = commit_order::sort(news.len(), &edges).map_err(|cycle| {
            let names: Vec<&str> = cycle
                .iter()
                .map(|&i| news[i].meta().name.as_str())
                .collect();
            invalid(format!(
                "circular non-nullable foreign keys between new entities: {}",
                names.join(", ")
            ))
        })?;
        let deferred: Vec<(usize, &'static str)> =
            order.deferred.iter().map(|&e| edge_info[e]).collect();
        for &i in &order.order {
            let obj = &news[i];
            let meta = obj.meta();
            let columns = obj.row_columns();
            let id_index = meta
                .id_column_index()
                .ok_or_else(|| Error::Mapping(format!("{} has no identifier", meta.name)))?;
            let mut identity = false;
            if obj.id_value().is_null() {
                match meta.id_generator {
                    IdGenerator::Identity => identity = true,
                    IdGenerator::Sequence => {
                        let seq = meta
                            .sequence
                            .as_ref()
                            .map(|s| s.name.clone())
                            .unwrap_or_else(|| {
                                format!("{}_{}_seq", meta.table, columns[id_index].name)
                            });
                        let rows =
                            db::fetch(Conn::Tx(tx), &sql::next_sequence_value(backend, &seq))
                                .await?;
                        let row = rows
                            .first()
                            .ok_or_else(|| invalid(format!("nextval('{seq}') returned nothing")))?;
                        obj.set_id_value(row.get(0, DoctrineType::Bigint)?)?;
                        out.generated.push(obj.clone());
                    }
                    IdGenerator::Uuid => {
                        obj.set_id_value(Value::Uuid(uuid::Uuid::now_v7()))?;
                        out.generated.push(obj.clone());
                    }
                    IdGenerator::None | IdGenerator::Custom => {
                        return Err(invalid(format!(
                            "{} has no identifier and no generator; assign one before flush",
                            meta.name
                        )))
                    }
                }
            }
            let mut values = obj.to_columns()?;
            for (node, field) in &deferred {
                if *node == i {
                    let k = meta
                        .associations
                        .iter()
                        .position(|a| a.field == *field)
                        .expect("association");
                    if let Some(c) = columns.iter().position(|c| c.association == Some(k)) {
                        values[c] = Value::Null;
                    }
                }
            }
            let id_col = columns[id_index].name.clone();
            let stmt = sql::insert(
                backend,
                meta,
                columns,
                &values,
                identity.then_some(id_index),
                identity.then_some(id_col.as_str()),
            )?;
            if identity {
                let rows = db::fetch(Conn::Tx(tx), &stmt).await?;
                let row = rows.first().ok_or_else(|| {
                    invalid(format!("INSERT INTO {} returned no identifier", meta.table))
                })?;
                obj.set_id_value(row.get(0, columns[id_index].ty)?)?;
                out.generated.push(obj.clone());
            } else {
                db::execute(Conn::Tx(tx), &stmt).await?;
            }
            out.managed.push(obj.clone());
        }
        for (node, field) in deferred {
            let obj = &news[node];
            let meta = obj.meta();
            let k = meta
                .associations
                .iter()
                .position(|a| a.field == field)
                .expect("association");
            let columns = obj.row_columns();
            let c = columns
                .iter()
                .position(|c| c.association == Some(k))
                .expect("join column");
            let values = obj.to_columns()?;
            let stmt = sql::update_column(backend, meta, &columns[c], &values[c], &obj.id_value())?;
            db::execute(Conn::Tx(tx), &stmt).await?;
        }
        Ok(())
    }
}

async fn run_update(
    tx: &mut Tx,
    backend: Backend,
    obj: &Obj,
    snapshot: &[Value],
    out: &mut Outcome,
) -> Result<()> {
    let current = obj.to_columns()?;
    if changed_columns(snapshot, &current).is_empty() {
        return Ok(());
    }
    obj.pre_update();
    let current = obj.to_columns()?;
    let changed = changed_columns(snapshot, &current);
    let meta = obj.meta();
    let id_index = meta.id_column_index().expect("identifier");
    if changed.contains(&id_index) {
        return Err(invalid(format!(
            "the identifier of a managed {} cannot change",
            meta.name
        )));
    }
    let stmt = sql::update(
        backend,
        meta,
        obj.row_columns(),
        &current,
        &changed,
        &snapshot[id_index],
    )?;
    db::execute(Conn::Tx(tx), &stmt).await?;
    out.managed.push(obj.clone());
    Ok(())
}

fn same_set(a: &[String], b: &[String]) -> bool {
    let mut a = a.to_vec();
    let mut b = b.to_vec();
    a.sort();
    b.sort();
    a == b
}

async fn sync_collections(
    tx: &mut Tx,
    backend: Backend,
    obj: &Obj,
    before: Option<&HashMap<&'static str, Vec<String>>>,
    out: &mut Outcome,
) -> Result<()> {
    let meta = obj.meta();
    let owner_id = obj.id_value();
    let id_ty = meta
        .id_field()
        .map(|f| f.ty)
        .unwrap_or(DoctrineType::Integer);
    let is_new = before.is_none();
    for c in obj.collections() {
        if !c.loaded {
            if !c.items.is_empty() {
                return Err(invalid(format!(
                    "{}#{} was modified without being loaded; load it with with(\"{}\") first",
                    meta.name, c.field, c.field
                )));
            }
            continue;
        }
        let assoc = meta.association(c.field).expect("association");
        let (jt, own_col, other_col) = join_table_for(&meta.name, assoc)?;
        let target_ty = target_id_type(assoc)?;
        let current: Vec<(String, Value)> = c
            .items
            .iter()
            .map(|o| (o.id_value().key(), o.id_value()))
            .collect();
        let previous = before.and_then(|m| m.get(c.field));
        let mut removed: Vec<String> = Vec::new();
        match previous {
            Some(prev) => {
                removed = prev
                    .iter()
                    .filter(|k| !current.iter().any(|(c, _)| c == *k))
                    .cloned()
                    .collect()
            }
            None if !is_new => {
                // A loaded collection with no snapshot was replaced: rewrite it.
                let stmt =
                    sql::delete_join_rows(backend, &jt.name, &[(&own_col, id_ty, &owner_id)])?;
                db::execute(Conn::Tx(tx), &stmt).await?;
            }
            None => {}
        }
        for key in &removed {
            let other = key_to_value(key);
            let stmt = sql::delete_join_rows(
                backend,
                &jt.name,
                &[
                    (&own_col, id_ty, &owner_id),
                    (&other_col, target_ty, &other),
                ],
            )?;
            db::execute(Conn::Tx(tx), &stmt).await?;
        }
        for (key, value) in &current {
            if previous.map(|p| p.contains(key)).unwrap_or(false) {
                continue;
            }
            let stmt = sql::insert_join_row(
                backend,
                &jt.name,
                [(&own_col, id_ty, &owner_id), (&other_col, target_ty, value)],
            )?;
            db::execute(Conn::Tx(tx), &stmt).await?;
        }
        out.collections.push((
            addr(obj),
            c.field,
            current.into_iter().map(|(k, _)| k).collect(),
        ));
    }
    Ok(())
}

/// Inverse of [`Value::key`] for identifier values (integers, strings, uuids).
pub(crate) fn key_to_value(key: &str) -> Value {
    if let Some(i) = key.strip_prefix("i:").and_then(|s| s.parse().ok()) {
        Value::Int(i)
    } else if let Some(u) = key
        .strip_prefix("u:")
        .and_then(|s| uuid::Uuid::parse_str(s).ok())
    {
        Value::Uuid(u)
    } else {
        Value::String(key.strip_prefix("s:").unwrap_or(key).to_owned())
    }
}

async fn run_deletes(
    tx: &mut Tx,
    backend: Backend,
    removals: &[Obj],
    out: &mut Outcome,
) -> Result<()> {
    let rows: Vec<Vec<Value>> = removals
        .iter()
        .map(|o| o.to_columns())
        .collect::<Result<_>>()?;
    let mut edges = Vec::new();
    let mut edge_info = Vec::new();
    for (i, obj) in removals.iter().enumerate() {
        for (c, col) in obj.row_columns().iter().enumerate() {
            let Some(k) = col.association else { continue };
            let assoc = &obj.meta().associations[k];
            let fk = &rows[i][c];
            if fk.is_null() {
                continue;
            }
            for (j, other) in removals.iter().enumerate() {
                if other.meta().name == assoc.target_name && other.id_value() == *fk {
                    // Delete the referencing row (i) before the referenced one (j).
                    edges.push(Edge {
                        before: i,
                        after: j,
                        nullable: col.nullable,
                    });
                    edge_info.push((i, c));
                }
            }
        }
    }
    let order = commit_order::sort(removals.len(), &edges).map_err(|_| {
        invalid("circular non-nullable foreign keys between removed entities".into())
    })?;
    for &e in &order.deferred {
        let (i, c) = edge_info[e];
        let obj = &removals[i];
        let stmt = sql::update_column(
            backend,
            obj.meta(),
            &obj.row_columns()[c],
            &Value::Null,
            &obj.id_value(),
        )?;
        db::execute(Conn::Tx(tx), &stmt).await?;
    }
    for &i in &order.order {
        let obj = &removals[i];
        let meta = obj.meta();
        let id = obj.id_value();
        let id_ty = meta
            .id_field()
            .map(|f| f.ty)
            .unwrap_or(DoctrineType::Integer);
        for assoc in meta
            .associations
            .iter()
            .filter(|a| a.kind == AssociationKind::ManyToMany)
        {
            let (jt, own_col, _) = join_table_for(&meta.name, assoc)?;
            let stmt = sql::delete_join_rows(backend, &jt.name, &[(&own_col, id_ty, &id)])?;
            db::execute(Conn::Tx(tx), &stmt).await?;
        }
        db::execute(Conn::Tx(tx), &sql::delete(backend, meta, &id)?).await?;
        out.deleted.push(addr(obj));
    }
    Ok(())
}
