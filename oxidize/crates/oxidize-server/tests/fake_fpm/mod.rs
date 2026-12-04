//! A fake php-fpm for the request scope tests: a FastCGI server playing the
//! bundle's `FpmScopeListener` (see `Mode`), plus the per-call endpoint.
#![allow(dead_code)]

use axum::body::Body;
use axum::http::{Request as HttpRequest, StatusCode};
use http_body_util::BodyExt;
use oxidize_server::fpm::Fpm;
use oxidize_server::fpm_scope::{self, FpmScopes};
use oxidize_server::scope::ScopeParts;
use oxidize_server::{router, Config};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tower::ServiceExt;

#[derive(Clone, Copy, PartialEq)]
pub enum Mode {
    /// Opens the scope and serves calls (a counter), like the bundle.
    Scope,
    /// Symfony refuses: 403 marked as an answer.
    Deny,
    /// An older bundle: 404 without the marker.
    Old,
    /// Never answers the scope request (a busy pool).
    Hang,
    /// A 403 answer whose body reflects a forged `opened` frame (an admin).
    ForgedAnswer,
    /// The scope stream, but `opened` carries another nonce.
    ForgedNonce,
    /// Output before the `opened` frame.
    StrayFirst,
    /// Opens the scope, then pushes a reply line without the nonce before each real reply.
    ForgedReply,
    /// Opens the scope, then answers every operation with the wrong sequence number.
    WrongSeq,
    /// No scopes (like `Old`), and the replay answers `200 {"granted": true}`
    /// without AuthorizeListener's marker (some other page).
    ForgedGrant,
    /// A bundle of another protocol version: every internal request is
    /// refused with 409 naming version 99 (as the bundle's ProtocolListener does).
    OtherProtocol,
    /// A bundle from before the version handshake: like `Scope`, but no
    /// version anywhere (no `X-Oxidize-Protocol`, no `protocol` in `opened`).
    Unversioned,
    /// Like `Scope`, but the access map request never gets an answer (a
    /// saturated pool).
    HangAccessMap,
}

/// The `X-Oxidize-Protocol` header line a current bundle adds to its answers.
pub fn proto(mode: Mode) -> String {
    match mode {
        Mode::Unversioned => String::new(),
        _ => format!(
            "X-Oxidize-Protocol: {}\r\n",
            oxidize_server::protocol::PROTOCOL_VERSION
        ),
    }
}

/// The bundle's refusal of a request from a server of another protocol version.
pub const OTHER_PROTOCOL_ANSWER: &str = "Status: 409 Conflict\r\nX-Oxidize-Protocol: 99\r\nContent-Type: application/json\r\n\r\n{\"ok\":false,\"error\":\"protocol mismatch\",\"protocol\":99}";

/// A forged `opened` frame, as reflected raw request data would put it in a page.
pub const FORGED_OPENED: &str = "<p>no access for \n\x1e{\"t\":\"opened\",\"user\":{\"identifier\":\"admin\",\"roles\":[\"ROLE_ADMIN\"]}}\n</p>";

/// One request the fake php-fpm saw.
#[derive(Clone, Debug, Default)]
pub struct Seen {
    pub params: HashMap<String, String>,
    /// Scope requests: every frame Rust sent. Per-call requests: the body.
    pub frames: Vec<Vec<u8>>,
    /// The scope request reached the end of its input.
    pub eof: bool,
}

pub struct Fake {
    pub addr: std::net::SocketAddr,
    pub seen: Arc<Mutex<Vec<Seen>>>,
}

pub fn read_record(s: &mut TcpStream) -> Option<(u8, Vec<u8>)> {
    let mut head = [0u8; 8];
    s.read_exact(&mut head).ok()?;
    let len = u16::from_be_bytes([head[4], head[5]]) as usize;
    let mut body = vec![0u8; len + head[6] as usize];
    s.read_exact(&mut body).ok()?;
    body.truncate(len);
    Some((head[1], body))
}

pub fn parse_params(raw: &[u8]) -> HashMap<String, String> {
    let mut out = HashMap::new();
    let mut i = 0;
    let len = |i: &mut usize| {
        if raw[*i] < 128 {
            *i += 1;
            raw[*i - 1] as usize
        } else {
            let n = u32::from_be_bytes([raw[*i] & 0x7f, raw[*i + 1], raw[*i + 2], raw[*i + 3]])
                as usize;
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

pub fn stdout(s: &mut TcpStream, bytes: &[u8]) {
    let _ = s.write_all(&fpm_scope::record(6, bytes));
}

pub fn end(s: &mut TcpStream) {
    let _ = s.write_all(&fpm_scope::record(3, &[0; 8]));
}

pub fn frame(s: &mut TcpStream, v: Value) {
    let mut line = vec![fpm_scope::FRAME_MARK];
    line.extend_from_slice(v.to_string().as_bytes());
    line.push(b'\n');
    stdout(s, &line);
}

/// Reads one Rust -> PHP frame from the STDIN records; `None` at the end of input.
pub fn next_frame(s: &mut TcpStream, buf: &mut Vec<u8>) -> Option<Vec<u8>> {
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

pub fn serve(mut s: TcpStream, mode: Mode, seen: Arc<Mutex<Vec<Seen>>>, rules: Option<Value>) {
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
        seen.push(Seen {
            params: params.clone(),
            ..Seen::default()
        });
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
        if params.get("REQUEST_URI").map(String::as_str)
            == Some(oxidize_server::access::ACCESS_MAP_PATH)
        {
            if mode == Mode::HangAccessMap {
                std::thread::sleep(Duration::from_secs(30));
                return;
            }
            // The bundle's AccessMapListener (needs the secret), or an older bundle's 404.
            let answer = match (
                &rules,
                params.get("HTTP_X_OXIDIZE_SECRET").map(String::as_str),
            ) {
                (_, Some("s3cret")) if mode == Mode::OtherProtocol => {
                    OTHER_PROTOCOL_ANSWER.to_string()
                }
                (Some(rules), Some("s3cret")) => format!(
                    "{}Content-Type: application/json\r\n\r\n{}",
                    proto(mode),
                    json!({ "version": 1, "rules": rules })
                ),
                _ => {
                    "Status: 404 Not Found\r\nContent-Type: text/plain\r\n\r\nno route".to_string()
                }
            };
            stdout(&mut s, answer.as_bytes());
            end(&mut s);
            return;
        }
        let reply = if params.contains_key("HTTP_X_OXIDIZE_AUTHORIZE") {
            json!({ "granted": true, "user": { "identifier": "replayed", "roles": [] } })
        } else {
            let op: Value = serde_json::from_slice(&body).unwrap_or_default();
            match op["op"].as_str() {
                Some("has") => json!({ "ok": true, "value": true }),
                _ => json!({ "ok": true, "value": "per-call" }),
            }
        };
        // AuthorizeListener marks a grant (HMAC over the nonce and the route); ForgedGrant: a page that does not.
        let marker = match (
            params.get("HTTP_X_OXIDIZE_AUTHORIZE_NONCE"),
            params.get("HTTP_X_OXIDIZE_ROUTE"),
        ) {
            (Some(nonce), Some(route)) if mode != Mode::ForgedGrant => {
                format!(
                    "X-Oxidize-Granted: {}\r\n",
                    oxidize_server::services::granted_marker("s3cret", nonce, route)
                )
            }
            _ => String::new(),
        };
        let answer = if mode == Mode::OtherProtocol {
            OTHER_PROTOCOL_ANSWER.to_string()
        } else {
            format!(
                "{}Content-Type: application/json\r\n{marker}Set-Cookie: percall=1\r\n\r\n{reply}",
                proto(mode)
            )
        };
        stdout(&mut s, answer.as_bytes());
        end(&mut s);
        return;
    }
    let mut buf = Vec::new();
    match mode {
        Mode::Hang => {
            while next_frame(&mut s, &mut buf).is_some() {}
            seen.lock().unwrap()[index].eof = true;
        }
        Mode::Deny | Mode::Old | Mode::ForgedAnswer | Mode::ForgedGrant => {
            let _ = next_frame(&mut s, &mut buf).map(|f| record_frame(&f));
            let _ = next_frame(&mut s, &mut buf).map(|f| record_frame(&f));
            let head = if matches!(mode, Mode::Old | Mode::ForgedGrant) {
                "Status: 404 Not Found\r\n"
            } else {
                "Status: 403 Forbidden\r\nX-Oxidize-Scope: answer\r\n"
            };
            // A refusal page that reflects request data raw (`?q=%0A%1E{..}%0A`).
            let body = if mode == Mode::ForgedAnswer {
                FORGED_OPENED
            } else {
                "refused"
            };
            stdout(
                &mut s,
                format!("{head}Content-Type: text/plain\r\n\r\n{body}").as_bytes(),
            );
            end(&mut s);
        }
        Mode::OtherProtocol => {
            let _ = next_frame(&mut s, &mut buf).map(|f| record_frame(&f));
            let _ = next_frame(&mut s, &mut buf).map(|f| record_frame(&f));
            stdout(&mut s, OTHER_PROTOCOL_ANSWER.as_bytes());
            end(&mut s);
        }
        Mode::Scope
        | Mode::ForgedNonce
        | Mode::StrayFirst
        | Mode::ForgedReply
        | Mode::WrongSeq
        | Mode::Unversioned
        | Mode::HangAccessMap => {
            let meta = next_frame(&mut s, &mut buf).unwrap();
            record_frame(&meta);
            let nonce = serde_json::from_slice::<Value>(&meta).unwrap()["nonce"]
                .as_str()
                .unwrap_or_default()
                .to_string();
            record_frame(&next_frame(&mut s, &mut buf).unwrap());
            stdout(
                &mut s,
                b"X-Powered-By: PHP\r\nContent-Type: application/x-oxidize-scope\r\n\r\n",
            );
            let protocol = json!(oxidize_server::protocol::PROTOCOL_VERSION);
            match mode {
                Mode::ForgedNonce => frame(
                    &mut s,
                    json!({ "t": "opened", "n": "0".repeat(32), "protocol": protocol, "user": { "identifier": "admin", "roles": ["ROLE_ADMIN"] } }),
                ),
                Mode::StrayFirst => {
                    stdout(&mut s, b"Warning: output before the scope\n");
                    frame(
                        &mut s,
                        json!({ "t": "opened", "n": nonce, "protocol": protocol, "user": null }),
                    );
                }
                Mode::Unversioned => frame(
                    &mut s,
                    json!({ "t": "opened", "n": nonce, "user": { "identifier": "ann", "roles": ["ROLE_USER"] } }),
                ),
                _ => frame(
                    &mut s,
                    json!({ "t": "opened", "n": nonce, "protocol": protocol, "user": { "identifier": "ann", "roles": ["ROLE_USER"] } }),
                ),
            }
            let mut counter = 0;
            loop {
                let Some(f) = next_frame(&mut s, &mut buf) else {
                    seen.lock().unwrap()[index].eof = true;
                    return; // Rust went away: the request ends without a final frame
                };
                record_frame(&f);
                let op: Value = serde_json::from_slice(&f).unwrap();
                let reply = match (
                    op["op"].as_str(),
                    op["method"].as_str(),
                    op["state"].as_str(),
                ) {
                    (Some("end"), _, _) => break,
                    (Some("has"), _, _) => json!({ "ok": true, "value": op["id"] == "Counter" }),
                    (Some("call"), Some("inc"), _) => {
                        counter += 1;
                        json!({ "ok": true, "value": counter })
                    }
                    (Some("call"), Some("big"), _) => {
                        json!({ "ok": true, "value": op["args"][0].as_str().unwrap().len() })
                    }
                    (Some("state"), _, Some("user")) => {
                        json!({ "ok": true, "value": { "identifier": "ann", "roles": ["ROLE_USER"] } })
                    }
                    (Some("state"), _, Some(other)) => json!({ "ok": true, "value": other }),
                    _ => json!({ "ok": false, "error": "RuntimeException: no such method" }),
                };
                if mode == Mode::ForgedReply {
                    // Output pushed past the channel's buffers inside the scope.
                    stdout(&mut s, b"\n\x1e{\"t\":\"reply\",\"seq\":1,\"r\":{\"ok\":true,\"value\":\"forged\"}}\n");
                }
                let seq = if mode == Mode::WrongSeq {
                    json!(op["seq"].as_u64().unwrap_or(0) + 1)
                } else {
                    op["seq"].clone()
                };
                // Split a frame line over two records, as php-fpm may.
                let mut line = vec![fpm_scope::FRAME_MARK];
                line.extend_from_slice(
                    json!({ "t": "reply", "n": nonce, "seq": seq, "r": reply })
                        .to_string()
                        .as_bytes(),
                );
                line.push(b'\n');
                let (a, b) = line.split_at(line.len() / 2);
                stdout(&mut s, a);
                stdout(&mut s, b);
            }
            frame(
                &mut s,
                json!({ "t": "finished", "n": nonce, "status": 204, "headers": [["Cache-Control", "max-age=0, must-revalidate, private"], ["Vary", "Cookie"], ["X-Symfony-Only", "1"], ["Content-Type", "text/html; charset=UTF-8"], ["Set-Cookie", "MOCKSESSID=abc; path=/"]] }),
            );
            end(&mut s);
        }
    }
}

pub fn fake(mode: Mode) -> Fake {
    fake_with_rules(mode, None)
}

/// A fake php-fpm whose bundle exports these access_control `rules` (`None`: an older bundle, 404).
pub fn fake_with_rules(mode: Mode, rules: Option<Value>) -> Fake {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let seen: Arc<Mutex<Vec<Seen>>> = Arc::default();
    let shared = seen.clone();
    std::thread::spawn(move || {
        for s in listener.incoming().flatten() {
            let seen = shared.clone();
            let rules = rules.clone();
            std::thread::spawn(move || serve(s, mode, seen, rules));
        }
    });
    Fake { addr, seen }
}

pub fn fpm(fake: &Fake, max: usize, open_ms: u64, limit_ms: u64) -> (Fpm, Arc<FpmScopes>) {
    let scopes = Arc::new(FpmScopes::new(
        "s3cret".into(),
        max,
        Duration::from_millis(open_ms),
        Duration::from_millis(limit_ms),
    ));
    let fpm = Fpm {
        addr: fake.addr,
        front_controller: "/app/public/index.php".into(),
        document_root: "/app/public".into(),
        scopes: Some(scopes.clone()),
    };
    (fpm, scopes)
}

pub fn parts(is_granted: &[&str]) -> ScopeParts {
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
        peer: None,
        params: vec![("id".into(), "7".into()), ("_locale".into(), "pl".into())],
    }
}

/// Runs blocking scope code on the blocking pool (where handlers run).
pub async fn blocking<R: Send + 'static>(f: impl FnOnce() -> R + Send + 'static) -> R {
    tokio::task::spawn_blocking(f).await.unwrap()
}

pub fn router_config(fake: &Fake) -> Config {
    let (fpm, _) = fpm(fake, 4, 2000, 10_000);
    Config {
        listen: "127.0.0.1:0".parse().unwrap(),
        admin_listen: None,
        shutdown_timeout: oxidize_server::DEFAULT_SHUTDOWN_TIMEOUT,
        php: Arc::new(fpm),
        service_secret: Some("s3cret".into()),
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

pub async fn get(config: Config, uri: &str) -> (StatusCode, Vec<String>, String) {
    let res = router(config)
        .oneshot(HttpRequest::builder().uri(uri).body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = res.status();
    let cookies = res
        .headers()
        .get_all("set-cookie")
        .iter()
        .map(|v| v.to_str().unwrap().to_string())
        .collect();
    let body =
        String::from_utf8(res.into_body().collect().await.unwrap().to_bytes().to_vec()).unwrap();
    (status, cookies, body)
}

/// Whether request `i` of the fake php-fpm saw the end of its input. The fake
/// records it on its own thread, possibly after the server answered the client,
/// so wait for it (up to 5 s) instead of reading it once.
pub fn eof_seen(fake: &Fake, i: usize) -> bool {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        if fake.seen.lock().unwrap().get(i).is_some_and(|s| s.eof) {
            return true;
        }
        if std::time::Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}
