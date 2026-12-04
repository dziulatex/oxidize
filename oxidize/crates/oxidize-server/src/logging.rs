//! Structured logs (`tracing`) and request ids.
//!
//! - `OXIDIZE_LOG`: the filter, in `RUST_LOG` syntax (`info` by default; e.g.
//!   `warn,oxidize_server=debug`). Without it `RUST_LOG` is read.
//! - `OXIDIZE_LOG_FORMAT`: `text` (default) or `json` (one object per line,
//!   with the request span's fields: `request_id`, `method`, `path`).
//!
//! Every request gets an id: the client's `x-request-id` when it is a
//! reasonable token (1..=128 characters of `[A-Za-z0-9._:-]`), a fresh one
//! otherwise. It is put on the request before
//! routing, so PHP sees it as `HTTP_X_REQUEST_ID` on every path (proxied
//! requests, request scopes, authorization replays, per-call service
//! requests), in every log line of the request (span `request`), and on the
//! response.

use axum::http::HeaderValue;
use std::sync::atomic::{AtomicU64, Ordering};

/// The request id header (accepted from clients, passed to PHP, echoed).
pub const REQUEST_ID: &str = "x-request-id";

/// How logs are written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LogFormat {
    Text,
    Json,
}

impl LogFormat {
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim() {
            "" | "text" => Some(Self::Text),
            "json" => Some(Self::Json),
            _ => None,
        }
    }
}

/// Installs the global log subscriber from `OXIDIZE_LOG` / `OXIDIZE_LOG_FORMAT`
/// (see the module docs). A no-op when the process already has one (an
/// embedding binary or a test installed its own). Errors only on bad settings.
pub fn init() -> Result<(), String> {
    use tracing_subscriber::EnvFilter;
    let format = match std::env::var("OXIDIZE_LOG_FORMAT") {
        Ok(v) => LogFormat::parse(&v).ok_or_else(|| {
            format!("OXIDIZE_LOG_FORMAT must be \"text\" or \"json\", got \"{v}\"")
        })?,
        Err(_) => LogFormat::Text,
    };
    let spec = std::env::var("OXIDIZE_LOG")
        .or_else(|_| std::env::var("RUST_LOG"))
        .unwrap_or_else(|_| "info".into());
    let filter = EnvFilter::try_new(&spec).map_err(|e| format!("OXIDIZE_LOG: {e}"))?;
    let builder = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .with_ansi(false);
    // The core's error lines (a handler's 500 detail) join the structured logs.
    oxidize::log::set_logger(|message| tracing::error!(target: "oxidize", "{message}"));
    let _ = match format {
        LogFormat::Text => builder.try_init(),
        LogFormat::Json => builder
            .json()
            .flatten_event(true)
            .with_current_span(true)
            .with_span_list(false)
            .try_init(),
    };
    Ok(())
}

/// Whether a client's request id is kept: 1..=128 characters of
/// `[A-Za-z0-9._:-]` (it goes into logs, to PHP and back to the client as is;
/// security review 2 LOW 4: `<>&;%{}$` passed, enough for log impersonation
/// or stored XSS in an HTML log viewer). UUIDs, ULIDs, hex and trace ids
/// (`00-<trace>-<span>-01`) fit.
pub fn valid_request_id(v: &[u8]) -> bool {
    (1..=128).contains(&v.len())
        && v.iter()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
}

/// A fresh request id: 32 hex digits, unique in the process (a counter mixed
/// with a random per-process seed), not guessable from earlier ones.
pub fn new_request_id() -> String {
    static SEED: std::sync::OnceLock<(u64, u64)> = std::sync::OnceLock::new();
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let (a, b) = *SEED.get_or_init(|| {
        let mut bytes = [0u8; 16];
        let random = std::fs::File::open("/dev/urandom")
            .and_then(|mut f| std::io::Read::read_exact(&mut f, &mut bytes))
            .is_ok();
        if !random {
            let t = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos());
            bytes = (t ^ (u128::from(std::process::id()) << 64)).to_le_bytes();
        }
        let (lo, hi) = bytes.split_at(8);
        (
            u64::from_le_bytes(lo.try_into().unwrap_or_default()),
            u64::from_le_bytes(hi.try_into().unwrap_or_default()),
        )
    });
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    format!(
        "{:016x}{:016x}",
        splitmix(a ^ n),
        splitmix(b.wrapping_add(n))
    )
}

fn splitmix(mut z: u64) -> u64 {
    z = z.wrapping_add(0x9e37_79b9_7f4a_7c15);
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

/// The request's id: the client's valid `x-request-id`, else a fresh one,
/// which replaces whatever the client sent (so PHP sees the id the logs use).
pub fn request_id(headers: &mut axum::http::HeaderMap) -> HeaderValue {
    let mut given = headers.get_all(REQUEST_ID).iter();
    if let (Some(v), None) = (given.next(), given.next()) {
        if valid_request_id(v.as_bytes()) {
            return v.clone();
        }
    }
    let fresh =
        HeaderValue::from_str(&new_request_id()).unwrap_or_else(|_| HeaderValue::from_static("0"));
    headers.insert(REQUEST_ID, fresh.clone());
    fresh
}

#[cfg(test)]
mod tests {
    use super::*;

    // Security review 2 LOW 4: `<script>`, `;`, `%`, `{}`, `$`, `&` were kept
    // and went into logs and HTML log viewers as is.
    #[test]
    fn client_ids_are_kept_only_when_reasonable() {
        assert!(valid_request_id(b"abc-123_X.y:z"));
        assert!(valid_request_id(b"0af7651916cd43dd8448eb211c80319c"));
        assert!(valid_request_id(
            b"00-4bf92f3577b34da6a3ce929d0e0e4736-00f067aa0ba902b7-01"
        ));
        for bad in [
            &b"<script>alert(1)</script>"[..],
            b"a;b",
            b"a%0Ab",
            b"${jndi}",
            b"a&b",
            b"a/b",
            b"a+b=",
            b"a'b",
        ] {
            assert!(!valid_request_id(bad), "{}", String::from_utf8_lossy(bad));
        }
        assert!(!valid_request_id(b""));
        assert!(!valid_request_id(b"with space"));
        assert!(!valid_request_id(b"quote\""));
        assert!(!valid_request_id(&[b'a'; 129]));
        assert!(valid_request_id(&[b'a'; 128]));
        assert!(!valid_request_id("ünicode".as_bytes()));
    }

    #[test]
    fn fresh_ids_are_unique_hex() {
        let (a, b) = (new_request_id(), new_request_id());
        assert_eq!(a.len(), 32);
        assert!(a.bytes().all(|c| c.is_ascii_hexdigit()));
        assert_ne!(a, b);
    }

    #[test]
    fn a_request_without_a_usable_id_gets_one_on_its_headers() {
        let mut h = axum::http::HeaderMap::new();
        h.insert(REQUEST_ID, HeaderValue::from_static("client-1"));
        assert_eq!(request_id(&mut h), "client-1");
        let mut h = axum::http::HeaderMap::new();
        h.insert(REQUEST_ID, HeaderValue::from_static("bad id"));
        let id = request_id(&mut h);
        assert_eq!(id.len(), 32);
        assert_eq!(h[REQUEST_ID], id, "PHP sees the id the logs use");
        let mut h = axum::http::HeaderMap::new();
        h.append(REQUEST_ID, HeaderValue::from_static("a"));
        h.append(REQUEST_ID, HeaderValue::from_static("b"));
        let id = request_id(&mut h);
        assert_eq!(h.get_all(REQUEST_ID).iter().count(), 1, "two ids: replaced");
        assert_eq!(id.len(), 32);
        assert!(LogFormat::parse("json") == Some(LogFormat::Json));
        assert!(LogFormat::parse("xml").is_none());
    }
}
