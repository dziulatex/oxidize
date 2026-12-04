//! `#[message_handler]` through the registry, without PHP.

use oxidize::messenger::{dispatch_message, message_handlers};
use oxidize::prelude::*;
use oxidize::{NoServices, ServiceBackend, ServiceError};
use serde::Deserialize;
use serde_json::{json, Value};

#[derive(Deserialize)]
struct Resize {
    width: u32,
    height: u32,
}

#[message_handler(message = "App\\Message\\Resize")]
fn resize(msg: Resize) -> Result<u32, HandlerError> {
    if msg.width == 0 {
        return Err(HandlerError::new("width must be positive"));
    }
    Ok(msg.width * msg.height)
}

#[derive(Deserialize)]
struct Ping {}

#[message_handler(message = "App\\Message\\Ping", name = "ping_logger")]
fn ping(_msg: Ping, ctx: &Ctx) -> Result<(), HandlerError> {
    ctx.service("logger")?.call::<_, Value>("info", ("ping",))?;
    Ok(())
}

#[message_handler(message = "App\\Message\\Ping", name = "ping_unit")]
fn ping_unit(_msg: Ping) {}

#[message_handler(message = "App\\Message\\Boom")]
fn boom(_msg: Ping) {
    panic!("handler exploded")
}

struct Logger;

impl ServiceBackend for Logger {
    fn has(&self, id: &str) -> bool {
        id == "logger"
    }
    fn call(&self, _id: &str, _method: &str, _args: Vec<Value>) -> Result<Value, ServiceError> {
        Ok(Value::Null)
    }
}

#[test]
fn handlers_are_listed_with_message_class() {
    let list: Vec<_> = message_handlers()
        .iter()
        .map(|h| (h.name, h.message))
        .collect();
    assert_eq!(
        list,
        [
            ("boom", "App\\Message\\Boom"),
            ("ping_logger", "App\\Message\\Ping"),
            ("ping_unit", "App\\Message\\Ping"),
            ("resize", "App\\Message\\Resize"),
        ]
    );
}

#[test]
fn result_value_is_returned() {
    assert_eq!(
        dispatch_message("resize", json!({"width": 3, "height": 4}), &NoServices),
        Ok(json!(12))
    );
}

#[test]
fn handler_error_is_returned() {
    let e = dispatch_message("resize", json!({"width": 0, "height": 4}), &NoServices).unwrap_err();
    assert_eq!(e.0, "width must be positive");
}

#[test]
fn undecodable_message_names_the_class() {
    let e = dispatch_message("resize", json!({"width": "x"}), &NoServices).unwrap_err();
    assert!(
        e.0.starts_with("Cannot decode message App\\Message\\Resize:"),
        "{}",
        e.0
    );
}

#[test]
fn unit_handler_returns_null_and_ctx_reaches_services() {
    assert_eq!(
        dispatch_message("ping_unit", json!({}), &NoServices),
        Ok(Value::Null)
    );
    assert_eq!(
        dispatch_message("ping_logger", json!({}), &Logger),
        Ok(Value::Null)
    );
    let e = dispatch_message("ping_logger", json!({}), &NoServices).unwrap_err();
    assert!(e.0.contains("not exposed to Rust"), "{}", e.0);
}

#[test]
fn panic_and_unknown_handler_become_errors() {
    let e = dispatch_message("boom", json!({}), &NoServices).unwrap_err();
    assert_eq!(
        e.0,
        "Rust message handler \"boom\" panicked: handler exploded"
    );
    let e = dispatch_message("nope", json!({}), &NoServices).unwrap_err();
    assert_eq!(e.0, "No Rust message handler named \"nope\"");
}
