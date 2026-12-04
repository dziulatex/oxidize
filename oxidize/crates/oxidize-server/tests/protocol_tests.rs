//! The version handshake with the bundle (`protocol.rs`), against the fake
//! php-fpm: a bundle of another protocol version (or one from before the
//! handshake) is never served silently: 502 per request, a startup error.

mod fake_fpm;

use axum::http::StatusCode;
use fake_fpm::*;
use oxidize::prelude::*;
use oxidize_server::access::AccessControl;
use oxidize_server::protocol::PROTOCOL_VERSION;
use oxidize_server::Config;
use serde_json::Value;
use std::sync::Arc;

#[route("/proto/count")]
fn proto_count(ctx: &Ctx) -> Result<String, HttpError> {
    Ok(ctx
        .service("Counter")?
        .call::<_, Value>("inc", ())?
        .to_string())
}

#[route("/proto/guarded")]
#[is_granted("ROLE_USER")]
fn proto_guarded() -> &'static str {
    "granted"
}

/// The fake php-fpm without request scopes: per-call requests and replays.
fn per_call(fake: &Fake) -> Config {
    let (fpm, _) = fpm(fake, 4, 2000, 10_000);
    Config {
        php: Arc::new(oxidize_server::Fpm {
            scopes: None,
            ..fpm
        }),
        ..router_config(fake)
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn matching_versions_are_served() {
    let fake = fake(Mode::Scope);
    let (status, _, body) = get(router_config(&fake), "/proto/count").await;
    assert_eq!((status, body.as_str()), (StatusCode::OK, "1"));
    let (status, _, body) = get(per_call(&fake), "/proto/count").await;
    assert_eq!((status, body.as_str()), (StatusCode::OK, "\"per-call\""));
    let seen = fake.seen.lock().unwrap();
    assert!(
        seen.iter().skip(1).all(|s| s.params.get("HTTP_X_OXIDIZE_PROTOCOL")
            == Some(&PROTOCOL_VERSION.to_string())),
        "every per-call request names the server's version"
    );
}

// Before: a bundle of another version (or none) was served with whatever it
// answered; now the scope, the service endpoint and the replay refuse it.
#[tokio::test(flavor = "multi_thread")]
async fn a_scope_from_another_protocol_version_is_a_502() {
    let mismatches = oxidize_server::protocol::mismatches();
    let fake = fake(Mode::OtherProtocol);
    let (status, cookies, body) = get(router_config(&fake), "/proto/count").await;
    assert_eq!(status, StatusCode::BAD_GATEWAY, "{body}");
    assert!(cookies.is_empty());
    assert!(oxidize_server::protocol::mismatches() > mismatches);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_scope_opened_without_a_version_is_a_502() {
    let fake = fake(Mode::Unversioned);
    let (status, _, body) = get(router_config(&fake), "/proto/count").await;
    assert_eq!(status, StatusCode::BAD_GATEWAY, "{body}");
    assert_eq!(body, "Bad Gateway", "the detail stays in the log");
    assert!(
        eof_seen(&fake, 0),
        "the scope request is ended: PHP sees the end of its input"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn per_call_service_replies_without_or_with_another_version_are_a_502() {
    for mode in [Mode::Unversioned, Mode::OtherProtocol] {
        let fake = fake(mode);
        let (status, cookies, _) = get(per_call(&fake), "/proto/count").await;
        assert_eq!(status, StatusCode::BAD_GATEWAY);
        assert!(cookies.is_empty(), "never the handler's output");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_replay_granted_by_another_version_is_a_502() {
    for mode in [Mode::Unversioned, Mode::OtherProtocol] {
        let fake = fake(mode);
        let (status, _, body) = get(per_call(&fake), "/proto/guarded").await;
        assert_eq!(status, StatusCode::BAD_GATEWAY, "{body}");
    }
    let fake = fake(Mode::Scope);
    let (status, _, body) = get(per_call(&fake), "/proto/guarded").await;
    assert_eq!((status, body.as_str()), (StatusCode::OK, "granted"));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_server_refuses_to_start_against_another_protocol_version() {
    for mode in [Mode::OtherProtocol, Mode::Unversioned] {
        let fake = fake_with_rules(mode, Some(serde_json::json!([])));
        let config = Config {
            access_control: AccessControl::Auto,
            ..router_config(&fake)
        };
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let err = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            oxidize_server::serve_with_shutdown(listener, None, config, std::future::pending()),
        )
        .await
        .expect("the startup fails right away")
        .unwrap_err()
        .to_string();
        assert!(err.contains("Oxidize protocol mismatch"), "{err}");
        assert!(
            err.contains(&format!(
                "oxidize-server speaks protocol {PROTOCOL_VERSION}"
            )),
            "{err}"
        );
        assert!(
            err.contains("deploy the bundle and the server together"),
            "{err}"
        );
        if mode == Mode::OtherProtocol {
            assert!(err.contains("the Symfony bundle protocol 99"), "{err}");
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unreachable_bundle_does_not_stop_the_startup() {
    // php-fpm down at startup is not a mismatch: the server starts (not ready).
    let config = Config {
        access_control: AccessControl::Auto,
        php: Arc::new(oxidize_server::Fpm {
            addr: "127.0.0.1:1".parse().unwrap(),
            front_controller: "/app/public/index.php".into(),
            document_root: "/app/public".into(),
            scopes: None,
        }),
        ..router_config(&fake(Mode::Scope))
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let server = tokio::spawn(oxidize_server::serve_with_shutdown(
        listener,
        None,
        config,
        async move {
            let _ = stopped.await;
        },
    ));
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert!(!server.is_finished(), "still serving");
    stop.send(()).unwrap();
    server.await.unwrap().unwrap();
}
