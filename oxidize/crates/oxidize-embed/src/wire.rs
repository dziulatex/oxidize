//! The string protocol between Rust and the PHP glue: request metadata as
//! JSON, replies as a JSON head, a newline, then the raw body.

use crate::{EmbedError, HttpReply, HttpRequest};
use serde_json::{json, Value};

pub(crate) fn request_meta(
    request: &HttpRequest,
    route: Option<&str>,
    is_granted: &[String],
    nonce: Option<&str>,
    params: &[(String, String)],
) -> String {
    let params: serde_json::Map<String, Value> = params
        .iter()
        .map(|(k, v)| (k.clone(), Value::String(v.clone())))
        .collect();
    json!({
        "method": request.method.to_ascii_uppercase(),
        "uri": if request.uri.is_empty() { "/" } else { request.uri.as_str() },
        "headers": request.headers,
        "remote_addr": if request.remote_addr.is_empty() { "127.0.0.1" } else { request.remote_addr.as_str() },
        "remote_port": request.remote_port,
        "https": request.https,
        "route": route,
        "is_granted": is_granted,
        "nonce": nonce,
        "params": params,
    })
    .to_string()
}

/// Escapes a string for a PHP single-quoted literal.
pub(crate) fn php_single_quoted(s: &str) -> String {
    s.replace('\\', "\\\\").replace('\'', "\\'")
}

pub(crate) fn parse_json(raw: &[u8]) -> Result<Value, EmbedError> {
    serde_json::from_slice(raw).map_err(|e| EmbedError::Protocol(e.to_string()))
}

/// `{"status", "headers": [[name, value]], "opened"?}` "\n" body.
pub(crate) fn parse_http(raw: &[u8]) -> Result<(HttpReply, bool), EmbedError> {
    let split = raw
        .iter()
        .position(|&b| b == b'\n')
        .ok_or_else(|| EmbedError::Protocol("no head".into()))?;
    let head = parse_json(&raw[..split])?;
    let status = head["status"]
        .as_u64()
        .and_then(|s| u16::try_from(s).ok())
        .unwrap_or(500);
    let headers = head["headers"]
        .as_array()
        .map(|rows| {
            rows.iter()
                .filter_map(|r| {
                    Some((
                        r.get(0)?.as_str()?.to_string(),
                        r.get(1)?.as_str()?.to_string(),
                    ))
                })
                .collect()
        })
        .unwrap_or_default();
    let opened = head["opened"].as_bool().unwrap_or(false);
    Ok((
        HttpReply {
            status,
            headers,
            body: raw[split + 1..].to_vec(),
        },
        opened,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn single_quoted_escapes_backslashes_and_quotes() {
        assert_eq!(php_single_quoted(r"a\b'c"), r"a\\b\'c");
    }

    #[test]
    fn http_reply_keeps_repeated_headers_and_binary_body() {
        let raw = b"{\"status\":201,\"headers\":[[\"Set-Cookie\",\"a=1\"],[\"Set-Cookie\",\"b=2\"]],\"opened\":true}\n\x00\nx";
        let (reply, opened) = parse_http(raw).unwrap();
        assert_eq!(reply.status, 201);
        assert!(opened);
        assert_eq!(
            reply.headers_named("set-cookie").collect::<Vec<_>>(),
            ["a=1", "b=2"]
        );
        assert_eq!(reply.body, b"\x00\nx");
    }

    #[test]
    fn http_reply_without_head_is_a_protocol_error() {
        assert!(matches!(
            parse_http(b"no newline"),
            Err(EmbedError::Protocol(_))
        ));
    }
}
