//! `ServiceBackend` for mode B without a request scope (the per-call path):
//! calls PHP services and request state through the bundle's internal endpoint (`POST /_oxidize/services`, shared secret)
//! via the PHP transport (php-fpm or embedded), carrying the original request's credentials so that Symfony
//! sees the same user and session.

use crate::fpm::PhpTransport;
use oxidize::{ServiceBackend, ServiceError};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::sync::Mutex;

pub const ENDPOINT: &str = "/_oxidize/services";

/// Symfony's session listener decision for a response that used the session:
/// merged into the handler's `Cache-Control` when a per-call request set a cookie.
pub const PRIVATE_CACHE_CONTROL: &str = "max-age=0, must-revalidate, private";

/// Why `ctx.dbal().transaction()` is refused on per-call requests (mode B
/// without a request scope).
pub const DBAL_TRANSACTION_MODE_B: &str = "DBAL transactions are not available on per-call PHP requests: this native request \
     has no request scope (OXIDIZE_FPM_SCOPES=0, all scopes busy, or the scope could not be opened), so every ctx.dbal() \
     call is a separate internal request to PHP and a transaction cannot span them. Enable request scopes, move the unit \
     of work into a PHP service method (called with ctx.service()), or run it in mode A.";
pub const SECRET_HEADER: &str = "x-oxidize-secret";
pub const AUTHORIZE_HEADER: &str = "x-oxidize-authorize";
/// The Rust route an authorization replay is for (see [`authorize_replay`]).
pub const ROUTE_HEADER: &str = "x-oxidize-route";
/// Its `#[is_granted]` attributes, as a JSON list.
pub const IS_GRANTED_HEADER: &str = "x-oxidize-is-granted";
/// A fresh nonce per replay, for the grant marker.
pub const NONCE_HEADER: &str = "x-oxidize-authorize-nonce";
/// `AuthorizeListener`'s grant marker on the response (see [`granted_marker`]).
pub const GRANTED_HEADER: &str = "x-oxidize-granted";

/// Request headers that identify the user/session and are replayed to PHP on
/// per-call requests, with the request id (logs on both sides correlate).
pub const CREDENTIAL_HEADERS: &[&str] = &["cookie", "authorization", crate::logging::REQUEST_ID];

pub struct EndpointServices {
    pub php: Arc<dyn PhpTransport>,
    pub secret: String,
    pub runtime: tokio::runtime::Handle,
    /// Credentials of the incoming request (see `CREDENTIAL_HEADERS`).
    pub credentials: Vec<(String, String)>,
    /// `Set-Cookie` headers PHP sent back (e.g. a started session); the
    /// server adds them to the final response.
    pub set_cookies: Mutex<Vec<String>>,
    /// Symfony's caching decision on the internal replies (`Cache-Control`
    /// other than the default, `Expires`, `Pragma`, `Vary`; see
    /// `scope::relayed_headers`), applied to the final response like a
    /// request scope's.
    pub caching: Mutex<Vec<(String, String)>>,
    /// Shared by all requests: which ids the Symfony container exposes. The
    /// container is compiled, so the answer never changes while PHP runs; this
    /// saves one internal request per service call.
    pub known: Arc<KnownServices>,
    /// `ctx.end_php_scope()` was called: later PHP calls are refused, as in a
    /// request scope, so a handler behaves the same on this path.
    pub ended: AtomicBool,
    /// The client's address, for `REMOTE_ADDR` of the internal requests.
    pub peer: Option<std::net::SocketAddr>,
    /// A reply came from a bundle speaking another protocol version: the
    /// server answers 502 instead of the handler's output.
    pub mismatch: Mutex<Option<String>>,
}

/// Process-wide cache of `has(id)` answers from PHP.
#[derive(Default, Debug)]
pub struct KnownServices(Mutex<HashMap<String, bool>>);

impl KnownServices {
    pub fn get(&self, id: &str) -> Option<bool> {
        self.0
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(id)
            .copied()
    }
    /// Remembers an answer; at most [`KnownServices::MAX`] ids (dynamic ids
    /// from handlers must not grow it without bound), later ones are asked again.
    pub fn put(&self, id: &str, known: bool) {
        let mut map = self.0.lock().unwrap_or_else(|p| p.into_inner());
        if map.len() < Self::MAX || map.contains_key(id) {
            map.insert(id.to_string(), known);
        }
    }

    pub const MAX: usize = 4096;
}

impl EndpointServices {
    pub fn new(
        php: Arc<dyn PhpTransport>,
        secret: String,
        runtime: tokio::runtime::Handle,
        credentials: Vec<(String, String)>,
        known: Arc<KnownServices>,
    ) -> Self {
        Self {
            php,
            secret,
            runtime,
            credentials,
            set_cookies: Mutex::new(Vec::new()),
            caching: Mutex::new(Vec::new()),
            known,
            ended: AtomicBool::new(false),
            peer: None,
            mismatch: Mutex::new(None),
        }
    }

    /// The protocol mismatch a reply showed, if any (see [`crate::protocol`]).
    pub fn mismatch(&self) -> Option<String> {
        self.mismatch
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    fn post(&self, payload: Value) -> Result<Value, String> {
        let mut headers = vec![
            ("content-type".to_string(), "application/json".to_string()),
            (SECRET_HEADER.to_string(), self.secret.clone()),
            crate::protocol::request_header(),
        ];
        headers.extend(self.credentials.iter().cloned());
        // Handlers run on the blocking pool (spawn_blocking), where block_on is allowed.
        let reply = self.runtime.block_on(self.php.send(
            "POST",
            ENDPOINT,
            &headers,
            payload.to_string().into_bytes(),
            self.peer,
        ))?;
        self.collect_cookies(&reply.headers);
        // A 200 here is the bundle's ServiceEndpointController.
        if let Err(m) =
            crate::protocol::check_headers(&reply.headers, reply.status == 200, "service endpoint")
        {
            let message = m.report();
            *self.mismatch.lock().unwrap_or_else(|p| p.into_inner()) = Some(message.clone());
            return Err(message);
        }
        if reply.status != 200 {
            return Err(format!(
                "service endpoint answered HTTP {}: {}",
                reply.status,
                String::from_utf8_lossy(&reply.body)
            ));
        }
        serde_json::from_slice(&reply.body)
            .map_err(|e| format!("malformed service endpoint reply: {e}"))
    }

    /// Keeps what an internal reply relays to the client: its `Set-Cookie`
    /// headers and Symfony's caching decision (see [`EndpointServices::caching`]).
    pub fn collect_cookies(&self, headers: &[(String, String)]) {
        let mut jar = self.set_cookies.lock().unwrap_or_else(|p| p.into_inner());
        let mut caching = self.caching.lock().unwrap_or_else(|p| p.into_inner());
        for (name, value) in crate::scope::relayed_headers(headers.to_vec()) {
            if name.eq_ignore_ascii_case("set-cookie") {
                if !jar.contains(&value) {
                    jar.push(value);
                }
            } else if !caching
                .iter()
                .any(|(n, v)| n.eq_ignore_ascii_case(&name) && *v == value)
            {
                caching.push((name, value));
            }
        }
    }

    /// The headers the final response gets from the per-call requests, as
    /// from a request scope (`scope::apply_relayed`): every `Set-Cookie`,
    /// Symfony's caching decision, and, whenever PHP set a cookie, `private`
    /// (security review 2 MEDIUM 1: a session-using handler on this path kept
    /// its `public, s-maxage=10` while PHPSESSID was set, so a shared cache
    /// could store one user's page and session cookie for everyone).
    pub fn take_relayed(&self) -> Vec<(String, String)> {
        let cookies = self.take_cookies();
        let mut out: Vec<(String, String)> = cookies
            .iter()
            .map(|c| ("Set-Cookie".to_string(), c.clone()))
            .collect();
        out.append(&mut std::mem::take(
            &mut *self.caching.lock().unwrap_or_else(|p| p.into_inner()),
        ));
        if !cookies.is_empty() {
            out.push((
                "Cache-Control".to_string(),
                PRIVATE_CACHE_CONTROL.to_string(),
            ));
        }
        out
    }

    /// Internal requests carry this client address as `REMOTE_ADDR`.
    pub fn with_peer(mut self, peer: Option<std::net::SocketAddr>) -> Self {
        self.peer = peer;
        self
    }

    pub fn take_cookies(&self) -> Vec<String> {
        std::mem::take(&mut *self.set_cookies.lock().unwrap_or_else(|p| p.into_inner()))
    }
}

/// Outcome of an authorization replay.
pub enum Replay {
    /// Symfony granted access: the user and the headers of its answer that
    /// reach the client (`Set-Cookie`, the caching decision; see
    /// `scope::relayed_headers`).
    Granted(Option<oxidize::User>, Vec<(String, String)>),
    /// Symfony answered by itself (401, 403, redirect): relay it as is.
    Answer(crate::fpm::FpmReply),
}

/// The Rust route a replay authorizes: its name and `#[is_granted]` attributes.
#[derive(Clone, Copy, Debug)]
pub struct Expected<'a> {
    pub route: &'a str,
    pub is_granted: &'a [String],
}

/// Replays a request (no body; the client's headers, internal ones already
/// removed) with the authorize secret: Symfony's router and firewall run for
/// the real path, and `AuthorizeListener` answers with the user, or Symfony
/// answers 401/403/redirect.
///
/// The replay names the route Rust will run (`x-oxidize-route`) and its
/// `#[is_granted]` attributes (`x-oxidize-is-granted`, JSON): Symfony may
/// match another route for the same URL (declaration order, decoded path,
/// security review HIGH 4), and `AuthorizeListener` refuses when it did and
/// checks Rust's attributes, never only those of the route it matched.
///
/// The replay is the same request as the client's (Host, X-Forwarded-*,
/// Accept, ... except the body headers), and a grant counts only with
/// `AuthorizeListener`'s marker: `x-oxidize-granted` = HMAC-SHA256 with the
/// secret over a fresh nonce (`x-oxidize-authorize-nonce`) and the route, so
/// no other `200 {"granted": true}` page can pass for one (LOW 12).
///
/// Counted in `oxidize_authorize_replays_total` (granted, refused, error).
pub async fn authorize_replay(
    php: &dyn PhpTransport,
    secret: &str,
    method: &str,
    uri: &str,
    client_headers: &[(String, String)],
    peer: Option<std::net::SocketAddr>,
    expected: Expected<'_>,
) -> Result<Replay, String> {
    let m = &crate::metrics::METRICS;
    let outcome = replay(php, secret, method, uri, client_headers, peer, expected).await;
    match &outcome {
        Ok(Replay::Granted(..)) => m.replays_granted.inc(),
        Ok(Replay::Answer(_)) => m.replays_refused.inc(),
        Err(_) => m.replays_failed.inc(),
    }
    outcome
}

async fn replay(
    php: &dyn PhpTransport,
    secret: &str,
    method: &str,
    uri: &str,
    client_headers: &[(String, String)],
    peer: Option<std::net::SocketAddr>,
    expected: Expected<'_>,
) -> Result<Replay, String> {
    let nonce = crate::scope::random_nonce()?;
    let mut headers: Vec<(String, String)> = client_headers
        .iter()
        .filter(|(n, _)| {
            !matches!(
                n.to_ascii_lowercase().as_str(),
                "content-type" | "content-length" | "transfer-encoding" | "expect"
            )
        })
        .cloned()
        .collect();
    headers.push((AUTHORIZE_HEADER.to_string(), secret.to_string()));
    headers.push((ROUTE_HEADER.to_string(), expected.route.to_string()));
    headers.push((
        IS_GRANTED_HEADER.to_string(),
        serde_json::to_string(expected.is_granted).unwrap_or_else(|_| "[]".into()),
    ));
    headers.push((NONCE_HEADER.to_string(), nonce.clone()));
    headers.push(crate::protocol::request_header());
    let reply = php.send(method, uri, &headers, Vec::new(), peer).await?;
    // Set-Cookie and Symfony's caching decision (the session listener's).
    let relayed = crate::scope::relayed_headers(reply.headers.clone());
    let marked = reply.headers.iter().any(|(n, v)| {
        n.eq_ignore_ascii_case(GRANTED_HEADER)
            && granted_marker_valid(secret, &nonce, expected.route, v)
    });
    // A grant is the bundle's AuthorizeListener: it names its version. Any
    // other answer may be plain Symfony (the firewall's 401), which names one
    // only when the bundle stamped it.
    crate::protocol::check_headers(&reply.headers, marked, "authorization replay")
        .map_err(|m| m.report())?;
    if reply.status == 200 && marked {
        if let Ok(v) = serde_json::from_slice::<Value>(&reply.body) {
            if v["granted"].as_bool() == Some(true) {
                let user = serde_json::from_value(v["user"].clone()).ok().flatten();
                return Ok(Replay::Granted(user, relayed));
            }
        }
    }
    let mut reply = reply;
    reply.headers.retain(|(n, _)| {
        !n.eq_ignore_ascii_case(GRANTED_HEADER) && !n.eq_ignore_ascii_case(crate::protocol::HEADER)
    });
    Ok(Replay::Answer(reply))
}

/// `AuthorizeListener`'s grant marker: hex HMAC-SHA256(secret,
/// "oxidize-granted\n{nonce}\n{route}").
pub fn granted_marker(secret: &str, nonce: &str, route: &str) -> String {
    use hmac::{KeyInit, Mac};
    let mut mac = hmac::Hmac::<sha2::Sha256>::new_from_slice(secret.as_bytes())
        .expect("HMAC takes any key length");
    mac.update(format!("oxidize-granted\n{nonce}\n{route}").as_bytes());
    mac.finalize()
        .into_bytes()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn granted_marker_valid(secret: &str, nonce: &str, route: &str, given: &str) -> bool {
    crate::scope::same_secret(given.trim(), &granted_marker(secret, nonce, route))
}

/// The credential headers (see `CREDENTIAL_HEADERS`) among `headers`.
pub fn credentials_of(headers: &[(String, String)]) -> Vec<(String, String)> {
    headers
        .iter()
        .filter(|(n, _)| CREDENTIAL_HEADERS.iter().any(|c| n.eq_ignore_ascii_case(c)))
        .map(|(n, v)| (n.to_ascii_lowercase(), v.clone()))
        .collect()
}

fn unwrap_envelope(
    envelope: Value,
    err: impl Fn(String) -> ServiceError,
) -> Result<Value, ServiceError> {
    match envelope["ok"].as_bool() {
        Some(true) => Ok(envelope.get("value").cloned().unwrap_or(Value::Null)),
        Some(false) => Err(err(envelope["error"]
            .as_str()
            .unwrap_or("unknown error")
            .to_string())),
        None => Err(ServiceError::Codec(
            "malformed reply from the service endpoint".into(),
        )),
    }
}

impl ServiceBackend for EndpointServices {
    fn has(&self, id: &str) -> bool {
        if self.ended.load(Ordering::SeqCst) {
            return false;
        }
        if let Some(known) = self.known.get(id) {
            return known;
        }
        match self
            .post(json!({ "op": "has", "id": id }))
            .ok()
            .and_then(|v| v["value"].as_bool())
        {
            Some(known) => {
                self.known.put(id, known);
                known
            }
            None => false, // transport error: don't cache
        }
    }

    fn call(&self, id: &str, method: &str, args: Vec<Value>) -> Result<Value, ServiceError> {
        let err = |message: String| ServiceError::Call {
            id: id.into(),
            method: method.into(),
            message,
        };
        if self.ended.load(Ordering::SeqCst) {
            return Err(err(crate::scope::ENDED_BY_HANDLER.into()));
        }
        let envelope = self
            .post(json!({ "op": "call", "id": id, "method": method, "args": args }))
            .map_err(err)?;
        unwrap_envelope(envelope, err)
    }

    fn state(&self, op: &str, args: Vec<Value>) -> Result<Option<Value>, ServiceError> {
        if self.ended.load(Ordering::SeqCst) {
            return Err(ServiceError::Call {
                id: "php.state".into(),
                method: op.into(),
                message: crate::scope::ENDED_BY_HANDLER.into(),
            });
        }
        if op.starts_with("attributes.") {
            // The endpoint's own request is not the request being handled.
            return Err(ServiceError::Call {
                id: "php.state".into(),
                method: op.into(),
                message: "request attributes live in the Rust Request in mode B (there is no PHP request)".into(),
            });
        }
        if matches!(op, "dbal.begin" | "dbal.commit" | "dbal.rollback") {
            return Err(ServiceError::Call {
                id: "php.state".into(),
                method: op.into(),
                message: DBAL_TRANSACTION_MODE_B.into(),
            });
        }
        let err = |message: String| ServiceError::Call {
            id: "php.state".into(),
            method: op.into(),
            message,
        };
        let envelope = self
            .post(json!({ "op": "state", "state": op, "args": args }))
            .map_err(err)?;
        unwrap_envelope(envelope, err).map(Some)
    }

    fn unavailable(&self) -> Option<String> {
        self.ended
            .load(Ordering::SeqCst)
            .then(|| crate::scope::ENDED_BY_HANDLER.to_string())
    }

    fn end_scope(&self) -> Result<bool, ServiceError> {
        Ok(!self.ended.swap(true, Ordering::SeqCst))
    }
}
