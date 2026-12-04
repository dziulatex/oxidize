//! Where the ported endpoints read the blog tables from.
//!
//! - Mode A, and mode B by default: `ctx.dbal()`, i.e. Doctrine's own
//!   connection in the PHP request (in mode B that means a request scope, one
//!   php-fpm worker held for the native request).
//! - Mode B with `DEMO_NATIVE_DB=/path/to/database.sqlite`: a read-only SQLite
//!   connection per server thread, no PHP at all. Only the server binary calls
//!   `use_native`; the extension never does.
//!
//! The handlers do not know which one they got: the same SQL runs on both.

use oxidize::prelude::*;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value};
use std::cell::RefCell;
use std::sync::OnceLock;

static NATIVE_DB: OnceLock<String> = OnceLock::new();

thread_local! {
    static CONN: RefCell<Option<rusqlite::Connection>> = const { RefCell::new(None) };
}

/// Mode B: read the blog tables natively from this SQLite file.
#[allow(dead_code)] // called by the server binary only
pub fn use_native(path: String) {
    let _ = NATIVE_DB.set(path);
}

pub enum Db<'c, 'a> {
    Dbal(&'c Ctx<'a>),
    Native(&'static str),
}

pub fn db<'c, 'a>(ctx: &'c Ctx<'a>) -> Db<'c, 'a> {
    match NATIVE_DB.get() {
        Some(path) => Db::Native(path.as_str()),
        None => Db::Dbal(ctx),
    }
}

impl Db<'_, '_> {
    /// Runs a query with positional (`?`) parameters; rows are decoded by column name.
    pub fn rows<T: DeserializeOwned>(
        &self,
        sql: &str,
        params: &[Value],
    ) -> Result<Vec<T>, HttpError> {
        match self {
            Db::Dbal(ctx) => Ok(ctx.dbal().fetch_all(sql, params)?),
            Db::Native(path) => native_rows(path, sql, params)
                .map_err(|e| HttpError::new(500, format!("sqlite: {e}"))),
        }
    }
}

fn native_rows<T: DeserializeOwned>(
    path: &str,
    sql: &str,
    params: &[Value],
) -> Result<Vec<T>, String> {
    CONN.with(|cell| {
        let mut slot = cell.borrow_mut();
        if slot.is_none() {
            let conn = rusqlite::Connection::open_with_flags(
                path,
                rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY
                    | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
            )
            .map_err(|e| e.to_string())?;
            // The same SQLite tuning as PHP's (App\Doctrine\SqliteMmapMiddleware).
            let mmap = std::env::var("SQLITE_MMAP_SIZE")
                .ok()
                .and_then(|v| v.parse::<i64>().ok())
                .unwrap_or(0);
            if mmap > 0 {
                conn.pragma_update(None, "mmap_size", mmap)
                    .map_err(|e| e.to_string())?;
            }
            *slot = Some(conn);
        }
        let conn = slot.as_ref().expect("connection just opened");
        let mut stmt = conn.prepare_cached(sql).map_err(|e| e.to_string())?;
        let names: Vec<String> = stmt.column_names().map(str::to_string).collect();
        let bound: Vec<rusqlite::types::Value> = params.iter().map(to_sqlite).collect();
        let mut rows = stmt
            .query(rusqlite::params_from_iter(bound))
            .map_err(|e| e.to_string())?;
        let mut out = Vec::new();
        while let Some(row) = rows.next().map_err(|e| e.to_string())? {
            let mut map = Map::with_capacity(names.len());
            for (i, name) in names.iter().enumerate() {
                use rusqlite::types::ValueRef;
                let v = match row.get_ref(i).map_err(|e| e.to_string())? {
                    ValueRef::Null => Value::Null,
                    ValueRef::Integer(n) => Value::from(n),
                    ValueRef::Real(f) => Value::from(f),
                    ValueRef::Text(t) => Value::from(String::from_utf8_lossy(t).into_owned()),
                    ValueRef::Blob(b) => Value::from(String::from_utf8_lossy(b).into_owned()),
                };
                map.insert(name.clone(), v);
            }
            out.push(serde_json::from_value(Value::Object(map)).map_err(|e| e.to_string())?);
        }
        Ok(out)
    })
}

fn to_sqlite(v: &Value) -> rusqlite::types::Value {
    use rusqlite::types::Value as S;
    match v {
        Value::Null => S::Null,
        Value::Bool(b) => S::Integer(*b as i64),
        Value::Number(n) => n
            .as_i64()
            .map(S::Integer)
            .unwrap_or_else(|| S::Real(n.as_f64().unwrap_or(0.0))),
        Value::String(s) => S::Text(s.clone()),
        other => S::Text(other.to_string()),
    }
}
