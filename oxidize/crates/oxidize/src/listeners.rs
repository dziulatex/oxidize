//! Kernel event listeners declared with `#[listener]`.
//!
//! Kernel events: `kernel.request` (may short-circuit with a Response) and
//! `kernel.response` (may change status, headers and body); they run for main
//! requests only. Any other event name is a PHP event class (`App\Event\X`): the
//! event object is normalized for Rust, and the listener may return changes that
//! are written back with the property accessor (best effort).

use crate::{Ctx, Request, Response, ServiceBackend};
use std::panic::{catch_unwind, AssertUnwindSafe};

/// The `kernel.response` payload; listeners mutate it in place.
#[derive(Debug, Clone, PartialEq)]
pub struct ResponseEvent {
    pub request: Request,
    pub response: Response,
}

/// Handler shape per supported event.
#[derive(Clone, Copy)]
pub enum ListenerFn {
    Request(fn(&Request, &Ctx<'_>) -> Option<Response>),
    Response(fn(&mut ResponseEvent, &Ctx<'_>)),
    /// A PHP event object (normalized); returns property changes to apply, if any.
    Event(fn(serde_json::Value, &Ctx<'_>) -> Result<Option<serde_json::Value>, String>),
}

pub struct Listener {
    pub name: &'static str,
    /// `kernel.request`, `kernel.response` or a PHP event class.
    pub event: &'static str,
    pub priority: i32,
    pub handler: ListenerFn,
}

impl Listener {
    pub fn event(&self) -> &'static str {
        self.event
    }
}

inventory::collect!(Listener);

pub fn listeners() -> Vec<&'static Listener> {
    let mut all: Vec<_> = inventory::iter::<Listener>.into_iter().collect();
    all.sort_by_key(|l| l.name);
    all
}

fn find(name: &str) -> Result<&'static Listener, String> {
    inventory::iter::<Listener>
        .into_iter()
        .find(|l| l.name == name)
        .ok_or_else(|| format!("No Rust listener named \"{name}\""))
}

fn guard<R>(name: &str, f: impl FnOnce() -> R) -> Result<R, String> {
    catch_unwind(AssertUnwindSafe(f)).map_err(|p| {
        format!(
            "Rust listener \"{name}\" panicked: {}",
            crate::registry::panic_message(p.as_ref())
        )
    })
}

/// Runs a `kernel.request` listener.
pub fn on_request(
    name: &str,
    req: &Request,
    backend: &dyn ServiceBackend,
) -> Result<Option<Response>, String> {
    let ListenerFn::Request(f) = find(name)?.handler else {
        return Err(format!(
            "Rust listener \"{name}\" does not listen to kernel.request"
        ));
    };
    let ctx = Ctx::new(backend);
    guard(name, || f(req, &ctx))
}

/// Runs a `kernel.response` listener and returns the (possibly modified) response.
pub fn on_response(
    name: &str,
    event: ResponseEvent,
    backend: &dyn ServiceBackend,
) -> Result<Response, String> {
    let ListenerFn::Response(f) = find(name)?.handler else {
        return Err(format!(
            "Rust listener \"{name}\" does not listen to kernel.response"
        ));
    };
    let ctx = Ctx::new(backend);
    let mut event = event;
    guard(name, || f(&mut event, &ctx))?;
    Ok(event.response)
}

/// Runs a listener of a PHP event; returns the changes to apply to the event object.
pub fn on_event(
    name: &str,
    payload: serde_json::Value,
    backend: &dyn ServiceBackend,
) -> Result<Option<serde_json::Value>, String> {
    let ListenerFn::Event(f) = find(name)?.handler else {
        return Err(format!(
            "Rust listener \"{name}\" does not listen to a PHP event class"
        ));
    };
    let ctx = Ctx::new(backend);
    guard(name, || f(payload, &ctx))?
}

/// What a PHP event listener may return: `()` (no changes), `Option<T>` with
/// `T: Serialize` (a map of property path -> new value), or a `Result` of either
/// whose error is displayed.
pub trait IntoEventResult {
    fn into_event_result(self) -> Result<Option<serde_json::Value>, String>;
}

impl IntoEventResult for () {
    fn into_event_result(self) -> Result<Option<serde_json::Value>, String> {
        Ok(None)
    }
}

impl<T: serde::Serialize> IntoEventResult for Option<T> {
    fn into_event_result(self) -> Result<Option<serde_json::Value>, String> {
        match self {
            None => Ok(None),
            Some(v) => serde_json::to_value(v)
                .map(Some)
                .map_err(|e| format!("listener changes encoding failed: {e}")),
        }
    }
}

impl<T: IntoEventResult, E: std::fmt::Display> IntoEventResult for Result<T, E> {
    fn into_event_result(self) -> Result<Option<serde_json::Value>, String> {
        self.map_err(|e| e.to_string())?.into_event_result()
    }
}
