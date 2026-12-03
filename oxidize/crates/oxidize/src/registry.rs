//! Link-time registry of handlers (filled by `#[route]` via `inventory`).

use crate::{Ctx, Request, Response, ServiceBackend};
use std::panic::{catch_unwind, AssertUnwindSafe};

pub type HandlerFn = fn(Request, &Ctx<'_>) -> Response;

/// A route declared with `#[route]`.
pub struct Route {
    /// Symfony route name; also the handler id passed back by the bundle.
    pub name: &'static str,
    pub path: &'static str,
    /// Empty = any method.
    pub methods: &'static [&'static str],
    /// Attributes for Symfony's `isGranted()`, all of which must pass.
    pub is_granted: &'static [&'static str],
    /// Mode A fast path: served before Symfony boots (`#[route(.., fast)]`).
    pub fast: bool,
    pub handler: HandlerFn,
}

inventory::collect!(Route);

/// All registered routes, sorted by name (deterministic order for the route loader).
pub fn routes() -> Vec<&'static Route> {
    let mut all: Vec<&'static Route> = inventory::iter::<Route>.into_iter().collect();
    all.sort_by_key(|r| r.name);
    all
}

/// Returns the names declared more than once (a configuration error).
pub fn duplicate_route_names() -> Vec<&'static str> {
    let all = routes();
    let mut dups: Vec<&'static str> = all
        .windows(2)
        .filter(|w| w[0].name == w[1].name)
        .map(|w| w[0].name)
        .collect();
    dups.dedup();
    dups
}

pub fn find_route(name: &str) -> Option<&'static Route> {
    inventory::iter::<Route>.into_iter().find(|r| r.name == name)
}

/// Why a dispatch produced no response.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DispatchError {
    UnknownRoute(String),
    Panic { route: String, message: String },
}

impl std::fmt::Display for DispatchError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            DispatchError::UnknownRoute(n) => write!(f, "No Rust handler is registered for route \"{n}\""),
            DispatchError::Panic { route, message } => {
                write!(f, "Rust handler for route \"{route}\" panicked: {message}")
            }
        }
    }
}

/// Runs the handler for `route_name`. Panics are caught so they never unwind
/// across the FFI boundary or kill a worker.
pub fn dispatch(
    route_name: &str,
    req: Request,
    backend: &dyn ServiceBackend,
) -> Result<Response, DispatchError> {
    let route = find_route(route_name).ok_or_else(|| DispatchError::UnknownRoute(route_name.to_string()))?;
    let ctx = Ctx::new(backend);
    catch_unwind(AssertUnwindSafe(|| (route.handler)(req, &ctx))).map_err(|payload| {
        DispatchError::Panic { route: route_name.to_string(), message: panic_message(payload.as_ref()) }
    })
}

pub(crate) fn panic_message(payload: &(dyn std::any::Any + Send)) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "non-string panic payload".to_string()
    }
}
