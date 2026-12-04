//! The version handshake between this server and the Symfony bundle.
//!
//! The server and the bundle talk over internal requests whose format changes
//! between releases (request scope frames, the authorization replay's headers,
//! the service endpoint, the access map). They must be deployed together, so
//! both carry [`oxidize::PROTOCOL_VERSION`] (PHP: `Oxidize\Bundle\Protocol::VERSION`):
//!
//! - every internal request names the server's version: the
//!   `x-oxidize-protocol` header (access map, replay, service endpoint), the
//!   `protocol` field of the scope's meta frame;
//! - the bundle answers with its version: the `X-Oxidize-Protocol` response
//!   header, the `protocol` field of the scope's `opened` frame; on a
//!   different (or missing) server version it refuses with 409 and its own
//!   version instead of serving the request;
//! - the server refuses a reply that names another version, and a reply only
//!   the bundle's own code produces (an access map, a granted replay, a service
//!   envelope, an `opened` frame) without any version (a bundle from before the
//!   handshake). The request gets 502, the log names both versions, and the
//!   startup handshake (the access map fetched before serving) makes the
//!   server exit instead.
//!
//! The embedded transport compares the bundle's constant once, when the engine
//! has booted (`embed.rs`).

use std::sync::atomic::{AtomicU64, Ordering};

pub use oxidize::PROTOCOL_VERSION;

/// Request and response header carrying the protocol version.
pub const HEADER: &str = "x-oxidize-protocol";

/// The bundle speaks another protocol version than this server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mismatch {
    /// The bundle's version; `None` = the bundle sent none (it predates the handshake).
    pub bundle: Option<String>,
    /// Where it was seen ("access map", "request scope", ...).
    pub at: &'static str,
}

impl std::fmt::Display for Mismatch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let bundle = match &self.bundle {
            Some(v) => format!("protocol {v}"),
            None => "no protocol version (a bundle older than the version handshake)".into(),
        };
        write!(
            f,
            "Oxidize protocol mismatch in the {}: oxidize-server speaks protocol {PROTOCOL_VERSION}, the Symfony bundle {bundle}; deploy the bundle and the server together",
            self.at
        )
    }
}

/// Whether an error message is a protocol mismatch (every one starts like
/// [`Mismatch`]'s message), e.g. the startup handshake's.
pub fn is_mismatch(error: &str) -> bool {
    error.starts_with("Oxidize protocol mismatch")
}

static MISMATCHES: AtomicU64 = AtomicU64::new(0);

/// How many internal replies named another protocol version so far.
pub fn mismatches() -> u64 {
    MISMATCHES.load(Ordering::Relaxed)
}

impl Mismatch {
    /// Counts and logs the mismatch (first and every 100th time) and returns
    /// its message, for the 502 / the startup error.
    pub fn report(&self) -> String {
        let n = MISMATCHES.fetch_add(1, Ordering::Relaxed);
        let message = self.to_string();
        if n.is_multiple_of(100) {
            tracing::error!(
                server_protocol = PROTOCOL_VERSION,
                bundle_protocol = self.bundle.as_deref().unwrap_or("none"),
                "{message} ({} so far)",
                n + 1
            );
        }
        message
    }
}

/// The version a reply names in its `X-Oxidize-Protocol` header.
pub fn of_headers(headers: &[(String, String)]) -> Option<&str> {
    headers
        .iter()
        .find(|(n, _)| n.eq_ignore_ascii_case(HEADER))
        .map(|(_, v)| v.trim())
}

/// Checks a reply's version. `required`: the reply can only come from the
/// bundle's own code, so a missing version is a mismatch too; otherwise only
/// a version that differs is (a plain Symfony page carries none).
pub fn check(given: Option<&str>, required: bool, at: &'static str) -> Result<(), Mismatch> {
    match given {
        Some(v) if v == PROTOCOL_VERSION.to_string() => Ok(()),
        Some(v) => Err(Mismatch {
            bundle: Some(v.to_string()),
            at,
        }),
        None if required => Err(Mismatch { bundle: None, at }),
        None => Ok(()),
    }
}

/// [`check`] on a reply's headers.
pub fn check_headers(
    headers: &[(String, String)],
    required: bool,
    at: &'static str,
) -> Result<(), Mismatch> {
    check(of_headers(headers), required, at)
}

/// The `protocol` field of a JSON frame (the scope's `opened` frame), as text.
pub fn of_json(v: &serde_json::Value) -> Option<String> {
    match v {
        serde_json::Value::Number(n) => Some(n.to_string()),
        serde_json::Value::String(s) => Some(s.clone()),
        _ => None,
    }
}

/// The header pair every internal request carries.
pub fn request_header() -> (String, String) {
    (HEADER.to_string(), PROTOCOL_VERSION.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matching_versions_pass_and_others_fail() {
        let me = PROTOCOL_VERSION.to_string();
        assert!(check(Some(&me), true, "x").is_ok());
        assert!(check(None, false, "x").is_ok(), "a plain Symfony page");
        assert_eq!(
            check(None, true, "replay"),
            Err(Mismatch {
                bundle: None,
                at: "replay"
            })
        );
        let other = (PROTOCOL_VERSION + 1).to_string();
        let err = check(Some(&other), false, "access map").unwrap_err();
        let text = err.to_string();
        assert!(
            text.contains(&format!("speaks protocol {PROTOCOL_VERSION}")),
            "{text}"
        );
        assert!(text.contains(&format!("bundle protocol {other}")), "{text}");
        assert!(
            text.contains("deploy the bundle and the server together"),
            "{text}"
        );
        assert!(Mismatch {
            bundle: None,
            at: "x"
        }
        .to_string()
        .contains("older than the version handshake"));
        assert!(is_mismatch(&text));
        assert!(!is_mismatch("cannot connect to php-fpm"));
    }

    #[test]
    fn versions_are_read_from_headers_and_frames() {
        let headers = vec![("X-Oxidize-Protocol".to_string(), " 7 ".to_string())];
        assert_eq!(of_headers(&headers), Some("7"));
        assert_eq!(of_headers(&[]), None);
        assert_eq!(of_json(&serde_json::json!(3)), Some("3".into()));
        assert_eq!(of_json(&serde_json::json!("3")), Some("3".into()));
        assert_eq!(of_json(&serde_json::Value::Null), None);
    }
}
