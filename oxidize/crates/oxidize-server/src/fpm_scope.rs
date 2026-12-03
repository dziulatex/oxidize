//! Request scopes over php-fpm: one FastCGI request held open for a whole
//! native Rust request, used as a duplex channel.
//!
//! The scope request goes to the Symfony front controller as
//! `PUT /_oxidize/scope` with the client's headers, the service secret in
//! `x-oxidize-scope` and a body that never ends on its own:
//!
//! - Rust -> PHP (FastCGI STDIN): frames of 8 hex digits (length) + payload.
//!   First the meta frame (`method`, `uri`, `content_type`, `route`,
//!   `is_granted`), then the original body, then one JSON operation per frame
//!   (`has`, `call`, `state`, `end`). PHP reads `php://input` unbuffered, so a
//!   frame is available as soon as it is written. The method is PUT because
//!   php-fpm reads (and size-checks) a POST body before the script starts.
//! - PHP -> Rust (FastCGI STDOUT, flushed per frame): lines starting with
//!   0x1E holding JSON: `opened` (with the user), `reply` (an envelope),
//!   `finished` (the final status and headers, `Set-Cookie` included). Other
//!   output is stray (a warning, an `echo`) and is skipped.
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

use crate::fpm::{parse_cgi, Fpm, FpmReply, PhpTransport};
use crate::scope::{PhpScope, ScopeAuth, ScopeParts};
use crate::services::{self, EndpointServices, KnownServices, Replay};
use oxidize::{ServiceBackend, ServiceError};
use serde_json::{json, Value};
use std::io::Write;
use std::net::{Shutdown, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use crate::fpm_wire::{frame_line, read_record, Read1, BEGIN_REQUEST, PARAMS, STDIN};
pub use crate::fpm_wire::{name_values, record, scope_params, stdin_frame, take_frame};
pub use crate::fpm_wire::{DECLARED_LENGTH, FRAME_MARK, SCOPE_CONTENT_TYPE, SCOPE_HEADER, SCOPE_PATH};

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
}

impl FpmScopes {
    pub fn new(secret: String, max_scopes: usize, open_timeout: Duration, max_duration: Duration) -> Self {
        Self {
            secret,
            max_scopes,
            open_timeout,
            max_duration,
            used: Mutex::new(0),
            freed: Condvar::new(),
            known: Arc::default(),
            fallbacks: AtomicU64::new(0),
        }
    }

    /// `OXIDIZE_FPM_SCOPES` (concurrent scopes, default 16, 0 = off),
    /// `OXIDIZE_SCOPE_OPEN_TIMEOUT_MS` (default 5000), `OXIDIZE_SCOPE_MAX_MS`
    /// (default 30000). `None` when scopes are off.
    pub fn from_env(secret: String) -> Result<Option<Self>, String> {
        let num = |key: &str, default: u64| -> Result<u64, String> {
            match std::env::var(key) {
                Ok(v) if !v.is_empty() => v.parse().map_err(|_| format!("{key}: not a number: {v}")),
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

    fn acquire(self: &Arc<Self>, deadline: Instant) -> Option<Permit> {
        let mut used = self.used.lock().unwrap_or_else(|p| p.into_inner());
        while *used >= self.max_scopes {
            let left = deadline.checked_duration_since(Instant::now())?;
            used = self.freed.wait_timeout(used, left).unwrap_or_else(|p| p.into_inner()).0;
        }
        *used += 1;
        Some(Permit(self.clone()))
    }
}

/// A slot among `max_scopes`, released on drop.
struct Permit(Arc<FpmScopes>);

impl Drop for Permit {
    fn drop(&mut self) {
        *self.0.used.lock().unwrap_or_else(|p| p.into_inner()) -= 1;
        self.0.freed.notify_one();
    }
}

/// The open FastCGI connection of a scope.
struct Conn {
    stream: TcpStream,
    /// STDOUT bytes after the CGI head not yet split into lines.
    stdout: Vec<u8>,
    ended: bool,
    expired: Arc<AtomicBool>,
    watchdog: Option<tokio::task::JoinHandle<()>>,
    max_duration: Duration,
    _permit: Permit,
}

impl Conn {
    fn fail(&self, what: &str, e: impl std::fmt::Display) -> String {
        if self.expired.load(Ordering::SeqCst) {
            format!("the request scope hit its time limit ({} ms, OXIDIZE_SCOPE_MAX_MS) and was ended", self.max_duration.as_millis())
        } else {
            format!("request scope: {what}: {e}")
        }
    }

    fn next_frame(&mut self) -> Result<Value, String> {
        loop {
            if let Some(frame) = take_frame(&mut self.stdout) {
                return frame;
            }
            if self.ended {
                return Err(self.fail("read", "the PHP request ended"));
            }
            match read_record(&mut self.stream) {
                Ok(Read1::Stdout(bytes)) => self.stdout.extend_from_slice(&bytes),
                Ok(Read1::End) => self.ended = true,
                Err(e) => {
                    self.ended = true;
                    return Err(self.fail("read", e));
                }
            }
        }
    }

    fn send(&mut self, payload: &[u8]) -> Result<(), String> {
        let frame = stdin_frame(payload);
        self.stream.write_all(&frame).map_err(|e| self.fail("write", e))
    }

    /// One operation; returns its envelope `{"ok", "value"|"error"}`.
    fn request(&mut self, op: &Value) -> Result<Value, String> {
        self.send(op.to_string().as_bytes())?;
        loop {
            let frame = self.next_frame()?;
            match frame["t"].as_str() {
                Some("reply") => return Ok(frame["r"].clone()),
                Some("finished") => {
                    self.ended = true;
                    return Err(self.fail("call", "the PHP request ended"));
                }
                _ => continue,
            }
        }
    }

    /// Ends the PHP request; returns its final headers (`Set-Cookie` included).
    fn finish(mut self) -> Result<Vec<(String, String)>, String> {
        self.send(json!({ "op": "end" }).to_string().as_bytes())?;
        let _ = self.stream.write_all(&record(STDIN, &[]));
        let headers = loop {
            let frame = self.next_frame()?;
            if frame["t"] == "finished" {
                break frame["headers"]
                    .as_array()
                    .map(|hs| hs.iter().filter_map(|h| Some((h[0].as_str()?.to_string(), h[1].as_str()?.to_string()))).collect())
                    .unwrap_or_default();
            }
        };
        // Let php-fpm complete the request (fastcgi_finish_request follows right away).
        let _ = self.stream.set_read_timeout(Some(Duration::from_secs(1)));
        while !self.ended {
            match read_record(&mut self.stream) {
                Ok(Read1::Stdout(_)) => {}
                Ok(Read1::End) | Err(_) => self.ended = true,
            }
        }
        Ok(headers)
    }
}

impl Drop for Conn {
    fn drop(&mut self) {
        if let Some(w) = self.watchdog.take() {
            w.abort();
        }
        if !self.ended {
            // PHP sees the end of its input and ends the request.
            let _ = self.stream.shutdown(Shutdown::Both);
        }
    }
}

/// Result of opening the PHP side.
enum Opening {
    Granted(Conn, Option<Value>),
    Answer(FpmReply),
    /// Not opened, not refused: use the per-call path.
    Unavailable(String),
}

fn open(fpm: &Fpm, scopes: &Arc<FpmScopes>, parts: ScopeParts, runtime: &tokio::runtime::Handle) -> Opening {
    let deadline = Instant::now() + scopes.open_timeout;
    let Some(permit) = scopes.acquire(deadline) else {
        return Opening::Unavailable(format!("all {} request scopes busy", scopes.max_scopes));
    };
    let left = |d: Instant| d.checked_duration_since(Instant::now()).filter(|d| !d.is_zero());
    let Some(wait) = left(deadline) else { return Opening::Unavailable("open timeout".into()) };
    let mut stream = match TcpStream::connect_timeout(&fpm.addr, wait) {
        Ok(s) => s,
        Err(e) => return Opening::Unavailable(format!("cannot connect to php-fpm at {}: {e}", fpm.addr)),
    };
    let _ = stream.set_nodelay(true);
    let content_type = parts.headers.iter().find(|(n, _)| n.eq_ignore_ascii_case("content-type")).map(|(_, v)| v.clone());
    let meta = json!({
        "method": parts.method, "uri": parts.uri, "content_type": content_type,
        "route": parts.route, "is_granted": parts.is_granted,
    });
    let mut out = record(BEGIN_REQUEST, &[0, 1, 0, 0, 0, 0, 0, 0]);
    out.extend(record(PARAMS, &name_values(&scope_params(fpm, &scopes.secret, &parts.headers))));
    out.extend(record(PARAMS, &[]));
    out.extend(stdin_frame(meta.to_string().as_bytes()));
    out.extend(stdin_frame(&parts.body));
    if let Err(e) = stream.set_write_timeout(Some(wait)).and_then(|_| stream.write_all(&out)) {
        return Opening::Unavailable(format!("cannot send the scope request: {e}"));
    }
    // The CGI head, then either the `opened` frame or Symfony's whole answer.
    let mut raw = Vec::new();
    let mut body_at = None;
    loop {
        let Some(wait) = left(deadline) else { return Opening::Unavailable("open timeout".into()) };
        let _ = stream.set_read_timeout(Some(wait));
        match read_record(&mut stream) {
            Ok(Read1::Stdout(bytes)) => raw.extend_from_slice(&bytes),
            Ok(Read1::End) => break,
            Err(e) => return Opening::Unavailable(format!("reading the scope request: {e}")),
        }
        if body_at.is_none() {
            body_at = raw.windows(4).position(|w| w == b"\r\n\r\n").map(|i| i + 4);
        }
        let Some(at) = body_at else { continue };
        // The `opened` frame may follow stray output (a startup warning);
        // Symfony's own answer has no frame line: wait for its end.
        let Some(start) = frame_line(&raw[at..]) else { continue };
        let mut rest = raw[at..].to_vec();
        match take_frame(&mut rest) {
            Some(Ok(frame)) if frame["t"] == "opened" => {
                let _ = stream.set_read_timeout(None);
                let _ = stream.set_write_timeout(None);
                let expired = Arc::new(AtomicBool::new(false));
                let watchdog = stream.try_clone().ok().map(|clone| {
                    let (expired, limit) = (expired.clone(), scopes.max_duration);
                    runtime.spawn(async move {
                        tokio::time::sleep(limit).await;
                        expired.store(true, Ordering::SeqCst);
                        let _ = clone.shutdown(Shutdown::Both);
                    })
                });
                let user = Some(frame["user"].clone()).filter(|u| !u.is_null());
                let conn = Conn { stream, stdout: rest, ended: false, expired, watchdog, max_duration: scopes.max_duration, _permit: permit };
                return Opening::Granted(conn, user);
            }
            _ => return Opening::Unavailable(format!("unexpected first scope frame at byte {start}")),
        }
    }
    let mut reply = parse_cgi(&raw);
    let marked = reply.headers.iter().any(|(n, v)| n.eq_ignore_ascii_case(SCOPE_HEADER) && v == "answer");
    if !marked {
        return Opening::Unavailable(format!("php-fpm answered HTTP {} without opening a scope", reply.status));
    }
    reply.headers.retain(|(n, _)| !n.eq_ignore_ascii_case(SCOPE_HEADER));
    Opening::Answer(reply)
}

enum State {
    Pending(Option<ScopeParts>),
    Open(Conn, Option<Value>),
    Answer(FpmReply),
    Fallback(Box<EndpointServices>),
    Ended(String),
}

/// A lazily opened php-fpm request scope (see the module docs).
pub struct FpmScope {
    fpm: Fpm,
    scopes: Arc<FpmScopes>,
    runtime: tokio::runtime::Handle,
    method: String,
    uri: String,
    credentials: Vec<(String, String)>,
    state: Mutex<State>,
}

impl FpmScope {
    pub fn new(fpm: Fpm, scopes: Arc<FpmScopes>, parts: ScopeParts, runtime: tokio::runtime::Handle) -> Self {
        Self {
            method: parts.method.clone(),
            uri: parts.uri.clone(),
            credentials: services::credentials_of(&parts.headers),
            fpm,
            scopes,
            runtime,
            state: Mutex::new(State::Pending(Some(parts))),
        }
    }

    fn with_open<R>(&self, f: impl FnOnce(&mut State) -> R) -> R {
        let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
        if let State::Pending(parts) = &mut *state {
            let parts = parts.take().expect("a pending scope has its request");
            *state = match open(&self.fpm, &self.scopes, parts, &self.runtime) {
                Opening::Granted(conn, user) => State::Open(conn, user),
                Opening::Answer(reply) => State::Answer(reply),
                Opening::Unavailable(why) => {
                    let n = self.scopes.fallbacks.fetch_add(1, Ordering::Relaxed);
                    if n.is_multiple_of(100) {
                        eprintln!("oxidize-server: request scope unavailable ({why}); per-call PHP requests instead ({} so far)", n + 1);
                    }
                    let php: Arc<dyn PhpTransport> = Arc::new(Fpm { scopes: None, ..self.fpm.clone() });
                    let services = EndpointServices::new(
                        php,
                        self.scopes.secret.clone(),
                        self.runtime.clone(),
                        self.credentials.clone(),
                        self.scopes.known.clone(),
                    );
                    State::Fallback(Box::new(services))
                }
            };
        }
        f(&mut state)
    }

    /// Runs one operation in the open scope, or through the fallback.
    fn operate(&self, id: &str, method: &str, op: Value, fallback: impl FnOnce(&EndpointServices) -> Result<Value, ServiceError>) -> Result<Value, ServiceError> {
        let err = |message: String| ServiceError::Call { id: id.into(), method: method.into(), message };
        self.with_open(|state| {
            let result = match state {
                State::Open(conn, _) => conn.request(&op),
                State::Fallback(services) => return fallback(services),
                State::Answer(reply) => return Err(err(format!("Symfony refused the request (HTTP {})", reply.status))),
                State::Ended(e) => return Err(err(e.clone())),
                State::Pending(_) => return Err(err("scope not opened".into())),
            };
            match result {
                Ok(envelope) => match envelope["ok"].as_bool() {
                    Some(true) => Ok(envelope.get("value").cloned().unwrap_or(Value::Null)),
                    Some(false) => Err(err(envelope["error"].as_str().unwrap_or("unknown error").to_string())),
                    None => Err(ServiceError::Codec("malformed reply in the request scope".into())),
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
        let answer = self.operate(id, "has", json!({ "op": "has", "id": id }), |s| Ok(Value::Bool(s.has(id))));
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
        self.operate("php.state", op, payload, |s| s.state(op, args.clone()).map(|v| v.unwrap_or(Value::Null))).map(Some)
    }
}

impl PhpScope for FpmScope {
    fn authorize(&self) -> Result<ScopeAuth, String> {
        self.with_open(|state| match state {
            State::Open(_, user) => Ok(ScopeAuth::Granted(user.clone().and_then(|u| serde_json::from_value(u).ok()))),
            State::Answer(reply) => Ok(ScopeAuth::Answer(reply.clone())),
            State::Ended(e) => Err(e.clone()),
            State::Pending(_) => Err("scope not opened".into()),
            // Per-call path: the authorization replay.
            State::Fallback(services) => {
                let replay = services::authorize_replay(&*services.php, &services.secret, &self.method, &self.uri, &self.credentials);
                match self.runtime.block_on(replay)? {
                    Replay::Granted(user, cookies) => {
                        services.collect_cookies(&cookies.into_iter().map(|c| ("set-cookie".to_string(), c)).collect::<Vec<_>>());
                        Ok(ScopeAuth::Granted(user))
                    }
                    Replay::Answer(reply) => Ok(ScopeAuth::Answer(reply)),
                }
            }
        })
    }

    fn finish(self: Box<Self>) -> Vec<String> {
        match self.state.into_inner().unwrap_or_else(|p| p.into_inner()) {
            State::Open(conn, _) => match conn.finish() {
                Ok(headers) => headers.into_iter().filter(|(n, _)| n.eq_ignore_ascii_case("set-cookie")).map(|(_, v)| v).collect(),
                Err(e) => {
                    eprintln!("oxidize-server: PHP request scope ended with an error: {e}");
                    Vec::new()
                }
            },
            State::Fallback(services) => services.take_cookies(),
            _ => Vec::new(),
        }
    }
}
