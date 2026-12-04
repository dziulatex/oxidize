//! Request scopes over php-fpm: one FastCGI request held open for a whole
//! native Rust request, used as a duplex channel.
//!
//! The scope request goes to the Symfony front controller as
//! `PUT /_oxidize/scope` with the client's headers, the service secret in
//! `x-oxidize-scope` and a body that never ends on its own:
//!
//! - Rust -> PHP (FastCGI STDIN): frames of 8 hex digits (length) + payload.
//!   First the meta frame (`method`, `uri`, `content_type`, `route`,
//!   `is_granted`, `nonce`), then the original body, then one JSON operation
//!   per frame (`has`, `call`, `state`, `end`, each with a sequence number
//!   `seq`). PHP reads `php://input` unbuffered, so a frame is available as
//!   soon as it is written. The method is PUT because php-fpm reads (and
//!   size-checks) a POST body before the script starts.
//! - PHP -> Rust (FastCGI STDOUT, flushed per frame, `Content-Type:
//!   application/x-oxidize-scope`): lines starting with 0x1E holding JSON,
//!   each with the scope's random nonce in `n`: `opened` (with the user; it
//!   must be the first line of the body), `reply` (an envelope, with the
//!   `seq` it answers), `finished` (the final status and headers,
//!   `Set-Cookie` included). Other output is stray (a warning, an `echo`) and
//!   is skipped; a frame line without the nonce or a reply out of sequence
//!   ends the scope. A response without the scope Content-Type is never
//!   parsed for frames, so request data reflected into an error page or a
//!   refusal cannot open a scope.
//!
//! The bundle's `FpmScopeListener` rebuilds the real request (method, path,
//! body) before the router and the firewall run, so the firewall,
//! `access_control` and the session work for the real path, checks the
//! route's `#[is_granted]` attributes once, then serves the operations on the
//! same container, request, session and Doctrine connection. A request
//! Symfony refuses (401, 403, redirect) carries `x-oxidize-scope: answer` and
//! is relayed as is. Anything else (an older bundle, a busy pool, a timeout)
//! makes the scope fall back to the per-call path (`services.rs`).
//!
//! Bounds: at most `max_scopes` scopes hold php-fpm workers at once; opening
//! waits at most `open_timeout` (for a slot, a worker and the firewall); an
//! open scope is cut after `max_duration` (the socket is shut down, PHP ends
//! the request, later calls fail).
//!
//! A `scope = "required"` route opens the scope with [`PhpScope::require`]
//! before its handler runs and never falls back: when no scope can be opened
//! the server answers 503 (counted in [`FpmScopes::refused`]). The handler can
//! end the scope early (`ctx.end_php_scope()`): the `end` operation finishes
//! the Symfony request and frees the worker; later calls fail.

use crate::fpm::{parse_cgi, Fpm, FpmReply, PhpTransport};
use crate::scope::{PhpScope, ScopeAuth, ScopeParts, ENDED_BY_HANDLER};
use crate::services::{self, EndpointServices, KnownServices, Replay};
use oxidize::{ServiceBackend, ServiceError};
use serde_json::{json, Value};
use std::io::Write;
use std::net::{Shutdown, TcpStream};
use std::sync::atomic::{AtomicU64, AtomicU8, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use crate::fpm_conn::Conn;
pub use crate::fpm_wire::{
    is_scope_stream, name_values, parse_frame, push_stdout, record, scope_params, scope_start,
    stdin_frame, take_frame, ScopeStart,
};
use crate::fpm_wire::{read_record, Read1, BEGIN_REQUEST, PARAMS};
pub use crate::fpm_wire::{
    DECLARED_LENGTH, FRAME_MARK, MAX_FRAME_LINE, SCOPE_CONTENT_TYPE, SCOPE_HEADER, SCOPE_PATH,
};

/// Settings and shared state of php-fpm request scopes.
#[derive(Debug)]
pub struct FpmScopes {
    pub secret: String,
    pub max_scopes: usize,
    pub open_timeout: Duration,
    pub max_duration: Duration,
    used: Mutex<usize>,
    freed: Condvar,
    known: Arc<KnownServices>,
    fallbacks: AtomicU64,
    refused: AtomicU64,
    /// Set by [`FpmScopes::cut_all`] (the graceful shutdown ran out of time):
    /// every open scope's watchdog cuts its connection.
    cut: tokio::sync::watch::Sender<bool>,
}

/// Why a scope's connection was cut ([`Conn`]'s error messages).
pub(crate) const CUT_NONE: u8 = 0;
pub(crate) const CUT_TIME_LIMIT: u8 = 1;
pub(crate) const CUT_SHUTDOWN: u8 = 2;

/// The message of every PHP call of a scope cut by the graceful shutdown.
pub const CUT_BY_SHUTDOWN: &str = "the request scope was ended because the server is shutting down (OXIDIZE_SHUTDOWN_TIMEOUT_MS ran out)";

impl FpmScopes {
    pub fn new(
        secret: String,
        max_scopes: usize,
        open_timeout: Duration,
        max_duration: Duration,
    ) -> Self {
        Self {
            secret,
            max_scopes,
            open_timeout,
            max_duration,
            used: Mutex::new(0),
            freed: Condvar::new(),
            known: Arc::default(),
            fallbacks: AtomicU64::new(0),
            refused: AtomicU64::new(0),
            cut: tokio::sync::watch::Sender::new(false),
        }
    }

    /// Cuts every open scope (and every scope opened from now on): PHP sees
    /// the end of its input and ends the Symfony request, `kernel.terminate`
    /// included; later PHP calls of the handler fail with [`CUT_BY_SHUTDOWN`].
    pub fn cut_all(&self) {
        self.cut.send_replace(true);
    }

    /// `OXIDIZE_FPM_SCOPES` (concurrent scopes, default 16, 0 = off),
    /// `OXIDIZE_SCOPE_OPEN_TIMEOUT_MS` (default 5000), `OXIDIZE_SCOPE_MAX_MS`
    /// (default 30000). `None` when scopes are off.
    pub fn from_env(secret: String) -> Result<Option<Self>, String> {
        let num = |key: &str, default: u64| -> Result<u64, String> {
            match std::env::var(key) {
                Ok(v) if !v.is_empty() => {
                    v.parse().map_err(|_| format!("{key}: not a number: {v}"))
                }
                _ => Ok(default),
            }
        };
        let max = num("OXIDIZE_FPM_SCOPES", 16)? as usize;
        if max == 0 {
            return Ok(None);
        }
        let open = Duration::from_millis(num("OXIDIZE_SCOPE_OPEN_TIMEOUT_MS", 5000)?);
        let limit = Duration::from_millis(num("OXIDIZE_SCOPE_MAX_MS", 30_000)?);
        Ok(Some(Self::new(secret, max, open, limit)))
    }

    /// Scopes holding a php-fpm worker right now.
    pub fn in_use(&self) -> usize {
        *self.used.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// How many scopes fell back to per-call requests so far.
    pub fn fallbacks(&self) -> u64 {
        self.fallbacks.load(Ordering::Relaxed)
    }

    /// How many `scope = "required"` requests got no scope (answered 503) so far.
    pub fn refused(&self) -> u64 {
        self.refused.load(Ordering::Relaxed)
    }

    fn acquire(self: &Arc<Self>, deadline: Instant) -> Option<Permit> {
        let mut used = self.used.lock().unwrap_or_else(|p| p.into_inner());
        while *used >= self.max_scopes {
            let left = deadline.checked_duration_since(Instant::now())?;
            used = self
                .freed
                .wait_timeout(used, left)
                .unwrap_or_else(|p| p.into_inner())
                .0;
        }
        *used += 1;
        Some(Permit(self.clone()))
    }
}

/// A slot among `max_scopes`, released on drop.
pub(crate) struct Permit(Arc<FpmScopes>);

impl Drop for Permit {
    fn drop(&mut self) {
        *self.0.used.lock().unwrap_or_else(|p| p.into_inner()) -= 1;
        self.0.freed.notify_one();
    }
}

/// Result of opening the PHP side.
enum Opening {
    Granted(Conn, Option<Value>),
    Answer(FpmReply),
    /// Not opened, not refused: use the per-call path.
    Unavailable(String),
}

fn open(
    fpm: &Fpm,
    scopes: &Arc<FpmScopes>,
    parts: ScopeParts,
    runtime: &tokio::runtime::Handle,
) -> Opening {
    let started = Instant::now();
    let deadline = started + scopes.open_timeout;
    let Some(permit) = scopes.acquire(deadline) else {
        return Opening::Unavailable(format!("all {} request scopes busy", scopes.max_scopes));
    };
    let left = |d: Instant| {
        d.checked_duration_since(Instant::now())
            .filter(|d| !d.is_zero())
    };
    let Some(wait) = left(deadline) else {
        return Opening::Unavailable("open timeout".into());
    };
    let mut stream = match TcpStream::connect_timeout(&fpm.addr, wait) {
        Ok(s) => s,
        Err(e) => {
            return Opening::Unavailable(format!("cannot connect to php-fpm at {}: {e}", fpm.addr))
        }
    };
    let _ = stream.set_nodelay(true);
    let nonce = match crate::scope::random_nonce() {
        Ok(n) => n,
        Err(e) => return Opening::Unavailable(e),
    };
    let content_type = parts
        .headers
        .iter()
        .find(|(n, _)| n.eq_ignore_ascii_case("content-type"))
        .map(|(_, v)| v.clone());
    let meta = json!({
        "method": parts.method, "uri": parts.uri, "content_type": content_type,
        "route": parts.route, "is_granted": parts.is_granted, "nonce": nonce,
        "protocol": crate::protocol::PROTOCOL_VERSION,
        "params": parts.params.iter().map(|(k, v)| (k.clone(), Value::String(v.clone()))).collect::<serde_json::Map<String, Value>>(),
    });
    let mut out = record(BEGIN_REQUEST, &[0, 1, 0, 0, 0, 0, 0, 0]);
    out.extend(record(
        PARAMS,
        &name_values(&scope_params(
            fpm,
            &scopes.secret,
            &parts.headers,
            parts.peer,
        )),
    ));
    out.extend(record(PARAMS, &[]));
    out.extend(stdin_frame(meta.to_string().as_bytes()));
    out.extend(stdin_frame(&parts.body));
    if let Err(e) = stream
        .set_write_timeout(Some(wait))
        .and_then(|_| stream.write_all(&out))
    {
        return Opening::Unavailable(format!("cannot send the scope request: {e}"));
    }
    // The CGI head, then either the `opened` frame or Symfony's whole answer
    // (`scope_start`: request data reflected into an answer never opens a scope).
    let mut raw = Vec::new();
    let mut answer = false;
    loop {
        let Some(wait) = left(deadline) else {
            return Opening::Unavailable("open timeout".into());
        };
        let _ = stream.set_read_timeout(Some(wait));
        match read_record(&mut stream) {
            Ok(Read1::Stdout(bytes)) => raw.extend_from_slice(&bytes),
            Ok(Read1::End) => break,
            Err(e) => return Opening::Unavailable(format!("reading the scope request: {e}")),
        }
        if answer {
            continue; // Symfony's own answer: wait for its end.
        }
        match scope_start(&raw, &nonce) {
            ScopeStart::Incomplete => {}
            ScopeStart::Answer => answer = true,
            ScopeStart::Refused => {
                return Opening::Unavailable(
                    "the scope stream did not start with this scope's opened frame".into(),
                )
            }
            ScopeStart::Opened(frame, line_end) => {
                // The bundle names its protocol version in `opened`.
                let given = frame.get("protocol").and_then(crate::protocol::of_json);
                if let Err(m) = crate::protocol::check(given.as_deref(), true, "request scope") {
                    // The connection drops: PHP sees the end of its input.
                    return Opening::Answer(mismatch_reply(&m.report()));
                }
                let m = &crate::metrics::METRICS;
                m.scope_opens_fpm.inc();
                m.scope_open_wait_fpm.observe_duration(started.elapsed());
                let rest = raw[line_end..].to_vec();
                let _ = stream.set_read_timeout(None);
                let _ = stream.set_write_timeout(None);
                let expired = Arc::new(AtomicU8::new(CUT_NONE));
                let watchdog = stream.try_clone().ok().map(|clone| {
                    let (expired, limit) = (expired.clone(), scopes.max_duration);
                    let mut cut = scopes.cut.subscribe();
                    runtime.spawn(async move {
                        let reason = tokio::select! {
                            _ = tokio::time::sleep(limit) => {
                                crate::metrics::METRICS.scope_time_limit.inc();
                                CUT_TIME_LIMIT
                            }
                            Ok(_) = cut.wait_for(|cut| *cut) => {
                                crate::metrics::METRICS.scope_shutdown_cuts.inc();
                                CUT_SHUTDOWN
                            }
                        };
                        expired.store(reason, Ordering::SeqCst);
                        let _ = clone.shutdown(Shutdown::Both);
                    })
                });
                let user = Some(frame["user"].clone()).filter(|u| !u.is_null());
                let conn = Conn::new(
                    stream,
                    rest,
                    nonce,
                    expired,
                    watchdog,
                    scopes.max_duration,
                    permit,
                );
                return Opening::Granted(conn, user);
            }
        }
    }
    let mut reply = parse_cgi(&raw);
    // The bundle refuses a scope request of another protocol version (409
    // naming its own); a plain Symfony answer names none.
    if let Err(m) = crate::protocol::check_headers(&reply.headers, false, "request scope") {
        return Opening::Answer(mismatch_reply(&m.report()));
    }
    reply
        .headers
        .retain(|(n, _)| !n.eq_ignore_ascii_case(crate::protocol::HEADER));
    let marked = reply
        .headers
        .iter()
        .any(|(n, v)| n.eq_ignore_ascii_case(SCOPE_HEADER) && v == "answer");
    if !marked || !answer {
        return Opening::Unavailable(format!(
            "php-fpm answered HTTP {} without opening a scope",
            reply.status
        ));
    }
    reply
        .headers
        .retain(|(n, _)| !n.eq_ignore_ascii_case(SCOPE_HEADER));
    Opening::Answer(reply)
}

/// The 502 a request gets when the bundle speaks another protocol version
/// (the detail is logged; the client sees it only with `OXIDIZE_DEBUG_ERRORS`).
pub(crate) fn mismatch_reply(message: &str) -> FpmReply {
    let body = if oxidize::debug_errors() {
        message.to_string()
    } else {
        "Bad Gateway".to_string()
    };
    FpmReply {
        status: 502,
        headers: vec![(
            "Content-Type".to_string(),
            "text/plain; charset=utf-8".to_string(),
        )],
        body: body.into_bytes(),
    }
}

enum State {
    Pending(Option<ScopeParts>),
    Open(Conn, Option<Value>),
    Answer(FpmReply),
    Fallback(Box<EndpointServices>),
    Ended(String),
    /// Ended by the handler (`ctx.end_php_scope()`); the PHP request's `Set-Cookie` headers.
    Closed(Vec<(String, String)>),
}

/// A lazily opened php-fpm request scope (see the module docs).
pub struct FpmScope {
    fpm: Fpm,
    scopes: Arc<FpmScopes>,
    runtime: tokio::runtime::Handle,
    method: String,
    uri: String,
    route: String,
    credentials: Vec<(String, String)>,
    /// The client's headers, for an authorization replay on the fallback.
    headers: Vec<(String, String)>,
    peer: Option<std::net::SocketAddr>,
    is_granted: Vec<String>,
    state: Mutex<State>,
}

impl FpmScope {
    pub fn new(
        fpm: Fpm,
        scopes: Arc<FpmScopes>,
        parts: ScopeParts,
        runtime: tokio::runtime::Handle,
    ) -> Self {
        Self {
            method: parts.method.clone(),
            uri: parts.uri.clone(),
            route: parts.route.clone(),
            credentials: services::credentials_of(&parts.headers),
            headers: parts.headers.clone(),
            peer: parts.peer,
            is_granted: parts.is_granted.clone(),
            fpm,
            scopes,
            runtime,
            state: Mutex::new(State::Pending(Some(parts))),
        }
    }

    /// Opens the PHP side if it is still pending, then runs `f` on the state.
    /// Without `allow_fallback` (a required scope) an unavailable scope ends
    /// the state instead of switching to per-call requests.
    fn with_open<R>(&self, allow_fallback: bool, f: impl FnOnce(&mut State) -> R) -> R {
        let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
        if let State::Pending(parts) = &mut *state {
            let parts = parts.take().expect("a pending scope has its request");
            *state = match open(&self.fpm, &self.scopes, parts, &self.runtime) {
                Opening::Granted(conn, user) => State::Open(conn, user),
                Opening::Answer(reply) => State::Answer(reply),
                Opening::Unavailable(why) if !allow_fallback => {
                    // Logged by the server with the 503 it answers.
                    self.scopes.refused.fetch_add(1, Ordering::Relaxed);
                    State::Ended(why)
                }
                Opening::Unavailable(why) => {
                    let n = self.scopes.fallbacks.fetch_add(1, Ordering::Relaxed);
                    if n.is_multiple_of(100) {
                        tracing::warn!(
                            "request scope unavailable for route {} ({why}); per-call PHP requests instead ({} so far)",
                            self.route,
                            n + 1
                        );
                    }
                    let php: Arc<dyn PhpTransport> = Arc::new(Fpm {
                        scopes: None,
                        ..self.fpm.clone()
                    });
                    let services = EndpointServices::new(
                        php,
                        self.scopes.secret.clone(),
                        self.runtime.clone(),
                        self.credentials.clone(),
                        self.scopes.known.clone(),
                    )
                    .with_peer(self.peer);
                    State::Fallback(Box::new(services))
                }
            };
        }
        f(&mut state)
    }

    /// Runs one operation in the open scope, or through the fallback.
    fn operate(
        &self,
        id: &str,
        method: &str,
        op: Value,
        fallback: impl FnOnce(&EndpointServices) -> Result<Value, ServiceError>,
    ) -> Result<Value, ServiceError> {
        let err = |message: String| ServiceError::Call {
            id: id.into(),
            method: method.into(),
            message,
        };
        self.with_open(true, |state| {
            let result = match state {
                State::Open(conn, _) => conn.request(&op),
                State::Fallback(services) => return fallback(services),
                State::Answer(reply) => {
                    return Err(err(format!(
                        "Symfony refused the request (HTTP {})",
                        reply.status
                    )))
                }
                State::Ended(e) => return Err(err(e.clone())),
                State::Closed(_) => return Err(err(ENDED_BY_HANDLER.into())),
                State::Pending(_) => return Err(err("scope not opened".into())),
            };
            match result {
                Ok(envelope) => match envelope["ok"].as_bool() {
                    Some(true) => Ok(envelope.get("value").cloned().unwrap_or(Value::Null)),
                    Some(false) => Err(err(envelope["error"]
                        .as_str()
                        .unwrap_or("unknown error")
                        .to_string())),
                    None => Err(ServiceError::Codec(
                        "malformed reply in the request scope".into(),
                    )),
                },
                Err(e) => {
                    *state = State::Ended(e.clone());
                    Err(err(e))
                }
            }
        })
    }
}

impl ServiceBackend for FpmScope {
    fn has(&self, id: &str) -> bool {
        if let Some(known) = self.scopes.known.get(id) {
            return known;
        }
        let answer = self.operate(id, "has", json!({ "op": "has", "id": id }), |s| {
            Ok(Value::Bool(s.has(id)))
        });
        match answer {
            Ok(Value::Bool(known)) => {
                self.scopes.known.put(id, known);
                known
            }
            _ => false,
        }
    }

    fn call(&self, id: &str, method: &str, args: Vec<Value>) -> Result<Value, ServiceError> {
        let op = json!({ "op": "call", "id": id, "method": method, "args": args });
        self.operate(id, method, op, |s| s.call(id, method, args.clone()))
    }

    fn state(&self, op: &str, args: Vec<Value>) -> Result<Option<Value>, ServiceError> {
        let payload = json!({ "op": "state", "state": op, "args": args });
        self.operate("php.state", op, payload, |s| {
            s.state(op, args.clone()).map(|v| v.unwrap_or(Value::Null))
        })
        .map(Some)
    }

    fn unavailable(&self) -> Option<String> {
        matches!(
            &*self.state.lock().unwrap_or_else(|p| p.into_inner()),
            State::Closed(_)
        )
        .then(|| ENDED_BY_HANDLER.to_string())
    }

    /// `ctx.end_php_scope()`: finishes the PHP request now (the `end`
    /// operation: kernel.response, the final frame, then php-fpm completes the
    /// request and the worker and the slot are free again).
    fn end_scope(&self) -> Result<bool, ServiceError> {
        let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
        match std::mem::replace(&mut *state, State::Closed(Vec::new())) {
            State::Pending(_) => Ok(true),
            State::Open(conn, _) => match conn.finish() {
                Ok(headers) => {
                    *state = State::Closed(crate::scope::relayed_headers(headers));
                    Ok(true)
                }
                Err(e) => {
                    *state = State::Ended(e.clone());
                    Err(ServiceError::Call {
                        id: "php.scope".into(),
                        method: "end".into(),
                        message: e,
                    })
                }
            },
            State::Fallback(services) => {
                *state = State::Closed(services.take_relayed());
                Ok(true)
            }
            other => {
                *state = other;
                Ok(false)
            }
        }
    }
}

impl PhpScope for FpmScope {
    fn authorize(&self) -> Result<ScopeAuth, String> {
        self.with_open(true, |state| match state {
            State::Open(_, user) => Ok(ScopeAuth::Granted(
                user.clone().and_then(|u| serde_json::from_value(u).ok()),
            )),
            State::Answer(reply) => Ok(ScopeAuth::Answer(reply.clone())),
            State::Ended(e) => Err(e.clone()),
            State::Closed(_) => Err(ENDED_BY_HANDLER.into()),
            State::Pending(_) => Err("scope not opened".into()),
            // Per-call path: the authorization replay.
            State::Fallback(services) => {
                let expected = services::Expected {
                    route: &self.route,
                    is_granted: &self.is_granted,
                };
                let replay = services::authorize_replay(
                    &*services.php,
                    &services.secret,
                    &self.method,
                    &self.uri,
                    &self.headers,
                    self.peer,
                    expected,
                );
                match self.runtime.block_on(replay)? {
                    Replay::Granted(user, relayed) => {
                        services.collect_cookies(&relayed);
                        Ok(ScopeAuth::Granted(user))
                    }
                    Replay::Answer(reply) => Ok(ScopeAuth::Answer(reply)),
                }
            }
        })
    }

    fn require(&self) -> Result<ScopeAuth, String> {
        self.with_open(false, |state| match state {
            State::Open(_, user) => Ok(ScopeAuth::Granted(
                user.clone().and_then(|u| serde_json::from_value(u).ok()),
            )),
            State::Answer(reply) => Ok(ScopeAuth::Answer(reply.clone())),
            State::Ended(e) => Err(e.clone()),
            State::Closed(_) => Err(ENDED_BY_HANDLER.into()),
            State::Pending(_) | State::Fallback(_) => Err("scope not opened".into()),
        })
    }

    fn answer(&self) -> Option<FpmReply> {
        match &*self.state.lock().unwrap_or_else(|p| p.into_inner()) {
            State::Answer(reply) => Some(reply.clone()),
            _ => None,
        }
    }

    fn finish(self: Box<Self>) -> Vec<(String, String)> {
        match self.state.into_inner().unwrap_or_else(|p| p.into_inner()) {
            State::Closed(cookies) => cookies,
            State::Open(conn, _) => match conn.finish() {
                Ok(headers) => crate::scope::relayed_headers(headers),
                Err(e) => {
                    tracing::warn!("PHP request scope ended with an error: {e}");
                    Vec::new()
                }
            },
            State::Fallback(services) => services.take_relayed(),
            _ => Vec::new(),
        }
    }
}
