//! Connections, datetimes and DBAL naming for the Doctrine transport.

use std::time::Duration;

use chrono::{NaiveDateTime, TimeDelta, Timelike};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};

use super::Pool;
use crate::error::{MessengerError, Result};

/// Opens a lazy pool from a DBAL URL (`sqlite:///abs/path`, `sqlite:////abs/path`,
/// `postgresql://u:p@h:5432/db?serverVersion=16&charset=utf8`) or an sqlx URL.
pub(super) fn connect_lazy(url: &str) -> Result<Pool> {
    if let Some(rest) = url.strip_prefix("sqlite:") {
        let rest = rest.strip_prefix("//").unwrap_or(rest);
        let path = match rest.strip_prefix("//") {
            Some(abs) => format!("/{abs}"),
            None => rest.to_owned(),
        };
        let path = path.split('?').next().unwrap_or_default();
        let opts = if path.is_empty() || path == "/:memory:" || path == ":memory:" {
            SqliteConnectOptions::new().in_memory(true)
        } else {
            SqliteConnectOptions::new()
                .filename(path)
                .create_if_missing(true)
        }
        .busy_timeout(Duration::from_secs(30));
        // one writer at a time anyway; a small pool keeps in-memory databases shared
        let max = if path.contains(":memory:") || path.is_empty() {
            1
        } else {
            4
        };
        return Ok(Pool::Sqlite(
            SqlitePoolOptions::new()
                .max_connections(max)
                .connect_lazy_with(opts),
        ));
    }
    if url.starts_with("postgres://")
        || url.starts_with("postgresql://")
        || url.starts_with("pgsql://")
    {
        let url = url.replacen("pgsql://", "postgres://", 1);
        let mut parsed = url::Url::parse(&url).map_err(MessengerError::config)?;
        // DBAL-only parameters
        let kept: Vec<(String, String)> = parsed
            .query_pairs()
            .filter(|(k, _)| !matches!(k.as_ref(), "serverVersion" | "charset" | "server_version"))
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect();
        parsed.set_query(None);
        if !kept.is_empty() {
            parsed.query_pairs_mut().extend_pairs(kept);
        }
        let opts: PgConnectOptions = parsed.as_str().parse().map_err(MessengerError::config)?;
        return Ok(Pool::Postgres(
            PgPoolOptions::new()
                .max_connections(4)
                .connect_lazy_with(opts),
        ));
    }
    Err(MessengerError::config(format!(
        "unsupported Doctrine connection URL \"{}\" (expected sqlite: or postgresql:)",
        url.split('@').next_back().unwrap_or(url)
    )))
}

pub(super) fn db(e: sqlx::Error) -> MessengerError {
    MessengerError::transport(e)
}

pub(super) fn whole_seconds(t: NaiveDateTime) -> NaiveDateTime {
    t.with_nanosecond(0).expect("0 ns is valid")
}

/// `available_at` as Symfony computes it: `now + delay`, and when the delay is positive and
/// leaves a fraction of a second, one more second (the column keeps whole seconds).
pub fn available_at(now: NaiveDateTime, delay_ms: i64) -> NaiveDateTime {
    let at = now + TimeDelta::milliseconds(delay_ms);
    if delay_ms > 0 && at.nanosecond() / 1000 != 0 {
        whole_seconds(at) + TimeDelta::seconds(1)
    } else {
        whole_seconds(at)
    }
}

pub(super) fn fmt(t: NaiveDateTime) -> String {
    t.format("%Y-%m-%d %H:%M:%S").to_string()
}

/// The index name DBAL generates: `IDX_` + crc32 of the table and column names, in hex.
pub fn index_name(table: &str) -> String {
    let parts = [table, "queue_name", "available_at", "delivered_at", "id"];
    let hash: String = parts
        .iter()
        .map(|p| format!("{:x}", crc32(p.as_bytes())))
        .collect();
    let mut name = format!("IDX_{hash}").to_uppercase();
    name.truncate(63);
    name
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &b in data {
        crc ^= b as u32;
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(s: &str) -> NaiveDateTime {
        NaiveDateTime::parse_from_str(s, "%Y-%m-%d %H:%M:%S%.f").unwrap()
    }

    #[test]
    fn index_name_matches_dbal() {
        assert_eq!(
            index_name("messenger_messages"),
            "IDX_75EA56E0FB7336F0E3BD61CE16BA31DBBF396750"
        );
    }

    #[test]
    fn available_at_rounds_like_symfony() {
        let now = at("2026-12-03 10:00:00.250");
        assert_eq!(available_at(now, 0), at("2026-12-03 10:00:00"));
        assert_eq!(available_at(now, 1500), at("2026-12-03 10:00:02"));
        assert_eq!(available_at(now, 750), at("2026-12-03 10:00:01"));
        assert_eq!(
            available_at(at("2026-12-03 10:00:00"), 2000),
            at("2026-12-03 10:00:02")
        );
        assert_eq!(available_at(now, -2000), at("2026-12-03 09:59:58"));
    }
}
