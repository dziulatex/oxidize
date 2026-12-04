//! The accept loop, the admin listener and the graceful shutdown.
//!
//! On SIGTERM or SIGINT (or the future given to [`serve_with_shutdown`]):
//!
//! 1. readiness turns not-ready (`GET /health/ready` answers 503);
//! 2. the public listener is closed: new connections are refused;
//! 3. open connections finish their in-flight requests (idle keep-alive
//!    connections close right away) for at most `OXIDIZE_SHUTDOWN_TIMEOUT_MS`
//!    (default 30000); request scopes end as usual with their requests
//!    (`kernel.response` and `kernel.terminate` run in PHP);
//! 4. past the timeout every open request scope is cut (PHP sees the end of
//!    its input and ends the Symfony request, `kernel.terminate` included; the
//!    handler's later PHP calls fail) and the server waits up to 5 s more for
//!    the handlers to return;
//! 5. the PHP side stops (the embedded engine finishes its queued jobs and
//!    shuts down; php-fpm runs on), then the admin listener.

use crate::{admin, logging, router_with, Config};
use std::future::Future;
use std::sync::atomic::Ordering;
use std::time::Duration;
use tokio::net::TcpListener;

/// Binds `OXIDIZE_LISTEN` (and `OXIDIZE_ADMIN_LISTEN`), installs the log
/// subscriber (`logging.rs`) and serves until SIGTERM/SIGINT (graceful
/// shutdown, see the module docs).
pub async fn serve(config: Config) -> std::io::Result<()> {
    logging::init().map_err(std::io::Error::other)?;
    let listener = TcpListener::bind(config.listen).await?;
    serve_on(listener, config).await
}

/// [`serve`] on a listener that is already bound (the admin listener is
/// bound from `config.admin_listen`); stops on SIGTERM/SIGINT.
pub async fn serve_on(listener: TcpListener, config: Config) -> std::io::Result<()> {
    let admin = match config.admin_listen {
        Some(addr) => Some(TcpListener::bind(addr).await?),
        None => None,
    };
    serve_with_shutdown(listener, admin, config, shutdown_signal()).await
}

/// Resolves on SIGTERM or SIGINT.
pub async fn shutdown_signal() {
    let term = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut s) => {
                s.recv().await;
            }
            Err(_) => std::future::pending::<()>().await,
        }
    };
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {}
        _ = term => {}
    }
}

/// Serves `listener` (and the admin routes on `admin`) until `signal`
/// resolves, then shuts down gracefully (see the module docs). Fails at
/// startup when the bundle speaks another protocol version.
pub async fn serve_with_shutdown(
    listener: TcpListener,
    admin: Option<TcpListener>,
    config: Config,
    signal: impl Future<Output = ()>,
) -> std::io::Result<()> {
    let access = match config.access_control {
        crate::access::AccessControl::Auto => "access_control rules from the bundle",
        crate::access::AccessControl::All => "every native request authorized by Symfony",
        crate::access::AccessControl::None => {
            "access_control ignored for native routes (OXIDIZE_ACCESS_CONTROL=none)"
        }
    };
    let addr = listener.local_addr()?;
    tracing::info!(
        protocol = crate::protocol::PROTOCOL_VERSION,
        "oxidize-server on http://{addr} ({} native routes, {access}, fallback {})",
        crate::native_routes(&config).len(),
        config.php.describe()
    );
    if config.admin_secret.is_some() {
        if config.admin_public {
            tracing::warn!("OXIDIZE_ADMIN_PUBLIC=1: the PHP control endpoint is also served on the public port (deprecated: behind a proxy anyone can trigger its lockout); use POST /admin/php/{{op}} on OXIDIZE_ADMIN_LISTEN");
        } else if admin.is_none() {
            tracing::warn!("OXIDIZE_ADMIN_SECRET is set but OXIDIZE_ADMIN_LISTEN is not: the PHP control endpoint (POST /admin/php/{{op}}) is served only on the admin listener");
        }
    }
    let header_timeout = config.limits.header_timeout;
    let http2 = config.limits.http2;
    // Security review 2 LOW 5: no cap on open connections; a connection
    // beyond it is closed right after accept.
    let connections =
        std::sync::Arc::new(tokio::sync::Semaphore::new(config.limits.max_connections));
    let max_connections = config.limits.max_connections;
    let mut refused_connections: u64 = 0;
    let shutdown_timeout = config.shutdown_timeout;
    let state = crate::new_state(config);
    // The startup handshake: the access map is the first request to the bundle.
    let startup = Some(crate::access::STARTUP_ACCESS_MAP_TIMEOUT);
    if let admin::AccessCheck::Failed(e) = admin::access_check_within(&state, startup).await {
        if crate::protocol::is_mismatch(&e) {
            return Err(std::io::Error::other(e));
        }
    }
    let (stop_admin, admin_stopped) = tokio::sync::watch::channel(false);
    let admin_task = match admin {
        Some(admin) => {
            tracing::info!(
                "admin listener on http://{} (/health/live, /health/ready, /metrics)",
                admin.local_addr()?
            );
            let app = admin::router(state.clone());
            let mut stopped = admin_stopped.clone();
            Some(tokio::spawn(async move {
                let stop = async move {
                    let _ = stopped.wait_for(|s| *s).await;
                };
                // The peer address: the control endpoint's lockout is per address.
                let app = app.into_make_service_with_connect_info::<std::net::SocketAddr>();
                if let Err(e) = axum::serve(admin, app).with_graceful_shutdown(stop).await {
                    tracing::error!("admin listener failed: {e}");
                }
            }))
        }
        None => None,
    };
    let app = router_with(state.clone());
    let graceful = hyper_util::server::graceful::GracefulShutdown::new();
    tokio::pin!(signal);
    loop {
        let accepted = tokio::select! {
            biased;
            _ = &mut signal => break,
            accepted = listener.accept() => accepted,
        };
        let (stream, peer) = match accepted {
            Ok(accepted) => accepted,
            // Out of file descriptors and the like: back off, keep serving.
            Err(e) => {
                tracing::warn!("accept failed: {e}");
                tokio::time::sleep(Duration::from_millis(50)).await;
                continue;
            }
        };
        let Ok(slot) = connections.clone().try_acquire_owned() else {
            crate::metrics::METRICS.too_many_connections.inc();
            if refused_connections.is_multiple_of(100) {
                tracing::warn!(
                    "{max_connections} connections open (OXIDIZE_MAX_CONNECTIONS): closing a new one from {peer} ({} so far)",
                    refused_connections + 1
                );
            }
            refused_connections += 1;
            drop(stream);
            continue;
        };
        let _ = stream.set_nodelay(true);
        // The client's address reaches PHP as REMOTE_ADDR / REMOTE_PORT.
        let service = hyper_util::service::TowerToHyperService::new(
            app.clone()
                .layer(axum::Extension(axum::extract::ConnectInfo(peer))),
        );
        let mut builder =
            hyper_util::server::conn::auto::Builder::new(hyper_util::rt::TokioExecutor::new());
        // A client must send its request head within the limit (slow loris);
        // an idle keep-alive connection is closed after it too.
        builder
            .http1()
            .timer(hyper_util::rt::TokioTimer::new())
            .header_read_timeout(header_timeout);
        let io = hyper_util::rt::TokioIo::new(stream);
        if http2 {
            // HTTP/2 has no head timeout: pings find dead peers, streams are capped.
            builder
                .http2()
                .timer(hyper_util::rt::TokioTimer::new())
                .keep_alive_interval(Some(Duration::from_secs(20)))
                .keep_alive_timeout(Duration::from_secs(10))
                .max_concurrent_streams(Some(256));
            let conn = graceful.watch(
                builder
                    .serve_connection_with_upgrades(io, service)
                    .into_owned(),
            );
            tokio::spawn(async move {
                let _ = conn.await;
                drop(slot);
            });
        } else {
            // HTTP/1.1 only (`http1_only` is ignored with upgrades, which no
            // route uses: responses are buffered).
            let conn = graceful.watch(
                builder
                    .http1_only()
                    .serve_connection(io, service)
                    .into_owned(),
            );
            tokio::spawn(async move {
                let _ = conn.await;
                drop(slot);
            });
        }
    }
    // 1. not ready, 2. no new connections.
    state.draining.store(true, Ordering::SeqCst);
    drop(listener);
    tracing::info!(
        "shutting down: new connections refused, {} open connection(s) get up to {} ms to finish (OXIDIZE_SHUTDOWN_TIMEOUT_MS)",
        graceful.count(),
        shutdown_timeout.as_millis()
    );
    // 3. in-flight requests finish.
    if tokio::time::timeout(shutdown_timeout, graceful.shutdown())
        .await
        .is_err()
    {
        // 4. out of time: end the open request scopes, let the handlers return.
        tracing::warn!(
            "shutdown timeout: {} request(s) still running; cutting the open request scopes",
            state.in_flight.load(Ordering::SeqCst)
        );
        state.config.php.cut_scopes();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while state.in_flight.load(Ordering::SeqCst) > 0 && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
    // 5. the PHP side, then the admin listener.
    state.config.php.shutdown().await;
    let _ = stop_admin.send(true);
    if let Some(task) = admin_task {
        let _ = task.await;
    }
    tracing::info!("oxidize-server stopped");
    Ok(())
}
