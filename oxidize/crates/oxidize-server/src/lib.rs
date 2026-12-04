//! Mode B ("PHP inside Rust"): a native server in front of the Symfony app.
//!
//! - `#[route]` handlers are served natively, with the Rust `#[listener]`s
//!   applied around them. A request an `access_control` rule may cover is
//!   authorized by Symfony's firewall first (`access.rs`), like a guarded route.
//! - Routes with `#[is_granted]` are served natively when the service secret is
//!   set, after Symfony's firewall authorized them (in the request scope, or by
//!   an authorization replay); without it they go to PHP. Every unknown path goes
//!   to PHP (php-fpm or embedded), so the firewall is never bypassed.
//! - `ctx.service(..)` reaches the Symfony container in a request scope (one
//!   Symfony request held open for the native request, `scope.rs`), or through
//!   the bundle's internal endpoint; external requests to `/_oxidize/*` are refused.

pub mod access;
mod admin;
pub mod fpm;
mod fpm_conn;
pub mod fpm_scope;
pub mod fpm_wire;
pub mod logging;
pub mod metrics;
pub mod protocol;
pub mod scope;
mod server;
pub mod services;

use axum::body::{to_bytes, Body};
use axum::extract::{Path, Request as AxumRequest, State};
use axum::http::{HeaderValue, Method, Response as HttpResponse, StatusCode};
use axum::routing::{any, on, MethodFilter};
use axum::Router;
use oxidize::registry::{self, Route, ScopePolicy};
use oxidize::{NoServices, Request, Response, ServiceBackend};
use std::collections::{BTreeMap, HashMap};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;

pub use fpm::{Fpm, PhpTransport};
pub use scope::scope_refusals;
pub use server::{serve, serve_on, serve_with_shutdown, shutdown_signal};
#[cfg(feature = "embed")]
pub mod embed;

/// Default maximum request body accepted (bytes), `OXIDIZE_MAX_BODY`.
pub const MAX_BODY: usize = 32 * 1024 * 1024;

/// Default `OXIDIZE_SHUTDOWN_TIMEOUT_MS`.
pub const DEFAULT_SHUTDOWN_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

/// Server-wide resource limits (security review MEDIUM 7). Every request
/// body is buffered (and copied once for a request scope), so memory is
/// bounded by about `max_requests * 2 * max_body`.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    /// Requests served at once (`OXIDIZE_MAX_REQUESTS`, default 1024); more
    /// are answered 503 with `Retry-After: 1` right away.
    pub max_requests: usize,
    /// Largest request body (`OXIDIZE_MAX_BODY`, bytes, default 32 MiB): 413.
    pub max_body: usize,
    /// Time to receive a whole request body (`OXIDIZE_BODY_TIMEOUT_MS`,
    /// default 30000): 408 after it.
    pub body_timeout: std::time::Duration,
    /// Time to receive a request head (`OXIDIZE_HEADER_TIMEOUT_MS`, default
    /// 30000), also the idle time of a keep-alive HTTP/1 connection: the
    /// connection is closed after it.
    pub header_timeout: std::time::Duration,
    /// Open client connections (`OXIDIZE_MAX_CONNECTIONS`, default 4096); a
    /// connection accepted beyond it is closed right away (security review 2
    /// LOW 5).
    pub max_connections: usize,
    /// Serve cleartext HTTP/2 (h2c) too (`OXIDIZE_HTTP2=1`; default off: only
    /// HTTP/1.1, whose head and idle time `header_timeout` bounds). With it,
    /// connections are pinged every 20 s (closed when a ping goes unanswered
    /// for 10 s) and carry at most 256 concurrent streams.
    pub http2: bool,
}

impl Default for Limits {
    fn default() -> Self {
        let secs = std::time::Duration::from_secs;
        Self {
            max_requests: 1024,
            max_body: MAX_BODY,
            body_timeout: secs(30),
            header_timeout: secs(30),
            max_connections: 4096,
            http2: false,
        }
    }
}

impl Limits {
    fn from_env() -> Result<Self, String> {
        let num = |key: &str| -> Result<Option<u64>, String> {
            match std::env::var(key) {
                Ok(v) if !v.trim().is_empty() => v
                    .trim()
                    .parse()
                    .map(Some)
                    .map_err(|_| format!("{key}: not a number: {v}")),
                _ => Ok(None),
            }
        };
        let d = Self::default();
        Ok(Self {
            max_requests: num("OXIDIZE_MAX_REQUESTS")?
                .map_or(d.max_requests, |n| n.max(1) as usize),
            max_body: num("OXIDIZE_MAX_BODY")?.map_or(d.max_body, |n| n as usize),
            body_timeout: num("OXIDIZE_BODY_TIMEOUT_MS")?
                .map_or(d.body_timeout, std::time::Duration::from_millis),
            header_timeout: num("OXIDIZE_HEADER_TIMEOUT_MS")?
                .map_or(d.header_timeout, std::time::Duration::from_millis),
            max_connections: num("OXIDIZE_MAX_CONNECTIONS")?
                .map_or(d.max_connections, |n| n.max(1) as usize),
            http2: match std::env::var("OXIDIZE_HTTP2").as_deref().map(str::trim) {
                Ok("1" | "true" | "on") => true,
                Ok("" | "0" | "false" | "off") | Err(_) => false,
                Ok(v) => return Err(format!("OXIDIZE_HTTP2 must be 0 or 1, got \"{v}\"")),
            },
        })
    }
}

/// Reads the whole body within the limits: 413 when too large, 408 when the
/// client is too slow.
async fn read_body(limits: &Limits, body: Body) -> Result<Vec<u8>, HttpResponse<Body>> {
    match tokio::time::timeout(limits.body_timeout, to_bytes(body, limits.max_body)).await {
        Ok(Ok(b)) => Ok(b.to_vec()),
        Ok(Err(_)) => {
            metrics::METRICS.body_too_large.inc();
            Err(status(
                StatusCode::PAYLOAD_TOO_LARGE,
                "request body too large",
            ))
        }
        Err(_) => {
            metrics::METRICS.body_timeout.inc();
            Err(status(
                StatusCode::REQUEST_TIMEOUT,
                "request body not received in time",
            ))
        }
    }
}

/// At most `max_requests` requests at once; the rest get 503 right away.
async fn limit_requests(
    State(slots): State<Arc<tokio::sync::Semaphore>>,
    req: AxumRequest,
    next: axum::middleware::Next,
) -> HttpResponse<Body> {
    let Ok(_slot) = slots.try_acquire() else {
        metrics::METRICS.too_many_requests.inc();
        let mut res = status(
            StatusCode::SERVICE_UNAVAILABLE,
            "Service Unavailable: too many requests, retry later",
        );
        res.headers_mut()
            .insert("retry-after", HeaderValue::from_static("1"));
        return res;
    };
    next.run(req).await
}

/// The outermost layer: request id, log span, in-flight count and the
/// request metrics (route slot from the handler's [`metrics::RouteTag`]).
async fn observe(
    State(in_flight): State<Arc<AtomicUsize>>,
    mut req: AxumRequest,
    next: axum::middleware::Next,
) -> HttpResponse<Body> {
    struct InFlight(Arc<AtomicUsize>);
    impl Drop for InFlight {
        fn drop(&mut self) {
            self.0.fetch_sub(1, Ordering::SeqCst);
            metrics::METRICS.in_flight.fetch_sub(1, Ordering::Relaxed);
        }
    }
    let started = std::time::Instant::now();
    in_flight.fetch_add(1, Ordering::SeqCst);
    metrics::METRICS.in_flight.fetch_add(1, Ordering::Relaxed);
    let _in_flight = InFlight(in_flight);
    let id = logging::request_id(req.headers_mut());
    // Only the id: every field is formatted when the span is created (the
    // method and path are in the access line at debug level).
    let span = tracing::info_span!("request", request_id = id.to_str().unwrap_or_default());
    let (method, path) = if tracing::enabled!(tracing::Level::DEBUG) {
        (req.method().to_string(), req.uri().path().to_string())
    } else {
        Default::default()
    };
    let mut res = tracing::Instrument::instrument(next.run(req), span.clone()).await;
    let tag = res
        .extensions()
        .get::<metrics::RouteTag>()
        .copied()
        .unwrap_or(metrics::OTHER);
    let took = started.elapsed();
    metrics::METRICS.observe(tag, res.status().as_u16(), took);
    if !res.headers().contains_key(logging::REQUEST_ID) {
        res.headers_mut().insert(logging::REQUEST_ID, id);
    }
    span.in_scope(|| {
        tracing::debug!(
            %method,
            path,
            status = res.status().as_u16(),
            micros = took.as_micros() as u64,
            "request served"
        )
    });
    res
}

/// Marks a response with the route slot it is counted under.
fn tagged(mut res: HttpResponse<Body>, tag: metrics::RouteTag) -> HttpResponse<Body> {
    res.extensions_mut().insert(tag);
    res
}

#[derive(Clone, Debug)]
pub struct Config {
    pub listen: SocketAddr,
    /// Health checks and metrics (`OXIDIZE_ADMIN_LISTEN`, see `admin.rs`);
    /// `None` = not served.
    pub admin_listen: Option<SocketAddr>,
    /// How long in-flight requests get to finish after SIGTERM/SIGINT
    /// (`OXIDIZE_SHUTDOWN_TIMEOUT_MS`, default 30000, see `server.rs`).
    pub shutdown_timeout: std::time::Duration,
    /// php-fpm over FastCGI, or an embedded engine (feature `embed`).
    pub php: Arc<dyn PhpTransport>,
    /// Shared secret for the service endpoint; `None` = Rust handlers get no PHP services.
    pub service_secret: Option<String>,
    /// Natively implemented services (e.g. from a Weld container); asked first.
    pub natives: Option<Arc<oxidize::Natives>>,
    /// Enables the PHP control endpoint (header `x-oxidize-admin`):
    /// `POST /admin/php/{op}` on the admin listener (`admin_listen`).
    pub admin_secret: Option<String>,
    /// Also serve the control endpoint on the public port, as
    /// `POST /_oxidize/admin/php/{op}` (`OXIDIZE_ADMIN_PUBLIC=1`; deprecated:
    /// behind a reverse proxy every client shares the proxy's address, so
    /// anyone could trigger the per-address lockout).
    pub admin_public: bool,
    /// php-fpm master pid file, for `reboot_kernel` / `restart_engine` (USR2).
    pub fpm_pid_file: Option<String>,
    /// What native routes without their own `scope = ".."` do when no request
    /// scope can be opened (`OXIDIZE_SCOPE_POLICY`: `fallback`, the default,
    /// or `required`).
    pub scope_policy: ScopePolicy,
    /// Whether native routes without `#[is_granted]` pass Symfony's firewall
    /// first (`OXIDIZE_ACCESS_CONTROL`, see `access.rs`).
    pub access_control: access::AccessControl,
    /// Server-wide resource limits (`OXIDIZE_MAX_REQUESTS`, `OXIDIZE_MAX_BODY`,
    /// `OXIDIZE_BODY_TIMEOUT_MS`).
    pub limits: Limits,
}

impl Config {
    /// Reads `OXIDIZE_LISTEN`, `OXIDIZE_FRONT_CONTROLLER`, `OXIDIZE_SERVICE_SECRET`,
    /// `OXIDIZE_SCOPE_POLICY` (`fallback` or `required`), `OXIDIZE_ACCESS_CONTROL`
    /// (`auto`, `all` or `none`, see `access.rs`), and `OXIDIZE_PHP` =
    /// `fpm` (default; `OXIDIZE_FPM` address) or `embed` (feature `embed`;
    /// `APP_ENV`, `APP_DEBUG`).
    pub fn from_env() -> Result<Self, String> {
        let var = |k: &str, d: &str| std::env::var(k).unwrap_or_else(|_| d.to_string());
        let front = std::env::var("OXIDIZE_FRONT_CONTROLLER")
            .map_err(|_| "OXIDIZE_FRONT_CONTROLLER is required".to_string())?;
        let document_root = std::path::Path::new(&front)
            .parent()
            .map(|p| p.display().to_string())
            .unwrap_or_default();
        let service_secret = std::env::var("OXIDIZE_SERVICE_SECRET")
            .ok()
            .filter(|s| !s.is_empty());
        let admin_listen = match std::env::var("OXIDIZE_ADMIN_LISTEN") {
            Ok(v) if !v.trim().is_empty() => Some(
                v.trim()
                    .parse()
                    .map_err(|e| format!("OXIDIZE_ADMIN_LISTEN: {e}"))?,
            ),
            _ => None,
        };
        let shutdown_timeout = match std::env::var("OXIDIZE_SHUTDOWN_TIMEOUT_MS") {
            Ok(v) if !v.trim().is_empty() => std::time::Duration::from_millis(
                v.trim()
                    .parse()
                    .map_err(|_| format!("OXIDIZE_SHUTDOWN_TIMEOUT_MS: not a number: {v}"))?,
            ),
            _ => DEFAULT_SHUTDOWN_TIMEOUT,
        };
        Ok(Self {
            listen: var("OXIDIZE_LISTEN", "0.0.0.0:8080")
                .parse()
                .map_err(|e| format!("OXIDIZE_LISTEN: {e}"))?,
            admin_listen,
            shutdown_timeout,
            php: php_from_env(front, document_root, service_secret.as_deref())?,
            service_secret,
            natives: None,
            admin_secret: std::env::var("OXIDIZE_ADMIN_SECRET")
                .ok()
                .filter(|s| !s.is_empty()),
            admin_public: match std::env::var("OXIDIZE_ADMIN_PUBLIC")
                .as_deref()
                .map(str::trim)
            {
                Ok("1" | "true" | "on") => true,
                Ok("" | "0" | "false" | "off") | Err(_) => false,
                Ok(v) => return Err(format!("OXIDIZE_ADMIN_PUBLIC must be 0 or 1, got \"{v}\"")),
            },
            fpm_pid_file: std::env::var("OXIDIZE_FPM_PID_FILE")
                .ok()
                .filter(|s| !s.is_empty()),
            scope_policy: scope::policy_from_env()?,
            access_control: access::AccessControl::from_env()?,
            limits: Limits::from_env()?,
        })
    }

    /// Runs a PHP control operation (`scope::CONTROL_OPS`) through the
    /// transport: the programmatic twin of the admin endpoint.
    pub async fn php_control(&self, op: &str) -> Result<Vec<String>, String> {
        let ctx = scope::ControlContext {
            service_secret: self.service_secret.clone(),
            fpm_pid_file: self.fpm_pid_file.clone(),
        };
        self.php.control(op, &ctx).await
    }

    /// Adds natively implemented services, asked before Rust services and PHP.
    pub fn with_natives(mut self, natives: oxidize::Natives) -> Self {
        self.natives = Some(Arc::new(natives));
        self
    }
}

fn php_from_env(
    front: String,
    document_root: String,
    secret: Option<&str>,
) -> Result<Arc<dyn PhpTransport>, String> {
    match std::env::var("OXIDIZE_PHP").as_deref().unwrap_or("fpm") {
        "fpm" => Ok(Arc::new(Fpm {
            // Request scopes need the service secret (the bundle checks it).
            scopes: match secret {
                Some(secret) => fpm_scope::FpmScopes::from_env(secret.to_string())?.map(Arc::new),
                None => None,
            },
            addr: std::env::var("OXIDIZE_FPM")
                .unwrap_or_else(|_| "127.0.0.1:9000".into())
                .parse()
                .map_err(|e| format!("OXIDIZE_FPM: {e}"))?,
            front_controller: front,
            document_root,
        })),
        #[cfg(feature = "embed")]
        "embed" => embed::from_env(&document_root).map(|t| Arc::new(t) as Arc<dyn PhpTransport>),
        #[cfg(not(feature = "embed"))]
        "embed" => {
            Err("OXIDIZE_PHP=embed needs oxidize-server built with the `embed` feature".into())
        }
        other => Err(format!(
            "OXIDIZE_PHP must be \"fpm\" or \"embed\", got \"{other}\""
        )),
    }
}

#[derive(Clone)]
struct AppState {
    config: Arc<Config>,
    known: Arc<services::KnownServices>,
    /// The access_control rules (`access.rs`), fetched on first need.
    access: Arc<access::AccessRules>,
    /// Failed admin secrets per client address (lockout).
    admin: Arc<AdminGuard>,
    /// A graceful shutdown is in progress: not ready (`admin.rs`).
    draining: Arc<AtomicBool>,
    /// Requests being served (the shutdown waits for them).
    in_flight: Arc<AtomicUsize>,
}

fn new_state(config: Config) -> AppState {
    AppState {
        config: Arc::new(config),
        known: Arc::default(),
        access: Arc::default(),
        admin: Arc::default(),
        draining: Arc::default(),
        in_flight: Arc::default(),
    }
}

/// Which routes are served natively. Routes with `#[is_granted]` need the
/// service endpoint (to ask Symfony's firewall); without a secret they go to PHP.
pub fn native_routes(config: &Config) -> Vec<&'static Route> {
    let can_authorize = config.service_secret.is_some();
    registry::routes()
        .into_iter()
        .filter(|r| can_authorize || r.is_granted.is_empty())
        .collect()
}

/// Internal headers are never accepted from outside: `x-oxidize-*`, and
/// every header name with an underscore (as nginx drops them by default) or
/// a dot. PHP sees headers as `HTTP_*` with `-`, `_` and `.` folded (php-fpm
/// registers `$_SERVER` names through `php_register_variable`, which turns
/// `.` into `_`, and keeps the first of two equal names), so
/// `x_oxidize_secret`, `x-oxidize.route` or `content.type` would otherwise
/// reach it as `HTTP_X_OXIDIZE_SECRET`, `HTTP_X_OXIDIZE_ROUTE` (shadowing
/// the server's own header) or `HTTP_CONTENT_TYPE`.
pub fn strip_internal(headers: &mut axum::http::HeaderMap) {
    let internal: Vec<_> = headers
        .keys()
        .filter(|k| {
            let k = k.as_str();
            k.starts_with("x-oxidize-") || k.contains('_') || k.contains('.')
        })
        .cloned()
        .collect();
    for k in internal {
        headers.remove(k);
    }
}

/// Whether a raw request path reaches the bundle's internal endpoints once
/// Symfony decodes it (`/%5Foxidize/..`, `/index.php/_oxidize/..`): those
/// are never proxied from outside.
pub fn internal_path(raw: &str) -> bool {
    // Leading slashes repeated (`//_oxidize`, `//host/..` that a URL parser
    // reads as an authority) count as one (security review 2 LOW 3).
    fn trim(p: &[u8]) -> &[u8] {
        let n = p.iter().take_while(|b| **b == b'/').count();
        &p[n..]
    }
    fn internal(p: &[u8]) -> bool {
        let p = trim(p);
        p.strip_prefix(b"index.php")
            .map_or(p, trim)
            .starts_with(b"_oxidize")
    }
    let decoded = access::raw_percent_decode(raw).to_ascii_lowercase();
    // `//evil/_oxidize/..`: also the path after what parse_url() takes for a host.
    let after_authority = decoded
        .strip_prefix(b"//")
        .and_then(|rest| rest.iter().position(|b| *b == b'/').map(|i| &rest[i..]));
    internal(&decoded) || after_authority.is_some_and(internal)
}

/// Every header as (name, value) pairs (repeated names repeated).
fn header_pairs(headers: &axum::http::HeaderMap) -> Vec<(String, String)> {
    headers
        .iter()
        .filter_map(|(n, v)| {
            v.to_str()
                .ok()
                .map(|v| (n.as_str().to_string(), v.to_string()))
        })
        .collect()
}

fn credentials(headers: &axum::http::HeaderMap) -> Vec<(String, String)> {
    services::CREDENTIAL_HEADERS
        .iter()
        .flat_map(|name| {
            headers
                .get_all(*name)
                .iter()
                .filter_map(move |v| v.to_str().ok().map(|v| (name.to_string(), v.to_string())))
        })
        .collect()
}

fn method_filter(methods: &[&str]) -> Option<MethodFilter> {
    let mut filter: Option<MethodFilter> = None;
    for m in methods {
        let f = match m.to_ascii_uppercase().as_str() {
            "GET" => MethodFilter::GET,
            "HEAD" => MethodFilter::HEAD,
            "POST" => MethodFilter::POST,
            "PUT" => MethodFilter::PUT,
            "PATCH" => MethodFilter::PATCH,
            "DELETE" => MethodFilter::DELETE,
            "OPTIONS" => MethodFilter::OPTIONS,
            // A method axum cannot filter (PURGE, ...): the handler checks them all.
            _ => return None,
        };
        filter = Some(filter.map_or(f, |acc| acc.or(f)));
    }
    filter
}

/// Whether a route with these methods (empty = any, as in Symfony) serves
/// `method`; HEAD is served by GET routes, as by Symfony.
fn method_allowed(allowed: &[&str], method: &Method) -> bool {
    allowed.is_empty()
        || allowed.iter().any(|m| {
            m.eq_ignore_ascii_case(method.as_str())
                || (*method == Method::HEAD && m.eq_ignore_ascii_case("GET"))
        })
}

fn method_not_allowed(allowed: &[&str]) -> HttpResponse<Body> {
    let mut res = status(StatusCode::METHOD_NOT_ALLOWED, "");
    if let Ok(v) = HeaderValue::from_str(
        &allowed
            .iter()
            .map(|m| m.to_ascii_uppercase())
            .collect::<Vec<_>>()
            .join(", "),
    ) {
        res.headers_mut().insert("allow", v);
    }
    res
}

/// Failed `x-oxidize-admin` attempts per client address: after
/// [`ADMIN_MAX_FAILURES`] within [`ADMIN_LOCKOUT`] the address gets 429 for
/// that long, also with the right secret.
pub const ADMIN_MAX_FAILURES: u32 = 10;
pub const ADMIN_LOCKOUT: std::time::Duration = std::time::Duration::from_secs(60);

#[derive(Default)]
struct AdminGuard(std::sync::Mutex<HashMap<std::net::IpAddr, (u32, std::time::Instant)>>);

impl AdminGuard {
    fn locked(&self, ip: std::net::IpAddr) -> bool {
        let map = self.0.lock().unwrap_or_else(|p| p.into_inner());
        map.get(&ip)
            .is_some_and(|(n, at)| *n >= ADMIN_MAX_FAILURES && at.elapsed() < ADMIN_LOCKOUT)
    }

    fn failed(&self, ip: std::net::IpAddr) {
        let mut map = self.0.lock().unwrap_or_else(|p| p.into_inner());
        if map.len() >= 4096 {
            map.retain(|_, (_, at)| at.elapsed() < ADMIN_LOCKOUT); // bounded memory
        }
        let entry = map.entry(ip).or_insert((0, std::time::Instant::now()));
        if entry.1.elapsed() >= ADMIN_LOCKOUT {
            *entry = (0, std::time::Instant::now());
        }
        entry.0 += 1;
        entry.1 = std::time::Instant::now();
    }

    fn succeeded(&self, ip: std::net::IpAddr) {
        self.0.lock().unwrap_or_else(|p| p.into_inner()).remove(&ip);
    }
}

/// Builds the router: native routes first, php-fpm as the fallback.
pub fn router(config: Config) -> Router {
    router_with(new_state(config))
}

fn router_with(state: AppState) -> Router {
    let mut app = Router::new();
    for route in native_routes(&state.config) {
        let name = route.name;
        let guarded = !route.is_granted.is_empty();
        let required = route.scope.resolve(state.config.scope_policy) == ScopePolicy::Required;
        let allowed = route.methods;
        let tag = metrics::METRICS.route_tag(name);
        let handler = move |State(s): State<AppState>,
                            Path(params): Path<HashMap<String, String>>,
                            req: AxumRequest| async move {
            if !method_allowed(allowed, req.method()) {
                return tagged(method_not_allowed(allowed), tag);
            }
            tagged(native(s, name, guarded, required, params, req).await, tag)
        };
        app = match method_filter(route.methods) {
            Some(filter) => app.route(route.path, on(filter, handler)),
            None => app.route(route.path, any(handler)),
        };
    }
    let slots = Arc::new(tokio::sync::Semaphore::new(
        state.config.limits.max_requests,
    ));
    let in_flight = state.in_flight.clone();
    // The control endpoint lives on the admin listener (security review 2
    // LOW 6); on the public port only when explicitly kept (deprecated).
    if state.config.admin_public {
        app = app.route(
            "/_oxidize/admin/php/{op}",
            on(
                MethodFilter::POST,
                |s: State<AppState>, op: Path<String>, req: AxumRequest| async move {
                    tagged(admin(s, op, req).await, metrics::INTERNAL)
                },
            ),
        );
    }
    app.route(
        "/_oxidize/{*rest}",
        any(|| async { tagged(status(StatusCode::NOT_FOUND, ""), metrics::INTERNAL) }),
    )
    .fallback(proxy)
    .with_state(state)
    .layer(axum::middleware::from_fn_with_state(slots, limit_requests))
    .layer(axum::middleware::from_fn_with_state(in_flight, observe))
}

/// The admin listener's router (`OXIDIZE_ADMIN_LISTEN`, see `admin.rs`):
/// health, readiness, metrics and the PHP control endpoint, on a state of
/// its own (`serve*` share one state between both listeners).
pub fn admin_router(config: Config) -> Router {
    admin::router(new_state(config))
}

/// `POST /admin/php/{op}` on the admin listener (and, when
/// `OXIDIZE_ADMIN_PUBLIC=1`, `POST /_oxidize/admin/php/{op}` on the public
/// port): PHP control operations, never proxied to PHP. 404 when
/// `OXIDIZE_ADMIN_SECRET` is unset, 401 without the header, 403 with a wrong
/// one.
pub(crate) async fn admin(
    State(s): State<AppState>,
    Path(op): Path<String>,
    req: AxumRequest,
) -> HttpResponse<Body> {
    let Some(secret) = s.config.admin_secret.as_deref() else {
        return status(StatusCode::NOT_FOUND, "");
    };
    let (parts, _) = req.into_parts();
    let ip = peer_of(&parts).map_or(std::net::IpAddr::from([0, 0, 0, 0]), |p| p.ip());
    if s.admin.locked(ip) {
        let mut res = status(
            StatusCode::TOO_MANY_REQUESTS,
            "too many wrong admin secrets, retry later",
        );
        res.headers_mut()
            .insert("retry-after", HeaderValue::from(ADMIN_LOCKOUT.as_secs()));
        return res;
    }
    let Some(given) = parts
        .headers
        .get(scope::ADMIN_HEADER)
        .and_then(|v| v.to_str().ok())
    else {
        s.admin.failed(ip);
        return status(StatusCode::UNAUTHORIZED, "missing admin secret");
    };
    if !scope::same_secret(given, secret) {
        s.admin.failed(ip);
        return status(StatusCode::FORBIDDEN, "wrong admin secret");
    }
    s.admin.succeeded(ip);
    if !scope::CONTROL_OPS.contains(&op.as_str()) {
        return json_status(
            StatusCode::BAD_REQUEST,
            serde_json::json!({ "ok": false, "error": format!("unknown operation \"{op}\"") }),
        );
    }
    let result = s.config.php_control(&op).await;
    if matches!(
        op.as_str(),
        "clear_cache" | "reboot_kernel" | "restart_engine"
    ) {
        s.access.forget().await; // the access_control rules may have changed
    }
    match result {
        Ok(results) => json_status(
            StatusCode::OK,
            serde_json::json!({ "ok": true, "op": op, "results": results }),
        ),
        Err(e) => json_status(
            StatusCode::INTERNAL_SERVER_ERROR,
            serde_json::json!({ "ok": false, "op": op, "error": e }),
        ),
    }
}

fn json_status(code: StatusCode, body: serde_json::Value) -> HttpResponse<Body> {
    let mut res = status(code, &body.to_string());
    res.headers_mut()
        .insert("content-type", HeaderValue::from_static("application/json"));
    res
}

/// The client's address (axum's `ConnectInfo`, set by [`serve`]); `None`
/// when the router runs without it (tests, a custom server).
pub fn peer_of(parts: &axum::http::request::Parts) -> Option<SocketAddr> {
    parts
        .extensions
        .get::<axum::extract::ConnectInfo<SocketAddr>>()
        .map(|c| c.0)
}

async fn proxy(State(s): State<AppState>, req: AxumRequest) -> HttpResponse<Body> {
    let (mut parts, body) = req.into_parts();
    if internal_path(parts.uri.path()) {
        return tagged(status(StatusCode::NOT_FOUND, ""), metrics::INTERNAL);
    }
    strip_internal(&mut parts.headers);
    let body = match read_body(&s.config.limits, body).await {
        Ok(b) => b,
        Err(res) => return tagged(res, metrics::PROXIED),
    };
    tagged(forward(&s.config, &parts, body).await, metrics::PROXIED)
}

/// Sends the request to PHP as is (internal headers already stripped).
async fn forward(
    config: &Config,
    parts: &axum::http::request::Parts,
    body: Vec<u8>,
) -> HttpResponse<Body> {
    let uri = parts
        .uri
        .path_and_query()
        .map(|p| p.as_str().to_string())
        .unwrap_or_else(|| "/".into());
    let headers: Vec<(String, String)> = parts
        .headers
        .iter()
        .filter_map(|(n, v)| {
            v.to_str()
                .ok()
                .map(|v| (n.as_str().to_string(), v.to_string()))
        })
        .collect();
    match config
        .php
        .send(parts.method.as_str(), &uri, &headers, body, peer_of(parts))
        .await
    {
        Ok(reply) => reply.into_http(),
        Err(e) => internal_error(StatusCode::BAD_GATEWAY, &e),
    }
}

/// Converts the incoming request into the transport-agnostic `Request`.
pub fn to_oxidize_request(
    method: &Method,
    path: &str,
    query: Option<&str>,
    headers: &axum::http::HeaderMap,
    body: Vec<u8>,
    params: HashMap<String, String>,
) -> Request {
    let mut h = BTreeMap::new();
    for (name, value) in headers {
        if let Ok(v) = value.to_str() {
            h.entry(name.as_str().to_ascii_lowercase())
                .and_modify(|e: &mut String| {
                    e.push_str(", ");
                    e.push_str(v);
                })
                .or_insert_with(|| v.to_string());
        }
    }
    Request {
        method: method.as_str().to_string(),
        path: path.to_string(),
        query: query.map(parse_query).unwrap_or_default(),
        headers: h,
        body: body.into(),
        params: params.into_iter().collect(),
        user: None,
    }
}

fn parse_query(q: &str) -> BTreeMap<String, String> {
    q.split('&')
        .filter(|p| !p.is_empty())
        .map(|p| {
            let (k, v) = p.split_once('=').unwrap_or((p, ""));
            (percent_decode(k), percent_decode(v))
        })
        .collect()
}

pub fn percent_decode(s: &str) -> String {
    fn hex(b: u8) -> Option<u8> {
        match b {
            b'0'..=b'9' => Some(b - b'0'),
            b'a'..=b'f' => Some(b - b'a' + 10),
            b'A'..=b'F' => Some(b - b'A' + 10),
            _ => None,
        }
    }
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => out.push(b' '),
            b'%' => match (
                bytes.get(i + 1).copied().and_then(hex),
                bytes.get(i + 2).copied().and_then(hex),
            ) {
                (Some(h), Some(l)) => {
                    out.push(h * 16 + l);
                    i += 2;
                }
                _ => out.push(b'%'),
            },
            b => out.push(b),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Runs request listeners, the handler and response listeners (see `oxidize::pipeline`).
pub fn run_native(route_name: &str, req: Request, backend: &dyn ServiceBackend) -> Response {
    oxidize::pipeline::run(route_name, req, backend)
}

enum Authorization {
    Granted(Option<oxidize::User>, Vec<(String, String)>),
    Answer(HttpResponse<Body>),
}

/// Replays the request (no body) with the authorize secret (see
/// `services::authorize_replay`).
async fn authorize(
    config: &Config,
    secret: &str,
    parts: &axum::http::request::Parts,
    expected: services::Expected<'_>,
) -> Authorization {
    let uri = parts
        .uri
        .path_and_query()
        .map(|p| p.as_str().to_string())
        .unwrap_or_else(|| "/".into());
    match services::authorize_replay(
        &*config.php,
        secret,
        parts.method.as_str(),
        &uri,
        &header_pairs(&parts.headers),
        peer_of(parts),
        expected,
    )
    .await
    {
        Ok(services::Replay::Granted(user, cookies)) => Authorization::Granted(user, cookies),
        Ok(services::Replay::Answer(reply)) => Authorization::Answer(reply.into_http()),
        Err(e) => Authorization::Answer(internal_error(StatusCode::BAD_GATEWAY, &e)),
    }
}

/// Whether Symfony's firewall must authorize this request (see `access.rs`).
async fn firewall_required(s: &AppState, parts: &axum::http::request::Parts, body: &[u8]) -> bool {
    match s.config.access_control {
        access::AccessControl::All => true,
        access::AccessControl::None => false,
        access::AccessControl::Auto => match s
            .access
            .get(&*s.config.php, s.config.service_secret.as_deref())
            .await
        {
            Some(map) => {
                map.guarded(parts.method.as_str(), parts.uri.path())
                    || (!map.is_empty() && method_override_suspected(parts, body))
            }
            None => true, // the rules are unknown: fail closed
        },
    }
}

/// Whether Symfony may see another method than the real one: a POST with
/// `X-HTTP-Method-Override`, or with something like `_method` in its query
/// or form body (`framework.http_method_override`; PHP's `parse_str` also
/// turns `.method` or `%5Fmethod` into `_method`, so any "method" counts).
/// The rules were evaluated for the real method, so such a request passes
/// the firewall, where the bundle refuses a real override (400, security
/// review 2 HIGH 1); a false alarm only costs the authorization.
pub fn method_override_suspected(parts: &axum::http::request::Parts, body: &[u8]) -> bool {
    if parts.method != Method::POST {
        return false;
    }
    let mentions = |raw: &[u8]| {
        access::raw_percent_decode(&String::from_utf8_lossy(raw))
            .windows(6)
            .any(|w| w.eq_ignore_ascii_case(b"method"))
    };
    let form = parts
        .headers
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .map(str::to_ascii_lowercase)
        .is_some_and(|t| {
            t.starts_with("application/x-www-form-urlencoded")
                || t.starts_with("multipart/form-data")
        });
    parts.headers.contains_key("x-http-method-override")
        || parts.uri.query().is_some_and(|q| mentions(q.as_bytes()))
        || (form && mentions(body))
}

async fn native(
    s: AppState,
    name: &'static str,
    guarded: bool,
    required: bool,
    params: HashMap<String, String>,
    req: AxumRequest,
) -> HttpResponse<Body> {
    let (mut parts, body) = req.into_parts();
    strip_internal(&mut parts.headers);
    let body = match read_body(&s.config.limits, body).await {
        Ok(b) => b,
        Err(res) => return res,
    };
    let config = s.config.clone();
    let known = s.known.clone();
    // HIGH 2: a route without #[is_granted] under an access_control rule is
    // authorized by Symfony's firewall before its handler runs, as in mode A.
    let guarded = guarded || firewall_required(&s, &parts, &body).await;
    let uri = parts
        .uri
        .path_and_query()
        .map(|p| p.as_str().to_string())
        .unwrap_or_else(|| "/".into());
    let is_granted: Vec<String> = registry::routes()
        .into_iter()
        .find(|r| r.name == name)
        .map(|r| r.is_granted.iter().map(|s| s.to_string()).collect())
        .unwrap_or_default();
    let scope_parts = scope::ScopeParts {
        method: parts.method.as_str().to_string(),
        uri,
        headers: parts
            .headers
            .iter()
            .filter_map(|(n, v)| {
                v.to_str()
                    .ok()
                    .map(|v| (n.as_str().to_string(), v.to_string()))
            })
            .collect(),
        body: body.clone(),
        route: name.to_string(),
        is_granted: is_granted.clone(),
        peer: peer_of(&parts),
        params: params.iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
    };
    if let Some(php_scope) = config.php.open_scope(scope_parts) {
        let request = to_oxidize_request(
            &parts.method,
            parts.uri.path(),
            parts.uri.query(),
            &parts.headers,
            body,
            params,
        );
        return native_scoped(config, name, guarded, required, request, php_scope).await;
    }
    if required {
        let why = "request scopes are off (OXIDIZE_FPM_SCOPES=0, no OXIDIZE_SERVICE_SECRET, or a transport without scopes)";
        return scope::unavailable(name, why);
    }
    let (user, mut relayed) = match (guarded, &config.service_secret) {
        (true, Some(secret)) => match authorize(
            &config,
            secret,
            &parts,
            services::Expected {
                route: name,
                is_granted: &is_granted,
            },
        )
        .await
        {
            Authorization::Granted(user, relayed) => (user, relayed),
            Authorization::Answer(res) => return res,
        },
        // Without the secret there is no replay: Symfony serves the route
        // (RustController), firewall included.
        (true, None) => return forward(&config, &parts, body).await,
        (false, _) => (None, Vec::new()),
    };
    let mut request = to_oxidize_request(
        &parts.method,
        parts.uri.path(),
        parts.uri.query(),
        &parts.headers,
        body,
        params,
    );
    request.user = user;
    let creds = credentials(&parts.headers);
    let peer = peer_of(&parts);
    let runtime = tokio::runtime::Handle::current();
    let span = tracing::Span::current();
    let joined = tokio::task::spawn_blocking(move || {
        let _span = span.enter();
        let empty = oxidize::Natives::new();
        let natives: &oxidize::Natives = config.natives.as_deref().unwrap_or(&empty);
        let rust = oxidize::services::RustServices;
        match &config.service_secret {
            Some(secret) => {
                let php = services::EndpointServices::new(
                    config.php.clone(),
                    secret.clone(),
                    runtime,
                    creds,
                    known,
                )
                .with_peer(peer);
                let counted = metrics::CountCalls::new(&php);
                let res = run_native(
                    name,
                    request,
                    &oxidize::ChainBackend::new(vec![natives, &rust, &counted]),
                );
                counted.record();
                (res, php.take_relayed(), php.mismatch())
            }
            None => (
                run_native(
                    name,
                    request,
                    &oxidize::ChainBackend::new(vec![natives, &rust, &NoServices]),
                ),
                Vec::new(),
                None,
            ),
        }
    })
    .await;
    match joined {
        // The bundle speaks another protocol: never the handler's output.
        Ok((_, _, Some(mismatch))) => internal_error(StatusCode::BAD_GATEWAY, &mismatch),
        Ok((res, more, None)) => {
            let mut out = to_http(res);
            out.headers_mut()
                .insert("x-oxidize-mode", HeaderValue::from_static("native"));
            // Set-Cookie and Symfony's caching decision, as from a scope
            // (security review 2 MEDIUM 1); a cookie makes the response private.
            relayed.extend(more);
            if relayed
                .iter()
                .any(|(n, _)| n.eq_ignore_ascii_case("set-cookie"))
            {
                relayed.push((
                    "Cache-Control".into(),
                    services::PRIVATE_CACHE_CONTROL.into(),
                ));
            }
            scope::apply_relayed(&mut out, relayed);
            out
        }
        Err(e) => handler_failed(e),
    }
}

/// Native route with a request scope: the handler's PHP calls (and the
/// authorization of a guarded route) share one PHP request. A required scope
/// is opened before the handler runs, and its handler never runs without it.
async fn native_scoped(
    config: Arc<Config>,
    name: &'static str,
    guarded: bool,
    required: bool,
    mut request: Request,
    php_scope: Box<dyn scope::PhpScope>,
) -> HttpResponse<Body> {
    let span = tracing::Span::current();
    let joined = tokio::task::spawn_blocking(move || {
        let _span = span.enter();
        if required {
            match php_scope.require() {
                Ok(scope::ScopeAuth::Granted(user)) if guarded => request.user = user,
                Ok(scope::ScopeAuth::Granted(_)) => {}
                Ok(scope::ScopeAuth::Answer(reply)) => return Err(reply.into_http()),
                Err(e) => return Err(scope::unavailable(name, &e)),
            }
        } else if guarded {
            match php_scope.authorize() {
                Ok(scope::ScopeAuth::Granted(user)) => request.user = user,
                Ok(scope::ScopeAuth::Answer(reply)) => return Err(reply.into_http()),
                // No PHP worker/thread could authorize it in time: retry later.
                Err(e) => return Err(scope::busy(&e)),
            }
        }
        let empty = oxidize::Natives::new();
        let natives: &oxidize::Natives = config.natives.as_deref().unwrap_or(&empty);
        let rust = oxidize::services::RustServices;
        let php = metrics::CountCalls::new(&*php_scope);
        let res = run_native(
            name,
            request,
            &oxidize::ChainBackend::new(vec![natives, &rust, &php]),
        );
        php.record();
        // A scope opened lazily (by the handler's first PHP call) that Symfony
        // refused: its answer goes to the client, never the handler's output.
        if let Some(answer) = php_scope.answer() {
            drop(php_scope.finish());
            return Err(answer.into_http());
        }
        Ok((res, php_scope.finish()))
    })
    .await;
    match joined {
        Ok(Ok((res, relayed))) => {
            let mut out = to_http(res);
            out.headers_mut()
                .insert("x-oxidize-mode", HeaderValue::from_static("native"));
            // Set-Cookie, Symfony's caching decision, Vary (see scope::relayed_headers).
            scope::apply_relayed(&mut out, relayed);
            out
        }
        Ok(Err(answer)) => answer,
        Err(e) => handler_failed(e),
    }
}

/// 500 for a handler task that panicked (or was cancelled).
fn handler_failed(e: tokio::task::JoinError) -> HttpResponse<Body> {
    if e.is_panic() {
        metrics::METRICS.panics.inc();
    }
    internal_error(
        StatusCode::INTERNAL_SERVER_ERROR,
        &format!("handler task failed: {e}"),
    )
}

pub fn to_http(res: Response) -> HttpResponse<Body> {
    let mut out = HttpResponse::new(Body::from(res.body.into_bytes()));
    *out.status_mut() =
        StatusCode::from_u16(res.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    for (name, value) in res.headers {
        if let (Ok(n), Ok(v)) = (
            axum::http::HeaderName::try_from(name),
            HeaderValue::from_str(&value),
        ) {
            out.headers_mut().insert(n, v);
        }
    }
    out
}

fn status(code: StatusCode, message: &str) -> HttpResponse<Body> {
    let mut res = HttpResponse::new(Body::from(message.to_string()));
    *res.status_mut() = code;
    res
}

/// A 5xx whose detail (php-fpm address, transport or panic message) goes to
/// stderr; the client gets only the reason phrase unless `OXIDIZE_DEBUG_ERRORS`
/// is on (see `oxidize::debug_errors`).
fn internal_error(code: StatusCode, detail: &str) -> HttpResponse<Body> {
    tracing::error!(status = code.as_u16(), "{} {detail}", code.as_u16());
    if oxidize::debug_errors() {
        return status(code, detail);
    }
    status(code, code.canonical_reason().unwrap_or("Error"))
}
