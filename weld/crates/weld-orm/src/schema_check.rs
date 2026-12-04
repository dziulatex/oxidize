//! `schema_check`: compares entity mappings with Doctrine's exported metadata or with the
//! live database schema, and reports every difference.

use crate::db::{Database, Statement};
use crate::error::Result;
use crate::metadata::{AssociationKind, EntityMetadata, MetadataDocument};
use crate::platform::Backend;
use crate::types::{DoctrineType, TypeFamily};
use std::collections::BTreeMap;
use std::fmt;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Severity {
    /// Same storage, different declaration (e.g. `datetime` vs `datetime_immutable`).
    Warning,
    /// PHP and Rust would read or write the data differently, or SQL would fail.
    Error,
}

/// One difference.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Difference {
    pub severity: Severity,
    pub table: String,
    pub column: Option<String>,
    pub message: String,
}

impl fmt::Display for Difference {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let level = if self.severity == Severity::Error {
            "error"
        } else {
            "warning"
        };
        match &self.column {
            Some(c) => write!(f, "{level}: {}.{c}: {}", self.table, self.message),
            None => write!(f, "{level}: {}: {}", self.table, self.message),
        }
    }
}

struct Report(Vec<Difference>);

impl Report {
    fn add(&mut self, severity: Severity, table: &str, column: Option<&str>, message: String) {
        self.0.push(Difference {
            severity,
            table: table.into(),
            column: column.map(Into::into),
            message,
        });
    }
}

/// A column as expected by a mapping: name, type, nullability.
#[derive(Clone, Debug)]
struct Expected {
    name: String,
    ty: DoctrineType,
    nullable: bool,
    length: Option<u32>,
    precision: Option<u32>,
    scale: Option<u32>,
}

fn id_type_of(all: &[&EntityMetadata], name: &str) -> DoctrineType {
    all.iter()
        .find(|m| m.name == name)
        .and_then(|m| m.id_field().map(|f| f.ty))
        .unwrap_or(DoctrineType::Integer)
}

fn expected_columns(m: &EntityMetadata, all: &[&EntityMetadata]) -> Vec<Expected> {
    let mut out: Vec<Expected> = m
        .fields
        .iter()
        .map(|f| Expected {
            name: f.column.clone(),
            ty: f.ty,
            nullable: f.nullable,
            length: f.length,
            precision: f.precision,
            scale: f.scale,
        })
        .collect();
    for a in &m.associations {
        if let Some(jc) = a.join_column() {
            out.push(Expected {
                name: jc.name.clone(),
                ty: id_type_of(all, &a.target_name),
                nullable: jc.nullable,
                length: None,
                precision: None,
                scale: None,
            });
        }
    }
    out
}

/// Join tables: name → (column, type) pairs.
fn join_tables(
    m: &EntityMetadata,
    all: &[&EntityMetadata],
) -> Vec<(String, Vec<(String, DoctrineType)>)> {
    m.associations
        .iter()
        .filter(|a| a.kind == AssociationKind::ManyToMany && a.owning)
        .filter_map(|a| {
            let jt = a.join_table.as_ref()?;
            let own = id_type_of(all, &m.name);
            let other = id_type_of(all, &a.target_name);
            let mut cols: Vec<(String, DoctrineType)> = jt
                .join_columns
                .iter()
                .map(|c| (c.name.clone(), own))
                .collect();
            cols.extend(
                jt.inverse_join_columns
                    .iter()
                    .map(|c| (c.name.clone(), other)),
            );
            Some((jt.name.clone(), cols))
        })
        .collect()
}

/// Compares Rust mappings (`registered_entities()`) with Doctrine's metadata export.
pub fn compare_with_doctrine(
    rust: &[&EntityMetadata],
    doctrine: &MetadataDocument,
) -> Vec<Difference> {
    let mut r = Report(Vec::new());
    let php: Vec<&EntityMetadata> = doctrine.entities.iter().collect();
    for p in &php {
        let Some(rs) = rust.iter().find(|m| m.table == p.table) else {
            r.add(
                Severity::Error,
                &p.table,
                None,
                format!("Doctrine entity {} has no Rust entity", p.name),
            );
            continue;
        };
        if rs.id_generator != p.id_generator {
            r.add(
                Severity::Error,
                &p.table,
                None,
                format!(
                    "id generator: Doctrine {:?}, Rust {:?}",
                    p.id_generator, rs.id_generator
                ),
            );
        }
        let pc = expected_columns(p, &php);
        let rc = expected_columns(rs, rust);
        for e in &pc {
            let Some(x) = rc.iter().find(|c| c.name == e.name) else {
                r.add(
                    Severity::Error,
                    &p.table,
                    Some(&e.name),
                    "column missing in the Rust entity".into(),
                );
                continue;
            };
            if x.ty != e.ty {
                let sev = if x.ty.family() == e.ty.family() && !(x.ty.family() == TypeFamily::Uuid)
                {
                    Severity::Warning
                } else {
                    Severity::Error
                };
                r.add(
                    sev,
                    &p.table,
                    Some(&e.name),
                    format!("type: Doctrine {}, Rust {}", e.ty, x.ty),
                );
            }
            if x.nullable != e.nullable {
                r.add(
                    Severity::Error,
                    &p.table,
                    Some(&e.name),
                    format!("nullable: Doctrine {}, Rust {}", e.nullable, x.nullable),
                );
            }
            for (what, d, rv) in [
                ("length", e.length, x.length),
                ("precision", e.precision, x.precision),
                ("scale", e.scale, x.scale),
            ] {
                if d.is_some() && d != rv {
                    r.add(
                        Severity::Warning,
                        &p.table,
                        Some(&e.name),
                        format!("{what}: Doctrine {d:?}, Rust {rv:?}"),
                    );
                }
            }
        }
        for x in &rc {
            if !pc.iter().any(|c| c.name == x.name) {
                r.add(
                    Severity::Error,
                    &p.table,
                    Some(&x.name),
                    "column mapped in Rust but not in Doctrine".into(),
                );
            }
        }
        let pj = join_tables(p, &php);
        let rj = join_tables(rs, rust);
        for (t, cols) in &pj {
            match rj.iter().find(|(n, _)| n == t) {
                None => r.add(
                    Severity::Error,
                    t,
                    None,
                    format!("join table of {} missing in Rust", p.name),
                ),
                Some((_, rcols)) => {
                    let names = |v: &Vec<(String, DoctrineType)>| {
                        v.iter().map(|c| c.0.clone()).collect::<Vec<_>>()
                    };
                    if names(cols) != names(rcols) {
                        r.add(
                            Severity::Error,
                            t,
                            None,
                            format!(
                                "join columns: Doctrine {:?}, Rust {:?}",
                                names(cols),
                                names(rcols)
                            ),
                        );
                    }
                }
            }
        }
    }
    for rs in rust {
        if !php.iter().any(|p| p.table == rs.table) {
            r.add(
                Severity::Error,
                &rs.table,
                None,
                format!("Rust entity {} has no Doctrine entity", rs.name),
            );
        }
    }
    r.0
}

/// A column of the live database.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DbColumn {
    pub name: String,
    pub data_type: String,
    pub nullable: bool,
}

/// Reads tables and columns (PostgreSQL: current schema; SQLite: `pragma_table_info`).
pub async fn introspect(db: &Database) -> Result<BTreeMap<String, Vec<DbColumn>>> {
    let mut out: BTreeMap<String, Vec<DbColumn>> = BTreeMap::new();
    let sql = match db.backend() {
        Backend::Postgres => "SELECT table_name::text, column_name::text, data_type::text, (is_nullable = 'YES') \
             FROM information_schema.columns WHERE table_schema = current_schema() ORDER BY table_name, ordinal_position",
        Backend::Sqlite => "SELECT m.name, p.name, p.type, (p.\"notnull\" = 0 AND p.pk = 0) FROM sqlite_master m \
             JOIN pragma_table_info(m.name) p WHERE m.type = 'table' AND m.name NOT LIKE 'sqlite_%' ORDER BY m.name, p.cid",
    };
    for row in db.fetch_all(&Statement::raw(sql)).await? {
        let text = |i| {
            row.get(i, DoctrineType::String).map(|v| match v {
                crate::Value::String(s) => s,
                _ => String::new(),
            })
        };
        let nullable = matches!(row.get(3, DoctrineType::Boolean)?, crate::Value::Bool(true));
        out.entry(text(0)?).or_default().push(DbColumn {
            name: text(1)?,
            data_type: text(2)?.to_lowercase(),
            nullable,
        });
    }
    Ok(out)
}

/// Whether a database column type can hold a Doctrine type as DBAL stores it.
pub fn compatible(ty: DoctrineType, backend: Backend, db_type: &str) -> bool {
    let t = db_type.to_lowercase();
    let any = |names: &[&str]| names.iter().any(|n| t.contains(n));
    match (ty.family(), backend) {
        (TypeFamily::Text, _) => any(&["char", "text", "clob"]),
        (TypeFamily::Integer, _) => any(&["int"]),
        (TypeFamily::Boolean, _) => any(&["bool"]),
        (TypeFamily::Decimal, _) => any(&["numeric", "decimal"]),
        (TypeFamily::Float, _) => any(&["double", "real", "float"]),
        (TypeFamily::DateTime, Backend::Postgres) => t.starts_with("timestamp without"),
        (TypeFamily::DateTimeTz, Backend::Postgres) => t.starts_with("timestamp with time zone"),
        (TypeFamily::DateTime | TypeFamily::DateTimeTz, Backend::Sqlite) => {
            any(&["datetime", "timestamp"])
        }
        (TypeFamily::Date, _) => t == "date",
        (TypeFamily::Time, _) => t.starts_with("time") && !t.starts_with("timestamp"),
        (TypeFamily::Json, Backend::Postgres) => any(&["json"]),
        (TypeFamily::Json, Backend::Sqlite) => any(&["clob", "text", "json"]),
        (TypeFamily::Uuid, Backend::Postgres) => t == "uuid",
        (TypeFamily::Uuid, Backend::Sqlite) if ty == DoctrineType::Uuid => any(&["blob", "binary"]),
        (TypeFamily::Uuid, Backend::Sqlite) => any(&["char"]),
        (TypeFamily::SimpleArray, _) => any(&["text", "clob"]),
        (TypeFamily::Bytes, _) => any(&["blob", "bytea", "binary"]),
    }
}

/// Compares mappings with the live schema: tables, columns, types, nullability, join tables.
pub async fn compare_with_database(
    entities: &[&EntityMetadata],
    db: &Database,
) -> Result<Vec<Difference>> {
    let schema = introspect(db).await?;
    let backend = db.backend();
    let mut r = Report(Vec::new());
    for m in entities {
        let Some(cols) = schema.get(&m.table) else {
            r.add(
                Severity::Error,
                &m.table,
                None,
                format!("table of {} does not exist", m.name),
            );
            continue;
        };
        let expected = expected_columns(m, entities);
        for e in &expected {
            let Some(c) = cols.iter().find(|c| c.name == e.name) else {
                r.add(
                    Severity::Error,
                    &m.table,
                    Some(&e.name),
                    "column does not exist".into(),
                );
                continue;
            };
            if !compatible(e.ty, backend, &c.data_type) {
                r.add(
                    Severity::Error,
                    &m.table,
                    Some(&e.name),
                    format!(
                        "database type {} cannot store Doctrine type {}",
                        c.data_type, e.ty
                    ),
                );
            }
            if c.nullable != e.nullable {
                r.add(
                    Severity::Error,
                    &m.table,
                    Some(&e.name),
                    format!("nullable: database {}, mapping {}", c.nullable, e.nullable),
                );
            }
        }
        for c in cols {
            if !expected.iter().any(|e| e.name == c.name) {
                let sev = if c.nullable {
                    Severity::Warning
                } else {
                    Severity::Error
                };
                r.add(
                    sev,
                    &m.table,
                    Some(&c.name),
                    "column is not mapped (inserts fail if it is NOT NULL without a default)"
                        .into(),
                );
            }
        }
        for (t, jcols) in join_tables(m, entities) {
            let Some(dbcols) = schema.get(&t) else {
                r.add(
                    Severity::Error,
                    &t,
                    None,
                    format!("join table of {} does not exist", m.name),
                );
                continue;
            };
            for (name, ty) in jcols {
                match dbcols.iter().find(|c| c.name == name) {
                    None => r.add(
                        Severity::Error,
                        &t,
                        Some(&name),
                        "join column does not exist".into(),
                    ),
                    Some(c) if !compatible(ty, backend, &c.data_type) => r.add(
                        Severity::Error,
                        &t,
                        Some(&name),
                        format!("database type {} cannot store {ty}", c.data_type),
                    ),
                    _ => {}
                }
            }
        }
    }
    Ok(r.0)
}

/// Only the errors.
pub fn errors(diffs: &[Difference]) -> Vec<&Difference> {
    diffs
        .iter()
        .filter(|d| d.severity == Severity::Error)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn type_compatibility_follows_dbal_storage() {
        assert!(compatible(DoctrineType::Uuid, Backend::Sqlite, "BLOB"));
        assert!(!compatible(DoctrineType::Guid, Backend::Sqlite, "BLOB"));
        assert!(compatible(
            DoctrineType::DatetimetzImmutable,
            Backend::Postgres,
            "timestamp with time zone"
        ));
        assert!(!compatible(
            DoctrineType::Datetime,
            Backend::Postgres,
            "timestamp with time zone"
        ));
        assert!(compatible(
            DoctrineType::Decimal,
            Backend::Sqlite,
            "NUMERIC(10, 2)"
        ));
        assert!(!compatible(
            DoctrineType::Time,
            Backend::Postgres,
            "timestamp without time zone"
        ));
    }
}
