//! Request scopes: one PHP thread and one open Symfony request for a whole
//! Rust request.
//!
//! [`PhpWorker::open_scope`](crate::PhpWorker::open_scope) checks out a PHP
//! thread (waiting while all are busy). That thread runs a real Symfony
//! request built from the Rust request (method, path, headers, cookies,
//! credentials, body) through `Kernel::handle`: the firewall and the
//! `#[is_granted]` checks run once, then the scope controller (glue
//! `scope.php`) serves every call of this [`PhpScope`] against the same
//! container, RequestStack, user, session and Doctrine state. Ending the scope
//! returns from the controller: `kernel.response` runs (session saved,
//! `Set-Cookie`), then `kernel.terminate`, a services reset and the
//! per-request globals reset, and the thread goes back to the pool.
//!
//! The PHP side talks to the scope through two native functions registered in
//! the Oxidize module (`oxidize_embed_next`, `oxidize_embed_reply`, see
//! `module.rs`); they reach the channels of the scope the current thread
//! serves through a thread-local link.

use crate::{EmbedError, HttpReply, HttpRequest};
use crossbeam_channel::{Receiver, Sender};
use oxidize::{ServiceBackend, ServiceError};
use serde_json::{json, Value};
use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// What Rust asks to open a scope for.
#[derive(Clone, Debug, Default)]
pub struct ScopeRequest {
    /// The real request (its body too: PHP services may read it).
    pub http: HttpRequest,
    /// The Rust route name, set as `_route` on the Symfony request.
    pub route: Option<String>,
    /// `#[is_granted]` attributes, checked once when the scope opens.
    pub is_granted: Vec<String>,
    /// Ends the scope this long after it opened (see [`PhpScope`]); `None` = no limit.
    pub max_duration: Option<Duration>,
    /// The native route's path parameters: `_route_params` and request
    /// attributes of the Symfony request (`_locale` included), as if the
    /// router had matched it.
    pub params: Vec<(String, String)>,
}

/// Result of opening a scope.
#[derive(Debug)]
pub enum ScopeOpen {
    /// Authorized; the scope serves calls until it is finished or dropped.
    Granted(PhpScope),
    /// Symfony answered by itself (401, 403, a redirect, an error page); send
    /// this to the client. The PHP thread is already back in the pool.
    Denied(HttpReply),
}

/// PHP thread -> Rust messages of one scope.
pub(crate) enum ScopeMsg {
    /// Authorized; JSON `{"user": ..}`.
    Opened(String),
    /// The envelope answering one call.
    Reply(String),
    /// The Symfony request ended: its response (headers carry `Set-Cookie`),
    /// or the error that ended it (a fatal error, for example).
    Finished(Result<HttpReply, EmbedError>),
}

/// The channels a PHP thread uses while it serves a scope, and the scope's
/// random nonce: the native functions serve only a caller that passes it
/// (the glue got it in the scope's meta), so no other PHP code running on
/// the thread can read the scope's calls or answer them.
pub(crate) struct Link {
    pub calls: Receiver<String>,
    pub replies: Sender<ScopeMsg>,
    pub nonce: String,
    /// Set when Rust stopped waiting for the scope to open: skip the job.
    pub abandoned: Arc<AtomicBool>,
}

thread_local! {
    static LINK: RefCell<Option<Link>> = const { RefCell::new(None) };
}

pub(crate) fn set_link(link: Option<Link>) {
    LINK.with(|l| *l.borrow_mut() = link);
}

/// A fresh random nonce (32 hex digits) for one scope.
pub(crate) fn random_nonce() -> Result<String, EmbedError> {
    use std::io::Read;
    let mut bytes = [0u8; 16];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut bytes))
        .map_err(|e| EmbedError::Php(format!("cannot read /dev/urandom for a scope nonce: {e}")))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

fn same(given: &str, expected: &str) -> bool {
    given.len() == expected.len()
        && given
            .bytes()
            .zip(expected.bytes())
            .fold(0u8, |acc, (a, b)| acc | (a ^ b))
            == 0
}

/// Next call JSON for the PHP side; `None` ends the scope (finished or
/// dropped) and answers a caller without the scope's nonce.
pub(crate) fn next_call(nonce: &str) -> Option<String> {
    let calls = LINK.with(|l| {
        l.borrow()
            .as_ref()
            .filter(|link| same(nonce, &link.nonce))
            .map(|link| link.calls.clone())
    })?;
    calls.recv().ok()
}

/// Sends a message of the scope; refused (`false`) without the scope's nonce.
pub(crate) fn send(msg: ScopeMsg, nonce: &str) -> bool {
    LINK.with(|l| match l.borrow().as_ref() {
        Some(link) if same(nonce, &link.nonce) => link.replies.try_send(msg).is_ok(),
        Some(_) => {
            tracing::warn!("a scope message without the scope's nonce was refused");
            false
        }
        None => false,
    })
}

/// Bounds of the per-scope channels: Rust sends one operation at a time (plus
/// `end`); PHP answers `opened`, one reply per operation and `Finished`.
pub(crate) const CALLS_CAPACITY: usize = 2;
pub(crate) const REPLIES_CAPACITY: usize = 8;

/// Rust's handle on an open scope. Every method blocks until the PHP thread
/// answered. Dropping it without [`finish`](Self::finish) ends the scope too.
///
/// With a time limit ([`ScopeRequest::max_duration`]) a call waits at most
/// until the deadline; past it, or after [`ScopeExpiry::expire`], the scope
/// is ended: the PHP thread finishes its current call (PHP code cannot be
/// interrupted), then sees the end of the scope and goes back to the pool.
pub struct PhpScope {
    calls: Arc<Mutex<Option<Sender<String>>>>,
    replies: Mutex<Option<Receiver<ScopeMsg>>>,
    expired: Arc<AtomicBool>,
    deadline: Option<(Instant, Duration)>,
    user: Option<Value>,
}

/// Ends a scope from another thread when its time is up (a watchdog).
#[derive(Clone)]
pub struct ScopeExpiry {
    calls: Arc<Mutex<Option<Sender<String>>>>,
    expired: Arc<AtomicBool>,
}

impl ScopeExpiry {
    /// Ends the scope now: its later calls fail with [`EmbedError::TimeLimit`].
    pub fn expire(&self) {
        self.expired.store(true, Ordering::SeqCst);
        drop(self.calls.lock().unwrap_or_else(|p| p.into_inner()).take());
    }
}

impl std::fmt::Debug for PhpScope {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PhpScope")
            .field("user", &self.user)
            .finish_non_exhaustive()
    }
}

impl PhpScope {
    /// Waits for the PHP thread to open (or refuse) the scope.
    pub(crate) fn wait_open(
        calls: Sender<String>,
        replies: Receiver<ScopeMsg>,
        timeout: Option<Duration>,
        max_duration: Option<Duration>,
        abandoned: &AtomicBool,
    ) -> Result<ScopeOpen, EmbedError> {
        let first = match timeout {
            None => replies
                .recv()
                .map_err(|_| crossbeam_channel::RecvTimeoutError::Disconnected),
            Some(t) => replies.recv_timeout(t),
        };
        match first.map_err(|e| (e, timeout)) {
            Ok(ScopeMsg::Opened(json)) => {
                let user = serde_json::from_str::<Value>(&json)
                    .ok()
                    .and_then(|v| v.get("user").cloned())
                    .filter(|u| !u.is_null());
                Ok(ScopeOpen::Granted(PhpScope {
                    calls: Arc::new(Mutex::new(Some(calls))),
                    replies: Mutex::new(Some(replies)),
                    expired: Arc::default(),
                    deadline: max_duration.map(|d| (Instant::now() + d, d)),
                    user,
                }))
            }
            Ok(ScopeMsg::Finished(Ok(reply))) => Ok(ScopeOpen::Denied(reply)),
            Ok(ScopeMsg::Finished(Err(e))) => Err(e),
            Ok(ScopeMsg::Reply(_)) => {
                Err(EmbedError::Protocol("reply before the scope opened".into()))
            }
            Err((crossbeam_channel::RecvTimeoutError::Timeout, Some(t))) => {
                // A PHP thread that takes the job up later skips it.
                abandoned.store(true, Ordering::SeqCst);
                Err(EmbedError::OpenTimeout(t))
            }
            Err(_) => Err(EmbedError::Stopped),
        }
    }

    /// The user Symfony authenticated (`{"identifier", "roles"}`), if any.
    pub fn user(&self) -> Option<&Value> {
        self.user.as_ref()
    }

    /// Whether the scope hit its time limit (or was expired by a watchdog).
    pub fn expired(&self) -> bool {
        self.expired.load(Ordering::SeqCst)
    }

    /// A handle that ends this scope from elsewhere (see [`ScopeExpiry`]).
    pub fn expiry(&self) -> ScopeExpiry {
        ScopeExpiry {
            calls: self.calls.clone(),
            expired: self.expired.clone(),
        }
    }

    fn ended(&self) -> EmbedError {
        match (self.expired.load(Ordering::SeqCst), self.deadline) {
            (true, Some((_, limit))) => EmbedError::TimeLimit(limit),
            _ => EmbedError::ScopeEnded,
        }
    }

    /// Sends one operation and returns the envelope `{"ok", "value"|"error"}`.
    pub fn request(&self, op: Value) -> Result<Value, EmbedError> {
        let mut replies = self.replies.lock().unwrap_or_else(|p| p.into_inner());
        let Some(rx) = replies.as_ref() else {
            return Err(self.ended());
        };
        if self
            .deadline
            .is_some_and(|(deadline, _)| Instant::now() >= deadline)
        {
            self.expiry().expire();
            *replies = None;
            return Err(self.ended());
        }
        let sent = self
            .calls
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .as_ref()
            .map(|calls| calls.try_send(op.to_string()).is_ok());
        if sent != Some(true) {
            *replies = None;
            return Err(self.ended());
        }
        let answer = match self.deadline {
            Some((deadline, _)) => rx.recv_deadline(deadline),
            None => rx
                .recv()
                .map_err(|_| crossbeam_channel::RecvTimeoutError::Disconnected),
        };
        match answer {
            Ok(ScopeMsg::Reply(json)) => {
                serde_json::from_str(&json).map_err(|e| EmbedError::Protocol(e.to_string()))
            }
            // The PHP request ended under this call (a fatal error, for example):
            // the scope is over, later calls and finish() say so.
            Ok(ScopeMsg::Finished(Err(e))) => {
                *replies = None;
                Err(e)
            }
            Err(crossbeam_channel::RecvTimeoutError::Timeout) => {
                self.expiry().expire();
                *replies = None;
                Err(self.ended())
            }
            Ok(_) | Err(_) => {
                *replies = None;
                Err(self.ended())
            }
        }
    }

    /// `ServiceBridge::call` in this scope.
    pub fn call_service(
        &self,
        id: &str,
        method: &str,
        args: Vec<Value>,
    ) -> Result<Value, EmbedError> {
        self.request(json!({ "op": "call", "id": id, "method": method, "args": args }))
    }

    /// `ServiceBridge::state` in this scope (session, attributes, user, is_granted, flashes).
    pub fn state(&self, op: &str, args: Vec<Value>) -> Result<Value, EmbedError> {
        self.request(json!({ "op": "state", "state": op, "args": args }))
    }

    /// Symfony's services_resetter, in place, between two calls of this scope.
    /// Note that it also resets the token storage (the user) like any reset.
    pub fn reset_services(&self) -> Result<Value, EmbedError> {
        self.request(json!({ "op": "reset_services" }))
    }

    /// Ends the scope: `kernel.response`, then terminate and the resets run on
    /// the PHP thread. Returns Symfony's response; its `Set-Cookie` headers
    /// belong on the client's response.
    pub fn finish(self) -> Result<HttpReply, EmbedError> {
        self.end()
    }

    fn end(&self) -> Result<HttpReply, EmbedError> {
        let replies = self
            .replies
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .take();
        let calls = self.calls.lock().unwrap_or_else(|p| p.into_inner()).take();
        let (Some(replies), Some(calls)) = (replies, calls) else {
            // Expired (the PHP thread ends the request by itself) or already ended.
            return Err(self.ended());
        };
        let _ = calls.try_send(json!({ "op": "end" }).to_string());
        drop(calls);
        loop {
            let next = match self.deadline {
                Some((deadline, limit)) => replies.recv_deadline(deadline).map_err(|e| match e {
                    crossbeam_channel::RecvTimeoutError::Timeout => EmbedError::TimeLimit(limit),
                    crossbeam_channel::RecvTimeoutError::Disconnected => EmbedError::Stopped,
                }),
                None => replies.recv().map_err(|_| EmbedError::Stopped),
            };
            match next? {
                ScopeMsg::Finished(result) => return result,
                _ => continue,
            }
        }
    }
}

impl Drop for PhpScope {
    fn drop(&mut self) {
        let _ = self.end();
    }
}

fn unwrap_envelope(
    envelope: Value,
    err: impl Fn(String) -> ServiceError,
) -> Result<Value, ServiceError> {
    match envelope["ok"].as_bool() {
        Some(true) => Ok(envelope.get("value").cloned().unwrap_or(Value::Null)),
        Some(false) => Err(err(envelope["error"]
            .as_str()
            .unwrap_or("unknown error")
            .to_string())),
        None => Err(ServiceError::Codec(
            "malformed reply from ServiceBridge".into(),
        )),
    }
}

/// Native handlers use the scope as their PHP backend: every call of one Rust
/// request goes to the same PHP request.
impl ServiceBackend for PhpScope {
    fn has(&self, id: &str) -> bool {
        self.request(json!({ "op": "has", "id": id }))
            .ok()
            .and_then(|v| v["value"].as_bool())
            .unwrap_or(false)
    }

    fn call(&self, id: &str, method: &str, args: Vec<Value>) -> Result<Value, ServiceError> {
        let err = |message: String| ServiceError::Call {
            id: id.into(),
            method: method.into(),
            message,
        };
        unwrap_envelope(
            self.call_service(id, method, args)
                .map_err(|e| err(e.to_string()))?,
            err,
        )
    }

    fn state(&self, op: &str, args: Vec<Value>) -> Result<Option<Value>, ServiceError> {
        let err = |message: String| ServiceError::Call {
            id: "php.state".into(),
            method: op.into(),
            message,
        };
        unwrap_envelope(
            PhpScope::state(self, op, args).map_err(|e| err(e.to_string()))?,
            err,
        )
        .map(Some)
    }
}
