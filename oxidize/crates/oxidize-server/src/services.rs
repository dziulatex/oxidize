//! `ServiceBackend` for mode B without a request scope (the per-call path):
//! calls PHP services and request state through the bundle's internal endpoint (`POST /_oxidize/services`, shared secret)
//! via the PHP transport (php-fpm or embedded), carrying the original request's credentials so that Symfony
//! sees the same user and session.

use crate::fpm::PhpTransport;
use std::sync::Arc;
use oxidize::{ServiceBackend, ServiceError};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Mutex;

pub const ENDPOINT: &str = "/_oxidize/services";

/// Why `ctx.dbal().transaction()` is refused on per-call requests (mode B
/// without a request scope).
pub const DBAL_TRANSACTION_MODE_B: &str = "DBAL transactions are not available on per-call PHP requests: this native request \
     has no request scope (OXIDIZE_FPM_SCOPES=0, all scopes busy, or the scope could not be opened), so every ctx.dbal() \
     call is a separate internal request to PHP and a transaction cannot span them. Enable request scopes, move the unit \
     of work into a PHP service method (called with ctx.service()), or run it in mode A.";
pub const SECRET_HEADER: &str = "x-oxidize-secret";
pub const AUTHORIZE_HEADER: &str = "x-oxidize-authorize";

/// Request headers that identify the user/session and are replayed to PHP.
pub const CREDENTIAL_HEADERS: &[&str] = &["cookie", "authorization"];

pub struct EndpointServices {
    pub php: Arc<dyn PhpTransport>,
    pub secret: String,
    pub runtime: tokio::runtime::Handle,
    /// Credentials of the incoming request (see `CREDENTIAL_HEADERS`).
    pub credentials: Vec<(String, String)>,
    /// `Set-Cookie` headers PHP sent back (e.g. a started session); the
    /// server adds them to the final response.
    pub set_cookies: Mutex<Vec<String>>,
    /// Shared by all requests: which ids the Symfony container exposes. The
    /// container is compiled, so the answer never changes while PHP runs; this
    /// saves one internal request per service call.
    pub known: Arc<KnownServices>,
}

/// Process-wide cache of `has(id)` answers from PHP.
#[derive(Default, Debug)]
pub struct KnownServices(Mutex<HashMap<String, bool>>);

impl KnownServices {
    pub fn get(&self, id: &str) -> Option<bool> {
        self.0.lock().unwrap_or_else(|p| p.into_inner()).get(id).copied()
    }
    pub fn put(&self, id: &str, known: bool) {
        self.0.lock().unwrap_or_else(|p| p.into_inner()).insert(id.to_string(), known);
    }
}

impl EndpointServices {
    pub fn new(
        php: Arc<dyn PhpTransport>,
        secret: String,
        runtime: tokio::runtime::Handle,
        credentials: Vec<(String, String)>,
        known: Arc<KnownServices>,
    ) -> Self {
        Self { php, secret, runtime, credentials, set_cookies: Mutex::new(Vec::new()), known }
    }

    fn post(&self, payload: Value) -> Result<Value, String> {
        let mut headers = vec![
            ("content-type".to_string(), "application/json".to_string()),
            (SECRET_HEADER.to_string(), self.secret.clone()),
        ];
        headers.extend(self.credentials.iter().cloned());
        // Handlers run on the blocking pool (spawn_blocking), where block_on is allowed.
        let reply = self
            .runtime
            .block_on(self.php.send("POST", ENDPOINT, &headers, payload.to_string().into_bytes()))?;
        self.collect_cookies(&reply.headers);
        if reply.status != 200 {
            return Err(format!("service endpoint answered HTTP {}: {}", reply.status, String::from_utf8_lossy(&reply.body)));
        }
        serde_json::from_slice(&reply.body).map_err(|e| format!("malformed service endpoint reply: {e}"))
    }

    pub fn collect_cookies(&self, headers: &[(String, String)]) {
        let mut jar = self.set_cookies.lock().unwrap_or_else(|p| p.into_inner());
        for (name, value) in headers {
            if name.eq_ignore_ascii_case("set-cookie") && !jar.contains(value) {
                jar.push(value.clone());
            }
        }
    }

    pub fn take_cookies(&self) -> Vec<String> {
        std::mem::take(&mut *self.set_cookies.lock().unwrap_or_else(|p| p.into_inner()))
    }
}

/// Outcome of an authorization replay.
pub enum Replay {
    /// Symfony granted access: the user and the `Set-Cookie` headers it sent.
    Granted(Option<oxidize::User>, Vec<String>),
    /// Symfony answered by itself (401, 403, redirect): relay it as is.
    Answer(crate::fpm::FpmReply),
}

/// Replays a request (no body, the client's credentials) with the authorize
/// secret: Symfony's router and firewall run for the real path, and
/// `AuthorizeListener` answers with the user, or Symfony answers 401/403/redirect.
pub async fn authorize_replay(
    php: &dyn PhpTransport,
    secret: &str,
    method: &str,
    uri: &str,
    credentials: &[(String, String)],
) -> Result<Replay, String> {
    let mut headers = credentials.to_vec();
    headers.push((AUTHORIZE_HEADER.to_string(), secret.to_string()));
    let reply = php.send(method, uri, &headers, Vec::new()).await?;
    let cookies: Vec<String> =
        reply.headers.iter().filter(|(n, _)| n.eq_ignore_ascii_case("set-cookie")).map(|(_, v)| v.clone()).collect();
    if reply.status == 200 {
        if let Ok(v) = serde_json::from_slice::<Value>(&reply.body) {
            if v["granted"].as_bool() == Some(true) {
                let user = serde_json::from_value(v["user"].clone()).ok().flatten();
                return Ok(Replay::Granted(user, cookies));
            }
        }
    }
    Ok(Replay::Answer(reply))
}

/// The credential headers (see `CREDENTIAL_HEADERS`) among `headers`.
pub fn credentials_of(headers: &[(String, String)]) -> Vec<(String, String)> {
    headers
        .iter()
        .filter(|(n, _)| CREDENTIAL_HEADERS.iter().any(|c| n.eq_ignore_ascii_case(c)))
        .map(|(n, v)| (n.to_ascii_lowercase(), v.clone()))
        .collect()
}

fn unwrap_envelope(envelope: Value, err: impl Fn(String) -> ServiceError) -> Result<Value, ServiceError> {
    match envelope["ok"].as_bool() {
        Some(true) => Ok(envelope.get("value").cloned().unwrap_or(Value::Null)),
        Some(false) => Err(err(envelope["error"].as_str().unwrap_or("unknown error").to_string())),
        None => Err(ServiceError::Codec("malformed reply from the service endpoint".into())),
    }
}

impl ServiceBackend for EndpointServices {
    fn has(&self, id: &str) -> bool {
        if let Some(known) = self.known.get(id) {
            return known;
        }
        match self.post(json!({ "op": "has", "id": id })).ok().and_then(|v| v["value"].as_bool()) {
            Some(known) => {
                self.known.put(id, known);
                known
            }
            None => false, // transport error: don't cache
        }
    }

    fn call(&self, id: &str, method: &str, args: Vec<Value>) -> Result<Value, ServiceError> {
        let err = |message: String| ServiceError::Call { id: id.into(), method: method.into(), message };
        let envelope = self.post(json!({ "op": "call", "id": id, "method": method, "args": args })).map_err(err)?;
        unwrap_envelope(envelope, err)
    }

    fn state(&self, op: &str, args: Vec<Value>) -> Result<Option<Value>, ServiceError> {
        if op.starts_with("attributes.") {
            // The endpoint's own request is not the request being handled.
            return Err(ServiceError::Call {
                id: "php.state".into(),
                method: op.into(),
                message: "request attributes live in the Rust Request in mode B (there is no PHP request)".into(),
            });
        }
        if matches!(op, "dbal.begin" | "dbal.commit" | "dbal.rollback") {
            return Err(ServiceError::Call { id: "php.state".into(), method: op.into(), message: DBAL_TRANSACTION_MODE_B.into() });
        }
        let err = |message: String| ServiceError::Call { id: "php.state".into(), method: op.into(), message };
        let envelope = self.post(json!({ "op": "state", "state": op, "args": args })).map_err(err)?;
        unwrap_envelope(envelope, err).map(Some)
    }
}
