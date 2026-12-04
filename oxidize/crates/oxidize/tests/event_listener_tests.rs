//! `#[listener]` on PHP event classes, through the registry, without PHP.

use oxidize::listeners::{listeners, on_event, on_request};
use oxidize::prelude::*;
use oxidize::NoServices;
use serde_json::{json, Value};

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct OrderPlaced {
    order_id: String,
    total: f64,
}

#[listener(event = "App\\Event\\OrderPlaced", priority = 10)]
fn flag_big_orders(ev: OrderPlaced) -> Option<Value> {
    (ev.total > 100.0)
        .then(|| json!({ "status": "review", "note": format!("{} is big", ev.order_id) }))
}

#[listener(event = "App\\Event\\OrderPlaced")]
fn audit(_ev: OrderPlaced, _ctx: &Ctx) {}

#[listener(event = "App\\Event\\Refused")]
fn refusing(_ev: Value) -> Result<Option<Value>, String> {
    Err("refused by Rust".into())
}

#[listener(event = "App\\Event\\Boom")]
fn boom(_ev: Value) {
    panic!("event listener exploded")
}

#[test]
fn registered_with_the_class_as_event() {
    let got: Vec<_> = listeners()
        .iter()
        .map(|l| (l.name, l.event(), l.priority))
        .collect();
    assert!(
        got.contains(&("flag_big_orders", "App\\Event\\OrderPlaced", 10)),
        "{got:?}"
    );
    assert!(got.contains(&("audit", "App\\Event\\OrderPlaced", 0)));
}

#[test]
fn changes_none_errors_and_panics() {
    let big = json!({ "orderId": "A1", "total": 250.0, "status": "new" });
    assert_eq!(
        on_event("flag_big_orders", big, &NoServices),
        Ok(Some(json!({ "status": "review", "note": "A1 is big" })))
    );
    assert_eq!(
        on_event(
            "flag_big_orders",
            json!({ "orderId": "A2", "total": 5.0 }),
            &NoServices
        ),
        Ok(None)
    );
    assert_eq!(
        on_event(
            "audit",
            json!({ "orderId": "A3", "total": 1.0 }),
            &NoServices
        ),
        Ok(None)
    );
    assert_eq!(
        on_event("refusing", json!({}), &NoServices),
        Err("refused by Rust".into())
    );
    assert!(on_event("boom", json!({}), &NoServices)
        .unwrap_err()
        .contains("panicked: event listener exploded"));
    let bad = on_event("flag_big_orders", json!({ "total": "x" }), &NoServices).unwrap_err();
    assert!(
        bad.starts_with("Rust listener \"flag_big_orders\" cannot decode App\\Event\\OrderPlaced:"),
        "{bad}"
    );
    assert!(on_event("nope", json!({}), &NoServices)
        .unwrap_err()
        .contains("No Rust listener named"));
    let wrong = on_request("audit", &Request::default(), &NoServices).unwrap_err();
    assert!(wrong.contains("does not listen to kernel.request"));
}
