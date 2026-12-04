//! The admin listener (`OXIDIZE_ADMIN_LISTEN`, off by default): health checks
//! and metrics on an address of their own, so nothing internal is reachable
//! on the public port (where `/_oxidize/*` stays refused).
//!
//! - `GET /health/live`: 200 while the process serves requests.
//! - `GET /health/ready`: 200 when the server should get traffic, else 503;
//!   the JSON body lists each check. Not ready while draining (graceful
//!   shutdown), while PHP is unreachable (php-fpm refuses connections, the
//!   embedded engine stopped), and, when the bundle can be asked (a service
//!   secret over php-fpm, or embedded PHP), until the `access_control` rules
//!   are loaded, which is also the protocol handshake with the bundle.
//! - `GET /metrics`: Prometheus text format (`metrics.rs`).
//! - `POST /admin/php/{op}`: the PHP control operations, with
//!   `OXIDIZE_ADMIN_SECRET` in `x-oxidize-admin` (security review 2 LOW 6:
//!   it used to be on the public port, where behind a reverse proxy anyone
//!   could trigger the per-address lockout; `OXIDIZE_ADMIN_PUBLIC=1` keeps
//!   that, deprecated).

use crate::metrics::{ScrapeState, METRICS};
use crate::AppState;
use axum::body::Body;
use axum::extract::State;
use axum::http::{HeaderValue, Response as HttpResponse, StatusCode};
use axum::routing::get;
use axum::Router;
use serde_json::{json, Value};
use std::sync::atomic::Ordering;

/// The outcome of asking the bundle for its `access_control` rules.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum AccessCheck {
    /// The bundle cannot be asked (php-fpm without a service secret).
    NotNeeded,
    Loaded,
    Failed(String),
}

/// Fetches (or reads the cached) access_control rules; this is also the
/// protocol handshake over php-fpm (`protocol.rs`).
pub(crate) async fn access_check(s: &AppState) -> AccessCheck {
    access_check_within(s, None).await
}

/// [`access_check`]; with a `timeout` it waits for a running fetch and gives
/// the bundle that long (the startup handshake), without it it never waits
/// for another request's fetch.
pub(crate) async fn access_check_within(
    s: &AppState,
    timeout: Option<std::time::Duration>,
) -> AccessCheck {
    let php = &*s.config.php;
    let secret = s.config.service_secret.as_deref();
    if secret.is_none() && php.stats().embed.is_none() {
        return AccessCheck::NotNeeded;
    }
    let rules = match timeout {
        Some(t) => s.access.load(php, secret, t).await,
        None => s.access.get(php, secret).await,
    };
    match rules {
        Some(_) => AccessCheck::Loaded,
        None => AccessCheck::Failed(
            s.access
                .status()
                .and_then(|(_, e)| e)
                .unwrap_or_else(|| "the access_control rules are not loaded yet".into()),
        ),
    }
}

/// The readiness checks; `(ready, details)`.
pub(crate) async fn readiness(s: &AppState) -> (bool, Value) {
    let draining = s.draining.load(Ordering::SeqCst);
    let php = s.config.php.reachable().await;
    let access = access_check(s).await;
    let protocol = match &access {
        AccessCheck::Failed(e) if crate::protocol::is_mismatch(e) => Err(e.clone()),
        AccessCheck::Loaded => Ok("ok"),
        _ => Ok("unchecked"),
    };
    let ready =
        !draining && php.is_ok() && !matches!(access, AccessCheck::Failed(_)) && protocol.is_ok();
    let details = json!({
        "ready": ready,
        "checks": {
            "draining": draining,
            "php": php.err().unwrap_or_else(|| "ok".into()),
            "access_map": match access {
                AccessCheck::NotNeeded => "not needed (no OXIDIZE_SERVICE_SECRET)".to_string(),
                AccessCheck::Loaded => "ok".to_string(),
                AccessCheck::Failed(e) => e,
            },
            "protocol": match protocol {
                Ok(v) => v.to_string(),
                Err(e) => e,
            },
        },
    });
    (ready, details)
}

/// The admin listener's routes.
pub(crate) fn router(state: AppState) -> Router {
    Router::new()
        .route("/health/live", get(live))
        .route("/health/ready", get(ready))
        .route("/metrics", get(metrics))
        .route("/admin/php/{op}", axum::routing::post(crate::admin))
        .with_state(state)
}

async fn live() -> HttpResponse<Body> {
    json_response(StatusCode::OK, &json!({ "live": true }))
}

async fn ready(State(s): State<AppState>) -> HttpResponse<Body> {
    let (ready, details) = readiness(&s).await;
    let code = if ready {
        StatusCode::OK
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    };
    json_response(code, &details)
}

async fn metrics(State(s): State<AppState>) -> HttpResponse<Body> {
    let (ready, _) = readiness(&s).await;
    let state = ScrapeState {
        transport: s.config.php.stats(),
        scope_refusals: crate::scope::scope_refusals(),
        protocol_mismatches: crate::protocol::mismatches(),
        access_map_loaded: s.access.status().is_some_and(|(loaded, _)| loaded),
        ready,
        draining: s.draining.load(Ordering::SeqCst),
    };
    let mut res = HttpResponse::new(Body::from(METRICS.render(&state)));
    res.headers_mut().insert(
        "content-type",
        HeaderValue::from_static("text/plain; version=0.0.4; charset=utf-8"),
    );
    res
}

fn json_response(code: StatusCode, body: &Value) -> HttpResponse<Body> {
    let mut res = HttpResponse::new(Body::from(body.to_string()));
    *res.status_mut() = code;
    res.headers_mut()
        .insert("content-type", HeaderValue::from_static("application/json"));
    res
}
