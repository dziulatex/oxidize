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
    /// Mode B: whether the handler may run without a request scope
    /// (`#[route(.., scope = "required")]`).
    pub scope: ScopePolicy,
    pub handler: HandlerFn,
}

/// Mode B: what a native route does when no request scope can be opened (all
/// scopes busy past the open timeout, php-fpm unreachable, scopes off).
/// Mode A ignores it: a handler always runs inside its PHP request there.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ScopePolicy {
    /// The server's policy (`OXIDIZE_SCOPE_POLICY`, default `fallback`).
    #[default]
    Inherit,
    /// Run the handler on per-call PHP requests (each PHP call is its own
    /// request; DBAL transactions are refused there).
    Fallback,
    /// Open the scope before the handler runs; when it cannot be opened in
    /// time, answer 503 with `Retry-After` and never run the handler.
    Required,
}

impl ScopePolicy {
    /// Parses `fallback` / `required` (as in `OXIDIZE_SCOPE_POLICY`).
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "fallback" => Some(Self::Fallback),
            "required" => Some(Self::Required),
            _ => None,
        }
    }

    /// The effective policy of a route under the server's `global` one.
    pub fn resolve(self, global: ScopePolicy) -> ScopePolicy {
        match (self, global) {
            (Self::Inherit, Self::Inherit) => Self::Fallback,
            (Self::Inherit, g) => g,
            (own, _) => own,
        }
    }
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
    inventory::iter::<Route>
        .into_iter()
        .find(|r| r.name == name)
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
            DispatchError::UnknownRoute(n) => {
                write!(f, "No Rust handler is registered for route \"{n}\"")
            }
            DispatchError::Panic { route, message } => {
                write!(f, "Rust handler for route \"{route}\" panicked: {message}")
            }
        }
    }
}

static HANDLER_PANICS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// How many route handlers panicked in this process (caught by [`dispatch`]).
pub fn handler_panics() -> u64 {
    HANDLER_PANICS.load(std::sync::atomic::Ordering::Relaxed)
}

/// Runs the handler for `route_name`. Panics are caught so they never unwind
/// across the FFI boundary or kill a worker.
pub fn dispatch(
    route_name: &str,
    req: Request,
    backend: &dyn ServiceBackend,
) -> Result<Response, DispatchError> {
    let route = find_route(route_name)
        .ok_or_else(|| DispatchError::UnknownRoute(route_name.to_string()))?;
    let ctx = Ctx::new(backend);
    catch_unwind(AssertUnwindSafe(|| (route.handler)(req, &ctx))).map_err(|payload| {
        HANDLER_PANICS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        DispatchError::Panic {
            route: route_name.to_string(),
            message: panic_message(payload.as_ref()),
        }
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
