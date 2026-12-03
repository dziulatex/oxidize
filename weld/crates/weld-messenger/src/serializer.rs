//! The wire format of `messenger.transport.symfony_serializer` with the `json` format.
//!
//! ```text
//! body:    {"orderId":"o-1","amountCents":4250}          the message, ObjectNormalizer + json_encode
//! headers: type                         App\Message\OrderPlaced
//!          X-Message-Stamp-<FQCN>       [{...},{...}]   one header per stamp class
//!          Content-Type                 application/json
//! ```
//!
//! Transports store `body` and `headers` side by side (Doctrine: two columns; Redis: one JSON
//! object `{"body": .., "headers": {..}}`).

use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;

use crate::envelope::Envelope;
use crate::error::{MessengerError, Result};
use crate::json::to_php_json;
use crate::message::MessageRegistry;
use crate::stamp::Stamp;
use crate::stamps::{decode_stamp, is_non_sendable, HandledStamp};

pub const STAMP_HEADER_PREFIX: &str = "X-Message-Stamp-";

/// What a transport stores: a body and ordered headers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EncodedEnvelope {
    pub body: String,
    pub headers: IndexMap<String, String>,
}

/// Turns envelopes into transport payloads and back (Symfony's `SerializerInterface`).
pub trait Serializer: Send + Sync {
    fn encode(&self, envelope: &Envelope) -> Result<EncodedEnvelope>;
    fn decode(&self, encoded: &EncodedEnvelope) -> Result<Envelope>;
}

/// Symfony's `Serializer` with the JSON format: the only format PHP and Rust can share.
#[derive(Debug, Clone)]
pub struct SymfonySerializer {
    registry: MessageRegistry,
}

impl Default for SymfonySerializer {
    fn default() -> Self {
        Self::new(MessageRegistry::global().clone())
    }
}

impl SymfonySerializer {
    pub fn new(registry: MessageRegistry) -> Self {
        SymfonySerializer { registry }
    }

    pub fn registry(&self) -> &MessageRegistry {
        &self.registry
    }

    /// Decodes stamps only (handy to inspect messages of types Rust does not know).
    pub fn decode_stamps(&self, encoded: &EncodedEnvelope) -> Result<Vec<crate::StampBox>> {
        let mut out = Vec::new();
        for (name, value) in &encoded.headers {
            let Some(class) = name.strip_prefix(STAMP_HEADER_PREFIX) else {
                continue;
            };
            // encoding strips these, so they never legitimately come from a transport
            if is_non_sendable(class) {
                continue;
            }
            let list: Vec<&RawValue> = serde_json::from_str(value).map_err(|e| {
                MessengerError::Decoding(format!("Could not decode stamp \"{class}\": {e}"))
            })?;
            for v in list {
                out.push(decode_stamp(class, v.get())?);
            }
        }
        Ok(out)
    }
}

impl Serializer for SymfonySerializer {
    fn encode(&self, envelope: &Envelope) -> Result<EncodedEnvelope> {
        let message = envelope.message();
        let body = match envelope.serialized_body() {
            Some(b) => b.to_owned(),
            None => message.to_json()?,
        };
        let mut headers = IndexMap::new();
        headers.insert("type".to_owned(), message.php_class().to_owned());
        let mut handled = Vec::new();
        for (class, stamps) in envelope.stamps().groups() {
            let mut values = Vec::with_capacity(stamps.len());
            for s in stamps.iter().filter(|s| s.0.sendable()) {
                match s.0.as_any().downcast_ref::<HandledStamp>() {
                    // handler results are for synchronous callers: only the names travel
                    Some(h) => handled.push(to_php_json(&HandledStamp {
                        result: serde_json::Value::Null,
                        handler_name: h.handler_name.clone(),
                    })?),
                    None => values.push(s.0.to_json()?),
                }
            }
            if !values.is_empty() {
                headers.insert(format!("{STAMP_HEADER_PREFIX}{class}"), json_list(&values));
            }
        }
        if !handled.is_empty() {
            headers.insert(
                format!("{STAMP_HEADER_PREFIX}{}", HandledStamp::CLASS),
                json_list(&handled),
            );
        }
        headers.insert("Content-Type".to_owned(), "application/json".to_owned());
        Ok(EncodedEnvelope { body, headers })
    }

    fn decode(&self, encoded: &EncodedEnvelope) -> Result<Envelope> {
        if encoded.body.is_empty() || encoded.headers.is_empty() {
            return Err(MessengerError::Decoding(
                "Encoded envelope should have at least a \"body\" and some \"headers\".".into(),
            ));
        }
        let class = encoded
            .headers
            .get("type")
            .filter(|t| !t.is_empty())
            .ok_or_else(|| {
                MessengerError::Decoding("Encoded envelope does not have a \"type\" header.".into())
            })?;
        let stamps = self.decode_stamps(encoded)?;
        let message = self.registry.decode(class, &encoded.body)?;
        Ok(Envelope::from_any(message)
            .with_all(stamps)
            .with_serialized(&encoded.body))
    }
}

fn json_list(items: &[String]) -> String {
    format!("[{}]", items.join(","))
}
