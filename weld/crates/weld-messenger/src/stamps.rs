//! Symfony's stamps, with the exact JSON shape `ObjectNormalizer` gives them (camelCase
//! getter names, `DateTimeInterface` as RFC 3339).

use std::sync::Arc;

use chrono::{DateTime, FixedOffset, SecondsFormat, Utc};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::value::RawValue;
use serde_json::Value;

use crate::error::{MessengerError, Result};
use crate::stamp::{AnyStamp, RawStamp, Stamp, StampBox};

const NS: &str = "Symfony\\Component\\Messenger\\Stamp\\";

macro_rules! stamp_class {
    ($t:ty, $class:expr) => {
        impl Stamp for $t {
            const CLASS: &'static str = $class;
        }
    };
    ($t:ty, $class:expr, non_sendable) => {
        impl Stamp for $t {
            const CLASS: &'static str = $class;
            const SENDABLE: bool = false;
        }
    };
}

/// Delay before the message is available, in milliseconds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DelayStamp {
    pub delay: i64,
}
stamp_class!(
    DelayStamp,
    "Symfony\\Component\\Messenger\\Stamp\\DelayStamp"
);

impl DelayStamp {
    pub fn new(ms: i64) -> Self {
        DelayStamp { delay: ms }
    }
}

/// Sends to these transports instead of the routing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TransportNamesStamp {
    pub transport_names: Vec<String>,
}
stamp_class!(
    TransportNamesStamp,
    "Symfony\\Component\\Messenger\\Stamp\\TransportNamesStamp"
);

impl TransportNamesStamp {
    pub fn new<I: IntoIterator<Item = S>, S: Into<String>>(names: I) -> Self {
        TransportNamesStamp {
            transport_names: names.into_iter().map(Into::into).collect(),
        }
    }
}

/// A handler ran. Only the name crosses the wire: Symfony nulls the result when encoding.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HandledStamp {
    pub result: Value,
    pub handler_name: String,
}
stamp_class!(
    HandledStamp,
    "Symfony\\Component\\Messenger\\Stamp\\HandledStamp"
);

/// The envelope was sent to a transport (not sent over the wire).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SentStamp {
    pub sender_class: String,
    pub sender_alias: Option<String>,
}
stamp_class!(
    SentStamp,
    "Symfony\\Component\\Messenger\\Stamp\\SentStamp",
    non_sendable
);

/// The envelope came from this transport (not sent over the wire).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReceivedStamp {
    pub transport_name: String,
}
stamp_class!(
    ReceivedStamp,
    "Symfony\\Component\\Messenger\\Stamp\\ReceivedStamp",
    non_sendable
);

/// Retry number `retry_count`, scheduled at `redelivered_at`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RedeliveryStamp {
    pub retry_count: u32,
    #[serde(serialize_with = "php_date", deserialize_with = "parse_date")]
    pub redelivered_at: DateTime<FixedOffset>,
}
stamp_class!(
    RedeliveryStamp,
    "Symfony\\Component\\Messenger\\Stamp\\RedeliveryStamp"
);

impl RedeliveryStamp {
    pub fn new(retry_count: u32) -> Self {
        // PHP's DateTimeNormalizer writes whole seconds.
        let now = Utc::now().fixed_offset();
        let now = DateTime::from_timestamp(now.timestamp(), 0)
            .unwrap()
            .fixed_offset();
        RedeliveryStamp {
            retry_count,
            redelivered_at: now,
        }
    }
}

/// Why handling failed (Symfony's `ErrorDetailsStamp`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ErrorDetailsStamp {
    pub exception_class: String,
    /// `int|string` in PHP.
    pub exception_code: Value,
    pub exception_message: String,
    /// PHP's normalized `FlattenException`, kept as the exact JSON text; `null` when
    /// written by Rust.
    #[serde(default)]
    pub flatten_exception: Option<Box<RawValue>>,
}
stamp_class!(
    ErrorDetailsStamp,
    "Symfony\\Component\\Messenger\\Stamp\\ErrorDetailsStamp"
);

impl ErrorDetailsStamp {
    pub fn new(class: impl Into<String>, code: i64, message: impl Into<String>) -> Self {
        ErrorDetailsStamp {
            exception_class: class.into(),
            exception_code: Value::from(code),
            exception_message: message.into(),
            flatten_exception: None,
        }
    }

    /// Symfony's `ErrorDetailsStamp::equals()` (codes compared as strings).
    pub fn same_error(&self, other: &ErrorDetailsStamp) -> bool {
        fn code(v: &Value) -> String {
            match v {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            }
        }
        let parse = |r: &Option<Box<RawValue>>| {
            r.as_ref()
                .and_then(|r| serde_json::from_str::<Value>(r.get()).ok())
        };
        if let (Some(a), Some(b)) = (
            parse(&self.flatten_exception),
            parse(&other.flatten_exception),
        ) {
            return ["class", "file", "line"]
                .iter()
                .all(|k| a.get(k) == b.get(k))
                && a.get("code").map(code) == b.get("code").map(code);
        }
        self.exception_class == other.exception_class
            && code(&self.exception_code) == code(&other.exception_code)
            && self.exception_message == other.exception_message
    }
}

/// Which bus dispatched the message; the worker dispatches it on the same bus.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BusNameStamp {
    pub bus_name: String,
}
stamp_class!(
    BusNameStamp,
    "Symfony\\Component\\Messenger\\Stamp\\BusNameStamp"
);

/// The message was moved to the failure transport from this receiver.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SentToFailureTransportStamp {
    pub original_receiver_name: String,
}
stamp_class!(
    SentToFailureTransportStamp,
    "Symfony\\Component\\Messenger\\Stamp\\SentToFailureTransportStamp"
);

/// The transport's id of the message (`mixed` in PHP: a string or an int).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TransportMessageIdStamp {
    pub id: Value,
}
stamp_class!(
    TransportMessageIdStamp,
    "Symfony\\Component\\Messenger\\Stamp\\TransportMessageIdStamp"
);

/// Doctrine transport: the row id being handled (not sent over the wire).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DoctrineReceivedStamp {
    pub id: String,
}
stamp_class!(
    DoctrineReceivedStamp,
    "Symfony\\Component\\Messenger\\Bridge\\Doctrine\\Transport\\DoctrineReceivedStamp",
    non_sendable
);

/// Redis transport: the stream entry id being handled (not sent over the wire).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RedisReceivedStamp {
    pub id: String,
}
stamp_class!(
    RedisReceivedStamp,
    "Symfony\\Component\\Messenger\\Bridge\\Redis\\Transport\\RedisReceivedStamp",
    non_sendable
);

/// In-memory transport: the message id (not sent over the wire).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InMemoryReceivedStamp {
    pub id: u64,
}
stamp_class!(
    InMemoryReceivedStamp,
    "weld_messenger::InMemoryReceivedStamp",
    non_sendable
);

/// Classes implementing `NonSendableStampInterface` in Symfony 7.4.
pub fn is_non_sendable(class: &str) -> bool {
    const LOCAL: &[&str] = &[
        "SentStamp",
        "DispatchAfterCurrentBusStamp",
        "ConsumedByWorkerStamp",
        "ReceivedStamp",
        "NoAutoAckStamp",
        "FlushBatchHandlersStamp",
        "SerializedMessageStamp",
        "SentForRetryStamp",
        "AckStamp",
        "HandlerArgumentsStamp",
    ];
    if let Some(short) = class.strip_prefix(NS) {
        return LOCAL.contains(&short);
    }
    class == DoctrineReceivedStamp::CLASS
        || class == RedisReceivedStamp::CLASS
        || class == "Symfony\\Component\\Messenger\\Bridge\\Amqp\\Transport\\AmqpReceivedStamp"
}

/// Decodes one normalized stamp of `class`: typed when the class is known, raw otherwise.
pub fn decode_stamp(class: &str, json: &str) -> Result<StampBox> {
    fn typed<S: Stamp>(json: &str) -> Result<StampBox> {
        let s: S = serde_json::from_str(json)
            .map_err(|e| MessengerError::Decoding(format!("Could not decode stamp: {e}")))?;
        Ok(StampBox(Arc::new(s) as Arc<dyn AnyStamp>))
    }
    match class {
        c if c == DelayStamp::CLASS => typed::<DelayStamp>(json),
        c if c == TransportNamesStamp::CLASS => typed::<TransportNamesStamp>(json),
        c if c == HandledStamp::CLASS => typed::<HandledStamp>(json),
        c if c == RedeliveryStamp::CLASS => typed::<RedeliveryStamp>(json),
        c if c == ErrorDetailsStamp::CLASS => typed::<ErrorDetailsStamp>(json),
        c if c == BusNameStamp::CLASS => typed::<BusNameStamp>(json),
        c if c == SentToFailureTransportStamp::CLASS => typed::<SentToFailureTransportStamp>(json),
        c if c == TransportMessageIdStamp::CLASS => typed::<TransportMessageIdStamp>(json),
        _ => Ok(RawStamp {
            class: class.to_owned(),
            json: json.to_owned(),
        }
        .into()),
    }
}

fn php_date<S: Serializer>(
    d: &DateTime<FixedOffset>,
    s: S,
) -> std::result::Result<S::Ok, S::Error> {
    // PHP's DATE_RFC3339: `2026-12-03T10:20:30+00:00`.
    s.serialize_str(&d.to_rfc3339_opts(SecondsFormat::Secs, false))
}

fn parse_date<'de, D: Deserializer<'de>>(
    d: D,
) -> std::result::Result<DateTime<FixedOffset>, D::Error> {
    let s = String::deserialize(d)?;
    DateTime::parse_from_rfc3339(&s).map_err(serde::de::Error::custom)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redelivery_date_is_php_rfc3339() {
        let s = RedeliveryStamp {
            retry_count: 2,
            redelivered_at: DateTime::parse_from_rfc3339("2026-12-03T10:20:30+00:00").unwrap(),
        };
        assert_eq!(
            serde_json::to_string(&s).unwrap(),
            r#"{"retryCount":2,"redeliveredAt":"2026-12-03T10:20:30+00:00"}"#
        );
    }

    #[test]
    fn non_sendable_classes() {
        assert!(is_non_sendable(SentStamp::CLASS));
        assert!(is_non_sendable(ReceivedStamp::CLASS));
        assert!(is_non_sendable(DoctrineReceivedStamp::CLASS));
        assert!(is_non_sendable(
            "Symfony\\Component\\Messenger\\Stamp\\AckStamp"
        ));
        assert!(!is_non_sendable(DelayStamp::CLASS));
        assert!(!is_non_sendable("App\\Stamp\\TenantStamp"));
    }

    #[test]
    fn error_details_equality_mirrors_symfony() {
        let a = ErrorDetailsStamp::new("E", 3, "boom");
        let mut b = ErrorDetailsStamp::new("E", 3, "boom");
        b.exception_code = Value::from("3");
        assert!(a.same_error(&b));
        assert!(!a.same_error(&ErrorDetailsStamp::new("E", 3, "other")));
    }
}
