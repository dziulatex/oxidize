//! Rust routes and services of the Symfony app, loaded as a PHP extension.

use oxidize::prelude::*;
use serde::Serialize;

#[derive(Serialize)]
struct Hello {
    from: &'static str,
    hello: String,
}

/// A Symfony route answered by Rust (`bin/console debug:router` lists it).
#[route("/rust/hello/{name}", methods = ["GET"], name = "rust_hello")]
fn hello(name: String) -> Json<Hello> {
    Json(Hello { from: "rust", hello: name })
}

/// An existing PHP service, called from Rust through a typed trait. The class
/// needs `#[AsRustService]` (or its id under `oxidize.services`).
#[php_service("App\\Service\\Greeter")]
pub trait Greeter: Send + Sync {
    fn greet(&self, name: &str) -> Result<String, ServiceError>; // -> Greeter::greet()
}

#[route("/rust/greet/{name}", methods = ["GET"], name = "rust_greet")]
fn greet(name: String, #[inject] greeter: GreeterService) -> Result<String, HttpError> {
    Ok(greeter.greet(&name)?)
}

oxidize_php::extension!();
