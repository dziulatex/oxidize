//! PHP extension glue for oxidize (mode A: Rust inside a Symfony app).
//!
//! The user's extension crate (a `cdylib`) declares handlers with
//! `#[oxidize::route]` and ends with `oxidize_php::extension!();`.

#![cfg_attr(windows, feature(abi_vectorcall))]

mod backend;
pub mod zval_de;
pub mod zval_json;

pub use backend::PhpServices;
#[doc(hidden)]
pub use ext_php_rs;

use ext_php_rs::convert::IntoZval;
use ext_php_rs::prelude::*;
use ext_php_rs::types::{ZendHashTable, Zval};
use ext_php_rs::zend::ce;
use oxidize::registry::{self, DispatchError};
use oxidize::{NoServices, Request, Response};

/// Thrown when a Rust handler panics or the route is unknown.
#[php_class]
#[php(name = "Oxidize\\RustHandlerException")]
#[php(extends(ce = ce::exception, stub = "\\Exception"))]
#[derive(Default)]
pub struct RustHandlerException;

/// Entry point used by `OxidizeBundle`.
#[php_class]
#[php(name = "Oxidize\\Kernel")]
pub struct Kernel;

fn exception(msg: String) -> PhpException {
    PhpException::new(msg, 0, <RustHandlerException as ext_php_rs::class::RegisteredClass>::get_metadata().ce())
}

fn to_php<T: IntoZval>(v: T) -> PhpResult<Zval> {
    v.into_zval(false).map_err(|e| exception(e.to_string()))
}

fn strings(items: &[&str]) -> PhpResult<Zval> {
    to_php(items.iter().map(|s| s.to_string()).collect::<Vec<_>>())
}

// Requests and responses cross the boundary directly (no JSON): bodies are
// raw bytes, so binary payloads survive unchanged.

fn text_of(z: &Zval) -> Option<String> {
    let z = z.dereference();
    if let Some(s) = z.zend_str() {
        return Some(String::from_utf8_lossy(s.as_bytes()).into_owned());
    }
    z.long().map(|l| l.to_string()).or_else(|| z.double().map(|d| d.to_string()))
}

fn string_map(z: Option<&Zval>) -> std::collections::BTreeMap<String, String> {
    let mut out = std::collections::BTreeMap::new();
    if let Some(ht) = z.and_then(|z| z.dereference().array()) {
        for (k, v) in ht {
            let key = match k {
                ext_php_rs::types::ArrayKey::Long(i) => i.to_string(),
                ext_php_rs::types::ArrayKey::String(s) => s,
                ext_php_rs::types::ArrayKey::Str(s) => s.to_string(),
                ext_php_rs::types::ArrayKey::ZendString(s) => String::from_utf8_lossy(s.as_bytes()).into_owned(),
            };
            if let Some(v) = text_of(v) {
                out.insert(key, v);
            }
        }
    }
    out
}

fn bytes_of(z: Option<&Zval>) -> Vec<u8> {
    z.and_then(|z| z.dereference().zend_str()).map(|s| s.as_bytes().to_vec()).unwrap_or_default()
}

fn request_from_zval(request: &Zval) -> PhpResult<Request> {
    let ht = request.dereference().array().ok_or_else(|| exception("Invalid request: expected an array".into()))?;
    let user = ht.get("user").and_then(|u| u.dereference().array()).map(|u| oxidize::User {
        identifier: u.get("identifier").and_then(text_of).unwrap_or_default(),
        roles: u
            .get("roles")
            .and_then(|r| r.dereference().array())
            .map(|r| r.values().filter_map(text_of).collect())
            .unwrap_or_default(),
    });
    Ok(Request {
        method: ht.get("method").and_then(text_of).unwrap_or_else(|| "GET".into()),
        path: ht.get("path").and_then(text_of).unwrap_or_else(|| "/".into()),
        query: string_map(ht.get("query")),
        headers: string_map(ht.get("headers")),
        body: bytes_of(ht.get("body")).into(),
        params: string_map(ht.get("params")),
        user,
    })
}

fn response_from_zval(response: &Zval) -> PhpResult<Response> {
    let ht = response.dereference().array().ok_or_else(|| exception("Invalid response: expected an array".into()))?;
    Ok(Response {
        status: ht.get("status").and_then(|s| s.dereference().long()).unwrap_or(200) as u16,
        headers: string_map(ht.get("headers")),
        body: bytes_of(ht.get("body")).into(),
    })
}

fn response_to_zval(res: Response) -> PhpResult<Zval> {
    let mut headers = ZendHashTable::new();
    for (k, v) in &res.headers {
        headers.insert(k.as_str(), v.as_str()).map_err(|e| exception(e.to_string()))?;
    }
    let mut hz = Zval::new();
    hz.set_hashtable(headers);
    let mut out = ZendHashTable::new();
    out.insert("status", i64::from(res.status)).map_err(|e| exception(e.to_string()))?;
    out.insert("headers", hz).map_err(|e| exception(e.to_string()))?;
    let mut body = Zval::new();
    body.set_binary(res.body.into_bytes());
    out.insert("body", body).map_err(|e| exception(e.to_string()))?;
    let mut z = Zval::new();
    z.set_hashtable(out);
    Ok(z)
}

#[php_impl]
impl Kernel {
    /// Extension/API version, checked by the bundle.
    pub fn version() -> String {
        env!("CARGO_PKG_VERSION").to_string()
    }

    /// `list<array{name: string, path: string, methods: list<string>, is_granted: list<string>}>`
    pub fn routes() -> PhpResult<Zval> {
        let dups = registry::duplicate_route_names();
        if !dups.is_empty() {
            return Err(exception(format!("Duplicate Rust route names: {}", dups.join(", "))));
        }
        let mut list = ZendHashTable::new();
        for r in registry::routes() {
            let mut row = ZendHashTable::new();
            let err = |e: ext_php_rs::error::Error| exception(e.to_string());
            row.insert("name", r.name).map_err(err)?;
            row.insert("path", r.path).map_err(err)?;
            row.insert("methods", strings(r.methods)?).map_err(err)?;
            row.insert("is_granted", strings(r.is_granted)?).map_err(err)?;
            row.insert("fast", r.fast).map_err(err)?;
            let mut rz = Zval::new();
            rz.set_hashtable(row);
            list.push(rz).map_err(err)?;
        }
        let mut z = Zval::new();
        z.set_hashtable(list);
        Ok(z)
    }

    /// Runs the handler of `route` and returns `array{status: int, headers: array<string,string>, body: string}`.
    pub fn handle(route: String, request: &Zval, services: Option<&Zval>) -> PhpResult<Zval> {
        let req = request_from_zval(request)?;
        let result = services_or_none(services, |b| registry::dispatch(&route, req, b));
        match result {
            Ok(res) => response_to_zval(res),
            Err(e @ (DispatchError::UnknownRoute(_) | DispatchError::Panic { .. })) => Err(exception(e.to_string())),
        }
    }

    /// Runs a fast route through the native pipeline (Rust listeners + handler).
    /// `services` is the lazy bridge: Symfony boots only if the handler calls PHP.
    pub fn fast_handle(route: String, request: &Zval, services: Option<&Zval>) -> PhpResult<Zval> {
        let req = request_from_zval(request)?;
        response_to_zval(services_or_none(services, |b| oxidize::pipeline::run(&route, req, b)))
    }

    /// `list<array{name: string, event: string, priority: int}>`
    pub fn listeners() -> PhpResult<Zval> {
        let rows: Vec<serde_json::Value> = oxidize::listeners::listeners()
            .iter()
            .map(|l| serde_json::json!({ "name": l.name, "event": l.event(), "priority": l.priority }))
            .collect();
        zval_json::json_to_zval(&serde_json::Value::Array(rows)).map_err(|e| exception(e.0))
    }

    /// Runs a `kernel.request` listener; returns a response array or null.
    pub fn on_request(name: String, request: &Zval, services: Option<&Zval>) -> PhpResult<Zval> {
        let req = request_from_zval(request)?;
        match services_or_none(services, |b| oxidize::listeners::on_request(&name, &req, b)).map_err(exception)? {
            Some(res) => response_to_zval(res),
            None => Ok(Zval::null()),
        }
    }

    /// Runs a `kernel.response` listener; returns the resulting response array.
    pub fn on_response(name: String, request: &Zval, response: &Zval, services: Option<&Zval>) -> PhpResult<Zval> {
        let req = request_from_zval(request)?;
        let res = response_from_zval(response)?;
        let event = oxidize::ResponseEvent { request: req, response: res };
        let out = services_or_none(services, |b| oxidize::listeners::on_response(&name, event, b)).map_err(exception)?;
        response_to_zval(out)
    }

    /// Runs a listener of a PHP event class on the normalized event; returns the
    /// property changes to apply (an array) or null.
    pub fn on_event(name: String, payload: &Zval, services: Option<&Zval>) -> PhpResult<Zval> {
        let json = zval_json::zval_to_json(payload).map_err(|e| exception(format!("Invalid event array: {e}")))?;
        match services_or_none(services, |b| oxidize::listeners::on_event(&name, json, b)).map_err(exception)? {
            Some(changes) => zval_json::json_to_zval(&changes).map_err(|e| exception(e.0)),
            None => Ok(Zval::null()),
        }
    }

    /// `list<array{name, description, arguments: list<..>, options: list<..>}>` (see `oxidize::commands`)
    pub fn commands() -> PhpResult<Zval> {
        let dups = oxidize::commands::duplicate_commands();
        if !dups.is_empty() {
            return Err(exception(format!("Duplicate Rust command names: {}", dups.join(", "))));
        }
        let rows: Vec<serde_json::Value> = oxidize::commands::commands()
            .iter()
            .map(|c| {
                serde_json::json!({
                    "name": c.name, "description": c.description, "arguments": c.arguments, "options": c.options,
                })
            })
            .collect();
        zval_json::json_to_zval(&serde_json::Value::Array(rows)).map_err(|e| exception(e.0))
    }

    /// Runs a Rust command; returns `array{code: int, output: string, error: ?string}`.
    pub fn run_command(name: String, input: &Zval, services: Option<&Zval>) -> PhpResult<Zval> {
        let json = zval_json::zval_to_json(input).map_err(|e| exception(format!("Invalid command input: {e}")))?;
        let out = services_or_none(services, |b| oxidize::commands::run_command(&name, json, b)).map_err(exception)?;
        let out = serde_json::to_value(out).map_err(|e| exception(e.to_string()))?;
        zval_json::json_to_zval(&out).map_err(|e| exception(e.0))
    }

    /// `list<array{name: string, twig: string}>` (twig: "", "filter" or "function")
    pub fn functions() -> PhpResult<Zval> {
        let dups = oxidize::functions::duplicate_functions();
        if !dups.is_empty() {
            return Err(exception(format!("Duplicate Rust function names: {}", dups.join(", "))));
        }
        let rows: Vec<serde_json::Value> = oxidize::functions::functions()
            .iter()
            .map(|f| serde_json::json!({ "name": f.name, "twig": f.twig.as_str() }))
            .collect();
        zval_json::json_to_zval(&serde_json::Value::Array(rows)).map_err(|e| exception(e.0))
    }

    /// Calls a `#[rust_fn]`.
    pub fn call_function(name: String, args: &Zval, services: Option<&Zval>) -> PhpResult<Zval> {
        let mut args = zval_de::PhpArgs::from_array(args).map_err(exception)?;
        let out = services_or_none(services, |b| oxidize::functions::call_function_with(&name, &mut args, b))
            .map_err(exception)?;
        zval_json::json_to_zval(&out).map_err(|e| exception(e.0))
    }

    /// `list<array{implements: string, rust_type: string, methods: list<string>}>`
    pub fn rust_services() -> PhpResult<Zval> {
        let dups = oxidize::services::duplicate_interfaces();
        if !dups.is_empty() {
            return Err(exception(format!("Several Rust services implement: {}", dups.join(", "))));
        }
        let rows: Vec<serde_json::Value> = oxidize::services::rust_services()
            .iter()
            .map(|s| {
                let methods: Vec<&str> = s.methods.iter().map(|m| m.name).collect();
                serde_json::json!({ "implements": s.implements, "rust_type": s.rust_type, "methods": methods })
            })
            .collect();
        zval_json::json_to_zval(&serde_json::Value::Array(rows)).map_err(|e| exception(e.0))
    }

    /// Calls a method of the Rust service implementing `implements`.
    pub fn call_service(implements: String, method: String, args: &Zval, services: Option<&Zval>) -> PhpResult<Zval> {
        let mut args = zval_de::PhpArgs::from_array(args).map_err(exception)?;
        let out = services_or_none(services, |b| oxidize::services::call_service_with(&implements, &method, &mut args, b))
            .map_err(exception)?;
        zval_json::json_to_zval(&out).map_err(|e| exception(e.0))
    }

    /// `list<array{name: string, message: string}>`
    pub fn message_handlers() -> PhpResult<Zval> {
        let rows: Vec<serde_json::Value> = oxidize::messenger::message_handlers()
            .iter()
            .map(|h| serde_json::json!({ "name": h.name, "message": h.message }))
            .collect();
        zval_json::json_to_zval(&serde_json::Value::Array(rows)).map_err(|e| exception(e.0))
    }

    /// Runs message handler `name` on the normalized message; returns its result.
    pub fn handle_message(name: String, message: &Zval, services: Option<&Zval>) -> PhpResult<Zval> {
        let json = zval_json::zval_to_json(message).map_err(|e| exception(format!("Invalid message array: {e}")))?;
        let out = services_or_none(services, |b| oxidize::messenger::dispatch_message(&name, json, b))
            .map_err(|e| exception(e.0))?;
        zval_json::json_to_zval(&out).map_err(|e| exception(e.0))
    }
}

/// Rust services answer first for their interface id (no PHP round trip),
/// then the PHP container through the bridge.
fn services_or_none<R>(services: Option<&Zval>, f: impl FnOnce(&dyn oxidize::ServiceBackend) -> R) -> R {
    let rust = oxidize::services::RustServices;
    match services.filter(|s| s.is_object()) {
        Some(bridge) => {
            let php = PhpServices::new(bridge);
            f(&oxidize::ChainBackend::new(vec![&rust, &php]))
        }
        None => f(&oxidize::ChainBackend::new(vec![&rust, &NoServices])),
    }
}

/// Cross-process shared store (`oxidize::shared`), the same one Rust uses.
/// Created in MINIT, so all php-fpm workers share it.
#[php_class]
#[php(name = "Oxidize\\Shared")]
pub struct Shared;

fn shared_err(e: oxidize::shared::SharedError) -> PhpException {
    exception(e.to_string())
}

#[php_impl]
impl Shared {
    /// Returns the stored value, or null.
    pub fn get(key: String) -> PhpResult<Zval> {
        match oxidize::shared::get_raw(&key).map_err(shared_err)? {
            Some(bytes) => {
                let v: serde_json::Value = serde_json::from_slice(&bytes).map_err(|e| exception(e.to_string()))?;
                zval_json::json_to_zval(&v).map_err(|e| exception(e.0))
            }
            None => Ok(Zval::null()),
        }
    }

    /// Stores a value (arrays and scalars); `ttl` in seconds, 0 = no expiry.
    pub fn set(key: String, value: &Zval, ttl: Option<i64>) -> PhpResult<()> {
        let v = zval_json::zval_to_json(value).map_err(|e| exception(e.0))?;
        let bytes = serde_json::to_vec(&v).map_err(|e| exception(e.to_string()))?;
        oxidize::shared::set_raw(&key, &bytes, ttl.unwrap_or(0).max(0) as u64).map_err(shared_err)
    }

    pub fn delete(key: String) -> PhpResult<bool> {
        oxidize::shared::delete(&key).map_err(shared_err)
    }

    pub fn has(key: String) -> PhpResult<bool> {
        Ok(oxidize::shared::get_raw(&key).map_err(shared_err)?.is_some())
    }

    /// Atomically adds `by` (default 1) and returns the new value.
    pub fn increment(key: String, by: Option<i64>) -> PhpResult<i64> {
        oxidize::shared::increment(&key, by.unwrap_or(1)).map_err(shared_err)
    }
}

/// MINIT hook: creates the shared region before php-fpm forks its workers.
pub fn startup() -> i32 {
    match oxidize::shared::init(oxidize::shared::SharedConfig::from_env()) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("oxidize: {e}");
            0 // the rest of the extension still works; Shared calls will report the error
        }
    }
}

/// Registers the oxidize classes on a module builder.
pub fn register(module: ModuleBuilder) -> ModuleBuilder {
    module.class::<RustHandlerException>().class::<Kernel>().class::<Shared>()
}

/// Generates the `#[php_module]` entry point. Call once, at the root of the
/// extension crate (which must also depend on `ext-php-rs`).
#[macro_export]
macro_rules! extension {
    () => {
        #[doc(hidden)]
        pub fn __oxidize_startup(_ty: i32, _module_number: i32) -> i32 {
            $crate::startup()
        }

        #[::ext_php_rs::php_module]
        #[php(startup = __oxidize_startup)]
        pub fn get_module(module: ::ext_php_rs::builders::ModuleBuilder) -> ::ext_php_rs::builders::ModuleBuilder {
            $crate::register(module)
        }
    };
}
