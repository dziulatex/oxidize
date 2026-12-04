//! `#[listener]` through the registry, without PHP.

use oxidize::listeners::{listeners, on_request, on_response};
use oxidize::prelude::*;
use oxidize::NoServices;

#[listener(event = "kernel.request", priority = 32)]
fn maintenance(req: &Request) -> Option<Response> {
    req.header("x-maintenance")
        .map(|_| Response::new(503, "down"))
}

#[listener(event = "kernel.response", priority = -10)]
fn powered_by(ev: &mut ResponseEvent, _ctx: &Ctx) {
    ev.response.headers.insert(
        "x-powered-by".into(),
        format!("oxidize ({})", ev.request.path),
    );
}

#[listener(event = "kernel.response")]
fn exploding(_ev: &mut ResponseEvent) {
    panic!("listener exploded")
}

#[test]
fn listeners_are_registered_with_event_and_priority() {
    let got: Vec<_> = listeners()
        .iter()
        .map(|l| (l.name, l.event(), l.priority))
        .collect();
    assert_eq!(
        got,
        [
            ("exploding", "kernel.response", 0),
            ("maintenance", "kernel.request", 32),
            ("powered_by", "kernel.response", -10)
        ]
    );
}

#[test]
fn request_listener_can_short_circuit_or_pass() {
    let mut req = Request {
        path: "/".into(),
        ..Default::default()
    };
    assert_eq!(on_request("maintenance", &req, &NoServices), Ok(None));
    req.headers.insert("x-maintenance".into(), "1".into());
    assert_eq!(
        on_request("maintenance", &req, &NoServices)
            .unwrap()
            .unwrap()
            .status,
        503
    );
}

#[test]
fn response_listener_mutates_headers() {
    let ev = ResponseEvent {
        request: Request {
            path: "/a".into(),
            ..Default::default()
        },
        response: Response::new(200, "x"),
    };
    let res = on_response("powered_by", ev, &NoServices).unwrap();
    assert_eq!(res.headers["x-powered-by"], "oxidize (/a)");
    assert_eq!(res.body, "x");
}

#[test]
fn wrong_event_unknown_name_and_panic_are_errors() {
    let req = Request::default();
    assert!(on_request("powered_by", &req, &NoServices)
        .unwrap_err()
        .contains("does not listen to kernel.request"));
    assert!(on_request("nope", &req, &NoServices)
        .unwrap_err()
        .contains("No Rust listener"));
    let ev = ResponseEvent {
        request: req,
        response: Response::new(200, ""),
    };
    assert_eq!(
        on_response("exploding", ev, &NoServices).unwrap_err(),
        "Rust listener \"exploding\" panicked: listener exploded"
    );
}
