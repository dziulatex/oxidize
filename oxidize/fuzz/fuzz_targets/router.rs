//! The mode B router end to end with arbitrary client requests (method,
//! path, query, headers, body) and a stub PHP transport that records every
//! request the server sends to PHP, under `OXIDIZE_ACCESS_CONTROL=auto`
//! with a service secret (so guarded requests are replayed).
//!
//! Oracles, on what reaches PHP (php-fpm turns each header into
//! `$_SERVER['HTTP_' . NAME]`, uppercasing and folding `-`, `.` and ` ` into
//! `_`, and Symfony's ServerBag folds `CONTENT_TYPE` and `HTTP_CONTENT_TYPE`
//! into one header):
//! - no client request whose decoded path is a `/_oxidize` endpoint;
//! - no two different header names that PHP sees as the same variable (the
//!   first one wins in php-fpm, so a client header would shadow one the
//!   server sets);
//! - no header PHP sees as `X_OXIDIZE_*` except the ones the server sets.
#![no_main]

use arbitrary::Arbitrary;
use axum::body::Body;
use axum::http::Request as HttpRequest;
use http_body_util::BodyExt;
use libfuzzer_sys::fuzz_target;
use oxidize::prelude::*;
use oxidize_server::fpm::{BoxFuture, FpmReply, PhpTransport};
use oxidize_server::{router, Config};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, OnceLock};
use tower::ServiceExt;

#[route("/rust/hello/{name}", methods = ["GET"])]
fn hello(name: String, req: Request) -> String {
    format!("hello {name} {:?}", req.query("q"))
}

#[route("/rust/admin")]
#[is_granted("ROLE_ADMIN")]
fn admin() -> &'static str {
    "admin"
}

#[route("/rust/items/{id}", methods = ["GET", "POST"])]
fn item(id: String, req: Request) -> String {
    format!("{id} {}", req.body.len())
}

/// What the server sends to PHP.
#[derive(Debug)]
struct Sent {
    uri: String,
    headers: Vec<(String, String)>,
}

#[derive(Debug, Default)]
struct Stub {
    sent: Mutex<Vec<Sent>>,
}

const ACCESS_MAP: &str = r#"{"version": 1, "rules": [
    {"path": "^/rust/items/\\d+$", "methods": ["POST"], "uncertain": false, "public": false},
    {"path": "^/rust/hello/admin", "methods": [], "uncertain": false, "public": false},
    {"path": "^/", "methods": [], "uncertain": false, "public": true}
]}"#;

impl PhpTransport for Stub {
    fn send<'a>(
        &'a self,
        _method: &'a str,
        uri: &'a str,
        headers: &'a [(String, String)],
        _body: Vec<u8>,
        _peer: Option<std::net::SocketAddr>,
    ) -> BoxFuture<'a, Result<FpmReply, String>> {
        self.sent.lock().unwrap().push(Sent {
            uri: uri.to_string(),
            headers: headers.to_vec(),
        });
        let reply = if uri == oxidize_server::access::ACCESS_MAP_PATH {
            FpmReply {
                status: 200,
                headers: vec![],
                body: ACCESS_MAP.as_bytes().to_vec(),
            }
        } else {
            // Symfony refuses: relayed as is.
            FpmReply {
                status: 403,
                headers: vec![("content-type".into(), "text/plain".into())],
                body: b"denied".to_vec(),
            }
        };
        Box::pin(async move { Ok(reply) })
    }

    fn describe(&self) -> String {
        "stub".into()
    }
}

/// Headers the server itself adds to requests to PHP.
const SERVER_HEADERS: &[&str] = &[
    "x-oxidize-secret",
    "x-oxidize-authorize",
    "x-oxidize-route",
    "x-oxidize-is-granted",
    "x-oxidize-authorize-nonce",
    // The bundle/server protocol handshake: checked for the server's own value below.
    "x-oxidize-protocol",
];

/// The variable name PHP (php-fpm, then Symfony's ServerBag) sees for a header.
fn php_name(header: &str) -> String {
    header
        .bytes()
        .map(|b| match b {
            b'-' | b'.' | b' ' => '_',
            b => b.to_ascii_uppercase() as char,
        })
        .collect()
}

/// PHP's `rawurldecode`, written independently of the server's decoder.
fn rawurldecode(s: &str) -> Vec<u8> {
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && i + 2 < b.len()
            && b[i + 1].is_ascii_hexdigit()
            && b[i + 2].is_ascii_hexdigit()
        {
            let hex = std::str::from_utf8(&b[i + 1..i + 3]).unwrap();
            out.push(u8::from_str_radix(hex, 16).unwrap());
            i += 3;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    out
}

const METHODS: &[&str] = &["GET", "POST", "HEAD", "PUT", "DELETE", "OPTIONS", "PURGE"];
const NAMES: &[&str] = &[
    "x-oxidize-route",
    "x-oxidize.route",
    "x-oxidize-is.granted",
    "x-oxidize.authorize",
    "x-oxidize-authorize-nonce",
    "x-oxidize.secret",
    "x_oxidize_scope",
    "X-Oxidize-Scope",
    "content-type",
    "content.type",
    "content_length",
    "cookie",
    "authorization",
    "host",
    "x-forwarded-for",
    "x-forwarded.for",
    "proxy",
    "accept",
];

#[derive(Arbitrary, Debug)]
struct Input {
    method: u8,
    path: String,
    query: Option<String>,
    headers: Vec<(u8, Option<String>, String)>,
    body: Vec<u8>,
}

fn runtime() -> &'static tokio::runtime::Runtime {
    static RT: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    RT.get_or_init(|| {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
    })
}

fuzz_target!(|input: Input| {
    let stub = Arc::new(Stub::default());
    let config = Config {
        listen: "127.0.0.1:0".parse().unwrap(),
        php: stub.clone(),
        service_secret: Some("fuzz-secret".into()),
        natives: None,
        admin_secret: None,
        fpm_pid_file: None,
        scope_policy: oxidize::registry::ScopePolicy::Fallback,
        access_control: oxidize_server::access::AccessControl::Auto,
        limits: Default::default(),
        admin_listen: None,
        admin_public: false,
        shutdown_timeout: oxidize_server::DEFAULT_SHUTDOWN_TIMEOUT,
    };
    let mut uri = format!("/{}", input.path.trim_start_matches('/'));
    if let Some(q) = &input.query {
        uri.push('?');
        uri.push_str(q);
    }
    let mut b = HttpRequest::builder()
        .method(METHODS[input.method as usize % METHODS.len()])
        .uri(uri.as_str());
    for (pick, name, value) in input.headers.iter().take(16) {
        let name = name
            .as_deref()
            .unwrap_or(NAMES[*pick as usize % NAMES.len()]);
        b = b.header(name, value.as_str());
    }
    let Ok(req) = b.body(Body::from(input.body.clone())) else {
        return;
    };
    let path = req.uri().path().to_string();
    runtime().block_on(async {
        let res = router(config).oneshot(req).await.unwrap();
        let _ = res.into_body().collect().await;
    });

    for sent in stub.sent.lock().unwrap().iter() {
        let own = sent.uri == oxidize_server::access::ACCESS_MAP_PATH;
        let sent_path = sent.uri.split('?').next().unwrap_or("");
        if !own {
            let decoded = rawurldecode(sent_path);
            let p = decoded.strip_prefix(b"/index.php").unwrap_or(&decoded);
            assert!(
                !p.starts_with(b"/_oxidize"),
                "client path {path:?} reached PHP as {:?}",
                sent.uri
            );
        }
        let mut seen: BTreeMap<String, String> = BTreeMap::new();
        for (name, value) in &sent.headers {
            let lower = name.to_ascii_lowercase();
            let php = php_name(&lower);
            if let Some(other) = seen.insert(php.clone(), lower.clone()) {
                assert_eq!(
                    other, lower,
                    "headers {other:?} and {lower:?} are both $_SERVER['HTTP_{php}'] (request {path:?})"
                );
            }
            if php.starts_with("X_OXIDIZE_") {
                assert!(
                    SERVER_HEADERS.contains(&lower.as_str()),
                    "client header {name:?} reached PHP as HTTP_{php}"
                );
                // A client's x-oxidize-protocol is stripped; only the server's own version
                // may reach PHP (a client-chosen value would defeat the handshake).
                if lower == "x-oxidize-protocol" {
                    assert_eq!(
                        value,
                        &oxidize::PROTOCOL_VERSION.to_string(),
                        "x-oxidize-protocol reached PHP with a client value (request {path:?})"
                    );
                }
            }
        }
    }
});
