//! Mode B router tests, without php-fpm (the fallback answers 502).

use axum::body::Body;
use axum::http::{Request as HttpRequest, StatusCode};
use http_body_util::BodyExt;
use oxidize::prelude::*;
use oxidize_server::fpm::{parse_cgi, Fpm, FpmReply};
use oxidize_server::{native_routes, percent_decode, router, Config};
use tower::ServiceExt;

#[route("/hello/{name}", methods = ["GET"])]
fn hello(name: String, req: Request) -> String {
    format!("hello {name} q={}", req.query("q").unwrap_or("-"))
}

#[route("/secret")]
#[is_granted("ROLE_ADMIN")]
fn secret() -> &'static str {
    "never served natively"
}

#[route("/boom")]
fn boom() -> &'static str {
    panic!("boom")
}

#[listener(event = "kernel.request", priority = 10)]
fn block(req: &Request) -> Option<Response> {
    req.header("x-block").map(|_| Response::new(503, "blocked"))
}

#[listener(event = "kernel.response")]
fn tag(ev: &mut ResponseEvent) {
    ev.response
        .headers
        .insert("x-served-by".into(), "rust".into());
}

fn config() -> Config {
    Config {
        listen: "127.0.0.1:0".parse().unwrap(),
        admin_listen: None,
        shutdown_timeout: oxidize_server::DEFAULT_SHUTDOWN_TIMEOUT,
        // Nothing listens on port 1: proves which requests are proxied.
        php: std::sync::Arc::new(Fpm {
            addr: "127.0.0.1:1".parse().unwrap(),
            front_controller: "/app/public/index.php".into(),
            document_root: "/app/public".into(),
            scopes: None,
        }),
        service_secret: None,
        natives: None,
        admin_secret: None,
        admin_public: false,
        fpm_pid_file: None,
        scope_policy: oxidize::registry::ScopePolicy::Fallback,
        // Most tests are about other things: no access_control rules.
        access_control: oxidize_server::access::AccessControl::None,
        limits: Default::default(),
    }
}

async fn get(uri: &str, header: Option<(&str, &str)>) -> (StatusCode, Option<String>, String) {
    let mut b = HttpRequest::builder().uri(uri);
    if let Some((k, v)) = header {
        b = b.header(k, v);
    }
    let res = router(config())
        .oneshot(b.body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = res.status();
    let served_by = res
        .headers()
        .get("x-served-by")
        .map(|v| v.to_str().unwrap().to_string());
    let body =
        String::from_utf8(res.into_body().collect().await.unwrap().to_bytes().to_vec()).unwrap();
    (status, served_by, body)
}

#[tokio::test]
async fn native_route_with_params_query_and_listeners() {
    let (status, by, body) = get("/hello/ann?q=a%20b", None).await;
    assert_eq!(
        (status, by.as_deref(), body.as_str()),
        (StatusCode::OK, Some("rust"), "hello ann q=a b")
    );
}

#[tokio::test]
async fn request_listener_short_circuits_and_response_listener_still_runs() {
    let (status, by, body) = get("/hello/ann", Some(("x-block", "1"))).await;
    assert_eq!(
        (status, by.as_deref(), body.as_str()),
        (StatusCode::SERVICE_UNAVAILABLE, Some("rust"), "blocked")
    );
}

#[tokio::test]
async fn is_granted_routes_and_unknown_paths_go_to_php() {
    assert_eq!(get("/secret", None).await.0, StatusCode::BAD_GATEWAY);
    assert_eq!(get("/php/anything", None).await.0, StatusCode::BAD_GATEWAY);
    assert!(
        native_routes(&config()).iter().all(|r| r.name != "secret"),
        "without a secret, guarded routes stay in PHP"
    );
    let mut with_secret = config();
    with_secret.service_secret = Some("s".into());
    assert!(
        native_routes(&with_secret)
            .iter()
            .any(|r| r.name == "secret"),
        "with a secret, they are authorized and served natively"
    );
}

#[tokio::test]
async fn guarded_route_with_unreachable_php_fails_closed() {
    let mut c = config();
    c.service_secret = Some("s".into());
    let res = router(c)
        .oneshot(
            HttpRequest::builder()
                .uri("/secret")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(
        res.status(),
        StatusCode::BAD_GATEWAY,
        "no authorization answer = no native execution"
    );
    let body = res.into_body().collect().await.unwrap().to_bytes();
    assert_eq!(
        &body[..],
        b"Bad Gateway",
        "the authorization replay error stays in the log"
    );
}

#[tokio::test]
async fn transport_errors_do_not_reach_the_client() {
    // Before: "FastCGI request failed: ... 127.0.0.1:1 ..." in the 502 body.
    let (status, _, body) = get("/php/anything", None).await;
    assert_eq!(
        (status, body.as_str()),
        (StatusCode::BAD_GATEWAY, "Bad Gateway")
    );
}

#[tokio::test]
async fn internal_endpoint_is_not_reachable_from_outside() {
    assert_eq!(
        get("/_oxidize/services", None).await.0,
        StatusCode::NOT_FOUND
    );
    // Security review LOW 10: Symfony decodes the path (and strips the front
    // controller), so these reached ServiceEndpointController (502 here: proxied).
    // Security review 2 LOW 3: repeated leading slashes, and `//host/..`
    // that the embedded glue's Request::create() read as a host and a path
    // (`//evil/_oxidize/services` -> /_oxidize/services), are refused too.
    for path in [
        "/%5Foxidize/services",
        "/%5foxidize/scope",
        "/index.php/_oxidize/services",
        "/index.php/%5Foxidize/access-map",
        "/%2F_oxidize",
        "//_oxidize/services",
        "///_oxidize/services",
        "/index.php//_oxidize/services",
        "//evil/_oxidize/services",
        "//evil:80/index.php/_oxidize/services",
    ] {
        assert_eq!(get(path, None).await.0, StatusCode::NOT_FOUND, "{path}");
    }
    assert!(
        oxidize_server::internal_path("/_OXIDIZE/x")
            && !oxidize_server::internal_path("/php/_oxidize")
            && !oxidize_server::internal_path("//evil/php/_oxidize")
            && !oxidize_server::internal_path("/")
            && !oxidize_server::internal_path("//")
    );
}

#[test]
fn internal_and_underscore_headers_are_stripped() {
    let mut h = axum::http::HeaderMap::new();
    for (name, value) in [
        ("x-oxidize-secret", "a"),
        ("x_oxidize_secret", "b"),
        ("x-oxidize_scope", "c"),
        ("content_type", "d"),
        ("accept", "e"),
        ("x-forwarded-for", "f"),
    ] {
        h.insert(
            axum::http::HeaderName::from_bytes(name.as_bytes()).unwrap(),
            value.parse().unwrap(),
        );
    }
    oxidize_server::strip_internal(&mut h);
    let mut kept: Vec<&str> = h.keys().map(|k| k.as_str()).collect();
    kept.sort();
    assert_eq!(kept, ["accept", "x-forwarded-for"]);
}

#[test]
fn dotted_header_names_are_stripped_too() {
    // Found by the router fuzz target (oxidize/fuzz): php-fpm registers
    // `HTTP_X_OXIDIZE_IS.GRANTED` as $_SERVER['HTTP_X_OXIDIZE_IS_GRANTED']
    // (php_register_variable folds '.' and ' ' into '_'), and the first of
    // two such params wins, so a client's `x-oxidize-is.granted: []` replaced
    // the attributes the server sends in the authorization replay (and
    // `x-oxidize.scope` the scope secret, `content.type` the body type).
    let mut h = axum::http::HeaderMap::new();
    for name in [
        "x-oxidize-is.granted",
        "x-oxidize.route",
        "x-oxidize.scope",
        "content.type",
        "x-forwarded.for",
        "accept",
    ] {
        h.insert(
            axum::http::HeaderName::from_bytes(name.as_bytes()).unwrap(),
            "v".parse().unwrap(),
        );
    }
    oxidize_server::strip_internal(&mut h);
    let kept: Vec<&str> = h.keys().map(|k| k.as_str()).collect();
    assert_eq!(kept, ["accept"]);
}

#[tokio::test]
async fn panic_becomes_500() {
    let (status, _, body) = get("/boom", None).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(body, r#"{"error":"Internal Server Error"}"#);
}

#[test]
fn cgi_output_is_parsed() {
    assert_eq!(
        parse_cgi(b"Status: 404 Not Found\r\nContent-Type: text/html\r\nSet-Cookie: a=1\r\nSet-Cookie: b=2\r\n\r\n<p>x</p>"),
        FpmReply {
            status: 404,
            headers: vec![
                ("Content-Type".into(), "text/html".into()),
                ("Set-Cookie".into(), "a=1".into()),
                ("Set-Cookie".into(), "b=2".into())
            ],
            body: b"<p>x</p>".to_vec(),
        }
    );
    assert_eq!(parse_cgi(b"X-A: 1\n\nbody").status, 200);
    assert_eq!(parse_cgi(b"no headers").body, b"no headers");
}

#[test]
fn percent_decoding_never_panics_and_decodes() {
    assert_eq!(percent_decode("a%20b+c"), "a b c");
    assert_eq!(percent_decode("%zz%"), "%zz%");
    assert_eq!(percent_decode("%"), "%");
    assert_eq!(percent_decode("żółw%2"), "żółw%2");
    assert_eq!(percent_decode("%C5%BC"), "ż");
}

#[test]
fn known_services_cache() {
    let k = oxidize_server::services::KnownServices::default();
    assert_eq!(k.get("a"), None);
    k.put("a", true);
    k.put("b", false);
    assert_eq!((k.get("a"), k.get("b")), (Some(true), Some(false)));
}

async fn admin_post(config: Config, op: &str, secret: Option<&str>) -> (StatusCode, String) {
    let mut b = HttpRequest::builder()
        .method("POST")
        .uri(format!("/admin/php/{op}"));
    if let Some(s) = secret {
        b = b.header("x-oxidize-admin", s);
    }
    let res = oxidize_server::admin_router(config)
        .oneshot(b.body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = res.status();
    (
        status,
        String::from_utf8_lossy(&res.into_body().collect().await.unwrap().to_bytes()).into_owned(),
    )
}

#[tokio::test]
async fn admin_endpoint_is_off_without_a_secret_and_checks_it() {
    assert_eq!(
        admin_post(config(), "reset_services", Some("x")).await.0,
        StatusCode::NOT_FOUND,
        "disabled when unset"
    );
    let with_secret = || Config {
        admin_secret: Some("s3cret".into()),
        ..config()
    };
    assert_eq!(
        admin_post(with_secret(), "reset_services", None).await.0,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        admin_post(with_secret(), "reset_services", Some("wrong"))
            .await
            .0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(
        admin_post(with_secret(), "drop_tables", Some("s3cret"))
            .await
            .0,
        StatusCode::BAD_REQUEST
    );
    // Right secret: php-fpm (unreachable here) without a service secret cannot run it.
    let (status, body) = admin_post(with_secret(), "reset_services", Some("s3cret")).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert!(body.contains("OXIDIZE_SERVICE_SECRET"), "{body}");
    let (status, body) = admin_post(with_secret(), "reboot_kernel", Some("s3cret")).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert!(body.contains("OXIDIZE_FPM_PID_FILE"), "{body}");
}

// Security review 2 LOW 6: the control endpoint was on the public port,
// where behind a reverse proxy every client shares the proxy's address and
// anyone could trigger the lockout (10 wrong secrets) for the operator. Now
// it is on the admin listener; the public port answers 404 unless
// OXIDIZE_ADMIN_PUBLIC=1 keeps it (deprecated).
#[tokio::test]
async fn the_control_endpoint_is_not_on_the_public_port() {
    let public = |admin_public: bool, secret: &str| {
        let app = router(Config {
            admin_secret: Some("s3cret".into()),
            admin_public,
            ..config()
        });
        let req = HttpRequest::builder()
            .method("POST")
            .uri("/_oxidize/admin/php/drop_tables")
            .header("x-oxidize-admin", secret)
            .body(Body::empty())
            .unwrap();
        async move { app.oneshot(req).await.unwrap().status() }
    };
    assert_eq!(public(false, "s3cret").await, StatusCode::NOT_FOUND);
    assert_eq!(
        public(false, "guess").await,
        StatusCode::NOT_FOUND,
        "nothing to lock out"
    );
    assert_eq!(
        public(true, "s3cret").await,
        StatusCode::BAD_REQUEST,
        "kept on request: right secret, unknown op"
    );
}

#[tokio::test]
async fn php_fpm_reload_signals_the_master_from_the_pid_file() {
    // A child process stands in for the php-fpm master; USR2 kills it (default action).
    let mut child = std::process::Command::new("sleep")
        .arg("30")
        .spawn()
        .unwrap();
    let pid_file = std::env::temp_dir().join(format!("oxidize-fpm-{}.pid", std::process::id()));
    std::fs::write(&pid_file, child.id().to_string()).unwrap();
    let c = Config {
        fpm_pid_file: Some(pid_file.display().to_string()),
        ..config()
    };
    let lines = c.php_control("restart_engine").await.unwrap();
    assert!(lines[0].contains("USR2"), "{lines:?}");
    let status = child.wait().unwrap();
    use std::os::unix::process::ExitStatusExt;
    assert_eq!(status.signal(), Some(12), "SIGUSR2");
    let _ = std::fs::remove_file(pid_file);
}

#[route("/purge/{key}", methods = ["PURGE"])]
fn purge(key: String) -> String {
    format!("purged {key}")
}

// Security review LOW 13: a route whose methods axum does not know (only
// PURGE) was served for every method.
#[tokio::test]
async fn a_route_with_unknown_methods_serves_only_those() {
    let req = |method: &str| {
        HttpRequest::builder()
            .method(method)
            .uri("/purge/a")
            .body(Body::empty())
            .unwrap()
    };
    let res = router(config()).oneshot(req("GET")).await.unwrap();
    assert_eq!(res.status(), StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(res.headers()["allow"], "PURGE");
    assert_eq!(
        router(config())
            .oneshot(req("DELETE"))
            .await
            .unwrap()
            .status(),
        StatusCode::METHOD_NOT_ALLOWED
    );
    let res = router(config()).oneshot(req("PURGE")).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
}

#[tokio::test]
async fn the_admin_endpoint_locks_out_after_repeated_wrong_secrets() {
    let app = oxidize_server::admin_router(Config {
        admin_secret: Some("s3cret".into()),
        ..config()
    });
    let post = |secret: &str| {
        let mut req = HttpRequest::builder()
            .method("POST")
            .uri("/admin/php/drop_tables")
            .header("x-oxidize-admin", secret)
            .body(Body::empty())
            .unwrap();
        req.extensions_mut().insert(axum::extract::ConnectInfo(
            "198.51.100.9:1".parse::<std::net::SocketAddr>().unwrap(),
        ));
        req
    };
    assert_eq!(
        app.clone().oneshot(post("s3cret")).await.unwrap().status(),
        StatusCode::BAD_REQUEST,
        "right secret, unknown op"
    );
    for _ in 0..oxidize_server::ADMIN_MAX_FAILURES {
        assert_eq!(
            app.clone().oneshot(post("guess")).await.unwrap().status(),
            StatusCode::FORBIDDEN
        );
    }
    let res = app.clone().oneshot(post("s3cret")).await.unwrap();
    assert_eq!(
        res.status(),
        StatusCode::TOO_MANY_REQUESTS,
        "locked out, also with the right secret"
    );
    assert_eq!(res.headers()["retry-after"], "60");
}

#[test]
fn the_known_services_cache_is_bounded() {
    let k = oxidize_server::services::KnownServices::default();
    for i in 0..oxidize_server::services::KnownServices::MAX + 10 {
        k.put(&format!("id{i}"), true);
    }
    assert_eq!(k.get("id0"), Some(true));
    assert_eq!(
        k.get(&format!(
            "id{}",
            oxidize_server::services::KnownServices::MAX + 5
        )),
        None,
        "not remembered past the bound"
    );
}

#[route("/slow/{ms}")]
fn slow(ms: u64) -> &'static str {
    std::thread::sleep(std::time::Duration::from_millis(ms));
    "slow"
}

#[route("/echo-len", methods = ["POST"])]
fn echo_len(req: Request) -> String {
    req.body.len().to_string()
}

fn limited(max_requests: usize, max_body: usize, body_ms: u64) -> Config {
    Config {
        limits: oxidize_server::Limits {
            max_requests,
            max_body,
            body_timeout: std::time::Duration::from_millis(body_ms),
            ..Default::default()
        },
        ..config()
    }
}

// Security review MEDIUM 7: no limit on concurrent requests and no body read
// timeout (a slow client held a task and up to 32 MB forever).
#[tokio::test(flavor = "multi_thread")]
async fn requests_beyond_the_concurrency_limit_get_503() {
    let app = router(limited(1, 1024, 5000));
    let first = tokio::spawn(
        app.clone().oneshot(
            HttpRequest::builder()
                .uri("/slow/400")
                .body(Body::empty())
                .unwrap(),
        ),
    );
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    let second = app
        .clone()
        .oneshot(
            HttpRequest::builder()
                .uri("/slow/0")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(second.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(second.headers()["retry-after"], "1");
    assert_eq!(first.await.unwrap().unwrap().status(), StatusCode::OK);
    let third = app
        .oneshot(
            HttpRequest::builder()
                .uri("/slow/0")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(third.status(), StatusCode::OK, "the slot is free again");
}

#[tokio::test]
async fn bodies_are_bounded_in_size_and_time() {
    let post = |body: Body| {
        HttpRequest::builder()
            .method("POST")
            .uri("/echo-len")
            .body(body)
            .unwrap()
    };
    let res = router(limited(8, 10, 5000))
        .oneshot(post(Body::from("12345")))
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let res = router(limited(8, 10, 5000))
        .oneshot(post(Body::from("12345678901")))
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::PAYLOAD_TOO_LARGE);
    // A client that never finishes its body.
    let never = Body::from_stream(futures_util::stream::pending::<
        Result<axum::body::Bytes, std::io::Error>,
    >());
    let t = std::time::Instant::now();
    let res = router(limited(8, 1024, 200))
        .oneshot(post(never))
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::REQUEST_TIMEOUT);
    assert!(t.elapsed() < std::time::Duration::from_secs(2));
}

#[tokio::test]
async fn a_client_must_send_its_request_head_in_time() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let mut c = config();
    c.limits.header_timeout = std::time::Duration::from_millis(200);
    tokio::spawn(oxidize_server::serve_on(listener, c));
    let mut slow = tokio::net::TcpStream::connect(addr).await.unwrap();
    slow.write_all(b"GET /hello/ann HTTP/1.1\r\nHost: x\r\n")
        .await
        .unwrap(); // never finished
    let mut buf = Vec::new();
    let closed = tokio::time::timeout(
        std::time::Duration::from_secs(3),
        slow.read_to_end(&mut buf),
    )
    .await;
    assert!(
        closed.is_ok(),
        "the server closes a connection whose head does not arrive in time"
    );
    // A normal request on the real server works (and gets the peer address).
    let mut ok = tokio::net::TcpStream::connect(addr).await.unwrap();
    ok.write_all(b"GET /hello/ann HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n")
        .await
        .unwrap();
    let mut out = String::new();
    ok.read_to_string(&mut out).await.unwrap();
    assert!(
        out.starts_with("HTTP/1.1 200") && out.ends_with("hello ann q=-"),
        "{out}"
    );
}

// Security review 2 LOW 5: no cap on open connections (an idle socket costs
// the server a task and a buffer each). Beyond OXIDIZE_MAX_CONNECTIONS a new
// connection is closed right away; a freed slot is reused.
#[tokio::test]
async fn connections_beyond_the_limit_are_closed() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let mut c = config();
    c.limits.max_connections = 2;
    tokio::spawn(oxidize_server::serve_on(listener, c));
    let idle1 = tokio::net::TcpStream::connect(addr).await.unwrap();
    let _idle2 = tokio::net::TcpStream::connect(addr).await.unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    let mut third = tokio::net::TcpStream::connect(addr).await.unwrap();
    let _ = third
        .write_all(b"GET /hello/ann HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n")
        .await;
    let mut out = Vec::new();
    let read = tokio::time::timeout(
        std::time::Duration::from_secs(3),
        third.read_to_end(&mut out),
    )
    .await
    .expect("the third connection is closed, not kept waiting");
    assert!(
        read.is_err() || out.is_empty(),
        "closed without an answer: {}",
        String::from_utf8_lossy(&out)
    );
    drop(idle1);
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    let mut ok = tokio::net::TcpStream::connect(addr).await.unwrap();
    ok.write_all(b"GET /hello/ann HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n")
        .await
        .unwrap();
    let mut out = String::new();
    ok.read_to_string(&mut out).await.unwrap();
    assert!(out.starts_with("HTTP/1.1 200"), "{out}");
}

/// The first bytes the server sends back for an HTTP/2 prior-knowledge preface.
async fn answer_to_h2_preface(http2: bool) -> Vec<u8> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let mut c = config();
    c.limits.http2 = http2;
    tokio::spawn(oxidize_server::serve_on(listener, c));
    let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
    // The preface, then an empty SETTINGS frame.
    s.write_all(b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n\x00\x00\x00\x04\x00\x00\x00\x00\x00")
        .await
        .unwrap();
    let mut buf = vec![0u8; 9];
    let n = tokio::time::timeout(std::time::Duration::from_secs(3), s.read(&mut buf))
        .await
        .map_or(0, |r| r.unwrap_or(0));
    buf.truncate(n);
    buf
}

// Security review 2 LOW 5: the server spoke cleartext HTTP/2 to anyone, where
// the head timeout does not apply. Now only with OXIDIZE_HTTP2=1.
#[tokio::test]
async fn cleartext_http2_is_off_unless_enabled() {
    let settings = |b: &[u8]| b.len() >= 4 && b[3] == 0x04;
    let off = answer_to_h2_preface(false).await;
    assert!(
        !settings(&off),
        "HTTP/1.1 only by default, got {:?}",
        String::from_utf8_lossy(&off)
    );
    let on = answer_to_h2_preface(true).await;
    assert!(settings(&on), "h2c when enabled, got {on:?}");
}

/// A PHP transport that answers every internal call with a successful envelope.
#[derive(Debug)]
struct EchoPhp;

impl oxidize_server::fpm::PhpTransport for EchoPhp {
    fn send<'a>(
        &'a self,
        _method: &'a str,
        _uri: &'a str,
        _headers: &'a [(String, String)],
        body: Vec<u8>,
        _peer: Option<std::net::SocketAddr>,
    ) -> oxidize_server::fpm::BoxFuture<'a, Result<FpmReply, String>> {
        let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();
        let reply = serde_json::json!({ "ok": true, "value": payload["state"] });
        Box::pin(async move {
            Ok(FpmReply {
                status: 200,
                headers: vec![(
                    "X-Oxidize-Protocol".into(),
                    oxidize_server::protocol::PROTOCOL_VERSION.to_string(),
                )],
                body: reply.to_string().into_bytes(),
            })
        })
    }
    fn describe(&self) -> String {
        "echo".into()
    }
}

#[test]
fn dbal_transactions_are_refused_in_mode_b_but_queries_pass_through() {
    use oxidize::ServiceBackend;
    let rt = tokio::runtime::Runtime::new().unwrap();
    let services = oxidize_server::services::EndpointServices::new(
        std::sync::Arc::new(EchoPhp),
        "s".into(),
        rt.handle().clone(),
        vec![],
        Default::default(),
    );
    let ctx = Ctx::new(&services);
    let refused: Result<(), ServiceError> = ctx.dbal().transaction(|_| Ok(()));
    assert!(refused
        .unwrap_err()
        .to_string()
        .contains("DBAL transactions are not available on per-call PHP requests"));
    assert_eq!(
        services.state("dbal.fetch_all", vec![]).unwrap(),
        Some(serde_json::json!("dbal.fetch_all"))
    );
}
