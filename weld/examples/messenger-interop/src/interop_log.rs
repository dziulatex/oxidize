//! The `interop_log` table (created by `app:interop:setup` on the PHP side), on the same
//! database as the Doctrine transport: SQLite or PostgreSQL.

use std::str::FromStr;
use std::sync::Arc;

use sqlx::postgres::{PgConnectOptions, PgPool, PgPoolOptions};
use sqlx::sqlite::{SqliteConnectOptions, SqlitePool, SqlitePoolOptions};
use weld::service;

use crate::config::InteropConfig;

enum Db {
    Sqlite(SqlitePool),
    Postgres(PgPool),
}

pub struct InteropLog {
    db: Db,
}

#[service]
impl InteropLog {
    pub fn new(config: Arc<InteropConfig>) -> Self {
        let url = &config.database_url;
        let db = if let Some(rest) = url.strip_prefix("sqlite:") {
            // DBAL `sqlite:///path` or `sqlite:////abs/path` → file path
            let rest = rest.strip_prefix("//").unwrap_or(rest);
            let path = if rest.starts_with("//") {
                &rest[1..]
            } else {
                rest
            };
            let opts = SqliteConnectOptions::from_str(&format!("sqlite://{path}"))
                .expect("valid sqlite path")
                .busy_timeout(std::time::Duration::from_secs(30));
            Db::Sqlite(
                SqlitePoolOptions::new()
                    .max_connections(2)
                    .connect_lazy_with(opts),
            )
        } else {
            // DBAL-only query parameters (serverVersion, charset) are dropped
            let base =
                url.split('?')
                    .next()
                    .unwrap_or(url)
                    .replacen("postgresql://", "postgres://", 1);
            let opts = PgConnectOptions::from_str(&base).expect("valid PostgreSQL URL");
            Db::Postgres(
                PgPoolOptions::new()
                    .max_connections(2)
                    .connect_lazy_with(opts),
            )
        };
        InteropLog { db }
    }
}

impl InteropLog {
    pub async fn record(
        &self,
        message: &str,
        payload: &serde_json::Value,
        retry_count: u32,
    ) -> Result<(), sqlx::Error> {
        let now = chrono::Utc::now()
            .format("%Y-%m-%d %H:%M:%S%.3f")
            .to_string();
        let sql =
            "INSERT INTO interop_log (handled_by, message, payload, retry_count, created_at) \
                   VALUES ('rust', $1, $2, $3, $4)";
        let payload = payload.to_string();
        match &self.db {
            Db::Sqlite(p) => sqlx::query(sql)
                .bind(message)
                .bind(payload)
                .bind(retry_count as i32)
                .bind(now)
                .execute(p)
                .await
                .map(drop),
            Db::Postgres(p) => sqlx::query(sql)
                .bind(message)
                .bind(payload)
                .bind(retry_count as i32)
                .bind(now)
                .execute(p)
                .await
                .map(drop),
        }
    }
}
