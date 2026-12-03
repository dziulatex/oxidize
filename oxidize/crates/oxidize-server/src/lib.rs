//! Mode B ("PHP inside Rust"): a native server in front of the Symfony app.
//!
//! - `#[route]` handlers without `#[is_granted]` are served natively, with the
//!   Rust `#[listener]`s applied around them.
//! - Routes with `#[is_granted]` and every unknown path go to PHP (php-fpm or embedded), where
//!   Symfony (and the Oxidize extension, if loaded) handles them as in mode A,
//!   so the firewall is never bypassed.
//! - `ctx.service(..)` reaches the Symfony container through the bundle's
//!   internal endpoint; external requests to `/_oxidize/*` are refused.

pub mod fpm;
pub mod scope;
pub mod services;

use axum::body::{to_bytes, Body};
use axum::extract::{Path, Request as AxumRequest, State};
use axum::http::{HeaderValue, Method, Response as HttpResponse, StatusCode};
use axum::routing::{any, on, MethodFilter};
use axum::Router;
use oxidize::registry::{self, Route};
use oxidize::{NoServices, Request, Response, ServiceBackend};
use std::collections::{BTreeMap, HashMap};
use std::net::SocketAddr;
use std::sync::Arc;

pub use fpm::{Fpm, PhpTransport};
#[cfg(feature = "embed")]
pub mod embed;

/// Maximum request body accepted (bytes).
pub const MAX_BODY: usize = 32 * 1024 * 1024;

#[derive(Clone, Debug)]
pub struct Config {
    pub listen: SocketAddr,
    /// php-fpm over FastCGI, or an embedded engine (feature `embed`).
    pub php: Arc<dyn PhpTransport>,
    /// Shared secret for the service endpoint; `None` = Rust handlers get no PHP services.
    pub service_secret: Option<String>,
    /// Natively implemented services (e.g. from a Weld container); asked first.
    pub natives: Option<Arc<oxidize::Natives>>,
    /// Enables `POST /_oxidize/admin/php/{op}` (header `x-oxidize-admin`).
    pub admin_secret: Option<String>,
    /// php-fpm master pid file, for `reboot_kernel` / `restart_engine` (USR2).
    pub fpm_pid_file: Option<String>,
}

impl Config {
    /// Reads `OXIDIZE_LISTEN`, `OXIDIZE_FRONT_CONTROLLER`, `OXIDIZE_SERVICE_SECRET`,
    /// and `OXIDIZE_PHP` = `fpm` (default; `OXIDIZE_FPM` address) or `embed`
    /// (feature `embed`; `APP_ENV`, `APP_DEBUG`).
    pub fn from_env() -> Result<Self, String> {
        let var = |k: &str, d: &str| std::env::var(k).unwrap_or_else(|_| d.to_string());
        let front = std::env::var("OXIDIZE_FRONT_CONTROLLER").map_err(|_| "OXIDIZE_FRONT_CONTROLLER is required".to_string())?;
        let document_root = std::path::Path::new(&front).parent().map(|p| p.display().to_string()).unwrap_or_default();
        Ok(Self {
            listen: var("OXIDIZE_LISTEN", "0.0.0.0:8080").parse().map_err(|e| format!("OXIDIZE_LISTEN: {e}"))?,
            php: php_from_env(front, document_root)?,
            service_secret: std::env::var("OXIDIZE_SERVICE_SECRET").ok().filter(|s| !s.is_empty()),
            natives: None,
            admin_secret: std::env::var("OXIDIZE_ADMIN_SECRET").ok().filter(|s| !s.is_empty()),
            fpm_pid_file: std::env::var("OXIDIZE_FPM_PID_FILE").ok().filter(|s| !s.is_empty()),
        })
    }

    /// Runs a PHP control operation (`scope::CONTROL_OPS`) through the
    /// transport: the programmatic twin of the admin endpoint.
    pub async fn php_control(&self, op: &str) -> Result<Vec<String>, String> {
        let ctx = scope::ControlContext { service_secret: self.service_secret.clone(), fpm_pid_file: self.fpm_pid_file.clone() };
        self.php.control(op, &ctx).await
    }

    /// Adds natively implemented services, asked before Rust services and PHP.
    pub fn with_natives(mut self, natives: oxidize::Natives) -> Self {
        self.natives = Some(Arc::new(natives));
        self
    }
}

fn php_from_env(front: String, document_root: String) -> Result<Arc<dyn PhpTransport>, String> {
    match std::env::var("OXIDIZE_PHP").as_deref().unwrap_or("fpm") {
        "fpm" => Ok(Arc::new(Fpm {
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
        "embed" => Err("OXIDIZE_PHP=embed needs oxidize-server built with the `embed` feature".into()),
        other => Err(format!("OXIDIZE_PHP must be \"fpm\" or \"embed\", got \"{other}\"")),
    }
}

#[derive(Clone)]
struct AppState {
    config: Arc<Config>,
    known: Arc<services::KnownServices>,
}

/// Which routes are served natively. Routes with `#[is_granted]` need the
/// service endpoint (to ask Symfony's firewall); without a secret they go to PHP.
pub fn native_routes(config: &Config) -> Vec<&'static Route> {
    let can_authorize = config.service_secret.is_some();
    registry::routes().into_iter().filter(|r| can_authorize || r.is_granted.is_empty()).collect()
}

/// Internal headers are never accepted from outside.
fn strip_internal(headers: &mut axum::http::HeaderMap) {
    let internal: Vec<_> = headers.keys().filter(|k| k.as_str().starts_with("x-oxidize-")).cloned().collect();
    for k in internal {
        headers.remove(k);
    }
}

fn credentials(headers: &axum::http::HeaderMap) -> Vec<(String, String)> {
    services::CREDENTIAL_HEADERS
        .iter()
        .flat_map(|name| headers.get_all(*name).iter().filter_map(move |v| v.to_str().ok().map(|v| (name.to_string(), v.to_string()))))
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
            _ => continue,
        };
        filter = Some(filter.map_or(f, |acc| acc.or(f)));
    }
    filter
}

/// Builds the router: native routes first, php-fpm as the fallback.
pub fn router(config: Config) -> Router {
    let state = AppState { config: Arc::new(config), known: Arc::default() };
    let mut app = Router::new();
    for route in native_routes(&state.config) {
        let name = route.name;
        let guarded = !route.is_granted.is_empty();
        let handler = move |State(s): State<AppState>, Path(params): Path<HashMap<String, String>>, req: AxumRequest| async move {
            native(s, name, guarded, params, req).await
        };
        app = match method_filter(route.methods) {
            Some(filter) => app.route(route.path, on(filter, handler)),
            None => app.route(route.path, any(handler)),
        };
    }
    app.route("/_oxidize/admin/php/{op}", on(MethodFilter::POST, admin))
        .route("/_oxidize/{*rest}", any(|| async { StatusCode::NOT_FOUND }))
        .fallback(proxy)
        .with_state(state)
}

/// `POST /_oxidize/admin/php/{op}`: PHP control operations, never proxied to
/// PHP. 404 when `OXIDIZE_ADMIN_SECRET` is unset, 401 without the header, 403
/// with a wrong one.
async fn admin(State(s): State<AppState>, Path(op): Path<String>, headers: axum::http::HeaderMap) -> HttpResponse<Body> {
    let Some(secret) = s.config.admin_secret.as_deref() else {
        return status(StatusCode::NOT_FOUND, "");
    };
    let Some(given) = headers.get(scope::ADMIN_HEADER).and_then(|v| v.to_str().ok()) else {
        return status(StatusCode::UNAUTHORIZED, "missing admin secret");
    };
    if !scope::same_secret(given, secret) {
        return status(StatusCode::FORBIDDEN, "wrong admin secret");
    }
    if !scope::CONTROL_OPS.contains(&op.as_str()) {
        return json_status(StatusCode::BAD_REQUEST, serde_json::json!({ "ok": false, "error": format!("unknown operation \"{op}\"") }));
    }
    match s.config.php_control(&op).await {
        Ok(results) => json_status(StatusCode::OK, serde_json::json!({ "ok": true, "op": op, "results": results })),
        Err(e) => json_status(StatusCode::INTERNAL_SERVER_ERROR, serde_json::json!({ "ok": false, "op": op, "error": e })),
    }
}

fn json_status(code: StatusCode, body: serde_json::Value) -> HttpResponse<Body> {
    let mut res = status(code, &body.to_string());
    res.headers_mut().insert("content-type", HeaderValue::from_static("application/json"));
    res
}

pub async fn serve(config: Config) -> std::io::Result<()> {
    let listener = tokio::net::TcpListener::bind(config.listen).await?;
    eprintln!(
        "oxidize-server on http://{} ({} native routes, fallback {})",
        config.listen,
        native_routes(&config).len(),
        config.php.describe()
    );
    axum::serve(listener, router(config)).await
}

async fn proxy(State(s): State<AppState>, req: AxumRequest) -> HttpResponse<Body> {
    let (mut parts, body) = req.into_parts();
    strip_internal(&mut parts.headers);
    let body = match to_bytes(body, MAX_BODY).await {
        Ok(b) => b.to_vec(),
        Err(_) => return status(StatusCode::PAYLOAD_TOO_LARGE, "request body too large"),
    };
    let uri = parts.uri.path_and_query().map(|p| p.as_str().to_string()).unwrap_or_else(|| "/".into());
    let headers: Vec<(String, String)> = parts
        .headers
        .iter()
        .filter_map(|(n, v)| v.to_str().ok().map(|v| (n.as_str().to_string(), v.to_string())))
        .collect();
    match s.config.php.send(parts.method.as_str(), &uri, &headers, body).await {
        Ok(reply) => reply.into_http(),
        Err(e) => status(StatusCode::BAD_GATEWAY, &e),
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
            b'%' => match (bytes.get(i + 1).copied().and_then(hex), bytes.get(i + 2).copied().and_then(hex)) {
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
    Granted(Option<oxidize::User>, Vec<String>),
    Answer(HttpResponse<Body>),
}

/// Replays the request (no body) with the authorize secret: Symfony's router and
/// firewall run for the real path; AuthorizeListener answers with the user, or
/// Symfony answers 401/403/redirect, which is relayed as is.
async fn authorize(config: &Config, secret: &str, parts: &axum::http::request::Parts) -> Authorization {
    let uri = parts.uri.path_and_query().map(|p| p.as_str().to_string()).unwrap_or_else(|| "/".into());
    let mut headers = credentials(&parts.headers);
    headers.push((services::AUTHORIZE_HEADER.to_string(), secret.to_string()));
    let reply = match config.php.send(parts.method.as_str(), &uri, &headers, Vec::new()).await {
        Ok(r) => r,
        Err(e) => return Authorization::Answer(status(StatusCode::BAD_GATEWAY, &e)),
    };
    let cookies: Vec<String> =
        reply.headers.iter().filter(|(n, _)| n.eq_ignore_ascii_case("set-cookie")).map(|(_, v)| v.clone()).collect();
    if reply.status == 200 {
        if let Ok(v) = serde_json::from_slice::<serde_json::Value>(&reply.body) {
            if v["granted"].as_bool() == Some(true) {
                let user = serde_json::from_value(v["user"].clone()).ok().flatten();
                return Authorization::Granted(user, cookies);
            }
        }
    }
    Authorization::Answer(reply.into_http())
}

async fn native(
    s: AppState,
    name: &'static str,
    guarded: bool,
    params: HashMap<String, String>,
    req: AxumRequest,
) -> HttpResponse<Body> {
    let (mut parts, body) = req.into_parts();
    strip_internal(&mut parts.headers);
    let body = match to_bytes(body, MAX_BODY).await {
        Ok(b) => b.to_vec(),
        Err(_) => return status(StatusCode::PAYLOAD_TOO_LARGE, "request body too large"),
    };
    let config = s.config.clone();
    let known = s.known.clone();
    let uri = parts.uri.path_and_query().map(|p| p.as_str().to_string()).unwrap_or_else(|| "/".into());
    let scope_parts = scope::ScopeParts {
        method: parts.method.as_str().to_string(),
        uri,
        headers: parts.headers.iter().filter_map(|(n, v)| v.to_str().ok().map(|v| (n.as_str().to_string(), v.to_string()))).collect(),
        body: body.clone(),
        route: name.to_string(),
        is_granted: registry::routes().into_iter().find(|r| r.name == name).map(|r| r.is_granted.iter().map(|s| s.to_string()).collect()).unwrap_or_default(),
    };
    if let Some(php_scope) = config.php.open_scope(scope_parts) {
        let request = to_oxidize_request(&parts.method, parts.uri.path(), parts.uri.query(), &parts.headers, body, params);
        return native_scoped(config, name, guarded, request, php_scope).await;
    }
    let (user, mut cookies) = match (guarded, &config.service_secret) {
        (true, Some(secret)) => match authorize(&config, secret, &parts).await {
            Authorization::Granted(user, cookies) => (user, cookies),
            Authorization::Answer(res) => return res,
        },
        (true, None) => return status(StatusCode::INTERNAL_SERVER_ERROR, "guarded route without a service secret"),
        (false, _) => (None, Vec::new()),
    };
    let mut request = to_oxidize_request(&parts.method, parts.uri.path(), parts.uri.query(), &parts.headers, body, params);
    request.user = user;
    let creds = credentials(&parts.headers);
    let runtime = tokio::runtime::Handle::current();
    let joined = tokio::task::spawn_blocking(move || {
        let empty = oxidize::Natives::new();
        let natives: &oxidize::Natives = config.natives.as_deref().unwrap_or(&empty);
        let rust = oxidize::services::RustServices;
        match &config.service_secret {
            Some(secret) => {
                let php = services::EndpointServices::new(config.php.clone(), secret.clone(), runtime, creds, known);
                let res = run_native(name, request, &oxidize::ChainBackend::new(vec![natives, &rust, &php]));
                (res, php.take_cookies())
            }
            None => (run_native(name, request, &oxidize::ChainBackend::new(vec![natives, &rust, &NoServices])), Vec::new()),
        }
    })
    .await;
    match joined {
        Ok((res, more)) => {
            let mut out = to_http(res);
            out.headers_mut().insert("x-oxidize-mode", HeaderValue::from_static("native"));
            cookies.extend(more);
            cookies.dedup();
            for c in cookies {
                if let Ok(v) = HeaderValue::from_str(&c) {
                    out.headers_mut().append("set-cookie", v);
                }
            }
            out
        }
        Err(e) => status(StatusCode::INTERNAL_SERVER_ERROR, &format!("handler task failed: {e}")),
    }
}

/// Native route with a request scope: the handler's PHP calls (and the
/// authorization of a guarded route) share one PHP request.
async fn native_scoped(
    config: Arc<Config>,
    name: &'static str,
    guarded: bool,
    mut request: Request,
    php_scope: Box<dyn scope::PhpScope>,
) -> HttpResponse<Body> {
    let joined = tokio::task::spawn_blocking(move || {
        if guarded {
            match php_scope.authorize() {
                Ok(scope::ScopeAuth::Granted(user)) => request.user = user,
                Ok(scope::ScopeAuth::Answer(reply)) => return Err(reply.into_http()),
                Err(e) => return Err(status(StatusCode::BAD_GATEWAY, &e)),
            }
        }
        let empty = oxidize::Natives::new();
        let natives: &oxidize::Natives = config.natives.as_deref().unwrap_or(&empty);
        let rust = oxidize::services::RustServices;
        let res = run_native(name, request, &oxidize::ChainBackend::new(vec![natives, &rust, &*php_scope]));
        Ok((res, php_scope.finish()))
    })
    .await;
    match joined {
        Ok(Ok((res, cookies))) => {
            let mut out = to_http(res);
            out.headers_mut().insert("x-oxidize-mode", HeaderValue::from_static("native"));
            for c in cookies {
                if let Ok(v) = HeaderValue::from_str(&c) {
                    out.headers_mut().append("set-cookie", v);
                }
            }
            out
        }
        Ok(Err(answer)) => answer,
        Err(e) => status(StatusCode::INTERNAL_SERVER_ERROR, &format!("handler task failed: {e}")),
    }
}

pub fn to_http(res: Response) -> HttpResponse<Body> {
    let mut out = HttpResponse::new(Body::from(res.body.into_bytes()));
    *out.status_mut() = StatusCode::from_u16(res.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    for (name, value) in res.headers {
        if let (Ok(n), Ok(v)) = (axum::http::HeaderName::try_from(name), HeaderValue::from_str(&value)) {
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
