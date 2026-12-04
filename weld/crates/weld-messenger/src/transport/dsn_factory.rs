//! Creates transports from DSNs (Symfony's `TransportFactory`).

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use super::dsn::{parse_bool, Dsn};
use super::{InMemoryTransport, SharedTransport, SyncTransport};
use crate::error::{MessengerError, Result};
use crate::serializer::Serializer;

/// Named database connections for `doctrine://<name>` DSNs.
#[derive(Debug, Clone, Default)]
pub struct Connections {
    pub urls: HashMap<String, String>,
}

/// Creates the transport a DSN names.
pub fn create(
    dsn: &str,
    options: &BTreeMap<String, String>,
    serializer: &Arc<dyn Serializer>,
    connections: &Connections,
) -> Result<SharedTransport> {
    let parsed = Dsn::parse(dsn)?;
    match parsed.scheme.as_str() {
        "sync" => Ok(Arc::new(SyncTransport)),
        "in-memory" => {
            let serialize = parsed
                .option("serialize", options)
                .map(|v| parse_bool("serialize", v))
                .transpose()?
                .unwrap_or(false);
            Ok(Arc::new(if serialize {
                InMemoryTransport::with_serializer(Arc::clone(serializer))
            } else {
                InMemoryTransport::new()
            }))
        }
        #[cfg(feature = "doctrine")]
        "doctrine" => {
            let url = connections.urls.get(&parsed.host).ok_or_else(|| {
                MessengerError::config(format!(
                    "Doctrine connection \"{}\" is not configured (MessengerBuilder::doctrine_connection).",
                    parsed.host
                ))
            })?;
            let t = super::doctrine::DoctrineTransport::from_dsn(
                &parsed,
                options,
                url,
                Arc::clone(serializer),
            )?;
            Ok(Arc::new(t))
        }
        #[cfg(feature = "redis")]
        "redis" | "rediss" | "valkey" | "valkeys" => {
            let t =
                super::redis::RedisTransport::from_dsn(&parsed, options, Arc::clone(serializer))?;
            Ok(Arc::new(t))
        }
        other => {
            let _ = connections;
            Err(MessengerError::config(format!(
                "No transport supports the given Messenger DSN \"{other}://...\"."
            )))
        }
    }
}
