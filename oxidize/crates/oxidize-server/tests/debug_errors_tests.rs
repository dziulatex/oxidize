//! `OXIDIZE_DEBUG_ERRORS=1` puts the transport detail into 5xx bodies. Its own
//! test binary because it sets a process-wide variable.

use axum::body::Body;
use axum::http::{Request as HttpRequest, StatusCode};
use http_body_util::BodyExt;
use oxidize_server::fpm::Fpm;
use oxidize_server::{router, Config};
use tower::ServiceExt;

#[tokio::test]
async fn debug_flag_exposes_the_transport_detail() {
    std::env::set_var("OXIDIZE_DEBUG_ERRORS", "1");
    let config = Config {
        listen: "127.0.0.1:0".parse().unwrap(),
        admin_listen: None,
        shutdown_timeout: oxidize_server::DEFAULT_SHUTDOWN_TIMEOUT,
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
        access_control: oxidize_server::access::AccessControl::None,
        limits: Default::default(),
    };
    let res = router(config)
        .oneshot(
            HttpRequest::builder()
                .uri("/php")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::BAD_GATEWAY);
    let body =
        String::from_utf8(res.into_body().collect().await.unwrap().to_bytes().to_vec()).unwrap();
    assert_ne!(body, "Bad Gateway");
    assert!(
        body.contains("127.0.0.1:1") || body.to_lowercase().contains("connect"),
        "{body}"
    );
}
