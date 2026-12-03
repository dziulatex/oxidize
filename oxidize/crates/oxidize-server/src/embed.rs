//! `PhpTransport` over an embedded PHP engine (oxidize-embed): no php-fpm.
//! The Oxidize module is registered in-process, so Rust handlers reached from
//! PHP (RustController, listeners, Rust services) are the ones linked into
//! this binary. With a thread-safe libphp it is a pool of PHP threads, and
//! native routes get request scopes (see `scope.rs`).

use crate::fpm::{BoxFuture, FpmReply, PhpTransport};
use crate::scope::{ControlContext, ControlResult, PhpScope, ScopeAuth, ScopeParts};
use oxidize::{ServiceBackend, ServiceError};
use oxidize_embed::{EmbedConfig, EmbedError, HttpRequest, PhpControl, PhpWorker, ScopeOpen, ScopeRequest};
use serde_json::Value;
use std::path::Path;
use std::sync::{Arc, Mutex};

#[derive(Clone)]
pub struct EmbedTransport(pub Arc<PhpWorker>);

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
    ) -> BoxFuture<'a, Result<FpmReply, String>> {
        Box::pin(async move {
            let req = HttpRequest::new(method, uri, headers.to_vec(), body);
            match self.0.handle_http(req).await {
                Ok(r) => Ok(FpmReply { status: r.status, headers: r.headers, body: r.body }),
                // A PHP fatal error fails only this request; the engine restarts itself.
                Err(EmbedError::Fatal(msg)) => {
                    eprintln!("oxidize-server: PHP fatal error: {msg}");
                    Ok(FpmReply { status: 500, headers: vec![], body: b"Internal Server Error".to_vec() })
                }
                Err(e) => Err(format!("embedded PHP: {e}")),
            }
        })
    }

    fn describe(&self) -> String {
        match self.0.threads() {
            1 => "embedded PHP (1 PHP thread)".into(),
            n => format!("embedded PHP ({n} PHP threads, request scopes)"),
        }
    }

    fn open_scope(&self, parts: ScopeParts) -> Option<Box<dyn PhpScope>> {
        let request = ScopeRequest {
            http: HttpRequest::new(&parts.method, &parts.uri, parts.headers, parts.body),
            route: Some(parts.route),
            is_granted: parts.is_granted,
        };
        Some(Box::new(EmbedScope { worker: self.0.clone(), state: Mutex::new(State::Pending(Some(request))) }))
    }

    fn control<'a>(&'a self, op: &'a str, _ctx: &'a ControlContext) -> ControlResult<'a> {
        Box::pin(async move {
            let op = PhpControl::parse(op).ok_or_else(|| format!("unknown control operation \"{op}\""))?;
            let worker = self.0.clone();
            // Rolls across the PHP threads; blocking, so off the async workers.
            tokio::task::spawn_blocking(move || worker.control(op))
                .await
                .map_err(|e| format!("control task failed: {e}"))?
                .map_err(|e| e.to_string())
        })
    }
}

enum State {
    /// Not opened yet (the PHP side opens on the first call).
    Pending(Option<ScopeRequest>),
    Open(oxidize_embed::PhpScope),
    Denied(FpmReply),
    Failed(String),
}

/// A lazily opened `oxidize_embed::PhpScope`.
struct EmbedScope {
    worker: Arc<PhpWorker>,
    state: Mutex<State>,
}

impl EmbedScope {
    /// Opens the PHP side if needed and runs `f` on the open scope.
    fn with_open<R>(&self, f: impl FnOnce(&State) -> R) -> R {
        let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
        if let State::Pending(request) = &mut *state {
            let request = request.take().expect("a pending scope has its request");
            *state = match self.worker.open_scope(request) {
                Ok(ScopeOpen::Granted(scope)) => State::Open(scope),
                Ok(ScopeOpen::Denied(r)) => State::Denied(FpmReply { status: r.status, headers: r.headers, body: r.body }),
                Err(e) => State::Failed(e.to_string()),
            };
        }
        f(&state)
    }

    fn scoped<R>(&self, id: &str, method: &str, f: impl FnOnce(&oxidize_embed::PhpScope) -> Result<R, ServiceError>) -> Result<R, ServiceError> {
        let err = |message: String| ServiceError::Call { id: id.into(), method: method.into(), message };
        self.with_open(|state| match state {
            State::Open(scope) => f(scope),
            State::Denied(reply) => Err(err(format!("Symfony refused the request (HTTP {})", reply.status))),
            State::Failed(e) => Err(err(e.clone())),
            State::Pending(_) => Err(err("scope not opened".into())),
        })
    }
}

impl ServiceBackend for EmbedScope {
    fn has(&self, id: &str) -> bool {
        self.scoped(id, "has", |s| Ok(ServiceBackend::has(s, id))).unwrap_or(false)
    }

    fn call(&self, id: &str, method: &str, args: Vec<Value>) -> Result<Value, ServiceError> {
        self.scoped(id, method, |s| ServiceBackend::call(s, id, method, args))
    }

    fn state(&self, op: &str, args: Vec<Value>) -> Result<Option<Value>, ServiceError> {
        self.scoped("php.state", op, |s| ServiceBackend::state(s, op, args))
    }
}

impl PhpScope for EmbedScope {
    fn authorize(&self) -> Result<ScopeAuth, String> {
        self.with_open(|state| match state {
            State::Open(scope) => Ok(ScopeAuth::Granted(scope.user().and_then(|u| serde_json::from_value(u.clone()).ok()))),
            State::Denied(reply) => Ok(ScopeAuth::Answer(reply.clone())),
            State::Failed(e) => Err(e.clone()),
            State::Pending(_) => Err("scope not opened".into()),
        })
    }

    fn finish(self: Box<Self>) -> Vec<String> {
        match self.state.into_inner().unwrap_or_else(|p| p.into_inner()) {
            State::Open(scope) => match scope.finish() {
                Ok(reply) => reply.headers_named("set-cookie").map(str::to_string).collect(),
                Err(e) => {
                    eprintln!("oxidize-server: PHP request scope ended with an error: {e}");
                    Vec::new()
                }
            },
            _ => Vec::new(),
        }
    }
}

/// `document_root` is the app's `public/`; the project dir is its parent.
/// `OXIDIZE_PHP_THREADS` (default: one per CPU with a ZTS libphp, 1 with NTS)
/// and `OXIDIZE_SAPI_NAME` (default `embed`; OPcache needs e.g. `fpm-fcgi`).
pub fn from_env(document_root: &str) -> Result<EmbedTransport, String> {
    let project = Path::new(document_root).parent().ok_or("cannot derive the project dir from OXIDIZE_FRONT_CONTROLLER")?;
    let env = std::env::var("APP_ENV").unwrap_or_else(|_| "prod".into());
    let debug = matches!(std::env::var("APP_DEBUG").as_deref(), Ok("1") | Ok("true"));
    let mut config = EmbedConfig::new(project, env, debug);
    if let Ok(n) = std::env::var("OXIDIZE_PHP_THREADS") {
        config.threads = n.parse().map_err(|_| format!("OXIDIZE_PHP_THREADS: not a number: {n}"))?;
    }
    config.sapi_name = std::env::var("OXIDIZE_SAPI_NAME").ok().filter(|s| !s.is_empty());
    let worker = PhpWorker::start(config).map_err(|e| format!("embedded PHP failed to boot: {e}"))?;
    Ok(EmbedTransport(Arc::new(worker)))
}
