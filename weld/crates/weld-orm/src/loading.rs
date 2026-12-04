//! Explicit eager loading (`with("customer")`, `em.load(&orders, "items.product")`): one
//! batched `IN (..)` query per association and level, results go through the identity map.
//!
//! Lock order: an entity guard is never held while the unit-of-work lock is taken.

use crate::entity::{addr, Collection, Entity, Handle, InverseRef, Ref};
use crate::error::{Error, Result};
use crate::flush::join_table_for;
use crate::sql::{self, ident};
use crate::types::Value;
use crate::EntityManager;
use sea_query::{Expr, JoinType};
use std::collections::HashMap;

const CHUNK: usize = 500;

/// Loads `path` (dot-separated association names) for `items`.
pub(crate) async fn load_path<T: Entity>(
    em: &EntityManager,
    items: &[Handle<T>],
    path: &str,
) -> Result<()> {
    if items.is_empty() || path.is_empty() {
        return Ok(());
    }
    let (head, rest) = match path.split_once('.') {
        Some((h, r)) => (h, Some(r)),
        None => (path, None),
    };
    T::eager_load(em, items, head, rest).await
}

fn unknown<T: Entity>(field: &str) -> Error {
    Error::Mapping(format!(
        "{} has no association named '{field}'",
        T::metadata().name
    ))
}

/// Error for `eager_load` dispatch on an unknown name (used by generated code).
pub fn unknown_association<T: Entity>(field: &str) -> Error {
    unknown::<T>(field)
}

fn dedupe<T: Entity>(handles: impl IntoIterator<Item = Handle<T>>) -> Vec<Handle<T>> {
    let mut seen = std::collections::HashSet::new();
    handles
        .into_iter()
        .filter(|h| seen.insert(addr(&h.obj())))
        .collect()
}

fn unique_ids<T: Entity>(items: &[Handle<T>]) -> Vec<Value> {
    let mut ids: Vec<Value> = Vec::new();
    for h in items {
        let id = h.id();
        if !id.is_null() && !ids.contains(&id) {
            ids.push(id);
        }
    }
    ids
}

async fn fetch_by_ids<T: Entity>(em: &EntityManager, ids: &[Value]) -> Result<Vec<Handle<T>>> {
    let meta = T::metadata();
    let (id_col, id_ty) = sql::id_column(meta)?;
    let mut out = Vec::new();
    for chunk in ids.chunks(CHUNK) {
        let mut q = sql::select_entity(meta, T::columns(), "t0");
        sql::where_in(&mut q, em.database().backend(), "t0", id_col, id_ty, chunk)?;
        out.extend(em.fetch_entities::<T>(&em.database().build(&q)).await?);
    }
    Ok(out)
}

/// Owning to-one (`many_to_one`, owning `one_to_one`).
pub async fn load_to_one<S: Entity, T: Entity>(
    em: &EntityManager,
    items: &[Handle<S>],
    access: fn(&mut S) -> &mut Ref<T>,
    rest: Option<&str>,
) -> Result<()> {
    let mut targets = Vec::new();
    let mut wanted: Vec<Value> = Vec::new();
    for h in items {
        let mut guard = h.write();
        let r = access(&mut guard);
        match r.get() {
            Some(t) => targets.push(t.clone()),
            None => {
                let id = r.id();
                if !id.is_null() && !wanted.contains(&id) {
                    wanted.push(id);
                }
            }
        }
    }
    let mut found: HashMap<String, Handle<T>> = HashMap::new();
    let mut missing = Vec::new();
    for id in wanted {
        match em.managed::<T>(&id) {
            Some(h) => {
                found.insert(id.key(), h);
            }
            None => missing.push(id),
        }
    }
    for h in fetch_by_ids::<T>(em, &missing).await? {
        found.insert(h.id().key(), h);
    }
    for h in items {
        let mut guard = h.write();
        let r = access(&mut guard);
        if r.get().is_none() {
            if let Some(t) = found.get(&r.id().key()) {
                r.attach(t.clone());
                targets.push(t.clone());
            }
        }
    }
    if let Some(rest) = rest {
        load_path(em, &dedupe(targets), rest).await?;
    }
    Ok(())
}

/// The foreign-key column on `T` that points back to `S` through `mapped_by`.
fn back_reference<S: Entity, T: Entity>(field: &str) -> Result<(usize, String)> {
    let assoc = S::metadata()
        .association(field)
        .ok_or_else(|| unknown::<S>(field))?;
    let mapped_by = assoc.mapped_by.as_deref().ok_or_else(|| {
        Error::Mapping(format!("{}#{field} has no mapped_by", S::metadata().name))
    })?;
    let t_meta = T::metadata();
    let k = t_meta
        .associations
        .iter()
        .position(|a| a.field == mapped_by)
        .ok_or_else(|| unknown::<T>(mapped_by))?;
    let col = T::columns()
        .iter()
        .position(|c| c.association == Some(k))
        .ok_or_else(|| {
            Error::Mapping(format!(
                "{}#{mapped_by} is not an owning to-one association",
                t_meta.name
            ))
        })?;
    Ok((col, T::columns()[col].name.clone()))
}

/// Children of `items` through `T.<mapped_by>`, grouped by parent key.
async fn fetch_children<S: Entity, T: Entity>(
    em: &EntityManager,
    items: &[Handle<S>],
    field: &str,
) -> Result<(Vec<Handle<T>>, HashMap<String, Vec<Handle<T>>>)> {
    let (fk_index, fk_col) = back_reference::<S, T>(field)?;
    let fk_ty = T::columns()[fk_index].ty;
    let assoc = S::metadata()
        .association(field)
        .ok_or_else(|| unknown::<S>(field))?;
    let ids = unique_ids(items);
    let mut all = Vec::new();
    let mut groups: HashMap<String, Vec<Handle<T>>> = HashMap::new();
    for chunk in ids.chunks(CHUNK) {
        let mut q = sql::select_entity(T::metadata(), T::columns(), "t0");
        sql::where_in(&mut q, em.database().backend(), "t0", &fk_col, fk_ty, chunk)?;
        for (f, dir) in &assoc.order_by {
            if let Some(m) = T::metadata().field(f) {
                sql::order_by(&mut q, "t0", &m.column, dir.eq_ignore_ascii_case("desc"));
            }
        }
        let (id_col, _) = sql::id_column(T::metadata())?;
        sql::order_by(&mut q, "t0", id_col, false);
        let rows = em.fetch_rows(&em.database().build(&q)).await?;
        for row in &rows {
            let child = em.hydrate::<T>(row, 0)?;
            let parent = row.get(fk_index, fk_ty)?;
            groups.entry(parent.key()).or_default().push(child.clone());
            all.push(child);
        }
    }
    Ok((all, groups))
}

/// Inverse `one_to_many`.
pub async fn load_one_to_many<S: Entity, T: Entity>(
    em: &EntityManager,
    items: &[Handle<S>],
    field: &str,
    access: fn(&mut S) -> &mut Collection<T>,
    rest: Option<&str>,
) -> Result<()> {
    let (all, mut groups) = fetch_children::<S, T>(em, items, field).await?;
    for h in items {
        let key = h.id().key();
        let children = groups.remove(&key).unwrap_or_default();
        access(&mut h.write()).set_loaded(children);
    }
    if let Some(rest) = rest {
        load_path(em, &dedupe(all), rest).await?;
    }
    Ok(())
}

/// Inverse `one_to_one` (`mapped_by`).
pub async fn load_inverse_one_to_one<S: Entity, T: Entity>(
    em: &EntityManager,
    items: &[Handle<S>],
    field: &str,
    access: fn(&mut S) -> &mut InverseRef<T>,
    rest: Option<&str>,
) -> Result<()> {
    let (all, mut groups) = fetch_children::<S, T>(em, items, field).await?;
    for h in items {
        let key = h.id().key();
        let child = groups.remove(&key).and_then(|v| v.into_iter().next());
        access(&mut h.write()).set_loaded(child);
    }
    if let Some(rest) = rest {
        load_path(em, &dedupe(all), rest).await?;
    }
    Ok(())
}

/// `many_to_many`, owning or inverse. Owning collections get a snapshot for flush diffs.
pub async fn load_many_to_many<S: Entity, T: Entity>(
    em: &EntityManager,
    items: &[Handle<S>],
    field: &'static str,
    access: fn(&mut S) -> &mut Collection<T>,
    rest: Option<&str>,
) -> Result<()> {
    let assoc = S::metadata()
        .association(field)
        .ok_or_else(|| unknown::<S>(field))?;
    let (jt, own_col, other_col) = join_table_for(&S::metadata().name, assoc)?;
    let (t_id, _) = sql::id_column(T::metadata())?;
    let ids = unique_ids(items);
    let backend = em.database().backend();
    let mut all = Vec::new();
    let mut groups: HashMap<String, Vec<Handle<T>>> = HashMap::new();
    for chunk in ids.chunks(CHUNK) {
        let mut q = sea_query::Query::select();
        q.column((ident("j"), ident(&own_col)));
        for c in T::columns() {
            q.column((ident("t0"), ident(&c.name)));
        }
        q.from_as(ident(&T::metadata().table), ident("t0")).join_as(
            JoinType::InnerJoin,
            ident(&jt.name),
            ident("j"),
            Expr::col((ident("j"), ident(&other_col))).equals((ident("t0"), ident(t_id))),
        );
        sql::where_in(&mut q, backend, "j", &own_col, S::id_type(), chunk)?;
        sql::order_by(&mut q, "t0", t_id, false);
        for row in &em.fetch_rows(&em.database().build(&q)).await? {
            let owner = row.get(0, S::id_type())?;
            let child = em.hydrate::<T>(row, 1)?;
            groups.entry(owner.key()).or_default().push(child.clone());
            all.push(child);
        }
    }
    for h in items {
        let key = h.id().key();
        let children = groups.remove(&key).unwrap_or_default();
        let keys: Vec<String> = children.iter().map(|c| c.id().key()).collect();
        access(&mut h.write()).set_loaded(children);
        if assoc.owning {
            em.inner
                .uow
                .lock()
                .set_collection_snapshot(addr(&h.obj()), field, keys);
        }
    }
    if let Some(rest) = rest {
        load_path(em, &dedupe(all), rest).await?;
    }
    Ok(())
}
