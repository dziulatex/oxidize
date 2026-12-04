//! Redis reply parsing and small encoders shared by the transport.

use std::collections::BTreeMap;

use redis::Value;

pub(crate) fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

pub(crate) fn bytes(v: &Value) -> Option<&[u8]> {
    match v {
        Value::BulkString(b) => Some(b),
        Value::SimpleString(s) => Some(s.as_bytes()),
        _ => None,
    }
}

pub(crate) fn string(v: &Value) -> Option<String> {
    bytes(v).map(|b| String::from_utf8_lossy(b).into_owned())
}

pub(crate) fn int(v: &Value) -> Option<i64> {
    match v {
        Value::Int(i) => Some(*i),
        other => string(other)?.parse().ok(),
    }
}

pub(crate) fn kv(v: &Value) -> BTreeMap<String, &Value> {
    match v {
        Value::Array(items) => items
            .chunks(2)
            .filter_map(|c| Some((string(c.first()?)?, c.get(1)?)))
            .collect(),
        Value::Map(pairs) => pairs
            .iter()
            .filter_map(|(k, v)| Some((string(k)?, v)))
            .collect(),
        _ => BTreeMap::new(),
    }
}

/// The first entry of an XREADGROUP reply: `(id, Some(message field) | None if deleted)`.
pub(crate) fn first_entry(reply: &Value) -> Option<(String, Option<Vec<u8>>)> {
    let streams: Vec<&Value> = match reply {
        Value::Array(s) => s
            .iter()
            .filter_map(|s| match s {
                Value::Array(pair) => pair.get(1),
                _ => None,
            })
            .collect(),
        Value::Map(m) => m.iter().map(|(_, v)| v).collect(),
        _ => return None,
    };
    let Value::Array(entries) = streams.first()? else {
        return None;
    };
    let Value::Array(entry) = entries.first()? else {
        return None;
    };
    let id = string(entry.first()?)?;
    let data = match entry.get(1) {
        Some(fields @ (Value::Array(_) | Value::Map(_))) => kv(fields)
            .get("message")
            .and_then(|v| bytes(v))
            .map(<[u8]>::to_vec),
        _ => None,
    };
    Some((id, data))
}

pub(crate) fn base64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    data.chunks(3)
        .flat_map(|c| {
            let n = (c[0] as u32) << 16
                | (*c.get(1).unwrap_or(&0) as u32) << 8
                | *c.get(2).unwrap_or(&0) as u32;
            let len = c.len() + 1;
            (0..4).map(move |i| {
                if i < len {
                    T[(n >> (18 - 6 * i) & 63) as usize] as char
                } else {
                    '='
                }
            })
        })
        .collect()
}

pub(crate) fn enc(s: &str) -> String {
    url::form_urlencoded::byte_serialize(s.as_bytes()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_matches_php() {
        // php -r 'echo base64_encode("\x00\x01\x02abcdef");'
        assert_eq!(base64(b"\x00\x01\x02abcdef"), "AAECYWJjZGVm");
        assert_eq!(base64(b"ab"), "YWI=");
    }

    #[test]
    fn parses_xreadgroup_replies() {
        let b = |s: &str| Value::BulkString(s.as_bytes().to_vec());
        let reply = Value::Array(vec![Value::Array(vec![
            b("orders"),
            Value::Array(vec![Value::Array(vec![
                b("1-0"),
                Value::Array(vec![b("message"), b("{}")]),
            ])]),
        ])]);
        assert_eq!(
            first_entry(&reply),
            Some(("1-0".into(), Some(b"{}".to_vec())))
        );
        let deleted = Value::Array(vec![Value::Array(vec![
            b("orders"),
            Value::Array(vec![Value::Array(vec![b("2-0"), Value::Nil])]),
        ])]);
        assert_eq!(first_entry(&deleted), Some(("2-0".into(), None)));
        assert_eq!(first_entry(&Value::Nil), None);
    }
}
