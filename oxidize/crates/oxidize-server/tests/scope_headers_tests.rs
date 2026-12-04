//! Headers Symfony sets in `kernel.response` inside a request scope reach the
//! native response (`scope::relayed_headers`), against the fake php-fpm.
//!
//! Symfony Demo case study: the session listener made a page that used the
//! user `Cache-Control: max-age=0, must-revalidate, private`, but the native
//! response kept the handler's `public, s-maxage=10` (a shared cache could
//! store a logged-in user's page); only Set-Cookie was relayed.

mod fake_fpm;

use axum::body::Body;
use axum::http::Request as HttpRequest;
use fake_fpm::*;
use oxidize::prelude::*;
use oxidize_server::router;
use serde_json::Value;
use tower::ServiceExt;

#[route("/cached/user")]
fn cached_user(ctx: &Ctx) -> Result<Response, HttpError> {
    let n: Value = ctx.service("Counter")?.call("inc", ())?;
    let mut res = Response::new(200, n.to_string());
    res.headers
        .insert("cache-control".into(), "public, s-maxage=10".into());
    res.headers.insert("vary".into(), "Accept".into());
    res.headers
        .insert("content-type".into(), "application/json".into());
    Ok(res)
}

#[route("/cached/plain")]
fn cached_plain() -> Response {
    let mut res = Response::new(200, "plain");
    res.headers
        .insert("cache-control".into(), "public, s-maxage=10".into());
    res
}

#[tokio::test(flavor = "multi_thread")]
async fn symfonys_caching_decision_and_vary_reach_the_native_response() {
    let fake = fake(Mode::Scope);
    let res = router(router_config(&fake))
        .oneshot(
            HttpRequest::builder()
                .uri("/cached/user")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let h = res.headers();
    // As Symfony's session listener changes the handler's response in mode A.
    assert_eq!(
        h["cache-control"],
        "max-age=0, must-revalidate, private, s-maxage=10"
    );
    assert_eq!(h["vary"], "Accept, Cookie", "merged");
    assert_eq!(
        h["content-type"], "application/json",
        "the handler keeps its other headers"
    );
    assert!(!h.contains_key("x-symfony-only"), "not on the allowlist");
    assert_eq!(h["set-cookie"], "MOCKSESSID=abc; path=/");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_handler_without_php_keeps_its_caching_headers() {
    let fake = fake(Mode::Scope);
    let res = router(router_config(&fake))
        .oneshot(
            HttpRequest::builder()
                .uri("/cached/plain")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.headers()["cache-control"], "public, s-maxage=10");
}

async fn cached_user_headers(config: oxidize_server::Config) -> axum::http::HeaderMap {
    let res = router(config)
        .oneshot(
            HttpRequest::builder()
                .uri("/cached/user")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), 200);
    res.headers().clone()
}

// Security review 2 MEDIUM 1: on the per-call path only Set-Cookie was
// relayed, so a handler whose PHP call set a (session) cookie kept its
// `public, s-maxage=10`: a CDN could cache one user's page with their cookie,
// and an attacker could force the fallback by saturating the scopes. Now
// the caching decision is relayed, and a cookie makes the response private.
#[tokio::test(flavor = "multi_thread")]
async fn the_per_call_path_relays_symfonys_caching_decision_too() {
    // Scopes off: the per-call path (the fake's per-call answer sets `percall=1`).
    let off = fake(Mode::Scope);
    let mut config = router_config(&off);
    config.php = std::sync::Arc::new(oxidize_server::fpm::Fpm {
        scopes: None,
        ..fpm(&off, 1, 100, 100).0
    });
    let h = cached_user_headers(config).await;
    assert_eq!(
        h["cache-control"],
        "max-age=0, must-revalidate, private, s-maxage=10"
    );
    assert_eq!(h["set-cookie"], "percall=1");
    // A scope that falls back (an older bundle: 404 without the marker).
    let old = fake(Mode::Old);
    let h = cached_user_headers(router_config(&old)).await;
    assert_eq!(
        h["cache-control"],
        "max-age=0, must-revalidate, private, s-maxage=10"
    );
    assert_eq!(h["set-cookie"], "percall=1");
}
