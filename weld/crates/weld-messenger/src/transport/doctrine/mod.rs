//! `doctrine://` — Symfony's Doctrine transport on the same `messenger_messages` table.
//!
//! Schema and semantics follow `Symfony\Component\Messenger\Bridge\Doctrine\Transport\Connection`:
//! - columns `id`, `body`, `headers` (JSON of the headers), `queue_name`, `created_at`,
//!   `available_at`, `delivered_at`; datetimes are UTC, whole seconds, `Y-m-d H:i:s`;
//! - send: `available_at = now + delay`, rounded up to the next second when the delay leaves
//!   a fraction; PostgreSQL also runs `pg_notify(table, queue)` so PHP's LISTEN-ing workers wake;
//! - get: in a transaction, the oldest available row of the queue that is not delivered (or was
//!   delivered more than `redeliver_timeout` seconds ago), locked with `FOR UPDATE SKIP LOCKED`
//!   on PostgreSQL (SQLite: `BEGIN IMMEDIATE`, the database-wide write lock), then
//!   `delivered_at = now`;
//! - ack and reject delete the row.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{TimeDelta, Utc};
use indexmap::IndexMap;
use sqlx::postgres::PgPool;
use sqlx::sqlite::SqlitePool;
use sqlx::{AssertSqlSafe, Row};

use super::dsn::{parse_bool, parse_int, Dsn};
use super::{Receiver, Sender, Transport};
use crate::envelope::Envelope;
use crate::error::{MessengerError, Result};
use crate::json::to_php_json;
use crate::serializer::{EncodedEnvelope, Serializer};
use crate::stamps::{DoctrineReceivedStamp, TransportMessageIdStamp};

mod util;

pub use util::{available_at, index_name};
use util::{connect_lazy, db, fmt, whole_seconds};

#[derive(Clone, Debug)]
enum Pool {
    Sqlite(SqlitePool),
    Postgres(PgPool),
}

/// Options of the Doctrine transport (DSN query or `options:`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DoctrineOptions {
    pub table_name: String,
    pub queue_name: String,
    /// Seconds after which a delivered but unacknowledged message is handed out again.
    pub redeliver_timeout: i64,
    pub auto_setup: bool,
}

impl Default for DoctrineOptions {
    fn default() -> Self {
        DoctrineOptions {
            table_name: "messenger_messages".into(),
            queue_name: "default".into(),
            redeliver_timeout: 3600,
            auto_setup: true,
        }
    }
}

impl DoctrineOptions {
    /// Reads options like `Connection::buildConfiguration()`, rejecting unknown ones.
    pub fn from_dsn(dsn: &Dsn, extra: &BTreeMap<String, String>) -> Result<Self> {
        // PostgreSqlConnection's LISTEN/NOTIFY options are accepted and ignored: the Rust
        // worker polls (it still sends the NOTIFY PHP workers wait for).
        const PG_ONLY: &[&str] = &["use_notify", "check_delayed_interval", "get_notify_timeout"];
        let known = [
            "table_name",
            "queue_name",
            "redeliver_timeout",
            "auto_setup",
        ];
        for k in dsn.options.keys().chain(extra.keys()) {
            if !known.contains(&k.as_str()) && !PG_ONLY.contains(&k.as_str()) {
                return Err(MessengerError::config(format!(
                    "Unknown option found: [{k}]. Allowed options are [{}].",
                    known.join(", ")
                )));
            }
        }
        let mut o = DoctrineOptions::default();
        if let Some(v) = dsn.option("table_name", extra) {
            o.table_name = v.into();
        }
        if let Some(v) = dsn.option("queue_name", extra) {
            o.queue_name = v.into();
        }
        if let Some(v) = dsn.option("redeliver_timeout", extra) {
            o.redeliver_timeout = parse_int("redeliver_timeout", v)?;
        }
        if let Some(v) = dsn.option("auto_setup", extra) {
            o.auto_setup = parse_bool("auto_setup", v)?;
        }
        check_table_name(&o.table_name)?;
        Ok(o)
    }
}

/// The table name is the only piece of SQL text this transport takes from
/// configuration (every value is a bound parameter), so it is restricted to an
/// identifier: that is what makes the `AssertSqlSafe` wrappers below sound.
fn check_table_name(name: &str) -> Result<()> {
    if name.is_empty()
        || !name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.')
    {
        return Err(MessengerError::config(format!(
            "Invalid table name \"{name}\"."
        )));
    }
    Ok(())
}

/// The Doctrine transport on SQLite or PostgreSQL.
pub struct DoctrineTransport {
    pool: Pool,
    options: DoctrineOptions,
    serializer: Arc<dyn Serializer>,
    needs_setup: AtomicBool,
}

impl DoctrineTransport {
    /// From a `doctrine://<connection>?...` DSN and the connection's database URL.
    pub fn from_dsn(
        dsn: &Dsn,
        extra: &BTreeMap<String, String>,
        url: &str,
        serializer: Arc<dyn Serializer>,
    ) -> Result<Self> {
        let options = DoctrineOptions::from_dsn(dsn, extra)?;
        Ok(Self::new(connect_lazy(url)?, options, serializer))
    }

    /// From a database URL (DBAL or sqlx flavour) and options.
    pub fn from_url(
        url: &str,
        options: DoctrineOptions,
        serializer: Arc<dyn Serializer>,
    ) -> Result<Self> {
        check_table_name(&options.table_name)?;
        Ok(Self::new(connect_lazy(url)?, options, serializer))
    }

    fn new(pool: Pool, options: DoctrineOptions, serializer: Arc<dyn Serializer>) -> Self {
        let needs_setup = AtomicBool::new(options.auto_setup);
        DoctrineTransport {
            pool,
            options,
            serializer,
            needs_setup,
        }
    }

    pub fn options(&self) -> &DoctrineOptions {
        &self.options
    }

    async fn auto_setup(&self) -> Result<()> {
        if self.needs_setup.load(Ordering::Relaxed) {
            self.setup_schema().await?;
            self.needs_setup.store(false, Ordering::Relaxed);
        }
        Ok(())
    }

    async fn setup_schema(&self) -> Result<()> {
        let t = &self.options.table_name;
        let index = index_name(t);
        match &self.pool {
            Pool::Sqlite(p) => {
                // what DBAL's SqlitePlatform generates
                let create = format!(
                    "CREATE TABLE IF NOT EXISTS {t} (id INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL, \
                     body CLOB NOT NULL, headers CLOB NOT NULL, queue_name VARCHAR(190) NOT NULL, \
                     created_at DATETIME NOT NULL, available_at DATETIME NOT NULL, \
                     delivered_at DATETIME DEFAULT NULL)"
                );
                sqlx::query(AssertSqlSafe(create))
                    .execute(p)
                    .await
                    .map_err(db)?;
                let idx = format!("CREATE INDEX IF NOT EXISTS {index} ON {t} (queue_name, available_at, delivered_at, id)");
                sqlx::query(AssertSqlSafe(idx))
                    .execute(p)
                    .await
                    .map_err(db)?;
            }
            Pool::Postgres(p) => {
                // checked first: IF NOT EXISTS would log a NOTICE on every start
                let exists = |name: String| async move {
                    sqlx::query_scalar::<_, bool>("SELECT to_regclass($1) IS NOT NULL")
                        .bind(name)
                        .fetch_one(p)
                        .await
                        .map_err(db)
                };
                if !exists(t.clone()).await? {
                    // what DBAL 4's PostgreSQLPlatform generates
                    let create = format!(
                        "CREATE TABLE IF NOT EXISTS {t} (id BIGINT GENERATED BY DEFAULT AS IDENTITY NOT NULL, \
                         body TEXT NOT NULL, headers TEXT NOT NULL, queue_name VARCHAR(190) NOT NULL, \
                         created_at TIMESTAMP(0) WITHOUT TIME ZONE NOT NULL, \
                         available_at TIMESTAMP(0) WITHOUT TIME ZONE NOT NULL, \
                         delivered_at TIMESTAMP(0) WITHOUT TIME ZONE DEFAULT NULL, PRIMARY KEY (id))"
                    );
                    sqlx::query(AssertSqlSafe(create))
                        .execute(p)
                        .await
                        .map_err(db)?;
                }
                if !exists(index.to_lowercase()).await? {
                    let idx = format!("CREATE INDEX IF NOT EXISTS {index} ON {t} (queue_name, available_at, delivered_at, id)");
                    sqlx::query(AssertSqlSafe(idx))
                        .execute(p)
                        .await
                        .map_err(db)?;
                }
            }
        }
        Ok(())
    }

    /// Inserts an encoded envelope; returns the row id.
    pub async fn insert(&self, encoded: &EncodedEnvelope, delay_ms: i64) -> Result<i64> {
        self.auto_setup().await?;
        let now = Utc::now().naive_utc();
        let created = whole_seconds(now);
        let available = available_at(now, delay_ms);
        let headers = to_php_json(&encoded.headers)?;
        let t = &self.options.table_name;
        let sql = format!(
            "INSERT INTO {t} (body, headers, queue_name, created_at, available_at) VALUES ($1, $2, $3, $4, $5)"
        );
        match &self.pool {
            Pool::Sqlite(p) => {
                let r = sqlx::query(AssertSqlSafe(sql))
                    .bind(&encoded.body)
                    .bind(&headers)
                    .bind(&self.options.queue_name)
                    .bind(fmt(created))
                    .bind(fmt(available))
                    .execute(p)
                    .await
                    .map_err(db)?;
                Ok(r.last_insert_rowid())
            }
            Pool::Postgres(p) => {
                let mut tx = p.begin().await.map_err(db)?;
                let row = sqlx::query(AssertSqlSafe(format!("{sql} RETURNING id")))
                    .bind(&encoded.body)
                    .bind(&headers)
                    .bind(&self.options.queue_name)
                    .bind(created)
                    .bind(available)
                    .fetch_one(&mut *tx)
                    .await
                    .map_err(db)?;
                sqlx::query("SELECT pg_notify($1, $2)")
                    .bind(t)
                    .bind(&self.options.queue_name)
                    .execute(&mut *tx)
                    .await
                    .map_err(db)?;
                tx.commit().await.map_err(db)?;
                Ok(row.get::<i64, _>(0))
            }
        }
    }

    /// Takes the next available row (id, body, headers) and marks it delivered.
    pub async fn take(&self) -> Result<Option<(i64, EncodedEnvelope)>> {
        self.auto_setup().await?;
        let now = whole_seconds(Utc::now().naive_utc());
        let redeliver_limit = now - TimeDelta::seconds(self.options.redeliver_timeout);
        let t = &self.options.table_name;
        let select = format!(
            "SELECT m.id, m.body, m.headers FROM {t} m WHERE (m.queue_name = $1) \
             AND (m.delivered_at is null OR m.delivered_at < $2) AND (m.available_at <= $3) \
             ORDER BY available_at ASC LIMIT 1"
        );
        let update = format!("UPDATE {t} SET delivered_at = $1 WHERE id = $2");
        let (id, body, headers): (i64, String, String) = match &self.pool {
            Pool::Sqlite(p) => {
                let mut tx = p.begin_with("BEGIN IMMEDIATE").await.map_err(db)?;
                let row = sqlx::query(AssertSqlSafe(select))
                    .bind(&self.options.queue_name)
                    .bind(fmt(redeliver_limit))
                    .bind(fmt(now))
                    .fetch_optional(&mut *tx)
                    .await
                    .map_err(db)?;
                let Some(row) = row else {
                    tx.commit().await.map_err(db)?;
                    return Ok(None);
                };
                let id: i64 = row.get(0);
                sqlx::query(AssertSqlSafe(update))
                    .bind(fmt(now))
                    .bind(id)
                    .execute(&mut *tx)
                    .await
                    .map_err(db)?;
                tx.commit().await.map_err(db)?;
                (id, row.get(1), row.get(2))
            }
            Pool::Postgres(p) => {
                let mut tx = p.begin().await.map_err(db)?;
                let row = sqlx::query(AssertSqlSafe(format!("{select} FOR UPDATE SKIP LOCKED")))
                    .bind(&self.options.queue_name)
                    .bind(redeliver_limit)
                    .bind(now)
                    .fetch_optional(&mut *tx)
                    .await
                    .map_err(db)?;
                let Some(row) = row else {
                    tx.commit().await.map_err(db)?;
                    return Ok(None);
                };
                let id: i64 = row.get(0);
                sqlx::query(AssertSqlSafe(update))
                    .bind(now)
                    .bind(id)
                    .execute(&mut *tx)
                    .await
                    .map_err(db)?;
                tx.commit().await.map_err(db)?;
                (id, row.get(1), row.get(2))
            }
        };
        let headers: IndexMap<String, String> = serde_json::from_str(&headers).map_err(|e| {
            MessengerError::Decoding(format!("invalid headers of message {id}: {e}"))
        })?;
        Ok(Some((id, EncodedEnvelope { body, headers })))
    }

    /// Deletes a row (ack and reject).
    pub async fn delete(&self, id: i64) -> Result<bool> {
        let sql = format!("DELETE FROM {} WHERE id = $1", self.options.table_name);
        let n = match &self.pool {
            Pool::Sqlite(p) => sqlx::query(AssertSqlSafe(sql))
                .bind(id)
                .execute(p)
                .await
                .map_err(db)?
                .rows_affected(),
            Pool::Postgres(p) => sqlx::query(AssertSqlSafe(sql))
                .bind(id)
                .execute(p)
                .await
                .map_err(db)?
                .rows_affected(),
        };
        Ok(n > 0)
    }

    fn received_id(envelope: &Envelope) -> Result<i64> {
        let stamp = envelope.last::<DoctrineReceivedStamp>().ok_or_else(|| {
            MessengerError::transport("No DoctrineReceivedStamp found on the Envelope.")
        })?;
        stamp.id.parse().map_err(MessengerError::transport)
    }
}

#[async_trait]
impl Sender for DoctrineTransport {
    async fn send(&self, envelope: Envelope) -> Result<Envelope> {
        let encoded = self.serializer.encode(&envelope)?;
        let delay = envelope
            .last::<crate::stamps::DelayStamp>()
            .map_or(0, |d| d.delay);
        let id = self.insert(&encoded, delay).await?;
        // PHP returns lastInsertId() as a string
        Ok(envelope.with(TransportMessageIdStamp {
            id: id.to_string().into(),
        }))
    }
}

#[async_trait]
impl Receiver for DoctrineTransport {
    async fn get(&self) -> Result<Vec<Envelope>> {
        let Some((id, encoded)) = self.take().await? else {
            return Ok(Vec::new());
        };
        match self.serializer.decode(&encoded) {
            Ok(env) => Ok(vec![env
                .without_all::<TransportMessageIdStamp>()
                .with(DoctrineReceivedStamp { id: id.to_string() })
                .with(TransportMessageIdStamp { id: id.into() })]),
            Err(e) => {
                // Symfony's DoctrineReceiver rejects messages it cannot decode
                self.delete(id).await?;
                Err(e)
            }
        }
    }

    async fn ack(&self, envelope: &Envelope) -> Result<()> {
        self.delete(Self::received_id(envelope)?).await.map(drop)
    }

    async fn reject(&self, envelope: &Envelope) -> Result<()> {
        self.delete(Self::received_id(envelope)?).await.map(drop)
    }

    async fn message_count(&self) -> Result<Option<u64>> {
        self.auto_setup().await?;
        let now = whole_seconds(Utc::now().naive_utc());
        let limit = now - TimeDelta::seconds(self.options.redeliver_timeout);
        let sql = format!(
            "SELECT COUNT(m.id) FROM {} m WHERE (m.queue_name = $1) \
             AND (m.delivered_at is null OR m.delivered_at < $2) AND (m.available_at <= $3)",
            self.options.table_name
        );
        let n: i64 = match &self.pool {
            Pool::Sqlite(p) => sqlx::query_scalar(AssertSqlSafe(sql))
                .bind(&self.options.queue_name)
                .bind(fmt(limit))
                .bind(fmt(now))
                .fetch_one(p)
                .await
                .map_err(db)?,
            Pool::Postgres(p) => sqlx::query_scalar(AssertSqlSafe(sql))
                .bind(&self.options.queue_name)
                .bind(limit)
                .bind(now)
                .fetch_one(p)
                .await
                .map_err(db)?,
        };
        Ok(Some(n as u64))
    }
}

#[async_trait]
impl Transport for DoctrineTransport {
    async fn setup(&self) -> Result<()> {
        self.setup_schema().await?;
        self.needs_setup.store(false, Ordering::Relaxed);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn options_reject_unknown_keys() {
        let d = Dsn::parse("doctrine://default?queue_name=q&redeliver_timeout=5&auto_setup=false")
            .unwrap();
        let o = DoctrineOptions::from_dsn(&d, &BTreeMap::new()).unwrap();
        assert_eq!(
            (o.queue_name.as_str(), o.redeliver_timeout, o.auto_setup),
            ("q", 5, false)
        );
        let d = Dsn::parse("doctrine://default?bogus=1").unwrap();
        assert!(DoctrineOptions::from_dsn(&d, &BTreeMap::new()).is_err());
        let d = Dsn::parse("doctrine://default?table_name=x;drop").unwrap();
        assert!(DoctrineOptions::from_dsn(&d, &BTreeMap::new()).is_err());
    }

    /// The table name is spliced into SQL text (sqlx `AssertSqlSafe`), so options
    /// built in code are checked like the DSN ones.
    #[tokio::test]
    async fn from_url_rejects_a_table_name_that_is_not_an_identifier() {
        let serializer = Arc::new(crate::serializer::SymfonySerializer::default());
        for bad in ["x;drop table y", "", "a b", "t--"] {
            let o = DoctrineOptions {
                table_name: bad.into(),
                ..DoctrineOptions::default()
            };
            assert!(
                DoctrineTransport::from_url("sqlite::memory:", o, serializer.clone()).is_err(),
                "{bad:?}"
            );
        }
        let o = DoctrineOptions {
            table_name: "public.messenger_messages".into(),
            ..DoctrineOptions::default()
        };
        assert!(DoctrineTransport::from_url("sqlite::memory:", o, serializer).is_ok());
    }
}
