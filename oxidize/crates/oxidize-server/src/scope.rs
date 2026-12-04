//! Request scopes and PHP control, as transport capabilities.
//!
//! A scope keeps ONE PHP request open for one native Rust request: every PHP
//! call of the handler (services, session, user, `is_granted`, the
//! authorization of `#[is_granted]` routes) hits the same Symfony request and
//! container. The embedded transport holds a thread of `oxidize-embed`'s pool
//! (`embed.rs`); php-fpm holds one FastCGI request used as a duplex channel
//! (`fpm_scope.rs`), and falls back to per-call internal requests
//! (`services.rs`) when it cannot open one. `PhpTransport::open_scope` returns
//! `None` when scopes are off: every PHP call is then its own request.

use crate::fpm::{BoxFuture, FpmReply};
use axum::body::Body;
use axum::http::{HeaderValue, Response as HttpResponse, StatusCode};
use oxidize::registry::ScopePolicy;
use oxidize::ServiceBackend;
use std::sync::atomic::{AtomicU64, Ordering};

/// The native request a scope is opened for.
#[derive(Clone, Debug, Default)]
pub struct ScopeParts {
    pub method: String,
    /// Path and query string.
    pub uri: String,
    /// The client's headers (internal `x-oxidize-*` ones already removed).
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    /// The Rust route name.
    pub route: String,
    /// `#[is_granted]` attributes of the route.
    pub is_granted: Vec<String>,
    /// The client's address (`REMOTE_ADDR` / `REMOTE_PORT` for PHP).
    pub peer: Option<std::net::SocketAddr>,
    /// The route's path parameters: request attributes and `_route_params`
    /// of the Symfony request (`_locale` included), as the router would set.
    pub params: Vec<(String, String)>,
}

/// Outcome of opening a scope.
pub enum ScopeAuth {
    /// The handler may run; the user Symfony authenticated, if any.
    Granted(Option<oxidize::User>),
    /// Symfony answered by itself (401, 403, redirect): relay it as is.
    Answer(FpmReply),
}

/// The error of every PHP call after `ctx.end_php_scope()`.
pub const ENDED_BY_HANDLER: &str =
    "the PHP request scope was ended by ctx.end_php_scope(); PHP calls after it are refused (no new scope is opened)";

/// `Retry-After` (seconds) of the 503 a `scope = "required"` route answers
/// when no request scope could be opened.
pub const REQUIRED_RETRY_AFTER: &str = "1";

/// One PHP request held open for one native Rust request. As a
/// [`ServiceBackend`] it serves the handler's PHP calls; it opens the PHP side
/// lazily, on the first call, unless [`authorize`](PhpScope::authorize) or
/// [`require`](PhpScope::require) did. `end_scope` (`ctx.end_php_scope()`)
/// finishes the PHP request early; later calls fail with [`ENDED_BY_HANDLER`].
pub trait PhpScope: ServiceBackend {
    /// Opens the PHP side now: firewall and `#[is_granted]` checks run once.
    fn authorize(&self) -> Result<ScopeAuth, String>;
    /// Opens the PHP side now, for a `scope = "required"` route: like
    /// [`authorize`](PhpScope::authorize), but never falls back to per-call
    /// requests and waits at most the open timeout. `Err` = no scope could be
    /// opened: the handler must not run (the server answers 503).
    fn require(&self) -> Result<ScopeAuth, String>;
    /// Ends the PHP request (`kernel.response`, terminate, resets), unless
    /// `end_scope` already did, and returns the headers of its final response
    /// that reach the client's response ([`relayed_headers`]: `Set-Cookie`,
    /// Symfony's caching decision, `Vary`).
    fn finish(self: Box<Self>) -> Vec<(String, String)>;
    /// Symfony's own answer (401, 403, redirect) when opening the scope was
    /// refused, also when the handler's first PHP call opened it: the server
    /// relays it instead of the handler's output.
    fn answer(&self) -> Option<FpmReply>;
}

/// `Cache-Control` of the scope's own (empty, 204) Symfony response before any
/// `kernel.response` listener ran: Symfony's computed default.
pub const SCOPE_DEFAULT_CACHE_CONTROL: &str = "no-cache, private";

/// Which headers of the scope's final Symfony response reach the native
/// response (after `kernel.response`):
///
/// - `Set-Cookie`: every one, appended;
/// - `Cache-Control`: Symfony's value replaces the handler's when a listener
///   changed it from the default of the empty scope response (`no-cache,
///   private`), e.g. the session listener's `private, max-age=0,
///   must-revalidate` for a response that used the session or the user;
/// - `Expires`, `Pragma`: replace the handler's;
/// - `Vary`: merged with the handler's;
/// - anything else: ignored (the handler's response owns its other headers).
pub fn relayed_headers(headers: Vec<(String, String)>) -> Vec<(String, String)> {
    let normalize = |v: &str| {
        let mut d: Vec<String> = v
            .split(',')
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty())
            .collect();
        d.sort();
        d
    };
    let default = normalize(SCOPE_DEFAULT_CACHE_CONTROL);
    headers
        .into_iter()
        .filter(|(n, v)| match n.to_ascii_lowercase().as_str() {
            "set-cookie" | "expires" | "pragma" | "vary" => true,
            "cache-control" => normalize(v) != default,
            _ => false,
        })
        .collect()
}

/// The `Set-Cookie` values among relayed headers.
pub fn cookies_of(headers: &[(String, String)]) -> Vec<String> {
    headers
        .iter()
        .filter(|(n, _)| n.eq_ignore_ascii_case("set-cookie"))
        .map(|(_, v)| v.clone())
        .collect()
}

/// Applies [`relayed_headers`] to the native response: `Set-Cookie`
/// appended, `Vary` merged, the others replacing the handler's.
pub fn apply_relayed(res: &mut HttpResponse<Body>, headers: Vec<(String, String)>) {
    use axum::http::HeaderName;
    for (name, value) in headers {
        let (Ok(n), Ok(v)) = (
            HeaderName::try_from(name.to_ascii_lowercase()),
            HeaderValue::from_str(&value),
        ) else {
            continue;
        };
        match n.as_str() {
            "set-cookie" => {
                if !res.headers().get_all(&n).iter().any(|e| e == v) {
                    res.headers_mut().append(n, v);
                }
            }
            "vary" => {
                let mut tokens: Vec<String> = res
                    .headers()
                    .get_all(&n)
                    .iter()
                    .filter_map(|e| e.to_str().ok())
                    .flat_map(|e| e.split(',').map(|t| t.trim().to_string()))
                    .filter(|t| !t.is_empty())
                    .collect();
                for t in value.split(',').map(str::trim).filter(|t| !t.is_empty()) {
                    if !tokens.iter().any(|e| e.eq_ignore_ascii_case(t)) {
                        tokens.push(t.to_string());
                    }
                }
                if let Ok(merged) = HeaderValue::from_str(&tokens.join(", ")) {
                    res.headers_mut().insert(n, merged);
                }
            }
            "cache-control" => {
                let handler = res
                    .headers()
                    .get(&n)
                    .and_then(|e| e.to_str().ok())
                    .unwrap_or("")
                    .to_string();
                if let Ok(merged) = HeaderValue::from_str(&merge_cache_control(&handler, &value)) {
                    res.headers_mut().insert(n, merged);
                }
            }
            _ => {
                res.headers_mut().insert(n, v);
            }
        }
    }
}

/// Symfony's `Cache-Control` decision applied to the handler's, as Symfony's
/// listeners would have changed the handler's own response in mode A: every
/// directive Symfony set wins, `public`/`private` exclude each other, the
/// handler's other directives stay; sorted by name, like Symfony's output.
pub fn merge_cache_control(handler: &str, symfony: &str) -> String {
    let parse = |v: &str| -> Vec<(String, String)> {
        v.split(',')
            .map(str::trim)
            .filter(|d| !d.is_empty())
            .map(|d| match d.split_once('=') {
                Some((k, val)) => (k.trim().to_ascii_lowercase(), format!("={}", val.trim())),
                None => (d.to_ascii_lowercase(), String::new()),
            })
            .collect()
    };
    let theirs = parse(symfony);
    let has = |k: &str| theirs.iter().any(|(n, _)| n == k);
    let mut merged: std::collections::BTreeMap<String, String> = parse(handler)
        .into_iter()
        .filter(|(k, _)| !(k == "public" && has("private")) && !(k == "private" && has("public")))
        .collect();
    merged.extend(theirs);
    merged
        .into_iter()
        .map(|(k, v)| format!("{k}{v}"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// `OXIDIZE_SCOPE_POLICY`: `fallback` (default) or `required`.
pub(crate) fn policy_from_env() -> Result<ScopePolicy, String> {
    match std::env::var("OXIDIZE_SCOPE_POLICY") {
        Ok(v) if !v.is_empty() => ScopePolicy::parse(&v).ok_or_else(|| {
            format!("OXIDIZE_SCOPE_POLICY must be \"fallback\" or \"required\", got \"{v}\"")
        }),
        _ => Ok(ScopePolicy::Fallback),
    }
}

/// `scope = "required"` requests answered 503 so far (no scope could be opened).
static SCOPE_REFUSALS: AtomicU64 = AtomicU64::new(0);

/// How many `scope = "required"` requests were answered 503 since the start.
pub fn scope_refusals() -> u64 {
    SCOPE_REFUSALS.load(Ordering::Relaxed)
}

/// 503 with `Retry-After` when no PHP worker or thread could open the scope
/// that authorizes a request (its handler did not run).
pub(crate) fn busy(why: &str) -> HttpResponse<Body> {
    crate::metrics::METRICS.scope_busy.inc();
    tracing::warn!("the request could not be authorized in time ({why}); answered 503");
    let mut res = HttpResponse::new(Body::from("Service Unavailable: PHP is busy, retry later"));
    *res.status_mut() = StatusCode::SERVICE_UNAVAILABLE;
    res.headers_mut().insert(
        "retry-after",
        HeaderValue::from_static(REQUIRED_RETRY_AFTER),
    );
    res.headers_mut().insert(
        "content-type",
        HeaderValue::from_static("text/plain; charset=utf-8"),
    );
    res
}

/// 503 with `Retry-After` for a required scope that could not be opened; the
/// handler did not run. Logged on the first and every 100th refusal.
pub(crate) fn unavailable(route: &str, why: &str) -> HttpResponse<Body> {
    let n = SCOPE_REFUSALS.fetch_add(1, Ordering::Relaxed);
    if n.is_multiple_of(100) {
        tracing::warn!("route {route} requires a request scope and none could be opened ({why}); answered 503 ({} so far)", n + 1);
    }
    let mut res = HttpResponse::new(Body::from(
        "Service Unavailable: no request scope available, retry later",
    ));
    *res.status_mut() = StatusCode::SERVICE_UNAVAILABLE;
    res.headers_mut().insert(
        "retry-after",
        HeaderValue::from_static(REQUIRED_RETRY_AFTER),
    );
    res.headers_mut().insert(
        "content-type",
        HeaderValue::from_static("text/plain; charset=utf-8"),
    );
    res
}

/// Names of the PHP control operations (see `oxidize_embed::PhpControl`).
pub const CONTROL_OPS: [&str; 5] = [
    "reset_services",
    "reboot_kernel",
    "clear_cache",
    "opcache_reset",
    "restart_engine",
];

/// Header carrying `OXIDIZE_ADMIN_SECRET` for `POST /_oxidize/admin/php/{op}`.
pub const ADMIN_HEADER: &str = "x-oxidize-admin";

/// What a transport needs to run a control operation.
#[derive(Clone, Debug, Default)]
pub struct ControlContext {
    /// The service endpoint secret (php-fpm: the internal endpoint runs the op).
    pub service_secret: Option<String>,
    /// php-fpm master pid file, for graceful reloads (`OXIDIZE_FPM_PID_FILE`).
    pub fpm_pid_file: Option<String>,
}

/// Result type of `PhpTransport::control`: one line per PHP thread/process
/// that ran the operation.
pub type ControlResult<'a> = BoxFuture<'a, Result<Vec<String>, String>>;

/// A fresh random nonce (32 hex digits) for one request scope. Every frame
/// PHP sends back must carry it: request data reflected into PHP output can
/// never pass for a frame. Fails when the OS has no randomness to give.
pub fn random_nonce() -> Result<String, String> {
    use std::io::Read;
    let mut bytes = [0u8; 16];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut bytes))
        .map_err(|e| format!("cannot read /dev/urandom for a scope nonce: {e}"))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

/// Constant-time comparison for secrets.
pub fn same_secret(given: &str, expected: &str) -> bool {
    let (a, b) = (given.as_bytes(), expected.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

#[cfg(test)]
mod tests {
    use super::{random_nonce, same_secret};

    #[test]
    fn nonces_are_random_hex() {
        let (a, b) = (random_nonce().unwrap(), random_nonce().unwrap());
        assert_eq!(a.len(), 32);
        assert!(a.bytes().all(|c| c.is_ascii_hexdigit()));
        assert_ne!(a, b);
    }

    #[test]
    fn only_symfonys_own_caching_decision_is_relayed() {
        let h = |pairs: &[(&str, &str)]| -> Vec<(String, String)> {
            pairs
                .iter()
                .map(|(n, v)| (n.to_string(), v.to_string()))
                .collect()
        };
        // The empty scope response's default: no decision, the handler's stays.
        assert!(super::relayed_headers(h(&[("Cache-Control", "private, no-cache")])).is_empty());
        assert_eq!(
            super::relayed_headers(h(&[
                ("Cache-Control", "max-age=0, must-revalidate, private"),
                ("Content-Type", "text/html"),
                ("Set-Cookie", "a=1"),
                ("Expires", "0"),
                ("X-Other", "x"),
            ])),
            h(&[
                ("Cache-Control", "max-age=0, must-revalidate, private"),
                ("Set-Cookie", "a=1"),
                ("Expires", "0"),
            ])
        );
        let mut res = axum::http::Response::new(axum::body::Body::empty());
        res.headers_mut().insert("vary", "accept".parse().unwrap());
        res.headers_mut()
            .insert("cache-control", "public".parse().unwrap());
        super::apply_relayed(
            &mut res,
            h(&[
                ("Vary", "Accept, Cookie"),
                ("Cache-Control", "private"),
                ("Set-Cookie", "a=1"),
                ("Set-Cookie", "b=2"),
            ]),
        );
        assert_eq!(res.headers()["vary"], "accept, Cookie");
        assert_eq!(res.headers()["cache-control"], "private");
        assert_eq!(res.headers().get_all("set-cookie").iter().count(), 2);
        // Symfony Demo parity: mode A gives `max-age=0, must-revalidate, private, s-maxage=10`.
        assert_eq!(
            super::merge_cache_control(
                "public, s-maxage=10",
                "max-age=0, must-revalidate, private"
            ),
            "max-age=0, must-revalidate, private, s-maxage=10"
        );
        assert_eq!(
            super::merge_cache_control("private, max-age=60", "public, max-age=10"),
            "max-age=10, public"
        );
        assert_eq!(super::merge_cache_control("", "no-store"), "no-store");
    }

    #[test]
    fn secrets_compare_exactly() {
        assert!(same_secret("abc", "abc"));
        assert!(!same_secret("abc", "abd"));
        assert!(!same_secret("ab", "abc"));
        assert!(!same_secret("", "abc"));
    }
}
