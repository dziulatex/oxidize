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
use std::sync::Mutex;

/// What Rust asks to open a scope for.
#[derive(Clone, Debug, Default)]
pub struct ScopeRequest {
    /// The real request (its body too: PHP services may read it).
    pub http: HttpRequest,
    /// The Rust route name, set as `_route` on the Symfony request.
    pub route: Option<String>,
    /// `#[is_granted]` attributes, checked once when the scope opens.
    pub is_granted: Vec<String>,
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

/// The channels a PHP thread uses while it serves a scope.
pub(crate) struct Link {
    pub calls: Receiver<String>,
    pub replies: Sender<ScopeMsg>,
}

thread_local! {
    static LINK: RefCell<Option<Link>> = const { RefCell::new(None) };
}

pub(crate) fn set_link(link: Option<Link>) {
    LINK.with(|l| *l.borrow_mut() = link);
}

/// Next call JSON for the PHP side; `None` ends the scope (finished or dropped).
pub(crate) fn next_call() -> Option<String> {
    let calls = LINK.with(|l| l.borrow().as_ref().map(|link| link.calls.clone()))?;
    calls.recv().ok()
}

pub(crate) fn send(msg: ScopeMsg) {
    LINK.with(|l| {
        if let Some(link) = l.borrow().as_ref() {
            let _ = link.replies.send(msg);
        }
    });
}

/// Rust's handle on an open scope. Every method blocks until the PHP thread
/// answered. Dropping it without [`finish`](Self::finish) ends the scope too.
pub struct PhpScope {
    channel: Mutex<Option<(Sender<String>, Receiver<ScopeMsg>)>>,
    user: Option<Value>,
}

impl std::fmt::Debug for PhpScope {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PhpScope").field("user", &self.user).finish_non_exhaustive()
    }
}

impl PhpScope {
    /// Waits for the PHP thread to open (or refuse) the scope.
    pub(crate) fn wait_open(calls: Sender<String>, replies: Receiver<ScopeMsg>) -> Result<ScopeOpen, EmbedError> {
        match replies.recv() {
            Ok(ScopeMsg::Opened(json)) => {
                let user = serde_json::from_str::<Value>(&json).ok().and_then(|v| v.get("user").cloned()).filter(|u| !u.is_null());
                Ok(ScopeOpen::Granted(PhpScope { channel: Mutex::new(Some((calls, replies))), user }))
            }
            Ok(ScopeMsg::Finished(Ok(reply))) => Ok(ScopeOpen::Denied(reply)),
            Ok(ScopeMsg::Finished(Err(e))) => Err(e),
            Ok(ScopeMsg::Reply(_)) => Err(EmbedError::Protocol("reply before the scope opened".into())),
            Err(_) => Err(EmbedError::Stopped),
        }
    }

    /// The user Symfony authenticated (`{"identifier", "roles"}`), if any.
    pub fn user(&self) -> Option<&Value> {
        self.user.as_ref()
    }

    /// Sends one operation and returns the envelope `{"ok", "value"|"error"}`.
    pub fn request(&self, op: Value) -> Result<Value, EmbedError> {
        let mut guard = self.channel.lock().unwrap_or_else(|p| p.into_inner());
        let (calls, replies) = guard.as_ref().ok_or(EmbedError::ScopeEnded)?;
        if calls.send(op.to_string()).is_err() {
            *guard = None;
            return Err(EmbedError::ScopeEnded);
        }
        let answer = replies.recv();
        match answer {
            Ok(ScopeMsg::Reply(json)) => serde_json::from_str(&json).map_err(|e| EmbedError::Protocol(e.to_string())),
            // The PHP request ended under this call (a fatal error, for example):
            // the scope is over, later calls and finish() say so.
            Ok(ScopeMsg::Finished(Err(e))) => {
                *guard = None;
                Err(e)
            }
            Ok(_) | Err(_) => {
                *guard = None;
                Err(EmbedError::ScopeEnded)
            }
        }
    }

    /// `ServiceBridge::call` in this scope.
    pub fn call_service(&self, id: &str, method: &str, args: Vec<Value>) -> Result<Value, EmbedError> {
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
        let Some((calls, replies)) = self.channel.lock().unwrap_or_else(|p| p.into_inner()).take() else {
            return Err(EmbedError::ScopeEnded);
        };
        let _ = calls.send(json!({ "op": "end" }).to_string());
        drop(calls);
        loop {
            match replies.recv() {
                Ok(ScopeMsg::Finished(result)) => return result,
                Ok(_) => continue,
                Err(_) => return Err(EmbedError::Stopped),
            }
        }
    }
}

impl Drop for PhpScope {
    fn drop(&mut self) {
        let _ = self.end();
    }
}

fn unwrap_envelope(envelope: Value, err: impl Fn(String) -> ServiceError) -> Result<Value, ServiceError> {
    match envelope["ok"].as_bool() {
        Some(true) => Ok(envelope.get("value").cloned().unwrap_or(Value::Null)),
        Some(false) => Err(err(envelope["error"].as_str().unwrap_or("unknown error").to_string())),
        None => Err(ServiceError::Codec("malformed reply from ServiceBridge".into())),
    }
}

/// Native handlers use the scope as their PHP backend: every call of one Rust
/// request goes to the same PHP request.
impl ServiceBackend for PhpScope {
    fn has(&self, id: &str) -> bool {
        self.request(json!({ "op": "has", "id": id })).ok().and_then(|v| v["value"].as_bool()).unwrap_or(false)
    }

    fn call(&self, id: &str, method: &str, args: Vec<Value>) -> Result<Value, ServiceError> {
        let err = |message: String| ServiceError::Call { id: id.into(), method: method.into(), message };
        unwrap_envelope(self.call_service(id, method, args).map_err(|e| err(e.to_string()))?, err)
    }

    fn state(&self, op: &str, args: Vec<Value>) -> Result<Option<Value>, ServiceError> {
        let err = |message: String| ServiceError::Call { id: "php.state".into(), method: op.into(), message };
        unwrap_envelope(PhpScope::state(self, op, args).map_err(|e| err(e.to_string()))?, err).map(Some)
    }
}
