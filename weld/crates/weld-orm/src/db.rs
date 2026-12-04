//! Connection pool, transactions and statement execution over sqlx (PostgreSQL, SQLite).

use crate::error::{Error, Result};
use crate::platform::{decode_pg, decode_sqlite, Backend};
use crate::types::{DoctrineType, Value};
use sea_query::{PostgresQueryBuilder, QueryStatementWriter, SqliteQueryBuilder, Value as Sv};
use sqlx::postgres::{PgArguments, PgPool, PgPoolOptions, PgRow};
use sqlx::sqlite::{
    SqliteArguments, SqliteConnectOptions, SqlitePool, SqlitePoolOptions, SqliteRow,
};
use sqlx::{Arguments, AssertSqlSafe, Postgres, Sqlite, Transaction};
use std::str::FromStr;

/// A connection pool: Doctrine's `Connection`, shared by every `EntityManager`.
#[derive(Clone, Debug)]
pub struct Database {
    pool: Pool,
}

#[derive(Clone, Debug)]
enum Pool {
    Pg(PgPool),
    Sqlite(SqlitePool),
}

/// An open transaction.
pub(crate) enum Tx {
    Pg(Transaction<'static, Postgres>),
    Sqlite(Transaction<'static, Sqlite>),
}

/// Where a statement runs: the pool, or the current transaction.
pub(crate) enum Conn<'a> {
    Pool(&'a Database),
    Tx(&'a mut Tx),
}

/// A built statement: SQL plus positional parameters.
#[derive(Clone, Debug, PartialEq)]
pub struct Statement {
    pub sql: String,
    pub values: Vec<Sv>,
}

impl Statement {
    pub fn raw(sql: impl Into<String>) -> Self {
        Statement {
            sql: sql.into(),
            values: Vec::new(),
        }
    }
}

/// A result row.
pub enum Row {
    Pg(PgRow),
    Sqlite(SqliteRow),
}

impl Row {
    /// Column `index` as a value of Doctrine type `ty`.
    pub fn get(&self, index: usize, ty: DoctrineType) -> Result<Value> {
        match self {
            Row::Pg(r) => decode_pg(r, index, ty),
            Row::Sqlite(r) => decode_sqlite(r, index, ty),
        }
    }

    /// Columns `0..types.len()` (plus `offset`) decoded with the given types.
    pub fn values(&self, offset: usize, types: &[DoctrineType]) -> Result<Vec<Value>> {
        types
            .iter()
            .enumerate()
            .map(|(i, t)| self.get(offset + i, *t))
            .collect()
    }
}

/// Removes Doctrine-only URL parameters (`serverVersion`, `charset`) that sqlx rejects.
fn strip_doctrine_params(url: &str) -> String {
    let Some((base, query)) = url.split_once('?') else {
        return url.to_owned();
    };
    let kept: Vec<&str> = query
        .split('&')
        .filter(|kv| {
            let key = kv.split('=').next().unwrap_or("");
            !matches!(key, "serverVersion" | "charset" | "driver")
        })
        .collect();
    if kept.is_empty() {
        base.to_owned()
    } else {
        format!("{base}?{}", kept.join("&"))
    }
}

impl Database {
    /// Connects with a Doctrine-style `DATABASE_URL` (`postgresql://..`, `postgres://..`,
    /// `sqlite:///abs/path.db`, `sqlite::memory:`).
    pub async fn connect(url: &str) -> Result<Self> {
        let db = Self::connect_lazy(url)?;
        db.ping().await?;
        Ok(db)
    }

    /// Creates the pool without connecting (connections open on first use, inside a Tokio
    /// runtime). Used by the Weld bundle, whose factories are synchronous.
    pub fn connect_lazy(url: &str) -> Result<Self> {
        let url = strip_doctrine_params(url);
        if url.starts_with("postgres://")
            || url.starts_with("postgresql://")
            || url.starts_with("pgsql://")
        {
            let url = url.replacen("pgsql://", "postgres://", 1);
            let pool = PgPoolOptions::new()
                .max_connections(10)
                .connect_lazy(&url)?;
            Ok(Database {
                pool: Pool::Pg(pool),
            })
        } else if url.starts_with("sqlite:") {
            let memory = url.contains(":memory:");
            let opts = SqliteConnectOptions::from_str(&url)?
                .create_if_missing(true)
                .foreign_keys(true);
            let mut pool = SqlitePoolOptions::new().max_connections(if memory { 1 } else { 5 });
            if memory {
                // The database lives as long as its only connection.
                pool = pool.idle_timeout(None).max_lifetime(None);
            }
            let pool = pool.connect_lazy_with(opts);
            Ok(Database {
                pool: Pool::Sqlite(pool),
            })
        } else {
            Err(Error::Other(format!(
                "unsupported database URL scheme: {url}"
            )))
        }
    }

    /// Reads the URL from an environment variable (`DATABASE_URL` in Symfony apps).
    pub async fn from_env(var: &str) -> Result<Self> {
        let url = std::env::var(var).map_err(|_| Error::Other(format!("{var} is not set")))?;
        Self::connect(&url).await
    }

    /// Checks that a connection can be opened.
    pub async fn ping(&self) -> Result<()> {
        self.fetch_all(&Statement::raw("SELECT 1"))
            .await
            .map(|_| ())
    }

    pub fn backend(&self) -> Backend {
        match self.pool {
            Pool::Pg(_) => Backend::Postgres,
            Pool::Sqlite(_) => Backend::Sqlite,
        }
    }

    /// Renders a sea-query statement for this backend.
    pub fn build(&self, stmt: &impl QueryStatementWriter) -> Statement {
        build_for(self.backend(), stmt)
    }

    pub(crate) async fn begin(&self) -> Result<Tx> {
        Ok(match &self.pool {
            Pool::Pg(p) => Tx::Pg(p.begin().await?),
            Pool::Sqlite(p) => Tx::Sqlite(p.begin().await?),
        })
    }

    /// Runs a statement outside any entity manager and returns the rows.
    pub async fn fetch_all(&self, stmt: &Statement) -> Result<Vec<Row>> {
        fetch(Conn::Pool(self), stmt).await
    }

    /// Runs a statement outside any entity manager and returns the affected row count.
    pub async fn execute(&self, stmt: &Statement) -> Result<u64> {
        execute(Conn::Pool(self), stmt).await
    }
}

impl Tx {
    pub(crate) async fn commit(self) -> Result<()> {
        match self {
            Tx::Pg(t) => t.commit().await?,
            Tx::Sqlite(t) => t.commit().await?,
        }
        Ok(())
    }

    pub(crate) async fn rollback(self) -> Result<()> {
        match self {
            Tx::Pg(t) => t.rollback().await?,
            Tx::Sqlite(t) => t.rollback().await?,
        }
        Ok(())
    }
}

pub(crate) fn build_for(backend: Backend, stmt: &impl QueryStatementWriter) -> Statement {
    let (sql, values) = match backend {
        Backend::Postgres => stmt.build_any(&PostgresQueryBuilder),
        Backend::Sqlite => stmt.build_any(&SqliteQueryBuilder),
    };
    Statement {
        sql,
        values: values.0,
    }
}

fn arg_err(e: sqlx::error::BoxDynError) -> Error {
    Error::Database(sqlx::Error::Encode(e))
}

fn pg_args(values: &[Sv]) -> Result<PgArguments> {
    let mut a = PgArguments::default();
    for v in values {
        match v.clone() {
            Sv::Bool(x) => a.add(x),
            Sv::TinyInt(x) => a.add(x.map(i16::from)),
            Sv::SmallInt(x) => a.add(x),
            Sv::Int(x) => a.add(x),
            Sv::BigInt(x) => a.add(x),
            Sv::TinyUnsigned(x) => a.add(x.map(i16::from)),
            Sv::SmallUnsigned(x) => a.add(x.map(i32::from)),
            Sv::Unsigned(x) => a.add(x.map(i64::from)),
            Sv::BigUnsigned(x) => a.add(x.map(|v| v as i64)),
            Sv::Float(x) => a.add(x),
            Sv::Double(x) => a.add(x),
            Sv::String(x) => a.add(x.map(|b| *b)),
            Sv::Char(x) => a.add(x.map(|c| c.to_string())),
            Sv::Bytes(x) => a.add(x.map(|b| *b)),
            Sv::Json(x) => a.add(x.map(|b| *b)),
            Sv::ChronoDate(x) => a.add(x.map(|b| *b)),
            Sv::ChronoTime(x) => a.add(x.map(|b| *b)),
            Sv::ChronoDateTime(x) => a.add(x.map(|b| *b)),
            Sv::ChronoDateTimeUtc(x) => a.add(x.map(|b| *b)),
            Sv::ChronoDateTimeLocal(x) => a.add(x.map(|b| *b)),
            Sv::ChronoDateTimeWithTimeZone(x) => a.add(x.map(|b| *b)),
            Sv::Uuid(x) => a.add(x.map(|b| *b)),
            Sv::Decimal(x) => a.add(x.map(|b| *b)),
            #[allow(unreachable_patterns)]
            other => {
                return Err(Error::Conversion(format!(
                    "unsupported parameter {other:?}"
                )))
            }
        }
        .map_err(arg_err)?;
    }
    Ok(a)
}

fn sqlite_args(values: &[Sv]) -> Result<SqliteArguments> {
    let mut a = SqliteArguments::default();
    for v in values {
        match v.clone() {
            Sv::Bool(x) => a.add(x),
            Sv::TinyInt(x) => a.add(x.map(i64::from)),
            Sv::SmallInt(x) => a.add(x.map(i64::from)),
            Sv::Int(x) => a.add(x.map(i64::from)),
            Sv::BigInt(x) => a.add(x),
            Sv::TinyUnsigned(x) => a.add(x.map(i64::from)),
            Sv::SmallUnsigned(x) => a.add(x.map(i64::from)),
            Sv::Unsigned(x) => a.add(x.map(i64::from)),
            Sv::BigUnsigned(x) => a.add(x.map(|v| v as i64)),
            Sv::Float(x) => a.add(x.map(f64::from)),
            Sv::Double(x) => a.add(x),
            Sv::String(x) => a.add(x.map(|b| *b)),
            Sv::Char(x) => a.add(x.map(|c| c.to_string())),
            Sv::Bytes(x) => a.add(x.map(|b| *b)),
            Sv::Json(x) => a.add(x.map(|b| b.to_string())),
            Sv::Uuid(x) => a.add(x.map(|b| b.hyphenated().to_string())),
            Sv::Decimal(x) => a.add(x.map(|b| b.to_string())),
            Sv::ChronoDate(x) => a.add(x.map(|b| b.format("%Y-%m-%d").to_string())),
            Sv::ChronoTime(x) => a.add(x.map(|b| b.format("%H:%M:%S").to_string())),
            Sv::ChronoDateTime(x) => a.add(x.map(|b| b.format("%Y-%m-%d %H:%M:%S").to_string())),
            #[allow(unreachable_patterns)]
            other => {
                return Err(Error::Conversion(format!(
                    "unsupported parameter {other:?}"
                )))
            }
        }
        .map_err(arg_err)?;
    }
    Ok(a)
}

/// The statement's SQL for sqlx (which takes only audited strings since 0.9):
/// sea-query renders every value as a bound parameter (`$1` / `?`, see
/// [`Statement::values`]), so no data is ever spliced into this string.
fn sql(stmt: &Statement) -> AssertSqlSafe<&str> {
    AssertSqlSafe(&stmt.sql)
}

pub(crate) async fn fetch(conn: Conn<'_>, stmt: &Statement) -> Result<Vec<Row>> {
    match conn {
        Conn::Pool(db) => match &db.pool {
            Pool::Pg(p) => {
                let q = sqlx::query_with(sql(stmt), pg_args(&stmt.values)?);
                Ok(q.fetch_all(p).await?.into_iter().map(Row::Pg).collect())
            }
            Pool::Sqlite(p) => {
                let q = sqlx::query_with(sql(stmt), sqlite_args(&stmt.values)?);
                Ok(q.fetch_all(p).await?.into_iter().map(Row::Sqlite).collect())
            }
        },
        Conn::Tx(Tx::Pg(t)) => {
            let q = sqlx::query_with(sql(stmt), pg_args(&stmt.values)?);
            Ok(q.fetch_all(&mut **t)
                .await?
                .into_iter()
                .map(Row::Pg)
                .collect())
        }
        Conn::Tx(Tx::Sqlite(t)) => {
            let q = sqlx::query_with(sql(stmt), sqlite_args(&stmt.values)?);
            Ok(q.fetch_all(&mut **t)
                .await?
                .into_iter()
                .map(Row::Sqlite)
                .collect())
        }
    }
}

pub(crate) async fn execute(conn: Conn<'_>, stmt: &Statement) -> Result<u64> {
    match conn {
        Conn::Pool(db) => match &db.pool {
            Pool::Pg(p) => {
                let q = sqlx::query_with(sql(stmt), pg_args(&stmt.values)?);
                Ok(q.execute(p).await?.rows_affected())
            }
            Pool::Sqlite(p) => {
                let q = sqlx::query_with(sql(stmt), sqlite_args(&stmt.values)?);
                Ok(q.execute(p).await?.rows_affected())
            }
        },
        Conn::Tx(Tx::Pg(t)) => {
            let q = sqlx::query_with(sql(stmt), pg_args(&stmt.values)?);
            Ok(q.execute(&mut **t).await?.rows_affected())
        }
        Conn::Tx(Tx::Sqlite(t)) => {
            let q = sqlx::query_with(sql(stmt), sqlite_args(&stmt.values)?);
            Ok(q.execute(&mut **t).await?.rows_affected())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn doctrine_url_params_are_removed() {
        assert_eq!(
            strip_doctrine_params("postgresql://a:b@h:5432/app?serverVersion=16&charset=utf8"),
            "postgresql://a:b@h:5432/app"
        );
        assert_eq!(
            strip_doctrine_params("postgresql://h/app?serverVersion=16&sslmode=disable"),
            "postgresql://h/app?sslmode=disable"
        );
        assert_eq!(strip_doctrine_params("sqlite::memory:"), "sqlite::memory:");
    }
}
