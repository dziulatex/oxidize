//! `redis://host:port/stream/group/consumer` — Symfony's Redis streams transport.
//!
//! Layout (`Symfony\Component\Messenger\Bridge\Redis\Transport\Connection`):
//! - messages are stream entries with one field, `message` = `{"body":..,"headers":{..}}`,
//!   PHP-serialized as a string when `serializer=1` (phpredis' `SERIALIZER_PHP`, the default);
//! - delayed messages wait in the sorted set `<stream>__queue`, member
//!   `{"body":..,"headers":{..},"uniqid":..}` (raw JSON), score = due time in epoch ms; every
//!   `get()` moves due members to the stream with the same Lua claim script as Symfony;
//! - consumers read with `XREADGROUP GROUP <group> <consumer> COUNT 1 BLOCK 1`, first their
//!   own pending entries (`0`), then new ones (`>`); entries pending at another consumer for
//!   more than `redeliver_timeout` are claimed every `claim_interval`;
//! - ack and reject: `XACK`, then `XDEL` when `delete_after_ack` / `delete_after_reject`.

use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use indexmap::IndexMap;
use rand::RngCore;
use redis::aio::MultiplexedConnection;
use redis::Value;

mod options;
mod reply;

pub use options::RedisOptions;
use reply::{base64, bytes, enc, first_entry, int, kv, now_ms, string};
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;

use super::dsn::Dsn;
use super::php_serialize::{serialize_string, unserialize_string};
use super::{Receiver, Sender, Transport};
use crate::envelope::Envelope;
use crate::error::{MessengerError, Result};
use crate::json::to_php_json;
use crate::serializer::{EncodedEnvelope, Serializer};
use crate::stamps::{DelayStamp, RedisReceivedStamp, TransportMessageIdStamp};

const CLAIM_DELAYED_MESSAGE_SCRIPT: &str = "\
local message = redis.call('ZRANGEBYSCORE', KEYS[1], '-inf', ARGV[1], 'WITHSCORES', 'LIMIT', 0, 1)
if message[1] then
    redis.call('ZADD', KEYS[1], 'XX', ARGV[2], message[1])
end
return message";

#[derive(Serialize, Deserialize)]
struct StreamPayload {
    body: String,
    headers: IndexMap<String, String>,
}

#[derive(Serialize)]
struct DelayedPayload<'a> {
    body: &'a str,
    headers: &'a IndexMap<String, String>,
    uniqid: String,
}

#[derive(Default)]
struct ReadState {
    last_pending_id: Option<String>,
    inflight: HashSet<String>,
    next_claim: Option<Instant>,
    set_up: bool,
}

/// The Redis streams transport.
pub struct RedisTransport {
    client: redis::Client,
    conn: Mutex<Option<MultiplexedConnection>>,
    options: RedisOptions,
    serializer: Arc<dyn Serializer>,
    state: Mutex<ReadState>,
}

impl RedisTransport {
    pub fn from_dsn(
        dsn: &Dsn,
        extra: &BTreeMap<String, String>,
        serializer: Arc<dyn Serializer>,
    ) -> Result<Self> {
        let options = RedisOptions::from_dsn(dsn, extra)?;
        let tls = matches!(dsn.scheme.as_str(), "rediss" | "valkeys");
        let mut url = format!("{}://", if tls { "rediss" } else { "redis" });
        if let Some(p) = &dsn.password {
            let user = dsn.user.clone().unwrap_or_default();
            url.push_str(&format!("{}:{}@", enc(&user), enc(p)));
        } else if let Some(u) = &dsn.user {
            // `redis://secret@host`: a lone user part is the password (Symfony's auth)
            url.push_str(&format!(":{}@", enc(u)));
        }
        let host = if dsn.host.is_empty() {
            "127.0.0.1"
        } else {
            dsn.host.as_str()
        };
        url.push_str(&format!(
            "{host}:{}/{}",
            dsn.port.unwrap_or(6379),
            options.dbindex
        ));
        let client = redis::Client::open(url).map_err(MessengerError::config)?;
        Ok(RedisTransport {
            client,
            conn: Mutex::new(None),
            options,
            serializer,
            state: Mutex::new(ReadState {
                last_pending_id: Some("0".into()),
                ..ReadState::default()
            }),
        })
    }

    pub fn options(&self) -> &RedisOptions {
        &self.options
    }

    async fn conn(&self) -> Result<MultiplexedConnection> {
        let mut guard = self.conn.lock().await;
        if let Some(c) = &*guard {
            return Ok(c.clone());
        }
        let c = self
            .client
            .get_multiplexed_async_connection()
            .await
            .map_err(MessengerError::transport)?;
        *guard = Some(c.clone());
        Ok(c)
    }

    async fn query(&self, cmd: &redis::Cmd) -> Result<Value> {
        let mut c = self.conn().await?;
        match cmd.query_async::<Value>(&mut c).await {
            Ok(v) => Ok(v),
            Err(e) => {
                if e.is_io_error() || e.is_connection_dropped() {
                    *self.conn.lock().await = None;
                }
                Err(MessengerError::transport(e))
            }
        }
    }

    async fn ensure_setup(&self) -> Result<()> {
        if !self.options.auto_setup || self.state.lock().await.set_up {
            return Ok(());
        }
        self.setup_stream().await
    }

    async fn setup_stream(&self) -> Result<()> {
        let o = &self.options;
        let mut c = self.conn().await?;
        let created: redis::RedisResult<Value> = redis::cmd("XGROUP")
            .arg("CREATE")
            .arg(&o.stream)
            .arg(&o.group)
            .arg(0)
            .arg("MKSTREAM")
            .query_async(&mut c)
            .await;
        if let Err(e) = created {
            if e.code() != Some("BUSYGROUP") {
                return Err(MessengerError::transport(e));
            }
        }
        if o.delete_after_ack || o.delete_after_reject {
            let groups = self
                .query(redis::cmd("XINFO").arg("GROUPS").arg(&o.stream))
                .await?;
            if matches!(&groups, Value::Array(g) if g.len() > 1) {
                return Err(MessengerError::config(format!(
                    "More than one group exists for stream \"{}\", delete_after_ack and delete_after_reject \
                     cannot be enabled as it risks deleting messages before all groups could consume them.",
                    o.stream
                )));
            }
        }
        self.state.lock().await.set_up = true;
        Ok(())
    }

    /// Adds a message: to the stream now, or to the delayed sorted set.
    pub async fn add(
        &self,
        body: &str,
        headers: &IndexMap<String, String>,
        delay_ms: i64,
    ) -> Result<String> {
        self.ensure_setup().await?;
        let o = &self.options;
        if delay_ms > 0 {
            let mut raw = [0u8; 9];
            rand::thread_rng().fill_bytes(&mut raw);
            let uniqid = base64(&raw);
            let member = to_php_json(&DelayedPayload {
                body,
                headers,
                uniqid: uniqid.clone(),
            })?;
            let score = now_ms() + delay_ms;
            self.query(
                redis::cmd("ZADD")
                    .arg(o.queue())
                    .arg("NX")
                    .arg(score)
                    .arg(member),
            )
            .await?;
            return Ok(uniqid);
        }
        let json = to_php_json(&StreamPayload {
            body: body.to_owned(),
            headers: headers.clone(),
        })?;
        let value = if o.serializer == 1 {
            serialize_string(&json)
        } else {
            json
        };
        let mut cmd = redis::cmd("XADD");
        cmd.arg(&o.stream);
        if o.stream_max_entries > 0 {
            cmd.arg("MAXLEN").arg("~").arg(o.stream_max_entries);
        }
        cmd.arg("*").arg("message").arg(value);
        string(&self.query(&cmd).await?).ok_or_else(|| {
            MessengerError::transport("Could not add a message to the redis stream.")
        })
    }

    /// Moves due delayed messages to the stream (Symfony's `handleDelayedMessages()`).
    async fn handle_delayed(&self) -> Result<()> {
        let o = &self.options;
        let queue = o.queue();
        let now = now_ms();
        let claim_expiry = now + (o.redeliver_timeout * 1000).max(1000) / 1000 * 1000;
        let count = int(&self
            .query(redis::cmd("ZCOUNT").arg(&queue).arg(0).arg(now))
            .await?)
        .unwrap_or(0);
        for _ in 0..count {
            let claimed = self
                .query(
                    redis::cmd("EVAL")
                        .arg(CLAIM_DELAYED_MESSAGE_SCRIPT)
                        .arg(1)
                        .arg(&queue)
                        .arg(now)
                        .arg(claim_expiry),
                )
                .await?;
            let Value::Array(parts) = claimed else { break };
            let Some(member) = parts.first().and_then(bytes) else {
                break;
            };
            let payload: StreamPayload = match serde_json::from_slice::<StreamPayload>(member) {
                Ok(p) => p,
                Err(_) => StreamPayload {
                    body: String::from_utf8_lossy(member).into_owned(),
                    headers: IndexMap::new(),
                },
            };
            self.add(&payload.body, &payload.headers, 0).await?;
            self.query(redis::cmd("ZREM").arg(&queue).arg(member))
                .await?;
        }
        Ok(())
    }

    async fn read_group(&self, id: &str) -> Result<Option<(String, Option<Vec<u8>>)>> {
        let o = &self.options;
        let reply = self
            .query(
                redis::cmd("XREADGROUP")
                    .arg("GROUP")
                    .arg(&o.group)
                    .arg(&o.consumer)
                    .arg("COUNT")
                    .arg(1)
                    .arg("BLOCK")
                    .arg(1)
                    .arg("STREAMS")
                    .arg(&o.stream)
                    .arg(id),
            )
            .await?;
        Ok(first_entry(&reply))
    }

    async fn claim_old_pending(&self) -> Result<()> {
        let o = &self.options;
        let pending = self
            .query(
                redis::cmd("XPENDING")
                    .arg(&o.stream)
                    .arg(&o.group)
                    .arg("-")
                    .arg("+")
                    .arg(1),
            )
            .await?;
        let Value::Array(list) = pending else {
            return Ok(());
        };
        let Some(Value::Array(p)) = list.first() else {
            return Ok(());
        };
        let (Some(id), Some(owner), Some(idle)) = (
            p.first().and_then(string),
            p.get(1).and_then(string),
            p.get(2).and_then(int),
        ) else {
            return Ok(());
        };
        if owner == o.consumer || idle < o.redeliver_timeout * 1000 {
            return Ok(());
        }
        self.query(
            redis::cmd("XCLAIM")
                .arg(&o.stream)
                .arg(&o.group)
                .arg(&o.consumer)
                .arg(o.redeliver_timeout * 1000)
                .arg(&id)
                .arg("JUSTID"),
        )
        .await?;
        self.state.lock().await.last_pending_id = Some("0".into());
        Ok(())
    }

    /// The next entry for this consumer (Symfony's `Connection::get()`).
    pub async fn take(&self) -> Result<Option<(String, Option<Vec<u8>>)>> {
        self.ensure_setup().await?;
        let delayed = self.handle_delayed().await;
        if let Some(m) = self.pending().await? {
            return Ok(Some(m));
        }
        let claim_due = {
            let st = self.state.lock().await;
            st.last_pending_id.is_none() && st.next_claim.is_none_or(|t| t <= Instant::now())
        };
        if claim_due {
            self.claim_old_pending().await?;
            self.state.lock().await.next_claim = Some(
                Instant::now() + Duration::from_millis(self.options.claim_interval.max(0) as u64),
            );
            if let Some(m) = self.pending().await? {
                return Ok(Some(m));
            }
        }
        match self.read_group(">").await? {
            Some((id, data)) => {
                self.state.lock().await.inflight.insert(id.clone());
                Ok(Some((id, data)))
            }
            None => delayed.map(|_| None),
        }
    }

    async fn pending(&self) -> Result<Option<(String, Option<Vec<u8>>)>> {
        loop {
            let Some(from) = self.state.lock().await.last_pending_id.clone() else {
                return Ok(None);
            };
            match self.read_group(&from).await? {
                None => {
                    self.state.lock().await.last_pending_id = None;
                    return Ok(None);
                }
                Some((id, data)) => {
                    let mut st = self.state.lock().await;
                    st.last_pending_id = Some(id.clone());
                    if st.inflight.insert(id.clone()) {
                        return Ok(Some((id, data)));
                    }
                }
            }
        }
    }

    async fn ack_id(&self, id: &str, delete: bool) -> Result<()> {
        let o = &self.options;
        let acked = int(&self
            .query(redis::cmd("XACK").arg(&o.stream).arg(&o.group).arg(id))
            .await?)
        .unwrap_or(0);
        if acked > 0 && delete {
            self.query(redis::cmd("XDEL").arg(&o.stream).arg(id))
                .await?;
        }
        self.state.lock().await.inflight.remove(id);
        if acked == 0 {
            return Err(MessengerError::transport(format!(
                "Could not acknowledge redis message \"{id}\"."
            )));
        }
        Ok(())
    }

    fn received_id(envelope: &Envelope) -> Result<String> {
        envelope
            .last::<RedisReceivedStamp>()
            .map(|s| s.id.clone())
            .ok_or_else(|| {
                MessengerError::transport("No RedisReceivedStamp found on the Envelope.")
            })
    }
}

#[async_trait]
impl Sender for RedisTransport {
    async fn send(&self, envelope: Envelope) -> Result<Envelope> {
        let encoded = self.serializer.encode(&envelope)?;
        let delay = envelope.last::<DelayStamp>().map_or(0, |d| d.delay);
        let id = self.add(&encoded.body, &encoded.headers, delay).await?;
        Ok(envelope.with(TransportMessageIdStamp { id: id.into() }))
    }
}

#[async_trait]
impl Receiver for RedisTransport {
    async fn get(&self) -> Result<Vec<Envelope>> {
        loop {
            let Some((id, data)) = self.take().await? else {
                return Ok(Vec::new());
            };
            // an entry deleted while pending comes back without data: drop it
            let Some(data) = data else {
                let _ = self.ack_id(&id, self.options.delete_after_reject).await;
                continue;
            };
            let json = unserialize_string(&data).unwrap_or(&data);
            let decoded = serde_json::from_slice::<StreamPayload>(json)
                .map_err(|e| {
                    MessengerError::Decoding(format!(
                        "Could not decode the Redis stream entry: {e}"
                    ))
                })
                .and_then(|p| {
                    self.serializer.decode(&EncodedEnvelope {
                        body: p.body,
                        headers: p.headers,
                    })
                });
            return match decoded {
                Ok(env) => Ok(vec![env
                    .without_all::<TransportMessageIdStamp>()
                    .with(RedisReceivedStamp { id: id.clone() })
                    .with(TransportMessageIdStamp { id: id.into() })]),
                Err(e) => {
                    self.ack_id(&id, self.options.delete_after_reject).await?;
                    Err(e)
                }
            };
        }
    }

    async fn ack(&self, envelope: &Envelope) -> Result<()> {
        self.ack_id(&Self::received_id(envelope)?, self.options.delete_after_ack)
            .await
    }

    async fn reject(&self, envelope: &Envelope) -> Result<()> {
        self.ack_id(
            &Self::received_id(envelope)?,
            self.options.delete_after_reject,
        )
        .await
    }

    async fn message_count(&self) -> Result<Option<u64>> {
        let groups = self
            .query(redis::cmd("XINFO").arg("GROUPS").arg(&self.options.stream))
            .await?;
        let Value::Array(groups) = groups else {
            return Ok(Some(0));
        };
        for g in groups {
            let fields = kv(&g);
            if fields.get("name").and_then(|v| string(v)).as_deref()
                == Some(self.options.group.as_str())
            {
                return Ok(Some(
                    fields.get("lag").and_then(|v| int(v)).unwrap_or(0).max(0) as u64,
                ));
            }
        }
        Ok(Some(0))
    }
}

#[async_trait]
impl Transport for RedisTransport {
    async fn setup(&self) -> Result<()> {
        self.setup_stream().await
    }
}
