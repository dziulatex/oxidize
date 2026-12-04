//! Integration tests against the demo Symfony app, in the oxidize-embed-dev
//! image (`make embed-test`). The demo's Rust handlers are linked into this
//! test binary, so the bundle's RustController runs them in-process.

#[path = "../../../examples/demo-app/rust/src/fatal_probe.rs"]
#[allow(dead_code, clippy::needless_question_mark)]
mod fatal_probe;
#[path = "../../../examples/demo-app/rust/src/handlers.rs"]
#[allow(dead_code, clippy::needless_question_mark)]
// the latter comes from the #[php_service] expansion
mod handlers;

use oxidize::ServiceBackend;
use oxidize_embed::{EmbedConfig, EmbedError, HttpRequest, PhpWorker};
use serde_json::{json, Value};
use std::sync::OnceLock;
use std::time::Instant;

/// One engine per process: every test shares this worker.
fn worker() -> &'static PhpWorker {
    static WORKER: OnceLock<PhpWorker> = OnceLock::new();
    WORKER.get_or_init(|| {
        let project = concat!(env!("CARGO_MANIFEST_DIR"), "/../../examples/demo-app");
        // A private cache dir, so a stale prod container is never reused.
        let cache = std::env::temp_dir().join(format!("oxidize-embed-test-{}", std::process::id()));
        let mut config = EmbedConfig::new(project, "prod", false);
        config
            .env_vars
            .push(("APP_CACHE_DIR".into(), cache.display().to_string()));
        config
            .env_vars
            .push(("APP_LOG_DIR".into(), cache.display().to_string()));
        config.ini.push(("memory_limit".into(), "128M".into()));
        // One thread: these tests read per-thread state (memory, restarts) through eval.
        config.threads = 1;
        PhpWorker::start(config).expect("the demo app boots in the embedded engine")
    })
}

fn get(uri: &str) -> oxidize_embed::HttpReply {
    worker()
        .handle_http_blocking(HttpRequest::new(
            "GET",
            uri,
            vec![("Host".into(), "localhost".into())],
            vec![],
        ))
        .expect("request handled")
}

fn json_body(reply: &oxidize_embed::HttpReply) -> Value {
    serde_json::from_slice(&reply.body)
        .unwrap_or_else(|e| panic!("not JSON ({e}): {}", String::from_utf8_lossy(&reply.body)))
}

#[test]
fn php_route_returns_json() {
    let reply = get("/php/hello/Ann");
    assert_eq!(reply.status, 200);
    assert_eq!(json_body(&reply), json!({ "from": "php", "hello": "Ann" }));
    assert!(reply
        .header("content-type")
        .unwrap()
        .starts_with("application/json"));
}

#[test]
fn unknown_route_is_404() {
    assert_eq!(get("/no/such/route").status, 404);
}

#[test]
fn rust_routes_run_in_process_through_the_bundle() {
    // \Oxidize\Kernel is registered by oxidize-embed, the handler is in this binary.
    let reply = get("/rust/hello/Ann");
    assert_eq!(reply.status, 200);
    assert_eq!(json_body(&reply), json!({ "from": "rust", "hello": "Ann" }));
    // Rust handler -> PHP service (Greeter), all inside the same engine.
    let reply = get("/rust/greet/Ann");
    assert_eq!(
        reply.status,
        200,
        "{}",
        String::from_utf8_lossy(&reply.body)
    );
    assert_eq!(json_body(&reply)["text"], "Hello, Ann! (greeted by PHP)");
}

#[test]
fn async_api_works() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let reply = rt
        .block_on(worker().handle_http(HttpRequest::new("GET", "/php/hello/Async", vec![], vec![])))
        .unwrap();
    assert_eq!(json_body(&reply)["hello"], "Async");
    let envelope = rt
        .block_on(worker().call_service("App\\Service\\Greeter", "greet", vec![json!("Ann")]))
        .unwrap();
    assert_eq!(envelope["value"], "Hello, Ann! (greeted by PHP)");
}

#[test]
fn call_service_returns_the_bridge_envelope() {
    let envelope = worker()
        .call_service_blocking("App\\Service\\Greeter", "greet", vec![json!("Ann")])
        .unwrap();
    assert_eq!(
        envelope,
        json!({ "ok": true, "value": "Hello, Ann! (greeted by PHP)" })
    );
    assert!(worker()
        .has_service_blocking("App\\Service\\Greeter")
        .unwrap());
    assert!(
        !worker().has_service_blocking("kernel").unwrap(),
        "only Rust-reachable services"
    );
}

#[test]
fn php_exception_becomes_an_error_envelope() {
    let envelope = worker()
        .call_service_blocking("App\\Service\\Greeter", "greet", vec![json!("error")])
        .unwrap();
    assert_eq!(envelope["ok"], false);
    assert_eq!(
        envelope["error"],
        "InvalidArgumentException: Name must not be empty"
    );
}

#[test]
fn service_backend_impl_for_native_handlers() {
    let backend: &dyn ServiceBackend = worker();
    assert!(backend.has("App\\Service\\Greeter"));
    assert_eq!(
        backend
            .call("App\\Service\\Greeter", "greet", vec![json!("Bo")])
            .unwrap(),
        json!("Hello, Bo! (greeted by PHP)")
    );
    let err = backend
        .call("App\\Service\\Greeter", "greet", vec![json!("")])
        .unwrap_err();
    assert!(err.to_string().contains("Name must not be empty"), "{err}");
}

#[test]
fn state_goes_through_the_bridge() {
    // Outside any HTTP request: no token, so no user.
    assert_eq!(
        worker().state_blocking("user", vec![]).unwrap(),
        json!({ "ok": true, "value": null })
    );
    let envelope = worker().state_blocking("nope", vec![]).unwrap();
    assert_eq!(envelope["ok"], false);
    assert_eq!(
        envelope["error"],
        "InvalidArgumentException: Unknown state operation \"nope\"."
    );
    // The ServiceBackend mapping, as native handlers see it.
    let backend: &dyn ServiceBackend = worker();
    assert_eq!(backend.state("user", vec![]).unwrap(), Some(Value::Null));
    match backend.state("nope", vec![]) {
        Err(oxidize::ServiceError::Call {
            id,
            method,
            message,
        }) => {
            assert_eq!((id.as_str(), method.as_str()), ("php.state", "nope"));
            assert!(message.contains("Unknown state operation"), "{message}");
        }
        other => panic!("expected a Call error, got {other:?}"),
    }
    // No current request, so no session: an error envelope, not a crash.
    assert_eq!(
        worker()
            .state_blocking("session.get", vec![json!("k")])
            .unwrap()["ok"],
        false
    );
}

fn request(method: &str, uri: &str, cookie: Option<&str>) -> oxidize_embed::HttpReply {
    let mut headers = vec![("Host".to_string(), "localhost".to_string())];
    if let Some(c) = cookie {
        headers.push(("Cookie".into(), c.into()));
    }
    worker()
        .handle_http_blocking(HttpRequest::new(method, uri, headers, vec![]))
        .expect("request handled")
}

/// `name=value` of the session cookie in a reply (the PHPSESSID Set-Cookie).
fn session_cookie(reply: &oxidize_embed::HttpReply) -> String {
    let cookies: Vec<&str> = reply.headers_named("set-cookie").collect();
    let session: Vec<&str> = cookies
        .iter()
        .copied()
        .filter(|c| c.starts_with("PHPSESSID="))
        .collect();
    assert_eq!(
        session.len(),
        1,
        "exactly one session cookie, got {cookies:?}"
    );
    session[0].split(';').next().unwrap().to_string()
}

#[test]
fn sessions_work_and_never_leak_between_requests() {
    // Rust handler writes the session (through the bridge), PHP sets the cookie.
    let added = request("POST", "/rust/cart/add/apple", None);
    assert_eq!(
        added.status,
        200,
        "{}",
        String::from_utf8_lossy(&added.body)
    );
    assert_eq!(json_body(&added), json!(["apple"]));
    let alice = session_cookie(&added);
    let reply = request("GET", "/php/cart", Some(&alice));
    assert_eq!(json_body(&reply), json!({ "cart": ["apple"] }));
    // Security: a request without a cookie must not see the previous session.
    assert_eq!(
        json_body(&request("GET", "/php/cart", None)),
        json!({ "cart": [] })
    );
    // A second visitor gets a fresh session of its own; the first one is intact.
    let bob = request("POST", "/rust/cart/add/pear", None);
    assert_eq!(json_body(&bob), json!(["pear"]));
    assert_ne!(session_cookie(&bob), alice);
    assert_eq!(
        json_body(&request("GET", "/php/cart", Some(&alice))),
        json!({ "cart": ["apple"] })
    );
    assert_eq!(
        json_body(&request("POST", "/rust/cart/add/fig", Some(&alice))),
        json!(["apple", "fig"])
    );
    assert_eq!(
        json_body(&request("GET", "/php/cart", None)),
        json!({ "cart": [] })
    );
    // No header set by PHP's header() lingers into the next reply.
    assert_eq!(get("/php/hello/Ann").headers_named("set-cookie").count(), 0);
    let state = worker()
        .eval_blocking(
            "return [session_status(), session_id(), $_SESSION ?? null, $_COOKIE, headers_list()];",
        )
        .unwrap();
    assert_eq!(
        state,
        json!([1, "", [], [], []]),
        "session state after a request"
    );
}

#[test]
fn native_session_state_is_reset_by_the_worker() {
    // Plain PHP (not Symfony's session listener) leaves a session open with data
    // and a pending header; the worker must not carry any of it into a request.
    let planted = worker()
        .eval_blocking("session_id('leaked0000'); session_start(); $_SESSION['cart'] = ['stolen']; $_COOKIE['PHPSESSID'] = 'leaked0000'; header('X-Leak: 1'); return [session_status(), headers_list()];")
        .unwrap();
    assert_eq!(planted[0], 2, "the planted session is active: {planted}");
    assert!(
        planted[1]
            .as_array()
            .unwrap()
            .iter()
            .any(|h| h == "X-Leak: 1"),
        "{planted}"
    );
    let reply = request("GET", "/php/cart", None);
    assert_eq!(json_body(&reply), json!({ "cart": [] }));
    assert!(reply.header("x-leak").is_none(), "{:?}", reply.headers);
    let state = worker()
        .eval_blocking(
            "return [session_status(), session_id(), $_SESSION, $_COOKIE, headers_list()];",
        )
        .unwrap();
    assert_eq!(state, json!([1, "", [], [], []]));
}

#[test]
fn every_set_cookie_header_survives() {
    let headers = worker()
        .eval_blocking(
            "$r = new \\Symfony\\Component\\HttpFoundation\\Response('x');
             $r->headers->setCookie(\\Symfony\\Component\\HttpFoundation\\Cookie::create('a', '1'));
             $r->headers->setCookie(\\Symfony\\Component\\HttpFoundation\\Cookie::create('b', '2'));
             return \\Oxidize\\Embed\\Worker::headersOf($r);",
        )
        .unwrap();
    let cookies: Vec<&str> = headers
        .as_array()
        .unwrap()
        .iter()
        .filter(|h| h[0] == "Set-Cookie")
        .map(|h| h[1].as_str().unwrap())
        .collect();
    assert_eq!(cookies.len(), 2, "{headers}");
    assert!(
        cookies[0].starts_with("a=1;") && cookies[1].starts_with("b=2;"),
        "{cookies:?}"
    );
}

#[test]
fn sequential_requests_do_not_leak() {
    // Cycles are collected lazily (gc threshold), so collect before measuring:
    // without it the heap grows ~6 KB per request until the collector runs.
    let memory = || {
        worker()
            .eval_blocking("gc_collect_cycles(); return memory_get_usage();")
            .unwrap()
            .as_u64()
            .unwrap()
    };
    for _ in 0..20 {
        assert_eq!(get("/php/hello/Warm").status, 200);
    }
    let before = memory();
    let start = Instant::now();
    for i in 0..200 {
        assert_eq!(get(&format!("/php/hello/N{i}")).status, 200);
    }
    let per_request = start.elapsed() / 200;
    let after = memory();
    eprintln!("200 requests: {per_request:?} per request, PHP memory {before} -> {after} bytes");
    assert!(
        after <= before + 64 * 1024,
        "PHP memory grew from {before} to {after} bytes"
    );
}

#[test]
fn fatal_error_fails_only_its_job() {
    let restarts = worker().restarts();
    // A fatal error during an HTTP request: memory exhaustion (bailout) in a PHP controller.
    match worker().handle_http_blocking(HttpRequest::new(
        "GET",
        "/php/stats/100000000",
        vec![],
        vec![],
    )) {
        Err(EmbedError::Fatal(message)) => {
            assert!(message.contains("Allowed memory size"), "{message}")
        }
        other => panic!("expected a fatal error, got {other:?}"),
    }
    assert_eq!(
        get("/php/hello/After").status,
        200,
        "the next request works"
    );
    // An explicit fatal error outside any request.
    match worker().eval_blocking("trigger_error('boom', E_USER_ERROR);") {
        Err(EmbedError::Fatal(message)) => assert!(message.contains("boom"), "{message}"),
        other => panic!("expected a fatal error, got {other:?}"),
    }
    assert_eq!(json_body(&get("/php/hello/Again"))["hello"], "Again");
    assert!(worker().restarts() >= restarts + 2);
    // Exceptions are not fatal: no restart.
    let restarts = worker().restarts();
    assert!(
        matches!(worker().eval_blocking("throw new \\RuntimeException('nope');"), Err(EmbedError::Php(m)) if m.contains("nope"))
    );
    assert_eq!(
        get("/rust/panic").status,
        500,
        "a Rust panic is a PHP exception, then a 500"
    );
    assert_eq!(worker().restarts(), restarts);
}

/// A fatal error in a PHP service called by a Rust handler (`oxidize_php::fatal`):
/// the handler's frames are dropped, the job fails with the fatal error, the
/// engine restarts and serves the next request. Before the guard the probe was
/// never dropped (the bailout jumped over the handler).
#[test]
fn fatal_error_under_a_rust_handler_drops_its_frames_and_fails_only_its_job() {
    use std::sync::atomic::Ordering;
    let fatal = |how: &str| {
        let request = HttpRequest::new(
            "GET",
            &format!("/rust/fatal/{how}"),
            vec![("Host".into(), "localhost".into())],
            vec![],
        );
        worker().handle_http_blocking(request)
    };
    let restarts = worker().restarts();
    for (how, probes) in [("error", 1), ("nested", 2), ("timeout", 1)] {
        let before = fatal_probe::DROPS.load(Ordering::SeqCst);
        match fatal(how) {
            Err(EmbedError::Fatal(message)) => {
                assert!(
                    message.contains(if how == "timeout" {
                        "Maximum execution time"
                    } else {
                        "Cannot redeclare"
                    }),
                    "{how}: {message}"
                )
            }
            other => panic!("{how}: expected a fatal error, got {other:?}"),
        }
        assert_eq!(
            fatal_probe::DROPS.load(Ordering::SeqCst) - before,
            probes,
            "{how}: probes dropped"
        );
        assert_eq!(
            String::from_utf8_lossy(&get("/rust/fatal/ok").body),
            "survived: ok",
            "{how}: the next request works"
        );
    }
    assert_eq!(worker().restarts(), restarts + 3);
}

#[test]
fn second_worker_is_refused() {
    let _ = worker();
    assert!(matches!(
        PhpWorker::start(EmbedConfig::new("/nowhere", "prod", false)),
        Err(EmbedError::AlreadyRunning)
    ));
}

/// `cargo test --release -p oxidize-embed --test demo_app latency -- --ignored --nocapture`
#[test]
#[ignore]
fn latency() {
    let opcache = worker().eval_blocking("return function_exists('opcache_get_status') && (opcache_get_status(false)['opcache_enabled'] ?? false);");
    for uri in ["/php/hello/Ann", "/rust/hello/Ann", "/rust/greet/Ann"] {
        for _ in 0..200 {
            get(uri);
        }
        let mut samples: Vec<_> = (0..3000)
            .map(|_| {
                let t = Instant::now();
                assert_eq!(get(uri).status, 200);
                t.elapsed()
            })
            .collect();
        samples.sort();
        eprintln!(
            "{uri}: p50 {:?} p99 {:?} (opcache {opcache:?})",
            samples[1500], samples[2970]
        );
    }
    let t = Instant::now();
    for _ in 0..3000 {
        worker()
            .call_service_blocking("App\\Service\\Greeter", "greet", vec![json!("Ann")])
            .unwrap();
    }
    eprintln!("call_service: {:?} per call", t.elapsed() / 3000);
}
