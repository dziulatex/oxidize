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
    ev.response.headers.insert("x-served-by".into(), "rust".into());
}

fn config() -> Config {
    Config {
        listen: "127.0.0.1:0".parse().unwrap(),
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
        fpm_pid_file: None,
    }
}

async fn get(uri: &str, header: Option<(&str, &str)>) -> (StatusCode, Option<String>, String) {
    let mut b = HttpRequest::builder().uri(uri);
    if let Some((k, v)) = header {
        b = b.header(k, v);
    }
    let res = router(config()).oneshot(b.body(Body::empty()).unwrap()).await.unwrap();
    let status = res.status();
    let served_by = res.headers().get("x-served-by").map(|v| v.to_str().unwrap().to_string());
    let body = String::from_utf8(res.into_body().collect().await.unwrap().to_bytes().to_vec()).unwrap();
    (status, served_by, body)
}

#[tokio::test]
async fn native_route_with_params_query_and_listeners() {
    let (status, by, body) = get("/hello/ann?q=a%20b", None).await;
    assert_eq!((status, by.as_deref(), body.as_str()), (StatusCode::OK, Some("rust"), "hello ann q=a b"));
}

#[tokio::test]
async fn request_listener_short_circuits_and_response_listener_still_runs() {
    let (status, by, body) = get("/hello/ann", Some(("x-block", "1"))).await;
    assert_eq!((status, by.as_deref(), body.as_str()), (StatusCode::SERVICE_UNAVAILABLE, Some("rust"), "blocked"));
}

#[tokio::test]
async fn is_granted_routes_and_unknown_paths_go_to_php() {
    assert_eq!(get("/secret", None).await.0, StatusCode::BAD_GATEWAY);
    assert_eq!(get("/php/anything", None).await.0, StatusCode::BAD_GATEWAY);
    assert!(native_routes(&config()).iter().all(|r| r.name != "secret"), "without a secret, guarded routes stay in PHP");
    let mut with_secret = config();
    with_secret.service_secret = Some("s".into());
    assert!(native_routes(&with_secret).iter().any(|r| r.name == "secret"), "with a secret, they are authorized and served natively");
}

#[tokio::test]
async fn guarded_route_with_unreachable_php_fails_closed() {
    let mut c = config();
    c.service_secret = Some("s".into());
    let res = router(c).oneshot(HttpRequest::builder().uri("/secret").body(Body::empty()).unwrap()).await.unwrap();
    assert_eq!(res.status(), StatusCode::BAD_GATEWAY, "no authorization answer = no native execution");
}

#[tokio::test]
async fn internal_endpoint_is_not_reachable_from_outside() {
    assert_eq!(get("/_oxidize/services", None).await.0, StatusCode::NOT_FOUND);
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
    let mut b = HttpRequest::builder().method("POST").uri(format!("/_oxidize/admin/php/{op}"));
    if let Some(s) = secret {
        b = b.header("x-oxidize-admin", s);
    }
    let res = router(config).oneshot(b.body(Body::empty()).unwrap()).await.unwrap();
    let status = res.status();
    (status, String::from_utf8_lossy(&res.into_body().collect().await.unwrap().to_bytes()).into_owned())
}

#[tokio::test]
async fn admin_endpoint_is_off_without_a_secret_and_checks_it() {
    assert_eq!(admin_post(config(), "reset_services", Some("x")).await.0, StatusCode::NOT_FOUND, "disabled when unset");
    let with_secret = || Config { admin_secret: Some("s3cret".into()), ..config() };
    assert_eq!(admin_post(with_secret(), "reset_services", None).await.0, StatusCode::UNAUTHORIZED);
    assert_eq!(admin_post(with_secret(), "reset_services", Some("wrong")).await.0, StatusCode::FORBIDDEN);
    assert_eq!(admin_post(with_secret(), "drop_tables", Some("s3cret")).await.0, StatusCode::BAD_REQUEST);
    // Right secret: php-fpm (unreachable here) without a service secret cannot run it.
    let (status, body) = admin_post(with_secret(), "reset_services", Some("s3cret")).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert!(body.contains("OXIDIZE_SERVICE_SECRET"), "{body}");
    let (status, body) = admin_post(with_secret(), "reboot_kernel", Some("s3cret")).await;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    assert!(body.contains("OXIDIZE_FPM_PID_FILE"), "{body}");
}

#[tokio::test]
async fn php_fpm_reload_signals_the_master_from_the_pid_file() {
    // A child process stands in for the php-fpm master; USR2 kills it (default action).
    let mut child = std::process::Command::new("sleep").arg("30").spawn().unwrap();
    let pid_file = std::env::temp_dir().join(format!("oxidize-fpm-{}.pid", std::process::id()));
    std::fs::write(&pid_file, child.id().to_string()).unwrap();
    let c = Config { fpm_pid_file: Some(pid_file.display().to_string()), ..config() };
    let lines = c.php_control("restart_engine").await.unwrap();
    assert!(lines[0].contains("USR2"), "{lines:?}");
    let status = child.wait().unwrap();
    use std::os::unix::process::ExitStatusExt;
    assert_eq!(status.signal(), Some(12), "SIGUSR2");
    let _ = std::fs::remove_file(pid_file);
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
    ) -> oxidize_server::fpm::BoxFuture<'a, Result<FpmReply, String>> {
        let payload: serde_json::Value = serde_json::from_slice(&body).unwrap();
        let reply = serde_json::json!({ "ok": true, "value": payload["state"] });
        Box::pin(async move { Ok(FpmReply { status: 200, headers: vec![], body: reply.to_string().into_bytes() }) })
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
    assert!(refused.unwrap_err().to_string().contains("DBAL transactions are not available on per-call PHP requests"));
    assert_eq!(services.state("dbal.fetch_all", vec![]).unwrap(), Some(serde_json::json!("dbal.fetch_all")));
}
