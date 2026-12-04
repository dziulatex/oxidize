//! SQL for the unit of work and loaders, built with sea-query.

use crate::db::{build_for, Statement};
use crate::error::Result;
use crate::metadata::{Column, EntityMetadata};
use crate::platform::{to_expr, Backend};
use crate::types::{DoctrineType, Value};
use sea_query::{Alias, Expr, Func, Order, Query, SelectStatement, SimpleExpr};

pub(crate) fn ident(name: &str) -> Alias {
    Alias::new(name)
}

pub(crate) fn id_column(meta: &EntityMetadata) -> Result<(&str, DoctrineType)> {
    meta.id_field()
        .map(|f| (f.column.as_str(), f.ty))
        .ok_or_else(|| crate::Error::Mapping(format!("{} has no identifier", meta.name)))
}

/// `INSERT INTO table (..) VALUES (..) [RETURNING id]`; `skip` lists positions left out
/// (an identity column whose value the database generates).
pub(crate) fn insert(
    backend: Backend,
    meta: &EntityMetadata,
    columns: &[Column],
    values: &[Value],
    skip: Option<usize>,
    returning: Option<&str>,
) -> Result<Statement> {
    let mut q = Query::insert();
    q.into_table(ident(&meta.table));
    let mut names = Vec::new();
    let mut exprs: Vec<SimpleExpr> = Vec::new();
    for (i, (c, v)) in columns.iter().zip(values).enumerate() {
        if Some(i) == skip {
            continue;
        }
        names.push(ident(&c.name));
        exprs.push(to_expr(v, c.ty, backend)?);
    }
    q.columns(names);
    if exprs.is_empty() {
        // Only an identity column: `INSERT INTO t DEFAULT VALUES`.
        q.or_default_values();
    } else {
        q.values(exprs)
            .map_err(|e| crate::Error::Other(e.to_string()))?;
    }
    if let Some(col) = returning {
        q.returning_col(ident(col));
    }
    Ok(build_for(backend, &q))
}

/// `UPDATE table SET <changed> WHERE id = ?`.
pub(crate) fn update(
    backend: Backend,
    meta: &EntityMetadata,
    columns: &[Column],
    values: &[Value],
    changed: &[usize],
    id: &Value,
) -> Result<Statement> {
    let (id_col, id_ty) = id_column(meta)?;
    let mut q = Query::update();
    q.table(ident(&meta.table));
    for &i in changed {
        let c = &columns[i];
        q.value(ident(&c.name), to_expr(&values[i], c.ty, backend)?);
    }
    q.and_where(Expr::col(ident(id_col)).eq(to_expr(id, id_ty, backend)?));
    Ok(build_for(backend, &q))
}

/// `UPDATE table SET column = value WHERE id = ?` (deferred foreign keys).
pub(crate) fn update_column(
    backend: Backend,
    meta: &EntityMetadata,
    column: &Column,
    value: &Value,
    id: &Value,
) -> Result<Statement> {
    let (id_col, id_ty) = id_column(meta)?;
    let mut q = Query::update();
    q.table(ident(&meta.table))
        .value(ident(&column.name), to_expr(value, column.ty, backend)?)
        .and_where(Expr::col(ident(id_col)).eq(to_expr(id, id_ty, backend)?));
    Ok(build_for(backend, &q))
}

/// `DELETE FROM table WHERE id = ?`.
pub(crate) fn delete(backend: Backend, meta: &EntityMetadata, id: &Value) -> Result<Statement> {
    let (id_col, id_ty) = id_column(meta)?;
    let mut q = Query::delete();
    q.from_table(ident(&meta.table))
        .and_where(Expr::col(ident(id_col)).eq(to_expr(id, id_ty, backend)?));
    Ok(build_for(backend, &q))
}

/// `DELETE FROM join_table WHERE col = ? [AND other = ?]`.
pub(crate) fn delete_join_rows(
    backend: Backend,
    table: &str,
    filters: &[(&str, DoctrineType, &Value)],
) -> Result<Statement> {
    let mut q = Query::delete();
    q.from_table(ident(table));
    for (col, ty, v) in filters {
        q.and_where(Expr::col(ident(col)).eq(to_expr(v, *ty, backend)?));
    }
    Ok(build_for(backend, &q))
}

/// `INSERT INTO join_table (a, b) VALUES (?, ?)`.
pub(crate) fn insert_join_row(
    backend: Backend,
    table: &str,
    cols: [(&str, DoctrineType, &Value); 2],
) -> Result<Statement> {
    let mut q = Query::insert();
    q.into_table(ident(table))
        .columns(cols.iter().map(|(c, _, _)| ident(c)));
    let mut exprs: Vec<SimpleExpr> = Vec::new();
    for (_, ty, v) in cols {
        exprs.push(to_expr(v, ty, backend)?);
    }
    q.values(exprs)
        .map_err(|e| crate::Error::Other(e.to_string()))?;
    Ok(build_for(backend, &q))
}

/// `SELECT nextval('sequence')`.
pub(crate) fn next_sequence_value(backend: Backend, sequence: &str) -> Statement {
    let mut q = Query::select();
    q.expr(Func::cust(ident("nextval")).arg(sequence.to_owned()));
    build_for(backend, &q)
}

/// `SELECT <alias>.<columns> FROM table AS alias`.
pub(crate) fn select_entity(
    meta: &EntityMetadata,
    columns: &[Column],
    alias: &str,
) -> SelectStatement {
    let mut q = Query::select();
    for c in columns {
        q.column((ident(alias), ident(&c.name)));
    }
    q.from_as(ident(&meta.table), ident(alias));
    q
}

/// Adds `alias.column IN (values)`.
pub(crate) fn where_in(
    q: &mut SelectStatement,
    backend: Backend,
    alias: &str,
    column: &str,
    ty: DoctrineType,
    values: &[Value],
) -> Result<()> {
    let params = values
        .iter()
        .map(|v| to_expr(v, ty, backend))
        .collect::<Result<Vec<_>>>()?;
    q.and_where(Expr::col((ident(alias), ident(column))).is_in(params));
    Ok(())
}

/// Adds `ORDER BY alias.column ASC|DESC`.
pub(crate) fn order_by(q: &mut SelectStatement, alias: &str, column: &str, descending: bool) {
    q.order_by(
        (ident(alias), ident(column)),
        if descending { Order::Desc } else { Order::Asc },
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metadata::FieldMapping;

    fn meta() -> (EntityMetadata, Vec<Column>) {
        let mut id = FieldMapping::new("id", "id", DoctrineType::Integer);
        id.id = true;
        let m = EntityMetadata {
            class: "Order".into(),
            name: "Order".into(),
            table: "order".into(),
            fields: vec![
                id,
                FieldMapping::new("total", "total", DoctrineType::Decimal),
            ],
            ..Default::default()
        };
        let cols = m.row_columns(|_| DoctrineType::Integer);
        (m, cols)
    }

    #[test]
    fn insert_skips_identity_and_returns_it() {
        let (m, cols) = meta();
        let s = insert(
            Backend::Postgres,
            &m,
            &cols,
            &[Value::Null, Value::Int(5)],
            Some(0),
            Some("id"),
        )
        .unwrap();
        assert_eq!(
            s.sql,
            r#"INSERT INTO "order" ("total") VALUES ($1) RETURNING "id""#
        );
        assert_eq!(s.values.len(), 1);
    }

    #[test]
    fn update_sets_only_changed_columns() {
        let (m, cols) = meta();
        let s = update(
            Backend::Sqlite,
            &m,
            &cols,
            &[Value::Int(1), Value::Int(9)],
            &[1],
            &Value::Int(1),
        )
        .unwrap();
        assert_eq!(s.sql, r#"UPDATE "order" SET "total" = ? WHERE "id" = ?"#);
    }

    #[test]
    fn identity_only_rows_use_default_values() {
        let mut id = FieldMapping::new("id", "id", DoctrineType::Integer);
        id.id = true;
        let m = EntityMetadata {
            name: "T".into(),
            table: "t".into(),
            fields: vec![id],
            ..Default::default()
        };
        let cols = m.row_columns(|_| DoctrineType::Integer);
        let s = insert(
            Backend::Sqlite,
            &m,
            &cols,
            &[Value::Null],
            Some(0),
            Some("id"),
        )
        .unwrap();
        assert_eq!(s.sql, r#"INSERT INTO "t" DEFAULT VALUES RETURNING "id""#);
    }
}
