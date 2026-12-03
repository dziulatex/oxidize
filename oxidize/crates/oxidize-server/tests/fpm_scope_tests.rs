//! php-fpm request scopes (`fpm_scope.rs`) against a fake php-fpm: a FastCGI
//! server playing the bundle's `FpmScopeListener`, plus the per-call endpoint.

use axum::body::Body;
use axum::http::{Request as HttpRequest, StatusCode};
use http_body_util::BodyExt;
use oxidize::prelude::*;
use oxidize_server::fpm::{Fpm, PhpTransport};
use oxidize_server::fpm_scope::{self, FpmScopes};
use oxidize_server::scope::{ScopeAuth, ScopeParts};
use oxidize_server::{router, Config};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tower::ServiceExt;

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    /// Opens the scope and serves calls (a counter), like the bundle.
    Scope,
    /// Symfony refuses: 403 marked as an answer.
    Deny,
    /// An older bundle: 404 without the marker.
    Old,
    /// Never answers the scope request (a busy pool).
    Hang,
}

/// One request the fake php-fpm saw.
#[derive(Clone, Debug, Default)]
struct Seen {
    params: HashMap<String, String>,
    /// Scope requests: every frame Rust sent. Per-call requests: the body.
    frames: Vec<Vec<u8>>,
    /// The scope request reached the end of its input.
    eof: bool,
}

struct Fake {
    addr: std::net::SocketAddr,
    seen: Arc<Mutex<Vec<Seen>>>,
}

fn read_record(s: &mut TcpStream) -> Option<(u8, Vec<u8>)> {
    let mut head = [0u8; 8];
    s.read_exact(&mut head).ok()?;
    let len = u16::from_be_bytes([head[4], head[5]]) as usize;
    let mut body = vec![0u8; len + head[6] as usize];
    s.read_exact(&mut body).ok()?;
    body.truncate(len);
    Some((head[1], body))
}

fn parse_params(raw: &[u8]) -> HashMap<String, String> {
    let mut out = HashMap::new();
    let mut i = 0;
    let len = |i: &mut usize| {
        if raw[*i] < 128 {
            *i += 1;
            raw[*i - 1] as usize
        } else {
            let n = u32::from_be_bytes([raw[*i] & 0x7f, raw[*i + 1], raw[*i + 2], raw[*i + 3]]) as usize;
            *i += 4;
            n
        }
    };
    while i < raw.len() {
        let (n, v) = (len(&mut i), len(&mut i));
        let name = String::from_utf8_lossy(&raw[i..i + n]).into_owned();
        let value = String::from_utf8_lossy(&raw[i + n..i + n + v]).into_owned();
        i += n + v;
        out.insert(name, value);
    }
    out
}

fn stdout(s: &mut TcpStream, bytes: &[u8]) {
    let _ = s.write_all(&fpm_scope::record(6, bytes));
}

fn end(s: &mut TcpStream) {
    let _ = s.write_all(&fpm_scope::record(3, &[0; 8]));
}

fn frame(s: &mut TcpStream, v: Value) {
    let mut line = vec![fpm_scope::FRAME_MARK];
    line.extend_from_slice(v.to_string().as_bytes());
    line.push(b'\n');
    stdout(s, &line);
}

/// Reads one Rust -> PHP frame from the STDIN records; `None` at the end of input.
fn next_frame(s: &mut TcpStream, buf: &mut Vec<u8>) -> Option<Vec<u8>> {
    loop {
        if buf.len() >= 8 {
            let len = usize::from_str_radix(std::str::from_utf8(&buf[..8]).ok()?, 16).ok()?;
            if buf.len() >= 8 + len {
                let payload = buf[8..8 + len].to_vec();
                buf.drain(..8 + len);
                return Some(payload);
            }
        }
        match read_record(s)? {
            (5, data) if data.is_empty() => return None,
            (5, data) => buf.extend_from_slice(&data),
            _ => {}
        }
    }
}

fn serve(mut s: TcpStream, mode: Mode, seen: Arc<Mutex<Vec<Seen>>>) {
    let mut raw = Vec::new();
    while let Some((kind, data)) = read_record(&mut s) {
        if kind == 4 && data.is_empty() {
            break;
        }
        if kind == 4 {
            raw.extend_from_slice(&data);
        }
    }
    let params = parse_params(&raw);
    let index = {
        let mut seen = seen.lock().unwrap();
        seen.push(Seen { params: params.clone(), ..Seen::default() });
        seen.len() - 1
    };
    let record_frame = |f: &[u8]| seen.lock().unwrap()[index].frames.push(f.to_vec());
    if params.get("REQUEST_URI").map(String::as_str) != Some(fpm_scope::SCOPE_PATH) {
        // The per-call path: the service endpoint or an authorization replay.
        let mut body = Vec::new();
        while let Some((kind, data)) = read_record(&mut s) {
            if kind == 5 && data.is_empty() {
                break;
            }
            body.extend_from_slice(&data);
        }
        record_frame(&body);
        let reply = if params.contains_key("HTTP_X_OXIDIZE_AUTHORIZE") {
            json!({ "granted": true, "user": { "identifier": "replayed", "roles": [] } })
        } else {
            let op: Value = serde_json::from_slice(&body).unwrap_or_default();
            match op["op"].as_str() {
                Some("has") => json!({ "ok": true, "value": true }),
                _ => json!({ "ok": true, "value": "per-call" }),
            }
        };
        stdout(&mut s, format!("Content-Type: application/json\r\nSet-Cookie: percall=1\r\n\r\n{reply}").as_bytes());
        end(&mut s);
        return;
    }
    let mut buf = Vec::new();
    match mode {
        Mode::Hang => {
            while next_frame(&mut s, &mut buf).is_some() {}
            seen.lock().unwrap()[index].eof = true;
        }
        Mode::Deny | Mode::Old => {
            let _ = next_frame(&mut s, &mut buf).map(|f| record_frame(&f));
            let _ = next_frame(&mut s, &mut buf).map(|f| record_frame(&f));
            let head = if mode == Mode::Deny { "Status: 403 Forbidden\r\nX-Oxidize-Scope: answer\r\n" } else { "Status: 404 Not Found\r\n" };
            stdout(&mut s, format!("{head}Content-Type: text/plain\r\n\r\nrefused").as_bytes());
            end(&mut s);
        }
        Mode::Scope => {
            let meta = next_frame(&mut s, &mut buf).unwrap();
            record_frame(&meta);
            record_frame(&next_frame(&mut s, &mut buf).unwrap());
            stdout(&mut s, b"X-Powered-By: PHP\r\nContent-Type: application/x-oxidize-scope\r\n\r\n");
            stdout(&mut s, b"Warning: stray output before the scope\n");
            frame(&mut s, json!({ "t": "opened", "user": { "identifier": "ann", "roles": ["ROLE_USER"] } }));
            let mut counter = 0;
            loop {
                let Some(f) = next_frame(&mut s, &mut buf) else {
                    seen.lock().unwrap()[index].eof = true;
                    return; // Rust went away: the request ends without a final frame
                };
                record_frame(&f);
                let op: Value = serde_json::from_slice(&f).unwrap();
                let reply = match (op["op"].as_str(), op["method"].as_str(), op["state"].as_str()) {
                    (Some("end"), _, _) => break,
                    (Some("has"), _, _) => json!({ "ok": true, "value": op["id"] == "Counter" }),
                    (Some("call"), Some("inc"), _) => {
                        counter += 1;
                        json!({ "ok": true, "value": counter })
                    }
                    (Some("call"), Some("big"), _) => json!({ "ok": true, "value": op["args"][0].as_str().unwrap().len() }),
                    (Some("state"), _, Some("user")) => json!({ "ok": true, "value": { "identifier": "ann", "roles": ["ROLE_USER"] } }),
                    (Some("state"), _, Some(other)) => json!({ "ok": true, "value": other }),
                    _ => json!({ "ok": false, "error": "RuntimeException: no such method" }),
                };
                // Split a frame line over two records, as php-fpm may.
                let mut line = vec![fpm_scope::FRAME_MARK];
                line.extend_from_slice(json!({ "t": "reply", "r": reply }).to_string().as_bytes());
                line.push(b'\n');
                let (a, b) = line.split_at(line.len() / 2);
                stdout(&mut s, a);
                stdout(&mut s, b);
            }
            frame(&mut s, json!({ "t": "finished", "status": 204, "headers": [["Cache-Control", "private"], ["Set-Cookie", "MOCKSESSID=abc; path=/"]] }));
            end(&mut s);
        }
    }
}

fn fake(mode: Mode) -> Fake {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let seen: Arc<Mutex<Vec<Seen>>> = Arc::default();
    let shared = seen.clone();
    std::thread::spawn(move || {
        for s in listener.incoming().flatten() {
            let seen = shared.clone();
            std::thread::spawn(move || serve(s, mode, seen));
        }
    });
    Fake { addr, seen }
}

fn fpm(fake: &Fake, max: usize, open_ms: u64, limit_ms: u64) -> (Fpm, Arc<FpmScopes>) {
    let scopes = Arc::new(FpmScopes::new("s3cret".into(), max, Duration::from_millis(open_ms), Duration::from_millis(limit_ms)));
    let fpm = Fpm { addr: fake.addr, front_controller: "/app/public/index.php".into(), document_root: "/app/public".into(), scopes: Some(scopes.clone()) };
    (fpm, scopes)
}

fn parts(is_granted: &[&str]) -> ScopeParts {
    ScopeParts {
        method: "POST".into(),
        uri: "/rust/x?a=1".into(),
        headers: vec![
            ("cookie".into(), "MOCKSESSID=abc".into()),
            ("cookie".into(), "theme=dark".into()),
            ("content-type".into(), "application/json".into()),
            ("authorization".into(), "Basic dXNlcjp1c2Vy".into()),
            ("host".into(), "shop.test".into()),
        ],
        body: b"{\"q\":1}".to_vec(),
        route: "rust_x".into(),
        is_granted: is_granted.iter().map(|s| s.to_string()).collect(),
    }
}

/// Runs blocking scope code on the blocking pool (where handlers run).
async fn blocking<R: Send + 'static>(f: impl FnOnce() -> R + Send + 'static) -> R {
    tokio::task::spawn_blocking(f).await.unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn one_fastcgi_request_serves_every_call_and_returns_the_cookies() {
    let fake = fake(Mode::Scope);
    let (fpm, scopes) = fpm(&fake, 4, 2000, 10_000);
    let scope = fpm.open_scope(parts(&["ROLE_USER"])).expect("php-fpm with scopes opens one");
    assert!(fake.seen.lock().unwrap().is_empty(), "opened lazily, not before the first PHP call");
    let s2 = scopes.clone();
    let (auth, counts, cookies, in_use) = blocking(move || {
        let auth = match scope.authorize().unwrap() {
            ScopeAuth::Granted(user) => user.map(|u| u.identifier),
            ScopeAuth::Answer(r) => panic!("refused: {}", r.status),
        };
        let counts: Vec<Value> = (0..3).map(|_| scope.call("Counter", "inc", vec![]).unwrap()).collect();
        assert!(scope.has("Counter") && !scope.has("Missing"));
        assert_eq!(scope.state("user", vec![]).unwrap().unwrap()["identifier"], "ann");
        let err = scope.call("Counter", "nope", vec![]).unwrap_err().to_string();
        assert!(err.contains("no such method"), "{err}");
        assert_eq!(scope.call("Counter", "big", vec![json!("x".repeat(200_000))]).unwrap(), json!(200_000), "multi-record frames");
        let in_use = s2.in_use();
        (auth, counts, scope.finish(), in_use)
    })
    .await;
    assert_eq!(auth.as_deref(), Some("ann"));
    assert_eq!(counts, vec![json!(1), json!(2), json!(3)], "the same PHP request (and service instance) for every call");
    assert_eq!(cookies, vec!["MOCKSESSID=abc; path=/".to_string()]);
    assert_eq!((in_use, scopes.in_use(), scopes.fallbacks()), (1, 0, 0));
    let seen = fake.seen.lock().unwrap();
    assert_eq!(seen.len(), 1, "exactly one FastCGI request");
    let p = &seen[0].params;
    assert_eq!(p["REQUEST_METHOD"], "PUT", "php-fpm would read a POST body before the script starts");
    assert_eq!(p["REQUEST_URI"], "/_oxidize/scope");
    assert_eq!(p["CONTENT_TYPE"], "application/x-oxidize-scope");
    assert_eq!(p["HTTP_X_OXIDIZE_SCOPE"], "s3cret");
    assert_eq!(p["HTTP_COOKIE"], "MOCKSESSID=abc; theme=dark");
    assert_eq!(p["HTTP_AUTHORIZATION"], "Basic dXNlcjp1c2Vy");
    assert_eq!(p["HTTP_HOST"], "shop.test");
    assert!(!p.contains_key("HTTP_CONTENT_TYPE"));
    let meta: Value = serde_json::from_slice(&seen[0].frames[0]).unwrap();
    assert_eq!(meta, json!({ "method": "POST", "uri": "/rust/x?a=1", "content_type": "application/json", "route": "rust_x", "is_granted": ["ROLE_USER"] }));
    assert_eq!(seen[0].frames[1], b"{\"q\":1}");
    let last: Value = serde_json::from_slice(seen[0].frames.last().unwrap()).unwrap();
    assert_eq!(last, json!({ "op": "end" }));
}

#[tokio::test(flavor = "multi_thread")]
async fn symfony_refusal_is_relayed_without_the_marker() {
    let fake = fake(Mode::Deny);
    let (fpm, scopes) = fpm(&fake, 4, 2000, 10_000);
    let scope = fpm.open_scope(parts(&["ROLE_ADMIN"])).unwrap();
    let (status, headers, body, call) = blocking(move || {
        let ScopeAuth::Answer(reply) = scope.authorize().unwrap() else { panic!("expected Symfony's answer") };
        let call = scope.call("Counter", "inc", vec![]).unwrap_err().to_string();
        scope.finish();
        (reply.status, reply.headers, reply.body, call)
    })
    .await;
    assert_eq!((status, body.as_slice()), (403, b"refused".as_slice()));
    assert!(headers.iter().all(|(n, _)| !n.eq_ignore_ascii_case("x-oxidize-scope")), "{headers:?}");
    assert!(call.contains("Symfony refused the request (HTTP 403)"), "{call}");
    assert_eq!((scopes.in_use(), scopes.fallbacks()), (0, 0));
}

#[tokio::test(flavor = "multi_thread")]
async fn without_scope_support_calls_fall_back_to_per_call_requests() {
    let fake = fake(Mode::Old);
    let (fpm, scopes) = fpm(&fake, 4, 2000, 10_000);
    let scope = fpm.open_scope(parts(&["ROLE_USER"])).unwrap();
    let (auth, value, cookies) = blocking(move || {
        let ScopeAuth::Granted(user) = scope.authorize().unwrap() else { panic!("expected the replay to grant") };
        let value = scope.call("Counter", "inc", vec![]).unwrap();
        (user.map(|u| u.identifier), value, scope.finish())
    })
    .await;
    assert_eq!(auth.as_deref(), Some("replayed"), "authorized by the per-call replay");
    assert_eq!(value, json!("per-call"));
    assert_eq!(cookies, vec!["percall=1".to_string()]);
    assert_eq!((scopes.in_use(), scopes.fallbacks()), (0, 1));
    let seen = fake.seen.lock().unwrap();
    let uris: Vec<&str> = seen.iter().map(|s| s.params["REQUEST_URI"].as_str()).collect();
    assert_eq!(uris, vec!["/_oxidize/scope", "/rust/x?a=1", "/_oxidize/services"]);
    assert_eq!(seen[2].params["HTTP_COOKIE"], "MOCKSESSID=abc; theme=dark", "per-call requests carry the credentials");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unanswered_scope_falls_back_after_the_open_timeout() {
    let fake = fake(Mode::Hang);
    let (fpm, scopes) = fpm(&fake, 4, 300, 10_000);
    let scope = fpm.open_scope(parts(&[])).unwrap();
    let t = Instant::now();
    let value = blocking(move || scope.call("Counter", "inc", vec![]).unwrap()).await;
    let took = t.elapsed();
    assert_eq!(value, json!("per-call"));
    assert!(took >= Duration::from_millis(300) && took < Duration::from_secs(3), "{took:?}");
    assert_eq!((scopes.in_use(), scopes.fallbacks()), (0, 1));
    std::thread::sleep(Duration::from_millis(100));
    assert!(fake.seen.lock().unwrap()[0].eof, "the abandoned scope request ends on the PHP side");
}

#[tokio::test(flavor = "multi_thread")]
async fn scopes_beyond_the_limit_wait_then_fall_back() {
    let fake = fake(Mode::Scope);
    let (fpm, scopes) = fpm(&fake, 1, 300, 10_000);
    let (first, second) = (fpm.open_scope(parts(&[])).unwrap(), fpm.open_scope(parts(&[])).unwrap());
    let s2 = scopes.clone();
    let (a, b, in_use, fallbacks) = blocking(move || {
        let a = first.call("Counter", "inc", vec![]).unwrap();
        let t = Instant::now();
        let b = second.call("Counter", "inc", vec![]).unwrap();
        assert!(t.elapsed() >= Duration::from_millis(300), "waited for a slot");
        let in_use = s2.in_use();
        first.finish();
        second.finish();
        (a, b, in_use, s2.fallbacks())
    })
    .await;
    assert_eq!((a, b), (json!(1), json!("per-call")));
    assert_eq!((in_use, fallbacks, scopes.in_use()), (1, 1, 0));
    // A freed slot is reused.
    let third = fpm.open_scope(parts(&[])).unwrap();
    assert_eq!(blocking(move || third.call("Counter", "inc", vec![]).unwrap()).await, json!(1));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_scope_is_cut_at_its_time_limit_and_frees_the_worker() {
    let fake = fake(Mode::Scope);
    let (fpm, scopes) = fpm(&fake, 4, 2000, 300);
    let scope = fpm.open_scope(parts(&[])).unwrap();
    let s2 = scopes.clone();
    let (first, late, again, cookies) = blocking(move || {
        let first = scope.call("Counter", "inc", vec![]).unwrap();
        std::thread::sleep(Duration::from_millis(600));
        assert_eq!(s2.in_use(), 1, "the slot is held until the scope is dropped or finished");
        let late = scope.call("Counter", "inc", vec![]).unwrap_err().to_string();
        let again = scope.call("Counter", "inc", vec![]).unwrap_err().to_string();
        (first, late, again, scope.finish())
    })
    .await;
    assert_eq!(first, json!(1));
    assert!(late.contains("time limit (300 ms, OXIDIZE_SCOPE_MAX_MS)"), "{late}");
    assert_eq!(again, late, "the scope stays ended");
    assert!(cookies.is_empty());
    assert_eq!((scopes.in_use(), scopes.fallbacks()), (0, 0));
    std::thread::sleep(Duration::from_millis(100));
    assert!(fake.seen.lock().unwrap()[0].eof, "PHP saw the end of its input");
}

#[tokio::test(flavor = "multi_thread")]
async fn dropping_an_open_scope_ends_the_php_request() {
    let fake = fake(Mode::Scope);
    let (fpm, scopes) = fpm(&fake, 4, 2000, 10_000);
    let scope = fpm.open_scope(parts(&[])).unwrap();
    blocking(move || {
        scope.call("Counter", "inc", vec![]).unwrap();
        drop(scope);
    })
    .await;
    std::thread::sleep(Duration::from_millis(100));
    assert!(fake.seen.lock().unwrap()[0].eof);
    assert_eq!(scopes.in_use(), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn unreachable_php_fpm_falls_back_and_fails_closed() {
    let scopes = Arc::new(FpmScopes::new("s".into(), 4, Duration::from_millis(500), Duration::from_secs(5)));
    let fpm = Fpm { addr: "127.0.0.1:1".parse().unwrap(), front_controller: "/i.php".into(), document_root: "/".into(), scopes: Some(scopes.clone()) };
    let scope = fpm.open_scope(parts(&["ROLE_USER"])).unwrap();
    let auth = blocking(move || scope.authorize().err()).await;
    assert!(auth.unwrap().contains("cannot connect"), "no authorization = no native execution");
    assert_eq!(scopes.fallbacks(), 1);
}

#[test]
fn no_scopes_without_configuration() {
    let fpm = Fpm { addr: "127.0.0.1:1".parse().unwrap(), front_controller: "/i.php".into(), document_root: "/".into(), scopes: None };
    assert!(fpm.open_scope(parts(&[])).is_none());
    assert_eq!(fpm.describe(), "php-fpm 127.0.0.1:1");
}

#[test]
fn frames_records_and_params_are_encoded_as_php_fpm_expects() {
    // A frame: 8 hex digits of length, then the payload, in STDIN records.
    assert_eq!(fpm_scope::stdin_frame(b"abc"), [&[1u8, 5, 0, 1, 0, 11, 0, 0][..], b"00000003abc"].concat());
    let big = fpm_scope::record(5, &vec![b'x'; 70_000]);
    assert_eq!(big.len(), 70_000 + 16, "split into records of at most 65535 bytes");
    assert_eq!(&big[..8], &[1, 5, 0, 1, 0xff, 0xff, 0, 0]);
    assert_eq!(fpm_scope::record(5, &[]), vec![1, 5, 0, 1, 0, 0, 0, 0], "an empty record ends the stream");
    let long = "v".repeat(300);
    let nv = fpm_scope::name_values(&[("A".into(), long.clone())]);
    assert_eq!(&nv[..5], &[1, 0x80, 0, 1, 44]);
    assert_eq!(parse_params(&nv)["A"], long);
}

#[test]
fn stray_output_never_becomes_a_frame() {
    let mut buf = b"Warning: x\n\n\x1e{\"t\":\"reply\",\"r\":1}\n\x1e{\"t\":\"rep".to_vec();
    assert_eq!(fpm_scope::take_frame(&mut buf).unwrap().unwrap(), json!({ "t": "reply", "r": 1 }));
    assert!(fpm_scope::take_frame(&mut buf).is_none(), "an incomplete line waits for more output");
    buf.extend_from_slice(b"ly\"}\n");
    assert_eq!(fpm_scope::take_frame(&mut buf).unwrap().unwrap(), json!({ "t": "reply" }));
    assert!(fpm_scope::take_frame(&mut b"\x1enot json\n".to_vec()).unwrap().is_err());
}

#[test]
fn scope_params_drop_body_and_internal_headers() {
    let fpm = Fpm { addr: "127.0.0.1:1".parse().unwrap(), front_controller: "/app/public/index.php".into(), document_root: "/app/public".into(), scopes: None };
    let headers = vec![
        ("Content-Type".to_string(), "text/plain".to_string()),
        ("content-length".to_string(), "3".to_string()),
        ("proxy".to_string(), "evil".to_string()),
        ("x-oxidize-scope".to_string(), "spoofed".to_string()),
        ("accept".to_string(), "a".to_string()),
        ("accept".to_string(), "b".to_string()),
    ];
    let p: HashMap<String, String> = fpm_scope::scope_params(&fpm, "real", &headers).into_iter().collect();
    assert_eq!(p["HTTP_X_OXIDIZE_SCOPE"], "real");
    assert_eq!(p["HTTP_ACCEPT"], "a, b");
    assert_eq!(p["CONTENT_LENGTH"], (1u64 << 40).to_string());
    assert_eq!(p["SCRIPT_FILENAME"], "/app/public/index.php");
    assert!(!p.contains_key("HTTP_PROXY") && !p.contains_key("HTTP_CONTENT_LENGTH") && !p.contains_key("HTTP_CONTENT_TYPE"));
}

// Through the router: native routes use the scope automatically.

#[route("/scoped/count")]
fn scoped_count(ctx: &Ctx) -> Result<Json<Value>, HttpError> {
    let counter = ctx.service("Counter")?;
    let counts: Vec<i64> = (0..3).map(|_| counter.call("inc", ())).collect::<Result<_, _>>()?;
    Ok(Json(json!({ "counts": counts })))
}

#[route("/scoped/guarded")]
#[is_granted("ROLE_USER")]
fn scoped_guarded(req: Request) -> String {
    format!("hello {}", req.user.map(|u| u.identifier).unwrap_or_default())
}

fn router_config(fake: &Fake) -> Config {
    let (fpm, _) = fpm(fake, 4, 2000, 10_000);
    Config {
        listen: "127.0.0.1:0".parse().unwrap(),
        php: Arc::new(fpm),
        service_secret: Some("s3cret".into()),
        natives: None,
        admin_secret: None,
        fpm_pid_file: None,
    }
}

async fn get(config: Config, uri: &str) -> (StatusCode, Vec<String>, String) {
    let res = router(config).oneshot(HttpRequest::builder().uri(uri).body(Body::empty()).unwrap()).await.unwrap();
    let status = res.status();
    let cookies = res.headers().get_all("set-cookie").iter().map(|v| v.to_str().unwrap().to_string()).collect();
    let body = String::from_utf8(res.into_body().collect().await.unwrap().to_bytes().to_vec()).unwrap();
    (status, cookies, body)
}

#[tokio::test(flavor = "multi_thread")]
async fn native_routes_run_in_one_php_request() {
    let fake = fake(Mode::Scope);
    let (status, cookies, body) = get(router_config(&fake), "/scoped/count").await;
    assert_eq!((status, body.as_str()), (StatusCode::OK, r#"{"counts":[1,2,3]}"#));
    assert_eq!(cookies, vec!["MOCKSESSID=abc; path=/".to_string()]);
    assert_eq!(fake.seen.lock().unwrap().len(), 1);
    let (status, _, body) = get(router_config(&fake), "/scoped/guarded").await;
    assert_eq!((status, body.as_str()), (StatusCode::OK, "hello ann"), "user from the scope's firewall run");
}

#[tokio::test(flavor = "multi_thread")]
async fn guarded_native_route_relays_the_refusal() {
    let fake = fake(Mode::Deny);
    let (status, _, body) = get(router_config(&fake), "/scoped/guarded").await;
    assert_eq!((status, body.as_str()), (StatusCode::FORBIDDEN, "refused"));
}
