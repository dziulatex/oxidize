//! Options of the Redis transport.

use std::collections::BTreeMap;

use crate::error::{MessengerError, Result};
use crate::transport::dsn::{parse_bool, parse_int, Dsn};

/// Options of the Redis transport (DSN path/query or `options:`), with Symfony's defaults.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RedisOptions {
    pub stream: String,
    pub group: String,
    pub consumer: String,
    pub auto_setup: bool,
    pub delete_after_ack: bool,
    pub delete_after_reject: bool,
    /// Approximate `MAXLEN` of the stream; 0 = unlimited.
    pub stream_max_entries: i64,
    pub dbindex: i64,
    /// Seconds before a message pending at another consumer is claimed.
    pub redeliver_timeout: i64,
    /// Milliseconds between checks for abandoned pending messages.
    pub claim_interval: i64,
    /// 1 = values PHP-serialized (phpredis `SERIALIZER_PHP`), 0 = raw.
    pub serializer: i64,
}

impl Default for RedisOptions {
    fn default() -> Self {
        RedisOptions {
            stream: "messages".into(),
            group: "symfony".into(),
            consumer: "consumer".into(),
            auto_setup: true,
            delete_after_ack: true,
            delete_after_reject: true,
            stream_max_entries: 0,
            dbindex: 0,
            redeliver_timeout: 3600,
            claim_interval: 60000,
            serializer: 1,
        }
    }
}

impl RedisOptions {
    pub fn from_dsn(dsn: &Dsn, extra: &BTreeMap<String, String>) -> Result<Self> {
        const IGNORED: &[&str] = &[
            "lazy",
            "timeout",
            "read_timeout",
            "retry_interval",
            "persistent_id",
            "auth",
            "host",
            "port",
        ];
        let mut o = RedisOptions::default();
        for (k, v) in extra.iter().chain(dsn.options.iter()) {
            match k.as_str() {
                "stream" => o.stream = v.clone(),
                "group" => o.group = v.clone(),
                "consumer" => o.consumer = v.clone(),
                "auto_setup" => o.auto_setup = parse_bool(k, v)?,
                "delete_after_ack" => o.delete_after_ack = parse_bool(k, v)?,
                "delete_after_reject" => o.delete_after_reject = parse_bool(k, v)?,
                "stream_max_entries" => o.stream_max_entries = parse_int(k, v)?,
                "dbindex" => o.dbindex = parse_int(k, v)?,
                "redeliver_timeout" => o.redeliver_timeout = parse_int(k, v)?,
                "claim_interval" => o.claim_interval = parse_int(k, v)?,
                "serializer" => o.serializer = parse_int(k, v)?,
                k if IGNORED.contains(&k) => {}
                k => {
                    return Err(MessengerError::config(format!(
                        "Invalid option(s) \"{k}\" passed to the Redis Messenger transport."
                    )))
                }
            }
        }
        // path segments win, as in Connection::fromDsn()
        for (i, slot) in [&mut o.stream, &mut o.group, &mut o.consumer]
            .into_iter()
            .enumerate()
        {
            if let Some(v) = dsn.path.get(i) {
                *slot = v.clone();
            }
        }
        for (name, v) in [
            ("stream", &o.stream),
            ("group", &o.group),
            ("consumer", &o.consumer),
        ] {
            if v.is_empty() {
                return Err(MessengerError::config(format!(
                    "\"{name}\" should be configured, got an empty string."
                )));
            }
        }
        if !matches!(o.serializer, 0 | 1) {
            return Err(MessengerError::config(
                "only serializer=1 (PHP) and serializer=0 (none) are supported",
            ));
        }
        Ok(o)
    }

    pub(crate) fn queue(&self) -> String {
        format!("{}__queue", self.stream)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn options_from_dsn_like_symfony() {
        let d = Dsn::parse(
            "redis://127.0.0.1:56391/orders/workers/c7?delete_after_ack=0&serializer=0&lazy=1",
        )
        .unwrap();
        let o = RedisOptions::from_dsn(&d, &BTreeMap::new()).unwrap();
        assert_eq!(
            (o.stream.as_str(), o.group.as_str(), o.consumer.as_str()),
            ("orders", "workers", "c7")
        );
        assert!(!o.delete_after_ack && o.delete_after_reject);
        assert_eq!((o.serializer, o.queue()), (0, "orders__queue".to_string()));
        let d = Dsn::parse("redis://localhost?nope=1").unwrap();
        assert!(RedisOptions::from_dsn(&d, &BTreeMap::new()).is_err());
        let d = Dsn::parse("redis://localhost").unwrap();
        assert_eq!(
            RedisOptions::from_dsn(&d, &BTreeMap::new()).unwrap(),
            RedisOptions::default()
        );
    }
}
