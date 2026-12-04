//! Native implementations (e.g. from Weld) take precedence over PHP, and
//! `#[rust_service]`s answer for their PHP interface id.

use oxidize::prelude::*;
use oxidize::services::RustServices;
use oxidize::{ChainBackend, Natives, ServiceBackend};
use serde_json::{json, Value};
use std::sync::Arc;

#[php_service("App\\Service\\Greeter")]
pub trait Greeter {
    fn greet(&self, name: &str) -> Result<String, ServiceError>;
}

struct RustGreeter;

impl Greeter for RustGreeter {
    fn greet(&self, name: &str) -> Result<String, ServiceError> {
        Ok(format!("Hello, {name}! (greeted by Rust)"))
    }
}

#[derive(Default)]
pub struct Tax;

#[rust_service(implements = "App\\Tax\\TaxInterface")]
impl Tax {
    pub fn rate(&self, country: String) -> f64 {
        if country == "PL" {
            0.23
        } else {
            0.0
        }
    }
}

struct FakePhp;

impl ServiceBackend for FakePhp {
    fn has(&self, id: &str) -> bool {
        matches!(id, "App\\Service\\Greeter" | "App\\Tax\\TaxInterface")
    }
    fn call(
        &self,
        id: &str,
        _method: &str,
        args: Vec<Value>,
    ) -> Result<Value, oxidize::ServiceError> {
        Ok(match id {
            "App\\Service\\Greeter" => json!(format!(
                "Hello, {}! (greeted by PHP)",
                args[0].as_str().unwrap()
            )),
            _ => json!("php-tax"),
        })
    }
}

fn greet_via(backend: &dyn ServiceBackend) -> String {
    let ctx = Ctx::new(backend);
    let g: GreeterService = ctx.get().unwrap();
    g.greet("Ann").unwrap()
}

#[test]
fn php_is_used_when_no_native_implementation_exists() {
    assert_eq!(greet_via(&FakePhp), "Hello, Ann! (greeted by PHP)");
}

#[test]
fn native_implementation_wins_over_php() {
    let natives = Natives::new().provide::<dyn Greeter>(|| Arc::new(RustGreeter));
    let chain = ChainBackend::new(vec![&natives, &FakePhp]);
    assert_eq!(greet_via(&chain), "Hello, Ann! (greeted by Rust)");
    assert_eq!(natives.len(), 1);
}

#[test]
fn rust_service_answers_for_its_interface_before_php() {
    let chain = ChainBackend::new(vec![&RustServices, &FakePhp]);
    let ctx = Ctx::new(&chain);
    let rate: f64 = ctx
        .service("App\\Tax\\TaxInterface")
        .unwrap()
        .call("rate", ("PL",))
        .unwrap();
    assert_eq!(rate, 0.23);
    // Other ids still reach PHP.
    let g: String = ctx
        .service("App\\Service\\Greeter")
        .unwrap()
        .call("greet", ("Bo",))
        .unwrap();
    assert_eq!(g, "Hello, Bo! (greeted by PHP)");
}

#[test]
fn chain_reports_missing_ids_and_natives() {
    let chain = ChainBackend::new(vec![&RustServices, &oxidize::NoServices]);
    let ctx = Ctx::new(&chain);
    assert!(ctx.service("App\\Nope").is_err());
    assert!(ctx.native::<dyn Greeter>().is_none());
    assert!(
        ctx.get::<GreeterService>().is_err(),
        "no native and no PHP service"
    );
}

#[route("/inject/{name}")]
fn injected(name: String, #[inject] greeter: GreeterService) -> Result<String, HttpError> {
    Ok(greeter.greet(&name)?)
}

#[test]
fn inject_resolves_typed_services_in_route_arguments() {
    use oxidize::registry::dispatch;
    let req = || Request {
        params: [("name".to_string(), "Ann".to_string())].into(),
        ..Default::default()
    };
    assert_eq!(
        dispatch("injected", req(), &FakePhp).unwrap().body,
        "Hello, Ann! (greeted by PHP)"
    );
    let natives = Natives::new().provide::<dyn Greeter>(|| Arc::new(RustGreeter));
    let chain = ChainBackend::new(vec![&natives, &FakePhp]);
    assert_eq!(
        dispatch("injected", req(), &chain).unwrap().body,
        "Hello, Ann! (greeted by Rust)"
    );
    let missing = dispatch("injected", req(), &oxidize::NoServices).unwrap();
    assert_eq!(
        missing.status, 500,
        "unresolvable service = 500, handler not run"
    );
}

/// A backend bound to a thread, like the PHP one off its thread.
struct OffThread;

impl ServiceBackend for OffThread {
    fn has(&self, _id: &str) -> bool {
        false
    }
    fn call(&self, id: &str, _m: &str, _a: Vec<Value>) -> Result<Value, oxidize::ServiceError> {
        Err(oxidize::ServiceError::NotFound(id.into()))
    }
    fn unavailable(&self) -> Option<String> {
        Some("PHP services can only be called from the PHP thread that handles the request".into())
    }
}

// Regression (Swoole run): calling PHP from a thread Rust
// spawned said "Service X is not exposed to Rust"; it must name the real cause.
#[test]
fn unavailable_backend_reports_the_real_cause() {
    let chain = ChainBackend::new(vec![&RustServices, &OffThread]);
    let ctx = Ctx::new(&chain);
    let err = ctx
        .service("App\\Service\\Greeter")
        .err()
        .unwrap()
        .to_string();
    assert!(err.contains("PHP thread"), "{err}");
    assert!(!err.contains("not exposed"), "{err}");
    // Rust services still answer for their own ids.
    let rate: f64 = ctx
        .service("App\\Tax\\TaxInterface")
        .unwrap()
        .call("rate", ("PL",))
        .unwrap();
    assert_eq!(rate, 0.23);
}
