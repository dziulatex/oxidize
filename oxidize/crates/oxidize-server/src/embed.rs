//! `PhpTransport` over an embedded PHP engine (oxidize-embed): no php-fpm.
//! The Oxidize module is registered in-process, so Rust handlers reached from
//! PHP (RustController, listeners, Rust services) are the ones linked into
//! this binary. With a thread-safe libphp it is a pool of PHP threads, and
//! native routes get request scopes (see `scope.rs`). A scope waits at most
//! the open timeout (`OXIDIZE_SCOPE_OPEN_TIMEOUT_MS`) for a free PHP thread
//! (then 503), is ended after `OXIDIZE_SCOPE_MAX_MS`, and at most
//! `OXIDIZE_PHP_QUEUE` jobs wait for a thread (more get 503): the limits of
//! php-fpm scopes.

use crate::fpm::{BoxFuture, FpmReply, PhpTransport};
use crate::scope::{
    ControlContext, ControlResult, PhpScope, ScopeAuth, ScopeParts, ENDED_BY_HANDLER,
};
use oxidize::{ServiceBackend, ServiceError};
use oxidize_embed::{
    EmbedConfig, EmbedError, HttpRequest, PhpControl, PhpWorker, ScopeOpen, ScopeRequest,
};
use serde_json::Value;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Clone)]
pub struct EmbedTransport {
    pub worker: Arc<PhpWorker>,
    /// How long a scope waits for a PHP thread to open it
    /// (`OXIDIZE_SCOPE_OPEN_TIMEOUT_MS`, default 5000); then the request is
    /// answered 503 (there is no per-call fallback on this transport).
    pub open_timeout: Duration,
    /// How long an open scope may hold its PHP thread (`OXIDIZE_SCOPE_MAX_MS`,
    /// default 30000); then it is ended and later PHP calls fail.
    pub max_duration: Duration,
    /// Set when the graceful shutdown runs out of time: every open scope ends.
    cut: Arc<tokio::sync::watch::Sender<bool>>,
}

impl EmbedTransport {
    pub fn new(worker: Arc<PhpWorker>) -> Self {
        Self {
            worker,
            open_timeout: Duration::from_millis(5000),
            max_duration: Duration::from_millis(30_000),
            cut: Arc::new(tokio::sync::watch::Sender::new(false)),
        }
    }

    /// The startup handshake: the bundle's `Oxidize\Bundle\Protocol::VERSION`
    /// must be this server's (the glue is compiled into the server, the bundle
    /// is deployed with the app). Blocking; run at startup by [`from_env`].
    pub fn check_protocol(&self) -> Result<(), String> {
        let code = "return class_exists(\\Oxidize\\Bundle\\Protocol::class) ? \\Oxidize\\Bundle\\Protocol::VERSION : null;";
        let given = self
            .worker
            .eval_blocking(code)
            .map_err(|e| format!("embedded PHP: cannot read the bundle's protocol version: {e}"))?;
        crate::protocol::check(
            crate::protocol::of_json(&given).as_deref(),
            true,
            "embedded engine",
        )
        .map_err(|m| m.report())
    }
}

impl std::fmt::Debug for EmbedTransport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("EmbedTransport")
    }
}

impl PhpTransport for EmbedTransport {
    fn send<'a>(
        &'a self,
        method: &'a str,
        uri: &'a str,
        headers: &'a [(String, String)],
        body: Vec<u8>,
        peer: Option<std::net::SocketAddr>,
    ) -> BoxFuture<'a, Result<FpmReply, String>> {
        Box::pin(async move {
            let req = with_peer(HttpRequest::new(method, uri, headers.to_vec(), body), peer);
            match self.worker.handle_http(req).await {
                Ok(r) => Ok(FpmReply {
                    status: r.status,
                    headers: r.headers,
                    body: r.body,
                }),
                // A PHP fatal error fails only this request; the engine restarts itself.
                Err(EmbedError::Fatal(msg)) => {
                    tracing::error!("PHP fatal error: {msg}");
                    Ok(FpmReply {
                        status: 500,
                        headers: vec![],
                        body: b"Internal Server Error".to_vec(),
                    })
                }
                // The job queue is full (OXIDIZE_PHP_QUEUE): shed the load.
                Err(EmbedError::Busy) => Ok(FpmReply {
                    status: 503,
                    headers: vec![
                        ("Retry-After".into(), "1".into()),
                        ("Content-Type".into(), "text/plain; charset=utf-8".into()),
                    ],
                    body: b"Service Unavailable: too many requests wait for PHP, retry later"
                        .to_vec(),
                }),
                Err(e) => Err(format!("embedded PHP: {e}")),
            }
        })
    }

    fn describe(&self) -> String {
        match self.worker.threads() {
            1 => "embedded PHP (1 PHP thread)".into(),
            n => format!("embedded PHP ({n} PHP threads, request scopes)"),
        }
    }

    fn open_scope(&self, parts: ScopeParts) -> Option<Box<dyn PhpScope>> {
        let request = ScopeRequest {
            http: with_peer(
                HttpRequest::new(&parts.method, &parts.uri, parts.headers, parts.body),
                parts.peer,
            ),
            route: Some(parts.route),
            is_granted: parts.is_granted,
            max_duration: Some(self.max_duration),
            params: parts.params,
        };
        Some(Box::new(EmbedScope {
            worker: self.worker.clone(),
            open_timeout: self.open_timeout,
            max_duration: self.max_duration,
            runtime: tokio::runtime::Handle::try_current().ok(),
            watchdog: Mutex::new(None),
            cut: self.cut.subscribe(),
            state: Mutex::new(State::Pending(Some(request))),
        }))
    }

    fn reachable(&self) -> BoxFuture<'_, Result<(), String>> {
        Box::pin(async move {
            if self.worker.alive() {
                Ok(())
            } else {
                Err("the embedded PHP engine has stopped".into())
            }
        })
    }

    fn stats(&self) -> crate::metrics::TransportStats {
        crate::metrics::TransportStats {
            embed: Some(crate::metrics::EmbedStats {
                threads: self.worker.threads(),
                busy: self.worker.busy(),
                queued: self.worker.queued(),
                restarts: self.worker.restarts(),
            }),
            ..Default::default()
        }
    }

    fn cut_scopes(&self) {
        self.cut.send_replace(true);
    }

    /// Stops the engine: queued jobs finish, the PHP threads end, the engine
    /// shuts down (waits at most 10 s).
    fn shutdown(&self) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            let worker = self.worker.clone();
            let stop = tokio::task::spawn_blocking(move || worker.shutdown());
            if tokio::time::timeout(Duration::from_secs(10), stop)
                .await
                .is_err()
            {
                tracing::warn!("the embedded PHP engine did not stop within 10 s");
            }
        })
    }

    /// In-process: the bundle's `oxidize.access_map` service, no secret needed.
    fn access_map<'a>(&'a self, _secret: Option<&'a str>) -> BoxFuture<'a, Result<Value, String>> {
        Box::pin(async move {
            let envelope = self.worker.access_map().await.map_err(|e| e.to_string())?;
            match envelope["ok"].as_bool() {
                Some(true) => Ok(envelope["value"].clone()),
                _ => Err(envelope["error"]
                    .as_str()
                    .unwrap_or("no access map")
                    .to_string()),
            }
        })
    }

    fn control<'a>(&'a self, op: &'a str, _ctx: &'a ControlContext) -> ControlResult<'a> {
        Box::pin(async move {
            let op = PhpControl::parse(op)
                .ok_or_else(|| format!("unknown control operation \"{op}\""))?;
            let worker = self.worker.clone();
            // Rolls across the PHP threads; blocking, so off the async workers.
            tokio::task::spawn_blocking(move || worker.control(op))
                .await
                .map_err(|e| format!("control task failed: {e}"))?
                .map_err(|e| e.to_string())
        })
    }
}

/// The client's address as `REMOTE_ADDR` / `REMOTE_PORT` of the PHP request.
fn with_peer(mut request: HttpRequest, peer: Option<std::net::SocketAddr>) -> HttpRequest {
    (request.remote_addr, request.remote_port) = crate::fpm::remote(peer);
    request
}

enum State {
    /// Not opened yet (the PHP side opens on the first call).
    Pending(Option<ScopeRequest>),
    Open(oxidize_embed::PhpScope),
    Denied(FpmReply),
    Failed(String),
    /// Ended by the handler (`ctx.end_php_scope()`); the `Set-Cookie` headers.
    Closed(Vec<(String, String)>),
}

/// A lazily opened `oxidize_embed::PhpScope`.
struct EmbedScope {
    worker: Arc<PhpWorker>,
    open_timeout: Duration,
    max_duration: Duration,
    runtime: Option<tokio::runtime::Handle>,
    /// Ends the scope at its time limit even while the handler does no PHP call.
    watchdog: Mutex<Option<tokio::task::JoinHandle<()>>>,
    /// The transport's shutdown cut (see `EmbedTransport::cut_scopes`).
    cut: tokio::sync::watch::Receiver<bool>,
    state: Mutex<State>,
}

impl Drop for EmbedScope {
    fn drop(&mut self) {
        if let Some(w) = self
            .watchdog
            .get_mut()
            .unwrap_or_else(|p| p.into_inner())
            .take()
        {
            w.abort();
        }
    }
}

impl EmbedScope {
    /// Opens the PHP side if needed (waiting at most the open timeout for a
    /// PHP thread) and runs `f` on the state.
    fn with_open<R>(&self, f: impl FnOnce(&State) -> R) -> R {
        let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
        if let State::Pending(request) = &mut *state {
            let request = request.take().expect("a pending scope has its request");
            let started = std::time::Instant::now();
            *state = match self
                .worker
                .open_scope_within(request, Some(self.open_timeout))
            {
                Ok(ScopeOpen::Granted(scope)) => {
                    let m = &crate::metrics::METRICS;
                    m.scope_opens_embed.inc();
                    m.scope_open_wait_embed.observe_duration(started.elapsed());
                    if let Some(runtime) = &self.runtime {
                        let (expiry, limit) = (scope.expiry(), self.max_duration);
                        let mut cut = self.cut.clone();
                        let task = runtime.spawn(async move {
                            tokio::select! {
                                _ = tokio::time::sleep(limit) => {
                                    crate::metrics::METRICS.scope_time_limit.inc();
                                }
                                Ok(_) = cut.wait_for(|cut| *cut) => {
                                    crate::metrics::METRICS.scope_shutdown_cuts.inc();
                                }
                            }
                            expiry.expire();
                        });
                        *self.watchdog.lock().unwrap_or_else(|p| p.into_inner()) = Some(task);
                    }
                    State::Open(scope)
                }
                Ok(ScopeOpen::Denied(r)) => State::Denied(FpmReply {
                    status: r.status,
                    headers: r.headers,
                    body: r.body,
                }),
                Err(e) => State::Failed(e.to_string()),
            };
        }
        f(&state)
    }

    fn scoped<R>(
        &self,
        id: &str,
        method: &str,
        f: impl FnOnce(&oxidize_embed::PhpScope) -> Result<R, ServiceError>,
    ) -> Result<R, ServiceError> {
        let err = |message: String| ServiceError::Call {
            id: id.into(),
            method: method.into(),
            message,
        };
        self.with_open(|state| match state {
            State::Open(scope) => f(scope),
            State::Denied(reply) => Err(err(format!(
                "Symfony refused the request (HTTP {})",
                reply.status
            ))),
            State::Failed(e) => Err(err(e.clone())),
            State::Closed(_) => Err(err(ENDED_BY_HANDLER.into())),
            State::Pending(_) => Err(err("scope not opened".into())),
        })
    }
}

impl ServiceBackend for EmbedScope {
    fn has(&self, id: &str) -> bool {
        self.scoped(id, "has", |s| Ok(ServiceBackend::has(s, id)))
            .unwrap_or(false)
    }

    fn call(&self, id: &str, method: &str, args: Vec<Value>) -> Result<Value, ServiceError> {
        self.scoped(id, method, |s| ServiceBackend::call(s, id, method, args))
    }

    fn state(&self, op: &str, args: Vec<Value>) -> Result<Option<Value>, ServiceError> {
        self.scoped("php.state", op, |s| ServiceBackend::state(s, op, args))
    }

    fn unavailable(&self) -> Option<String> {
        match &*self.state.lock().unwrap_or_else(|p| p.into_inner()) {
            State::Closed(_) => Some(ENDED_BY_HANDLER.to_string()),
            State::Open(scope) if scope.expired() => {
                Some(EmbedError::TimeLimit(self.max_duration).to_string())
            }
            _ => None,
        }
    }

    /// `ctx.end_php_scope()`: finishes the Symfony request now and returns the
    /// PHP thread to the pool.
    fn end_scope(&self) -> Result<bool, ServiceError> {
        let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
        match std::mem::replace(&mut *state, State::Closed(Vec::new())) {
            State::Pending(_) => Ok(true),
            State::Open(scope) => match scope.finish() {
                Ok(reply) => {
                    *state = State::Closed(crate::scope::relayed_headers(reply.headers));
                    Ok(true)
                }
                Err(e) => {
                    *state = State::Failed(e.to_string());
                    Err(ServiceError::Call {
                        id: "php.scope".into(),
                        method: "end".into(),
                        message: e.to_string(),
                    })
                }
            },
            other => {
                *state = other;
                Ok(false)
            }
        }
    }
}

impl PhpScope for EmbedScope {
    fn authorize(&self) -> Result<ScopeAuth, String> {
        self.with_open(auth_of)
    }

    fn require(&self) -> Result<ScopeAuth, String> {
        self.with_open(auth_of)
    }

    fn answer(&self) -> Option<FpmReply> {
        match &*self.state.lock().unwrap_or_else(|p| p.into_inner()) {
            State::Denied(reply) => Some(reply.clone()),
            _ => None,
        }
    }

    fn finish(self: Box<Self>) -> Vec<(String, String)> {
        let state = std::mem::replace(
            &mut *self.state.lock().unwrap_or_else(|p| p.into_inner()),
            State::Closed(Vec::new()),
        );
        match state {
            State::Closed(cookies) => cookies,
            State::Open(scope) => match scope.finish() {
                Ok(reply) => crate::scope::relayed_headers(reply.headers),
                Err(e) => {
                    tracing::warn!("PHP request scope ended with an error: {e}");
                    Vec::new()
                }
            },
            _ => Vec::new(),
        }
    }
}

fn auth_of(state: &State) -> Result<ScopeAuth, String> {
    match state {
        State::Open(scope) => Ok(ScopeAuth::Granted(
            scope
                .user()
                .and_then(|u| serde_json::from_value(u.clone()).ok()),
        )),
        State::Denied(reply) => Ok(ScopeAuth::Answer(reply.clone())),
        State::Failed(e) => Err(e.clone()),
        State::Closed(_) => Err(ENDED_BY_HANDLER.into()),
        State::Pending(_) => Err("scope not opened".into()),
    }
}

/// `document_root` is the app's `public/`; the project dir is its parent.
/// `OXIDIZE_PHP_THREADS` (default: one per CPU with a ZTS libphp, 1 with NTS)
/// and `OXIDIZE_SAPI_NAME` (default `embed`; OPcache needs e.g. `fpm-fcgi`);
/// `OXIDIZE_SCOPE_OPEN_TIMEOUT_MS`, `OXIDIZE_SCOPE_MAX_MS` and
/// `OXIDIZE_PHP_QUEUE` (default 1024) bound the scopes and the job queue.
pub fn from_env(document_root: &str) -> Result<EmbedTransport, String> {
    let project = Path::new(document_root)
        .parent()
        .ok_or("cannot derive the project dir from OXIDIZE_FRONT_CONTROLLER")?;
    let env = std::env::var("APP_ENV").unwrap_or_else(|_| "prod".into());
    let debug = matches!(std::env::var("APP_DEBUG").as_deref(), Ok("1") | Ok("true"));
    let mut config = EmbedConfig::new(project, env, debug);
    if let Ok(n) = std::env::var("OXIDIZE_PHP_THREADS") {
        config.threads = n
            .parse()
            .map_err(|_| format!("OXIDIZE_PHP_THREADS: not a number: {n}"))?;
    }
    config.sapi_name = std::env::var("OXIDIZE_SAPI_NAME")
        .ok()
        .filter(|s| !s.is_empty());
    if let Some(n) = number("OXIDIZE_PHP_QUEUE")? {
        config.queue = n as usize;
    }
    let worker =
        PhpWorker::start(config).map_err(|e| format!("embedded PHP failed to boot: {e}"))?;
    let mut transport = EmbedTransport::new(Arc::new(worker));
    // Fails the startup when the bundle speaks another protocol version.
    transport.check_protocol()?;
    if let Some(ms) = number("OXIDIZE_SCOPE_OPEN_TIMEOUT_MS")? {
        transport.open_timeout = Duration::from_millis(ms);
    }
    if let Some(ms) = number("OXIDIZE_SCOPE_MAX_MS")? {
        transport.max_duration = Duration::from_millis(ms);
    }
    Ok(transport)
}

fn number(key: &str) -> Result<Option<u64>, String> {
    match std::env::var(key).as_deref().map(str::trim) {
        Ok(v) if !v.is_empty() => v
            .parse()
            .map(Some)
            .map_err(|_| format!("{key}: not a number: {v}")),
        _ => Ok(None),
    }
}
