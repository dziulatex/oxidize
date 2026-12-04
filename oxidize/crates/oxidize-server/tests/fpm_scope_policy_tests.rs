//! php-fpm request scopes against the fake php-fpm (`fake_fpm`): required
//! scopes (`#[route(.., scope = "required")]`, `OXIDIZE_SCOPE_POLICY`) and
//! ending a scope early (`ctx.end_php_scope()`).

mod fake_fpm;

use axum::body::Body;
use axum::http::{Request as HttpRequest, StatusCode};
use fake_fpm::*;
use http_body_util::BodyExt;
use oxidize::prelude::*;
use oxidize::registry::ScopePolicy;
use oxidize_server::fpm::{Fpm, PhpTransport};
use oxidize_server::fpm_scope::FpmScopes;
use oxidize_server::scope::{ENDED_BY_HANDLER, REQUIRED_RETRY_AFTER};
use oxidize_server::{router, Config};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tower::ServiceExt;

/// Runs of `/required/unavailable` (only the 503 test requests it).
static UNAVAILABLE_RUNS: AtomicUsize = AtomicUsize::new(0);

#[route("/required/unavailable", scope = "required")]
fn required_unavailable() -> &'static str {
    UNAVAILABLE_RUNS.fetch_add(1, Ordering::SeqCst);
    "ran"
}

#[route("/required/count", scope = "required")]
fn required_count(ctx: &Ctx) -> Result<Json<Value>, HttpError> {
    let counter = ctx.service("Counter")?;
    let counts: Vec<i64> = (0..2)
        .map(|_| counter.call("inc", ()))
        .collect::<Result<_, _>>()?;
    Ok(Json(json!({ "counts": counts })))
}

#[route("/required/guarded", scope = "required")]
#[is_granted("ROLE_USER")]
fn required_guarded(req: Request) -> String {
    format!(
        "hello {}",
        req.user.map(|u| u.identifier).unwrap_or_default()
    )
}

#[route("/policy/default")]
fn policy_default(ctx: &Ctx) -> Result<String, HttpError> {
    Ok(ctx
        .service("Counter")?
        .call::<_, Value>("inc", ())?
        .to_string())
}

#[route("/policy/fallback", scope = "fallback")]
fn policy_fallback(ctx: &Ctx) -> Result<String, HttpError> {
    Ok(ctx
        .service("Counter")?
        .call::<_, Value>("inc", ())?
        .to_string())
}

/// One PHP call, then the scope is ended; later PHP calls must fail clearly.
#[route("/scoped/early-end")]
fn scoped_early_end(ctx: &Ctx) -> Result<Json<Value>, HttpError> {
    let first: Value = ctx.service("Counter")?.call("inc", ())?;
    ctx.end_php_scope()?;
    ctx.end_php_scope()?; // a no-op the second time
    let after = ctx
        .service("Counter")
        .and_then(|c| c.call::<_, Value>("inc", ()))
        .unwrap_err()
        .to_string();
    let session = ctx.session().get::<String>("k").unwrap_err().to_string();
    Ok(Json(
        json!({ "first": first, "after": after, "session": session }),
    ))
}

fn config_with(fake: &Fake, open_ms: u64, policy: ScopePolicy) -> (Config, Arc<FpmScopes>) {
    let (fpm, scopes) = fpm(fake, 4, open_ms, 10_000);
    (
        Config {
            php: Arc::new(fpm),
            scope_policy: policy,
            ..router_config(fake)
        },
        scopes,
    )
}

async fn get_full(config: Config, uri: &str) -> (StatusCode, axum::http::HeaderMap, String) {
    let res = router(config)
        .oneshot(HttpRequest::builder().uri(uri).body(Body::empty()).unwrap())
        .await
        .unwrap();
    let (status, headers) = (res.status(), res.headers().clone());
    let body =
        String::from_utf8(res.into_body().collect().await.unwrap().to_bytes().to_vec()).unwrap();
    (status, headers, body)
}

fn uris(fake: &Fake) -> Vec<String> {
    fake.seen
        .lock()
        .unwrap()
        .iter()
        .map(|s| s.params["REQUEST_URI"].clone())
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_required_route_runs_in_its_scope() {
    let fake = fake(Mode::Scope);
    let (config, scopes) = config_with(&fake, 2000, ScopePolicy::Fallback);
    let (status, headers, body) = get_full(config, "/required/count").await;
    assert_eq!(
        (status, body.as_str()),
        (StatusCode::OK, r#"{"counts":[1,2]}"#)
    );
    assert_eq!(headers.get("set-cookie").unwrap(), "MOCKSESSID=abc; path=/");
    assert_eq!((scopes.refused(), scopes.fallbacks()), (0, 0));
    let (config, _) = config_with(&fake, 2000, ScopePolicy::Fallback);
    let (status, _, body) = get_full(config, "/required/guarded").await;
    assert_eq!(
        (status, body.as_str()),
        (StatusCode::OK, "hello ann"),
        "the user of the scope's firewall run"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_required_route_answers_503_and_never_runs_without_a_scope() {
    // A busy pool (no answer within the open timeout) and an older bundle
    // (no scope support): a default route would fall back in both cases.
    for mode in [Mode::Hang, Mode::Old] {
        let fake = fake(mode);
        let (config, scopes) = config_with(&fake, 300, ScopePolicy::Fallback);
        let t = Instant::now();
        let (status, headers, body) = get_full(config, "/required/unavailable").await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
        assert_eq!(headers.get("retry-after").unwrap(), REQUIRED_RETRY_AFTER);
        assert!(body.contains("no request scope"), "{body}");
        assert!(t.elapsed() < Duration::from_secs(3));
        assert_eq!(
            UNAVAILABLE_RUNS.load(Ordering::SeqCst),
            0,
            "the handler did not run"
        );
        assert_eq!(
            (scopes.refused(), scopes.fallbacks(), scopes.in_use()),
            (1, 0, 0)
        );
        assert_eq!(
            uris(&fake),
            vec!["/_oxidize/scope"],
            "no per-call request, no authorization replay"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_required_route_relays_symfonys_refusal() {
    let fake = fake(Mode::Deny);
    let (config, scopes) = config_with(&fake, 2000, ScopePolicy::Fallback);
    let (status, _, body) = get_full(config, "/required/count").await;
    assert_eq!(
        (status, body.as_str()),
        (StatusCode::FORBIDDEN, "refused"),
        "opened before the handler: the firewall's answer"
    );
    assert_eq!(scopes.refused(), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_required_route_answers_503_when_scopes_are_off() {
    let fake = fake(Mode::Scope);
    let fpm = Fpm {
        addr: fake.addr,
        front_controller: "/i.php".into(),
        document_root: "/".into(),
        scopes: None,
    };
    let before = oxidize_server::scope_refusals();
    let config = Config {
        php: Arc::new(fpm),
        ..router_config(&fake)
    };
    let (status, headers, _) = get_full(config, "/required/count").await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(headers.get("retry-after").unwrap(), REQUIRED_RETRY_AFTER);
    assert!(oxidize_server::scope_refusals() > before);
    assert!(fake.seen.lock().unwrap().is_empty(), "PHP was never asked");
}

#[tokio::test(flavor = "multi_thread")]
async fn the_global_policy_applies_to_routes_without_their_own() {
    let fake = fake(Mode::Hang);
    let (config, scopes) = config_with(&fake, 300, ScopePolicy::Required);
    let (status, headers, _) = get_full(config, "/policy/default").await;
    assert_eq!(
        status,
        StatusCode::SERVICE_UNAVAILABLE,
        "OXIDIZE_SCOPE_POLICY=required"
    );
    assert!(headers.contains_key("retry-after"));
    assert_eq!(scopes.refused(), 1);
    // `scope = "fallback"` on the route wins over the global policy.
    let (config, scopes) = config_with(&fake, 300, ScopePolicy::Required);
    let (status, _, body) = get_full(config, "/policy/fallback").await;
    assert_eq!((status, body.as_str()), (StatusCode::OK, r#""per-call""#));
    assert_eq!((scopes.refused(), scopes.fallbacks()), (0, 1));
    // The default policy falls back, as before.
    let (config, scopes) = config_with(&fake, 300, ScopePolicy::Fallback);
    let (status, _, body) = get_full(config, "/policy/default").await;
    assert_eq!((status, body.as_str()), (StatusCode::OK, r#""per-call""#));
    assert_eq!((scopes.refused(), scopes.fallbacks()), (0, 1));
}

#[tokio::test(flavor = "multi_thread")]
async fn ending_a_scope_early_finishes_the_php_request_and_frees_the_worker() {
    let fake = fake(Mode::Scope);
    let (fpm, scopes) = fpm(&fake, 1, 2000, 10_000);
    let scope = fpm.open_scope(parts(&[])).unwrap();
    let (s2, seen) = (scopes.clone(), fake.seen.clone());
    let (first, ended, in_use, last, after, missing, again, cookies) = blocking(move || {
        let first = scope.call("Counter", "inc", vec![]).unwrap();
        let ended = scope.end_scope().unwrap();
        let in_use = s2.in_use();
        let last = seen.lock().unwrap()[0].frames.last().cloned().unwrap();
        let after = scope
            .call("Counter", "inc", vec![])
            .unwrap_err()
            .to_string();
        let missing = Ctx::new(&*scope)
            .service("Unknown")
            .err()
            .unwrap()
            .to_string();
        let again = scope.end_scope().unwrap();
        (
            first,
            ended,
            in_use,
            last,
            after,
            missing,
            again,
            oxidize_server::scope::cookies_of(&scope.finish()),
        )
    })
    .await;
    assert_eq!(first, json!(1));
    assert!(ended && !again, "ends once; a second end is a no-op");
    assert_eq!(
        in_use, 0,
        "the slot (and the php-fpm worker) are free right after the end"
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&last).unwrap(),
        json!({ "op": "end", "seq": 2 }),
        "PHP finished its request"
    );
    assert!(after.contains(ENDED_BY_HANDLER), "{after}");
    assert!(
        missing.contains(ENDED_BY_HANDLER),
        "a service lookup says why: {missing}"
    );
    assert_eq!(
        cookies,
        vec!["MOCKSESSID=abc; path=/".to_string()],
        "the cookies of the ended request are still relayed"
    );
    assert_eq!(
        fake.seen.lock().unwrap().len(),
        1,
        "no new scope and no per-call request after the end"
    );
    // The freed slot serves the next scope at once.
    let next = fpm.open_scope(parts(&[])).unwrap();
    let t = Instant::now();
    assert_eq!(
        blocking(move || next.call("Counter", "inc", vec![]).unwrap()).await,
        json!(1)
    );
    assert!(
        t.elapsed() < Duration::from_millis(1500),
        "did not wait for the slot"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn ending_a_scope_through_the_router_relays_its_cookies() {
    let fake = fake(Mode::Scope);
    let (status, cookies, body) = get(router_config(&fake), "/scoped/early-end").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let v: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["first"], 1);
    assert!(
        v["after"].as_str().unwrap().contains(ENDED_BY_HANDLER),
        "{v}"
    );
    assert!(
        v["session"].as_str().unwrap().contains(ENDED_BY_HANDLER),
        "{v}"
    );
    assert_eq!(cookies, vec!["MOCKSESSID=abc; path=/".to_string()]);
}

#[tokio::test(flavor = "multi_thread")]
async fn ending_a_fallback_scope_refuses_later_calls_too() {
    let fake = fake(Mode::Old);
    let (fpm, scopes) = fpm(&fake, 4, 2000, 10_000);
    let scope = fpm.open_scope(parts(&[])).unwrap();
    let (value, ended, after, cookies) = blocking(move || {
        let value = scope.call("Counter", "inc", vec![]).unwrap();
        let ended = scope.end_scope().unwrap();
        let after = scope
            .call("Counter", "inc", vec![])
            .unwrap_err()
            .to_string();
        (
            value,
            ended,
            after,
            oxidize_server::scope::cookies_of(&scope.finish()),
        )
    })
    .await;
    assert_eq!((value, ended), (json!("per-call"), true));
    assert!(
        after.contains(ENDED_BY_HANDLER),
        "the same behaviour as in a scope: {after}"
    );
    assert_eq!(cookies, vec!["percall=1".to_string()]);
    assert_eq!(scopes.fallbacks(), 1);
    assert_eq!(
        uris(&fake),
        vec!["/_oxidize/scope", "/_oxidize/services"],
        "no request after the end"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn ending_a_scope_that_never_opened_takes_no_worker() {
    let fake = fake(Mode::Scope);
    let (fpm, _) = fpm(&fake, 4, 2000, 10_000);
    let scope = fpm.open_scope(parts(&[])).unwrap();
    let (ended, after) = blocking(move || {
        let ended = scope.end_scope().unwrap();
        (
            ended,
            scope
                .call("Counter", "inc", vec![])
                .unwrap_err()
                .to_string(),
        )
    })
    .await;
    assert!(ended && after.contains(ENDED_BY_HANDLER), "{after}");
    assert!(
        fake.seen.lock().unwrap().is_empty(),
        "never opened, and not opened after the end either"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn ending_the_per_call_path_without_scopes_refuses_later_calls() {
    // Scopes off: the handler's backend is the per-call endpoint directly.
    let fake = fake(Mode::Old);
    let fpm = Fpm {
        addr: fake.addr,
        front_controller: "/i.php".into(),
        document_root: "/".into(),
        scopes: None,
    };
    let config = Config {
        php: Arc::new(fpm),
        ..router_config(&fake)
    };
    let (status, cookies, body) = get(config, "/scoped/early-end").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let v: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["first"], "per-call");
    assert!(
        v["after"].as_str().unwrap().contains(ENDED_BY_HANDLER),
        "{v}"
    );
    assert!(
        v["session"].as_str().unwrap().contains(ENDED_BY_HANDLER),
        "{v}"
    );
    assert_eq!(cookies, vec!["percall=1".to_string()]);
    assert_eq!(
        uris(&fake),
        vec!["/_oxidize/services", "/_oxidize/services"],
        "has + call before the end, nothing after"
    );
}
