//! Security review HIGH 2: native routes without `#[is_granted]` under an
//! `access_control` rule pass Symfony's firewall in mode B as in mode A, and
//! a scope Symfony refuses always answers with Symfony's response.

mod fake_fpm;

use axum::http::StatusCode;
use fake_fpm::*;
use oxidize::prelude::*;
use oxidize_server::access::AccessControl;
use oxidize_server::Config;
use serde_json::{json, Value};
use std::sync::atomic::{AtomicUsize, Ordering};

static REPORT_RUNS: AtomicUsize = AtomicUsize::new(0);

/// Under `^/area` (ROLE_ADMIN in the fake's access_control); no #[is_granted].
#[route("/area/report")]
fn area_report(ctx: &Ctx) -> Result<String, HttpError> {
    REPORT_RUNS.fetch_add(1, Ordering::SeqCst);
    Ok(format!(
        "report {}",
        ctx.service("Counter")?.call::<_, Value>("inc", ())?
    ))
}

/// Never calls PHP.
#[route("/area/pure")]
fn area_pure() -> &'static str {
    "pure"
}

#[route("/open/pure")]
fn open_pure() -> &'static str {
    "pure"
}

/// Calls PHP but answers 200 whatever happens there.
#[route("/open/tolerant")]
fn open_tolerant(ctx: &Ctx) -> String {
    let php = ctx
        .service("Counter")
        .and_then(|c| c.call::<_, Value>("inc", ()));
    format!(
        "handler output ({})",
        if php.is_ok() { "php ok" } else { "php failed" }
    )
}

fn rules() -> Value {
    json!([
        { "path": "^/area/public", "methods": [], "uncertain": false, "public": true },
        { "path": "^/area", "methods": [], "uncertain": false, "public": false },
    ])
}

fn config(fake: &Fake, access: AccessControl) -> Config {
    Config {
        access_control: access,
        ..router_config(fake)
    }
}

fn scope_requests(fake: &Fake) -> usize {
    fake.seen
        .lock()
        .unwrap()
        .iter()
        .filter(|s| s.params["REQUEST_URI"] == "/_oxidize/scope")
        .count()
}

// Before: the handler ran (and its PHP call failed or not); the firewall's
// refusal never reached the client. Now Symfony's 403 is relayed and the
// handler does not run.
#[tokio::test(flavor = "multi_thread")]
async fn a_route_under_an_access_control_rule_is_authorized_first() {
    let fake = fake_with_rules(Mode::Deny, Some(rules()));
    let before = REPORT_RUNS.load(Ordering::SeqCst);
    let (status, _, body) = get(config(&fake, AccessControl::Auto), "/area/report").await;
    assert_eq!((status, body.as_str()), (StatusCode::FORBIDDEN, "refused"));
    assert_eq!(
        REPORT_RUNS.load(Ordering::SeqCst),
        before,
        "the handler never ran"
    );
    // A route that never calls PHP is authorized too.
    let (status, _, _) = get(config(&fake, AccessControl::Auto), "/area/pure").await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    // Granted: the handler runs in the scope that authorized it.
    let fake = fake_with_rules(Mode::Scope, Some(rules()));
    let (status, _, body) = get(config(&fake, AccessControl::Auto), "/area/report").await;
    assert_eq!((status, body.as_str()), (StatusCode::OK, "report 1"));
    assert_eq!(scope_requests(&fake), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn routes_no_rule_covers_stay_lazy() {
    let fake = fake_with_rules(Mode::Scope, Some(rules()));
    let app = oxidize_server::router(config(&fake, AccessControl::Auto));
    for _ in 0..2 {
        let res = tower::ServiceExt::oneshot(
            app.clone(),
            axum::http::Request::builder()
                .uri("/open/pure")
                .body(axum::body::Body::empty())
                .unwrap(),
        )
        .await;
        assert_eq!(res.unwrap().status(), StatusCode::OK);
    }
    assert_eq!(
        scope_requests(&fake),
        0,
        "no PHP worker for a route no rule covers"
    );
    let seen: Vec<String> = fake
        .seen
        .lock()
        .unwrap()
        .iter()
        .map(|s| s.params["REQUEST_URI"].clone())
        .collect();
    assert_eq!(
        seen,
        vec!["/_oxidize/access-map"],
        "the rules are fetched once and kept"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn without_the_rules_every_native_request_is_authorized() {
    // An older bundle (404 for the access map): fail closed.
    let fake = fake_with_rules(Mode::Deny, None);
    let (status, _, _) = get(config(&fake, AccessControl::Auto), "/open/pure").await;
    assert_eq!(
        status,
        StatusCode::FORBIDDEN,
        "authorized although no rule is known to cover it"
    );
    // OXIDIZE_ACCESS_CONTROL=all: always; =none: never (the operator's call).
    let fake = fake_with_rules(Mode::Deny, Some(json!([])));
    assert_eq!(
        get(config(&fake, AccessControl::All), "/open/pure").await.0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        get(config(&fake, AccessControl::None), "/area/pure")
            .await
            .0,
        StatusCode::OK
    );
}

// Before: a lazily opened scope that Symfony refused only failed the PHP
// call; the handler's 200 went out. Now Symfony's answer goes out instead.
#[tokio::test(flavor = "multi_thread")]
async fn a_scope_refused_after_the_handler_started_relays_symfonys_answer() {
    let fake = fake_with_rules(Mode::Deny, Some(json!([])));
    let (status, _, body) = get(config(&fake, AccessControl::Auto), "/open/tolerant").await;
    assert_eq!((status, body.as_str()), (StatusCode::FORBIDDEN, "refused"));
}

#[tokio::test(flavor = "multi_thread")]
async fn without_a_service_secret_rust_routes_go_through_symfony() {
    let fake = fake_with_rules(Mode::Scope, Some(json!([])));
    let mut c = config(&fake, AccessControl::Auto);
    c.service_secret = None;
    c.php = std::sync::Arc::new(oxidize_server::fpm::Fpm {
        scopes: None,
        ..fpm(&fake, 1, 100, 100).0
    });
    let (status, _, body) = get(c, "/open/pure").await;
    // Proxied to PHP (the fake's per-call answer), not served natively.
    assert_eq!(status, StatusCode::OK);
    assert!(body.contains("per-call"), "{body}");
}

// Security review 2 MEDIUM 3: the access map was fetched under a tokio mutex
// with no timeout, so while php-fpm did not answer it every native request
// waited for that mutex: the whole native surface hung. Now one request
// fetches (at most ACCESS_MAP_TIMEOUT), the others are authorized by Symfony
// right away (fail closed), and the fetch is retried a second later.
#[tokio::test(flavor = "multi_thread")]
async fn native_requests_answer_while_the_access_map_does_not() {
    let fake = fake_with_rules(Mode::HangAccessMap, Some(rules()));
    let app = oxidize_server::router(config(&fake, AccessControl::Auto));
    let started = std::time::Instant::now();
    let requests = (0..8).map(|_| {
        let app = app.clone();
        tokio::spawn(async move {
            let res = tower::ServiceExt::oneshot(
                app,
                axum::http::Request::builder()
                    .uri("/open/pure")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
            (res.status(), started.elapsed())
        })
    });
    let all = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        futures_util::future::join_all(requests),
    )
    .await
    .expect("every native request answered in bounded time");
    let limit = oxidize_server::access::ACCESS_MAP_TIMEOUT + std::time::Duration::from_secs(2);
    for r in all {
        let (status, took) = r.unwrap();
        // Unknown rules: authorized through the (granting) scope, then served.
        assert_eq!(status, StatusCode::OK);
        assert!(took < limit, "answered after {took:?}");
    }
    let fetches = |fake: &Fake| {
        fake.seen
            .lock()
            .unwrap()
            .iter()
            .filter(|s| s.params["REQUEST_URI"] == oxidize_server::access::ACCESS_MAP_PATH)
            .count()
    };
    assert_eq!(fetches(&fake), 1, "one fetch at a time");
    assert!(
        scope_requests(&fake) >= 8,
        "every request was authorized by Symfony"
    );
}

/// A POST route under a rule that only covers DELETE; never calls PHP.
#[route("/area/post", methods = ["POST"])]
fn area_post() -> &'static str {
    "posted"
}

async fn post(config: Config, uri: &str, headers: &[(&str, &str)], body: &str) -> StatusCode {
    let mut req = axum::http::Request::builder().method("POST").uri(uri);
    for (n, v) in headers {
        req = req.header(*n, *v);
    }
    tower::ServiceExt::oneshot(
        oxidize_server::router(config),
        req.body(axum::body::Body::from(body.to_string())).unwrap(),
    )
    .await
    .unwrap()
    .status()
}

// Security review 2 HIGH 1: Symfony judges the overridden method
// (X-HTTP-Method-Override, `_method`), Rust evaluated the rules with POST.
// Before: a POST under a DELETE-only rule ran natively, Symfony never asked.
// Now such a POST passes the firewall (where the bundle refuses a real
// override with 400; the fake's Deny stands for any Symfony answer).
#[tokio::test(flavor = "multi_thread")]
async fn a_post_that_may_override_its_method_passes_the_firewall() {
    let rules = json!([{ "path": "^/area/post", "methods": ["DELETE"], "uncertain": false, "public": false }]);
    let fake = fake_with_rules(Mode::Deny, Some(rules));
    let c = || config(&fake, AccessControl::Auto);
    let form = ("content-type", "application/x-www-form-urlencoded");
    assert_eq!(post(c(), "/area/post", &[], "").await, StatusCode::OK);
    assert_eq!(
        post(c(), "/area/post", &[form], "a=1").await,
        StatusCode::OK,
        "a plain form post stays native"
    );
    for (uri, headers, body) in [
        ("/area/post", vec![("x-http-method-override", "DELETE")], ""),
        ("/area/post", vec![form], "_method=DELETE"),
        ("/area/post", vec![form], "%5Fmethod=DELETE"),
        ("/area/post", vec![form], ".method=DELETE"),
        (
            "/area/post",
            vec![("content-type", "multipart/form-data; boundary=b")],
            "--b\r\nContent-Disposition: form-data; name=\"_method\"\r\n\r\nDELETE\r\n--b--\r\n",
        ),
        ("/area/post?_method=DELETE", vec![], ""),
        ("/area/post?%5Fmethod=DELETE", vec![], ""),
    ] {
        assert_eq!(
            post(c(), uri, &headers, body).await,
            StatusCode::FORBIDDEN,
            "{uri} {headers:?} {body}"
        );
    }
    // A JSON body's "_method" is no form field: PHP never reads it as one.
    assert_eq!(
        post(
            c(),
            "/area/post",
            &[("content-type", "application/json")],
            "{\"_method\":\"DELETE\"}"
        )
        .await,
        StatusCode::OK
    );
    // No rules (no security): nothing to authorize.
    let fake = fake_with_rules(Mode::Deny, Some(json!([])));
    let headers = [("x-http-method-override", "DELETE")];
    assert_eq!(
        post(
            config(&fake, AccessControl::Auto),
            "/area/post",
            &headers,
            ""
        )
        .await,
        StatusCode::OK
    );
}
