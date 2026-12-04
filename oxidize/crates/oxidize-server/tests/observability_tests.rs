//! Production observability of the mode B server against the fake php-fpm:
//! the admin listener (health checks, Prometheus metrics), request ids and
//! the graceful shutdown.

mod fake_fpm;

use fake_fpm::*;
use oxidize::prelude::*;
use oxidize_server::access::AccessControl;
use oxidize_server::Config;
use serde_json::Value;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

#[route("/obs/count")]
fn obs_count(ctx: &Ctx) -> Result<String, HttpError> {
    let counter = ctx.service("Counter")?;
    let a: Value = counter.call("inc", ())?;
    let b: Value = counter.call("inc", ())?;
    Ok(format!("{a} {b}"))
}

/// Like `/obs/count`; only the metrics test requests it (exact counts).
#[route("/obs/metered")]
fn obs_metered(ctx: &Ctx) -> Result<String, HttpError> {
    let counter = ctx.service("Counter")?;
    let a: Value = counter.call("inc", ())?;
    let b: Value = counter.call("inc", ())?;
    Ok(format!("{a} {b}"))
}

#[route("/obs/plain")]
fn obs_plain() -> &'static str {
    "plain"
}

#[route("/obs/boom")]
fn obs_boom() -> &'static str {
    panic!("boom")
}

/// One PHP call (the scope opens), then `ms` of non-PHP work, then another.
#[route("/obs/slow/{ms}")]
fn obs_slow(ms: u64, ctx: &Ctx) -> Result<String, HttpError> {
    let counter = ctx.service("Counter")?;
    let a: Value = counter.call("inc", ())?;
    std::thread::sleep(Duration::from_millis(ms));
    let b = counter
        .call::<_, Value>("inc", ())
        .map_or_else(|e| e.to_string(), |v| v.to_string());
    Ok(format!("{a} {b}"))
}

struct Running {
    public: SocketAddr,
    admin: SocketAddr,
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    server: tokio::task::JoinHandle<std::io::Result<()>>,
}

impl Running {
    async fn shutdown(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
    }
}

async fn start(config: Config) -> Running {
    let public = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let admin = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (public_addr, admin_addr) = (public.local_addr().unwrap(), admin.local_addr().unwrap());
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let server = tokio::spawn(oxidize_server::serve_with_shutdown(
        public,
        Some(admin),
        config,
        async move {
            let _ = stopped.await;
        },
    ));
    Running {
        public: public_addr,
        admin: admin_addr,
        stop: Some(stop),
        server,
    }
}

/// One HTTP/1.1 request; `(status, headers, body)`.
async fn http(addr: SocketAddr, path: &str, headers: &str) -> (u16, String, String) {
    let mut s = TcpStream::connect(addr).await.unwrap();
    s.write_all(
        format!("GET {path} HTTP/1.1\r\nHost: t\r\n{headers}Connection: close\r\n\r\n").as_bytes(),
    )
    .await
    .unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).await.unwrap();
    let (head, body) = out.split_once("\r\n\r\n").unwrap_or((&out, ""));
    let status = head[9..12].parse().unwrap();
    (status, head.to_ascii_lowercase(), body.to_string())
}

/// The value of the metric line starting with `prefix` (labels included).
fn metric(text: &str, prefix: &str) -> f64 {
    text.lines()
        .find(|l| l.starts_with(prefix) && l[prefix.len()..].starts_with(' '))
        .and_then(|l| l.rsplit(' ').next())
        .and_then(|v| v.parse().ok())
        .unwrap_or_else(|| panic!("no metric {prefix} in:\n{text}"))
}

fn fpm_config(fake: &Fake) -> Config {
    router_config(fake)
}

/// The first request scope the fake saw (the access map is fetched first:
/// the startup handshake).
fn scope_request(fake: &Fake) -> Seen {
    fake.seen
        .lock()
        .unwrap()
        .iter()
        .find(|s| {
            s.params.get("REQUEST_URI").map(String::as_str)
                == Some(oxidize_server::fpm_scope::SCOPE_PATH)
        })
        .cloned()
        .expect("a scope request")
}

#[tokio::test(flavor = "multi_thread")]
async fn metrics_count_requests_scopes_calls_and_failures() {
    let fake = fake(Mode::Scope);
    let mut run = start(fpm_config(&fake)).await;
    let (_, _, before) = http(run.admin, "/metrics", "").await;
    let panics = metric(&before, "oxidize_handler_panics_total");
    for _ in 0..3 {
        assert_eq!(http(run.public, "/obs/metered", "").await.2, "1 2");
    }
    assert_eq!(http(run.public, "/obs/plain", "").await.0, 200);
    assert_eq!(http(run.public, "/obs/boom", "").await.0, 500);
    assert_eq!(http(run.public, "/_oxidize/x", "").await.0, 404);
    let (status, head, text) = http(run.admin, "/metrics", "").await;
    assert_eq!(status, 200);
    assert!(
        head.contains("content-type: text/plain; version=0.0.4"),
        "{head}"
    );
    let count = "oxidize_http_requests_total{route=\"obs_metered\",kind=\"native\",class=\"2xx\"}";
    assert_eq!(metric(&text, count), 3.0);
    assert_eq!(
        metric(
            &text,
            "oxidize_http_requests_total{route=\"obs_boom\",kind=\"native\",class=\"5xx\"}"
        ),
        1.0
    );
    assert!(
        metric(
            &text,
            "oxidize_http_requests_total{route=\"\",kind=\"internal\",class=\"4xx\"}"
        ) >= 1.0
    );
    assert_eq!(
        metric(
            &text,
            "oxidize_http_request_duration_seconds_count{route=\"obs_metered\",kind=\"native\"}"
        ),
        3.0
    );
    assert!(metric(&text, "oxidize_scope_opens_total{transport=\"fpm\"}") >= 3.0);
    assert!(
        metric(
            &text,
            "oxidize_scope_open_wait_seconds_count{transport=\"fpm\"}"
        ) >= 3.0
    );
    assert!(metric(&text, "oxidize_php_calls_per_request_bucket{le=\"2\"}") >= 3.0);
    assert!(metric(&text, "oxidize_handler_panics_total") > panics);
    assert_eq!(metric(&text, "oxidize_fpm_scope_slots_max"), 4.0);
    assert_eq!(metric(&text, "oxidize_fpm_scope_slots_in_use"), 0.0);
    assert!(text.contains(&format!(
        "oxidize_build_info{{version=\"{}\",protocol=\"{}\"}} 1",
        env!("CARGO_PKG_VERSION"),
        oxidize::PROTOCOL_VERSION
    )));
    run.shutdown().await;
    run.server.await.unwrap().unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn health_checks_follow_php_and_the_access_map() {
    // The bundle answers its access_control rules: ready.
    let current = fake_with_rules(Mode::Scope, Some(serde_json::json!([])));
    let mut run = start(Config {
        access_control: AccessControl::Auto,
        ..fpm_config(&current)
    })
    .await;
    assert_eq!(http(run.admin, "/health/live", "").await.0, 200);
    let (status, _, body) = http(run.admin, "/health/ready", "").await;
    assert_eq!(status, 200, "{body}");
    let v: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(v["checks"]["access_map"], "ok");
    assert_eq!(v["checks"]["protocol"], "ok");
    let (_, _, text) = http(run.admin, "/metrics", "").await;
    assert_eq!(metric(&text, "oxidize_access_map_loaded"), 1.0);
    assert_eq!(metric(&text, "oxidize_ready"), 1.0);
    // Nothing internal on the public port.
    let (_, _, body) = http(run.public, "/health/ready", "").await;
    assert!(!body.contains("checks"), "proxied to PHP: {body}");
    assert_eq!(http(run.public, "/_oxidize/health/ready", "").await.0, 404);
    run.shutdown().await;
    run.server.await.unwrap().unwrap();

    // An older bundle without the access map: not ready (every request
    // would be authorized), but live.
    let old = fake(Mode::Scope);
    let mut run = start(fpm_config(&old)).await;
    assert_eq!(http(run.admin, "/health/live", "").await.0, 200);
    let (status, _, body) = http(run.admin, "/health/ready", "").await;
    assert_eq!(status, 503, "{body}");
    assert!(body.contains("an older bundle"), "{body}");
    run.shutdown().await;
    run.server.await.unwrap().unwrap();

    // php-fpm down: not ready.
    let mut down = fpm_config(&old);
    down.php = Arc::new(oxidize_server::Fpm {
        addr: "127.0.0.1:1".parse().unwrap(),
        front_controller: "/app/public/index.php".into(),
        document_root: "/app/public".into(),
        scopes: None,
    });
    let mut run = start(down).await;
    let (status, _, body) = http(run.admin, "/health/ready", "").await;
    assert_eq!(status, 503);
    assert!(body.contains("cannot connect to php-fpm"), "{body}");
    run.shutdown().await;
    run.server.await.unwrap().unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn request_ids_reach_php_and_the_response() {
    let fake = fake(Mode::Scope);
    let mut run = start(fpm_config(&fake)).await;
    let (_, head, _) = http(run.public, "/obs/count", "X-Request-Id: client-id-1\r\n").await;
    assert!(head.contains("x-request-id: client-id-1"), "{head}");
    let (_, head, _) = http(run.public, "/obs/plain", "X-Request-Id: bad id\r\n").await;
    let fresh = head
        .lines()
        .find_map(|l| l.strip_prefix("x-request-id: "))
        .unwrap()
        .to_string();
    assert_eq!(fresh.len(), 32, "an unusable id is replaced");
    // A proxied request: PHP sees a generated id.
    let _ = http(run.public, "/php/page", "").await;
    run.shutdown().await;
    run.server.await.unwrap().unwrap();
    let scope = scope_request(&fake);
    assert_eq!(
        scope.params["HTTP_X_REQUEST_ID"], "client-id-1",
        "the scope request"
    );
    let seen = fake.seen.lock().unwrap();
    let proxied = seen
        .iter()
        .find(|s| s.params.get("REQUEST_URI").map(String::as_str) == Some("/php/page"))
        .unwrap();
    assert_eq!(proxied.params["HTTP_X_REQUEST_ID"].len(), 32);
}

// Before: SIGTERM killed the server with its in-flight requests and open
// scopes; now they finish, new connections are refused, readiness flips.
#[tokio::test(flavor = "multi_thread")]
async fn shutdown_finishes_in_flight_requests_and_their_scopes() {
    let fake = fake(Mode::Scope);
    let mut run = start(fpm_config(&fake)).await;
    let public = run.public;
    let slow = tokio::spawn(async move { http(public, "/obs/slow/600", "").await });
    tokio::time::sleep(Duration::from_millis(200)).await;
    run.shutdown().await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(
        TcpStream::connect(run.public).await.is_err(),
        "new connections are refused"
    );
    let (status, _, body) = http(run.admin, "/health/ready", "").await;
    assert_eq!(status, 503, "draining: {body}");
    assert!(body.contains("\"draining\":true"), "{body}");
    let (status, _, body) = slow.await.unwrap();
    assert_eq!(
        (status, body.as_str()),
        (200, "1 2"),
        "the in-flight request completes"
    );
    run.server.await.unwrap().unwrap();

    let ops: Vec<Value> = scope_request(&fake)
        .frames
        .iter()
        .skip(2)
        .map(|f| serde_json::from_slice(f).unwrap())
        .collect();
    assert_eq!(
        ops.last().unwrap()["op"],
        "end",
        "the scope ended cleanly (kernel.response, terminate): {ops:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn shutdown_cuts_scopes_still_open_at_the_timeout() {
    let fake = fake(Mode::Scope);
    let mut run = start(Config {
        shutdown_timeout: Duration::from_millis(300),
        ..fpm_config(&fake)
    })
    .await;
    let (_, _, before) = http(run.admin, "/metrics", "").await;
    let cuts = metric(&before, "oxidize_scope_shutdown_cuts_total");
    let public = run.public;
    let slow = tokio::spawn(async move { http(public, "/obs/slow/1500", "").await });
    tokio::time::sleep(Duration::from_millis(200)).await;
    let t = Instant::now();
    run.shutdown().await;
    let (status, _, body) = slow.await.unwrap();
    assert_eq!(status, 200);
    assert!(
        body.starts_with("1 ") && body.contains("shutting down"),
        "the handler's PHP call after the cut fails clearly: {body}"
    );
    run.server.await.unwrap().unwrap();
    assert!(t.elapsed() < Duration::from_secs(3), "{:?}", t.elapsed());
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !scope_request(&fake).eof && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(scope_request(&fake).eof, "PHP saw the end of its input");
    assert!(oxidize_server::metrics::METRICS.scope_shutdown_cuts.get() as f64 > cuts);
}
