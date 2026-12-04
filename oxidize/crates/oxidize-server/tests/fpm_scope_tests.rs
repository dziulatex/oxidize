//! php-fpm request scopes (`fpm_scope.rs`) against a fake php-fpm
//! (`fake_fpm`): opening, refusal, fallback, limits, the router.

mod fake_fpm;

use axum::http::StatusCode;
use fake_fpm::*;
use oxidize::prelude::*;
use oxidize_server::fpm::{Fpm, PhpTransport};
use oxidize_server::fpm_scope::{self, FpmScopes};
use oxidize_server::scope::ScopeAuth;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

#[tokio::test(flavor = "multi_thread")]
async fn one_fastcgi_request_serves_every_call_and_returns_the_cookies() {
    let fake = fake(Mode::Scope);
    let (fpm, scopes) = fpm(&fake, 4, 2000, 10_000);
    let scope = fpm
        .open_scope(parts(&["ROLE_USER"]))
        .expect("php-fpm with scopes opens one");
    assert!(
        fake.seen.lock().unwrap().is_empty(),
        "opened lazily, not before the first PHP call"
    );
    let s2 = scopes.clone();
    let (auth, counts, cookies, in_use) = blocking(move || {
        let auth = match scope.authorize().unwrap() {
            ScopeAuth::Granted(user) => user.map(|u| u.identifier),
            ScopeAuth::Answer(r) => panic!("refused: {}", r.status),
        };
        let counts: Vec<Value> = (0..3)
            .map(|_| scope.call("Counter", "inc", vec![]).unwrap())
            .collect();
        assert!(scope.has("Counter") && !scope.has("Missing"));
        assert_eq!(
            scope.state("user", vec![]).unwrap().unwrap()["identifier"],
            "ann"
        );
        let err = scope
            .call("Counter", "nope", vec![])
            .unwrap_err()
            .to_string();
        assert!(err.contains("no such method"), "{err}");
        assert_eq!(
            scope
                .call("Counter", "big", vec![json!("x".repeat(200_000))])
                .unwrap(),
            json!(200_000),
            "multi-record frames"
        );
        let in_use = s2.in_use();
        (
            auth,
            counts,
            oxidize_server::scope::cookies_of(&scope.finish()),
            in_use,
        )
    })
    .await;
    assert_eq!(auth.as_deref(), Some("ann"));
    assert_eq!(
        counts,
        vec![json!(1), json!(2), json!(3)],
        "the same PHP request (and service instance) for every call"
    );
    assert_eq!(cookies, vec!["MOCKSESSID=abc; path=/".to_string()]);
    assert_eq!((in_use, scopes.in_use(), scopes.fallbacks()), (1, 0, 0));
    let seen = fake.seen.lock().unwrap();
    assert_eq!(seen.len(), 1, "exactly one FastCGI request");
    let p = &seen[0].params;
    assert_eq!(
        p["REQUEST_METHOD"], "PUT",
        "php-fpm would read a POST body before the script starts"
    );
    assert_eq!(p["REQUEST_URI"], "/_oxidize/scope");
    assert_eq!(p["CONTENT_TYPE"], "application/x-oxidize-scope");
    assert_eq!(p["HTTP_X_OXIDIZE_SCOPE"], "s3cret");
    assert_eq!(p["HTTP_COOKIE"], "MOCKSESSID=abc; theme=dark");
    assert_eq!(p["HTTP_AUTHORIZATION"], "Basic dXNlcjp1c2Vy");
    assert_eq!(p["HTTP_HOST"], "shop.test");
    assert!(!p.contains_key("HTTP_CONTENT_TYPE"));
    let mut meta: Value = serde_json::from_slice(&seen[0].frames[0]).unwrap();
    let nonce = meta.as_object_mut().unwrap().remove("nonce").unwrap();
    assert!(
        nonce
            .as_str()
            .is_some_and(|n| n.len() == 32 && n.bytes().all(|c| c.is_ascii_hexdigit())),
        "a random nonce per scope: {nonce}"
    );
    assert_eq!(
        meta,
        json!({ "method": "POST", "uri": "/rust/x?a=1", "content_type": "application/json", "route": "rust_x", "is_granted": ["ROLE_USER"], "params": { "id": "7", "_locale": "pl" }, "protocol": oxidize_server::protocol::PROTOCOL_VERSION })
    );
    assert_eq!(seen[0].frames[1], b"{\"q\":1}");
    let last: Value = serde_json::from_slice(seen[0].frames.last().unwrap()).unwrap();
    assert_eq!(
        last,
        json!({ "op": "end", "seq": 9 }),
        "every operation is numbered"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn symfony_refusal_is_relayed_without_the_marker() {
    let fake = fake(Mode::Deny);
    let (fpm, scopes) = fpm(&fake, 4, 2000, 10_000);
    let scope = fpm.open_scope(parts(&["ROLE_ADMIN"])).unwrap();
    let (status, headers, body, call) = blocking(move || {
        let ScopeAuth::Answer(reply) = scope.authorize().unwrap() else {
            panic!("expected Symfony's answer")
        };
        let call = scope
            .call("Counter", "inc", vec![])
            .unwrap_err()
            .to_string();
        scope.finish();
        (reply.status, reply.headers, reply.body, call)
    })
    .await;
    assert_eq!((status, body.as_slice()), (403, b"refused".as_slice()));
    assert!(
        headers
            .iter()
            .all(|(n, _)| !n.eq_ignore_ascii_case("x-oxidize-scope")),
        "{headers:?}"
    );
    assert!(
        call.contains("Symfony refused the request (HTTP 403)"),
        "{call}"
    );
    assert_eq!((scopes.in_use(), scopes.fallbacks()), (0, 0));
}

#[tokio::test(flavor = "multi_thread")]
async fn without_scope_support_calls_fall_back_to_per_call_requests() {
    let fake = fake(Mode::Old);
    let (fpm, scopes) = fpm(&fake, 4, 2000, 10_000);
    let scope = fpm.open_scope(parts(&["ROLE_USER"])).unwrap();
    let (auth, value, cookies) = blocking(move || {
        let ScopeAuth::Granted(user) = scope.authorize().unwrap() else {
            panic!("expected the replay to grant")
        };
        let value = scope.call("Counter", "inc", vec![]).unwrap();
        (
            user.map(|u| u.identifier),
            value,
            oxidize_server::scope::cookies_of(&scope.finish()),
        )
    })
    .await;
    assert_eq!(
        auth.as_deref(),
        Some("replayed"),
        "authorized by the per-call replay"
    );
    assert_eq!(value, json!("per-call"));
    assert_eq!(cookies, vec!["percall=1".to_string()]);
    assert_eq!((scopes.in_use(), scopes.fallbacks()), (0, 1));
    let seen = fake.seen.lock().unwrap();
    let uris: Vec<&str> = seen
        .iter()
        .map(|s| s.params["REQUEST_URI"].as_str())
        .collect();
    assert_eq!(
        uris,
        vec!["/_oxidize/scope", "/rust/x?a=1", "/_oxidize/services"]
    );
    assert_eq!(
        seen[2].params["HTTP_COOKIE"], "MOCKSESSID=abc; theme=dark",
        "per-call requests carry the credentials"
    );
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
    assert!(
        took >= Duration::from_millis(300) && took < Duration::from_secs(3),
        "{took:?}"
    );
    assert_eq!((scopes.in_use(), scopes.fallbacks()), (0, 1));
    assert!(
        eof_seen(&fake, 0),
        "the abandoned scope request ends on the PHP side"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn scopes_beyond_the_limit_wait_then_fall_back() {
    let fake = fake(Mode::Scope);
    let (fpm, scopes) = fpm(&fake, 1, 300, 10_000);
    let (first, second) = (
        fpm.open_scope(parts(&[])).unwrap(),
        fpm.open_scope(parts(&[])).unwrap(),
    );
    let s2 = scopes.clone();
    let (a, b, in_use, fallbacks) = blocking(move || {
        let a = first.call("Counter", "inc", vec![]).unwrap();
        let t = Instant::now();
        let b = second.call("Counter", "inc", vec![]).unwrap();
        assert!(
            t.elapsed() >= Duration::from_millis(300),
            "waited for a slot"
        );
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
    assert_eq!(
        blocking(move || third.call("Counter", "inc", vec![]).unwrap()).await,
        json!(1)
    );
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
        assert_eq!(
            s2.in_use(),
            1,
            "the slot is held until the scope is dropped or finished"
        );
        let late = scope
            .call("Counter", "inc", vec![])
            .unwrap_err()
            .to_string();
        let again = scope
            .call("Counter", "inc", vec![])
            .unwrap_err()
            .to_string();
        (first, late, again, scope.finish())
    })
    .await;
    assert_eq!(first, json!(1));
    assert!(
        late.contains("time limit (300 ms, OXIDIZE_SCOPE_MAX_MS)"),
        "{late}"
    );
    assert_eq!(again, late, "the scope stays ended");
    assert!(cookies.is_empty());
    assert_eq!((scopes.in_use(), scopes.fallbacks()), (0, 0));
    assert!(eof_seen(&fake, 0), "PHP saw the end of its input");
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
    assert!(eof_seen(&fake, 0));
    assert_eq!(scopes.in_use(), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn unreachable_php_fpm_falls_back_and_fails_closed() {
    let scopes = Arc::new(FpmScopes::new(
        "s".into(),
        4,
        Duration::from_millis(500),
        Duration::from_secs(5),
    ));
    let fpm = Fpm {
        addr: "127.0.0.1:1".parse().unwrap(),
        front_controller: "/i.php".into(),
        document_root: "/".into(),
        scopes: Some(scopes.clone()),
    };
    let scope = fpm.open_scope(parts(&["ROLE_USER"])).unwrap();
    let auth = blocking(move || scope.authorize().err()).await;
    assert!(
        auth.unwrap().contains("cannot connect"),
        "no authorization = no native execution"
    );
    assert_eq!(scopes.fallbacks(), 1);
}

#[test]
fn no_scopes_without_configuration() {
    let fpm = Fpm {
        addr: "127.0.0.1:1".parse().unwrap(),
        front_controller: "/i.php".into(),
        document_root: "/".into(),
        scopes: None,
    };
    assert!(fpm.open_scope(parts(&[])).is_none());
    assert_eq!(fpm.describe(), "php-fpm 127.0.0.1:1");
}

#[test]
fn frames_records_and_params_are_encoded_as_php_fpm_expects() {
    // A frame: 8 hex digits of length, then the payload, in STDIN records.
    assert_eq!(
        fpm_scope::stdin_frame(b"abc"),
        [&[1u8, 5, 0, 1, 0, 11, 0, 0][..], b"00000003abc"].concat()
    );
    let big = fpm_scope::record(5, &vec![b'x'; 70_000]);
    assert_eq!(
        big.len(),
        70_000 + 16,
        "split into records of at most 65535 bytes"
    );
    assert_eq!(&big[..8], &[1, 5, 0, 1, 0xff, 0xff, 0, 0]);
    assert_eq!(
        fpm_scope::record(5, &[]),
        vec![1, 5, 0, 1, 0, 0, 0, 0],
        "an empty record ends the stream"
    );
    let long = "v".repeat(300);
    let nv = fpm_scope::name_values(&[("A".into(), long.clone())]);
    assert_eq!(&nv[..5], &[1, 0x80, 0, 1, 44]);
    assert_eq!(parse_params(&nv)["A"], long);
}

// Security review HIGH 1: a forged `opened` frame reflected into Symfony's
// answer (`?q=%0A%1E{"t":"opened",..}%0A` in a 403 page) opened the scope as
// that user: Granted(admin) before, Symfony's 403 relayed now.
#[tokio::test(flavor = "multi_thread")]
async fn a_forged_opened_frame_in_symfonys_answer_never_opens_the_scope() {
    let fake = fake(Mode::ForgedAnswer);
    let (fpm, scopes) = fpm(&fake, 4, 2000, 10_000);
    let scope = fpm.open_scope(parts(&["ROLE_ADMIN"])).unwrap();
    let auth = blocking(move || match scope.authorize().unwrap() {
        ScopeAuth::Answer(reply) => Ok((
            reply.status,
            String::from_utf8_lossy(&reply.body).into_owned(),
        )),
        ScopeAuth::Granted(user) => Err(format!("granted as {:?}", user.map(|u| u.identifier))),
    })
    .await;
    let (status, body) = auth.expect("Symfony's refusal, never a grant");
    assert_eq!(status, 403);
    assert!(body.contains("no access for"), "relayed as is: {body}");
    assert_eq!((scopes.in_use(), scopes.fallbacks()), (0, 0));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_opened_frame_needs_this_scopes_nonce_and_must_come_first() {
    for mode in [Mode::ForgedNonce, Mode::StrayFirst] {
        let fake = fake(mode);
        let (fpm, scopes) = fpm(&fake, 4, 2000, 10_000);
        let scope = fpm.open_scope(parts(&["ROLE_ADMIN"])).unwrap();
        let user = blocking(move || match scope.authorize().unwrap() {
            ScopeAuth::Granted(user) => user.map(|u| u.identifier),
            ScopeAuth::Answer(r) => panic!("refused: {}", r.status),
        })
        .await;
        // Not opened: the per-call path, where the replay authorizes (the fake grants "replayed").
        assert_eq!(user.as_deref(), Some("replayed"));
        assert_eq!(scopes.fallbacks(), 1);
    }
}

// Security review LOW 9: output pushed past the channel's buffers inside a
// scope (`\n\x1e{"t":"reply",..}`) was taken as the reply ("forged"), and
// every later reply shifted by one.
#[tokio::test(flavor = "multi_thread")]
async fn a_reply_without_the_nonce_or_out_of_sequence_ends_the_scope() {
    for mode in [Mode::ForgedReply, Mode::WrongSeq] {
        let fake = fake(mode);
        let (fpm, scopes) = fpm(&fake, 4, 2000, 10_000);
        let scope = fpm.open_scope(parts(&[])).unwrap();
        let (first, second, cookies) = blocking(move || {
            let first = scope.call("Counter", "inc", vec![]);
            let second = scope.call("Counter", "inc", vec![]);
            (first, second, scope.finish())
        })
        .await;
        let err = first
            .expect_err("never a forged or shifted reply")
            .to_string();
        assert!(err.contains("protocol violation"), "{err}");
        assert!(
            second
                .unwrap_err()
                .to_string()
                .contains("protocol violation"),
            "the scope stays ended"
        );
        assert!(
            cookies.is_empty(),
            "no final frame is trusted after a violation"
        );
        assert_eq!(scopes.in_use(), 0);
        assert!(eof_seen(&fake, 0), "PHP saw the end of its input");
    }
}

#[test]
fn frames_need_the_nonce_and_only_the_scope_content_type_streams() {
    let nonce = "ab".repeat(16);
    let line = format!("\x1e{{\"t\":\"reply\",\"n\":\"{nonce}\"}}");
    assert_eq!(
        fpm_scope::parse_frame(line.as_bytes(), &nonce).unwrap()["t"],
        "reply"
    );
    assert!(fpm_scope::parse_frame(line.as_bytes(), &"cd".repeat(16)).is_none());
    assert!(
        fpm_scope::parse_frame(b"\x1e{\"t\":\"opened\"}", &nonce).is_none(),
        "no nonce, no frame"
    );
    let mut buf = b"Warning\n\x1e{\"t\":\"reply\"}\n".to_vec();
    assert!(
        fpm_scope::take_frame(&mut buf, Some(&nonce))
            .unwrap()
            .is_err(),
        "a frame line without the nonce is a violation"
    );
    assert!(fpm_scope::is_scope_stream(
        b"X-A: 1\r\ncontent-type: application/x-oxidize-scope; charset=x\r\n"
    ));
    assert!(!fpm_scope::is_scope_stream(
        b"Status: 403\r\nContent-Type: text/html\r\nX-Note: application/x-oxidize-scope\r\n"
    ));
}

#[test]
fn stray_output_never_becomes_a_frame() {
    let mut buf = b"Warning: x\n\n\x1e{\"t\":\"reply\",\"r\":1}\n\x1e{\"t\":\"rep".to_vec();
    assert_eq!(
        fpm_scope::take_frame(&mut buf, None).unwrap().unwrap(),
        json!({ "t": "reply", "r": 1 })
    );
    assert!(
        fpm_scope::take_frame(&mut buf, None).is_none(),
        "an incomplete line waits for more output"
    );
    buf.extend_from_slice(b"ly\"}\n");
    assert_eq!(
        fpm_scope::take_frame(&mut buf, None).unwrap().unwrap(),
        json!({ "t": "reply" })
    );
    assert!(fpm_scope::take_frame(&mut b"\x1enot json\n".to_vec(), None)
        .unwrap()
        .is_err());
}

/// Output without newlines inside a scope: only records that bring a newline
/// trigger a scan (linear time; before, every record rescanned the whole
/// buffer), and past MAX_FRAME_LINE the scope ends instead of buffering on.
#[test]
fn output_without_newlines_is_bounded_and_scanned_once() {
    let mut buf = Vec::new();
    for _ in 0..1000 {
        assert!(!fpm_scope::push_stdout(&mut buf, b"x").unwrap());
    }
    assert!(fpm_scope::push_stdout(&mut buf, b"\n\x1e{\"t\":\"reply\"}\n").unwrap());
    assert_eq!(
        fpm_scope::take_frame(&mut buf, None).unwrap().unwrap(),
        json!({ "t": "reply" })
    );
    let mut big = vec![b'x'; fpm_scope::MAX_FRAME_LINE];
    assert!(fpm_scope::push_stdout(&mut big, b"y").is_err());
    // A long line that does end is still accepted.
    let mut ends = vec![b'x'; fpm_scope::MAX_FRAME_LINE];
    assert!(fpm_scope::push_stdout(&mut ends, b"\n").unwrap());
}

#[test]
fn scope_params_drop_body_and_internal_headers() {
    let fpm = Fpm {
        addr: "127.0.0.1:1".parse().unwrap(),
        front_controller: "/app/public/index.php".into(),
        document_root: "/app/public".into(),
        scopes: None,
    };
    let headers = vec![
        ("Content-Type".to_string(), "text/plain".to_string()),
        ("content-length".to_string(), "3".to_string()),
        ("proxy".to_string(), "evil".to_string()),
        ("x-oxidize-scope".to_string(), "spoofed".to_string()),
        ("accept".to_string(), "a".to_string()),
        ("accept".to_string(), "b".to_string()),
    ];
    let p: HashMap<String, String> = fpm_scope::scope_params(&fpm, "real", &headers, None)
        .into_iter()
        .collect();
    assert_eq!(p["HTTP_X_OXIDIZE_SCOPE"], "real");
    assert_eq!(p["HTTP_ACCEPT"], "a, b");
    assert_eq!(p["CONTENT_LENGTH"], (1u64 << 40).to_string());
    assert_eq!(p["SCRIPT_FILENAME"], "/app/public/index.php");
    assert!(
        !p.contains_key("HTTP_PROXY")
            && !p.contains_key("HTTP_CONTENT_LENGTH")
            && !p.contains_key("HTTP_CONTENT_TYPE")
    );
}

// Through the router: native routes use the scope automatically.

#[route("/scoped/count")]
fn scoped_count(ctx: &Ctx) -> Result<Json<Value>, HttpError> {
    let counter = ctx.service("Counter")?;
    let counts: Vec<i64> = (0..3)
        .map(|_| counter.call("inc", ()))
        .collect::<Result<_, _>>()?;
    Ok(Json(json!({ "counts": counts })))
}

#[route("/scoped/guarded")]
#[is_granted("ROLE_USER")]
fn scoped_guarded(req: Request) -> String {
    format!(
        "hello {}",
        req.user.map(|u| u.identifier).unwrap_or_default()
    )
}

#[tokio::test(flavor = "multi_thread")]
async fn native_routes_run_in_one_php_request() {
    let fake = fake(Mode::Scope);
    let (status, cookies, body) = get(router_config(&fake), "/scoped/count").await;
    assert_eq!(
        (status, body.as_str()),
        (StatusCode::OK, r#"{"counts":[1,2,3]}"#)
    );
    assert_eq!(cookies, vec!["MOCKSESSID=abc; path=/".to_string()]);
    assert_eq!(fake.seen.lock().unwrap().len(), 1);
    let (status, _, body) = get(router_config(&fake), "/scoped/guarded").await;
    assert_eq!(
        (status, body.as_str()),
        (StatusCode::OK, "hello ann"),
        "user from the scope's firewall run"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn guarded_native_route_relays_the_refusal() {
    let fake = fake(Mode::Deny);
    let (status, _, body) = get(router_config(&fake), "/scoped/guarded").await;
    assert_eq!((status, body.as_str()), (StatusCode::FORBIDDEN, "refused"));
}

/// GET through the router as the client at `peer` (what `serve` provides).
async fn get_from(
    config: oxidize_server::Config,
    uri: &str,
    peer: std::net::SocketAddr,
) -> StatusCode {
    use tower::ServiceExt;
    let mut req = axum::http::Request::builder()
        .uri(uri)
        .body(axum::body::Body::empty())
        .unwrap();
    req.extensions_mut()
        .insert(axum::extract::ConnectInfo(peer));
    oxidize_server::router(config)
        .oneshot(req)
        .await
        .unwrap()
        .status()
}

// Security review HIGH 3: every request reached PHP from 127.0.0.1, so
// access_control `ips`, getClientIp(), trusted proxies by REMOTE_ADDR, IP rate
// limits and logs saw the server, not the client. Now the client's address
// is REMOTE_ADDR / REMOTE_PORT on the proxy, scope, replay and per-call paths.
#[tokio::test(flavor = "multi_thread")]
async fn php_sees_the_clients_address_on_every_path() {
    let peer: std::net::SocketAddr = "203.0.113.7:4242".parse().unwrap();
    let remote = |fake: &Fake| -> Vec<(String, String, String)> {
        let seen = fake.seen.lock().unwrap();
        seen.iter()
            .map(|s| {
                (
                    s.params["REQUEST_URI"].clone(),
                    s.params["REMOTE_ADDR"].clone(),
                    s.params["REMOTE_PORT"].clone(),
                )
            })
            .collect()
    };
    let scoped = fake(Mode::Scope);
    assert_eq!(
        get_from(router_config(&scoped), "/scoped/count", peer).await,
        StatusCode::OK
    );
    get_from(router_config(&scoped), "/php/page", peer).await;
    let fallback = fake(Mode::Old);
    assert_eq!(
        get_from(router_config(&fallback), "/scoped/guarded", peer).await,
        StatusCode::OK
    );
    get_from(router_config(&fallback), "/scoped/count", peer).await;
    let mut seen = remote(&scoped);
    seen.extend(remote(&fallback));
    let uris: Vec<&str> = seen.iter().map(|(u, _, _)| u.as_str()).collect();
    for want in [
        "/_oxidize/scope",
        "/php/page",
        "/scoped/guarded",
        "/_oxidize/services",
    ] {
        assert!(uris.contains(&want), "{want} in {uris:?}");
    }
    for (uri, addr, port) in &seen {
        assert_eq!(
            (addr.as_str(), port.as_str()),
            ("203.0.113.7", "4242"),
            "{uri}"
        );
    }
}

// Security review HIGH 4: the replay let Symfony authorize whatever route it
// matched for the URL (`/items/admin` -> `item_show`, open), while Rust ran
// another one (`items_admin`, ROLE_ADMIN). The replay now names the route Rust
// runs and its #[is_granted] list, for AuthorizeListener to check.
#[tokio::test(flavor = "multi_thread")]
async fn the_authorization_replay_names_the_route_rust_runs() {
    let fake = fake(Mode::Old);
    let (status, _, body) = get(router_config(&fake), "/scoped/guarded").await;
    assert_eq!((status, body.as_str()), (StatusCode::OK, "hello replayed"));
    let seen = fake.seen.lock().unwrap();
    let replay = seen
        .iter()
        .find(|s| s.params.contains_key("HTTP_X_OXIDIZE_AUTHORIZE"))
        .expect("a replay");
    assert_eq!(
        replay
            .params
            .get("HTTP_X_OXIDIZE_ROUTE")
            .map(String::as_str),
        Some("scoped_guarded")
    );
    assert_eq!(
        replay
            .params
            .get("HTTP_X_OXIDIZE_IS_GRANTED")
            .map(String::as_str),
        Some(r#"["ROLE_USER"]"#)
    );
}

// Security review LOW 12: the replay carried only cookie/authorization (no
// Host, no X-Forwarded-*), and any 200 {"granted": true} counted as a grant.
#[tokio::test(flavor = "multi_thread")]
async fn the_replay_is_the_clients_request_and_a_grant_needs_the_marker() {
    let old = fake(Mode::Old);
    let (php, _) = fpm(&old, 4, 2000, 10_000);
    let scope = php.open_scope(parts(&["ROLE_USER"])).unwrap();
    let granted = blocking(move || matches!(scope.authorize(), Ok(ScopeAuth::Granted(_)))).await;
    assert!(granted, "a marked grant counts");
    let replay = old
        .seen
        .lock()
        .unwrap()
        .iter()
        .find(|s| s.params.contains_key("HTTP_X_OXIDIZE_AUTHORIZE"))
        .cloned()
        .unwrap();
    assert_eq!(
        replay.params.get("HTTP_HOST").map(String::as_str),
        Some("shop.test"),
        "the client's Host"
    );
    assert_eq!(replay.params["HTTP_COOKIE"], "MOCKSESSID=abc; theme=dark");
    assert!(
        !replay.params.contains_key("CONTENT_TYPE") || replay.params["CONTENT_TYPE"].is_empty(),
        "no body headers on a replay without body"
    );
    assert_eq!(replay.params["HTTP_X_OXIDIZE_AUTHORIZE_NONCE"].len(), 32);

    let forged = fake(Mode::ForgedGrant);
    let (php, _) = fpm(&forged, 4, 2000, 10_000);
    let scope = php.open_scope(parts(&["ROLE_USER"])).unwrap();
    let auth = blocking(move || match scope.authorize().unwrap() {
        ScopeAuth::Granted(user) => Err(format!("granted as {:?}", user.map(|u| u.identifier))),
        ScopeAuth::Answer(reply) => Ok(reply.status),
    })
    .await;
    assert_eq!(
        auth,
        Ok(200),
        "an unmarked 200 is relayed as Symfony's answer, never a grant"
    );
    assert!(
        oxidize_server::services::granted_marker("k", "n", "r")
            != oxidize_server::services::granted_marker("k", "n", "r2")
    );
    // The same as PHP's hash_hmac('sha256', "oxidize-granted\nnonce\nrust_admin", 's3cret') (AuthorizeListener::marker).
    assert_eq!(
        oxidize_server::services::granted_marker("s3cret", "nonce", "rust_admin"),
        "02618222f1496161df3e6bb4f047389b8be333e00c100969b254e188896da6e4"
    );
}

#[test]
fn ipv4_mapped_peers_become_ipv4_and_server_requests_are_local() {
    assert_eq!(
        oxidize_server::fpm::remote(Some("[::ffff:198.51.100.2]:80".parse().unwrap())),
        ("198.51.100.2".into(), 80)
    );
    assert_eq!(
        oxidize_server::fpm::remote(Some("[2001:db8::1]:8".parse().unwrap())),
        ("2001:db8::1".into(), 8)
    );
    assert_eq!(oxidize_server::fpm::remote(None), ("127.0.0.1".into(), 0));
}
