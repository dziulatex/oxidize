//! End-to-end tests of `#[route]` through the registry, without any PHP.

use oxidize::prelude::*;
use oxidize::registry::{dispatch, duplicate_route_names, find_route, routes, DispatchError};
use oxidize::{ServiceBackend, ServiceError};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;

#[route("/hello/{name}", methods = ["GET"])]
fn hello(name: String) -> String {
    format!("Hello, {name}!")
}

#[route("/items/{id}", methods = ["GET", "HEAD"], name = "item_show")]
#[is_granted("ROLE_USER")]
#[is_granted("ITEM_VIEW")]
fn show(id: u32, req: Request) -> Result<Json<Value>, HttpError> {
    if id == 0 {
        return Err(HttpError::not_found("no item 0"));
    }
    Ok(Json(json!({ "id": id, "ua": req.header("User-Agent") })))
}

#[derive(Deserialize, Serialize)]
struct Payload {
    a: i64,
    b: i64,
}

#[route("/sum", methods = ["POST"])]
fn sum(body: Json<Payload>) -> Json<i64> {
    Json(body.0.a + body.0.b)
}

#[route("/boom")]
fn boom() -> &'static str {
    panic!("kaboom")
}

#[route("/price/{sku}")]
fn price(sku: String, ctx: &Ctx) -> Result<Json<f64>, HttpError> {
    let catalog = ctx.service("App\\Catalog")?;
    let p: f64 = catalog.call("price", (sku,))?;
    Ok(Json(p))
}

struct FakeCatalog;

impl ServiceBackend for FakeCatalog {
    fn has(&self, id: &str) -> bool {
        id == "App\\Catalog"
    }
    fn call(&self, id: &str, method: &str, args: Vec<Value>) -> Result<Value, ServiceError> {
        match (method, args.as_slice()) {
            ("price", [Value::String(s)]) if s == "A1" => Ok(json!(9.5)),
            _ => Err(ServiceError::Call { id: id.into(), method: method.into(), message: "unknown sku".into() }),
        }
    }
}

fn req(path: &str, params: &[(&str, &str)]) -> Request {
    Request {
        method: "GET".into(),
        path: path.into(),
        params: params.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect::<BTreeMap<_, _>>(),
        ..Default::default()
    }
}

#[test]
fn route_metadata_is_registered() {
    let r = find_route("item_show").expect("route registered under its explicit name");
    assert_eq!(r.path, "/items/{id}");
    assert_eq!(r.methods, ["GET", "HEAD"]);
    assert_eq!(r.is_granted, ["ROLE_USER", "ITEM_VIEW"]);
    let h = find_route("hello").expect("default name = function name");
    assert!(h.is_granted.is_empty());
    assert!(find_route("boom").unwrap().methods.is_empty());
}

#[test]
fn routes_are_sorted_and_unique() {
    let names: Vec<_> = routes().iter().map(|r| r.name).collect();
    let mut sorted = names.clone();
    sorted.sort();
    assert_eq!(names, sorted);
    assert!(duplicate_route_names().is_empty());
}

#[test]
fn string_param_and_text_response() {
    let res = dispatch("hello", req("/hello/Ann", &[("name", "Ann")]), &oxidize::NoServices).unwrap();
    assert_eq!(res.status, 200);
    assert_eq!(res.body, "Hello, Ann!");
    assert_eq!(res.headers["content-type"], "text/plain; charset=utf-8");
}

#[test]
fn typed_param_parse_failure_is_404() {
    let res = dispatch("item_show", req("/items/x", &[("id", "x")]), &oxidize::NoServices).unwrap();
    assert_eq!(res.status, 404);
}

#[test]
fn handler_error_maps_to_status_and_json() {
    let res = dispatch("item_show", req("/items/0", &[("id", "0")]), &oxidize::NoServices).unwrap();
    assert_eq!(res.status, 404);
    assert_eq!(res.body, r#"{"error":"no item 0"}"#);
}

#[test]
fn request_argument_sees_headers_case_insensitively() {
    let mut r = req("/items/7", &[("id", "7")]);
    r.headers.insert("user-agent".into(), "t".into());
    let res = dispatch("item_show", r, &oxidize::NoServices).unwrap();
    assert_eq!(res.status, 200);
    assert_eq!(res.body, r#"{"id":7,"ua":"t"}"#);
}

#[test]
fn json_body_argument() {
    let mut r = req("/sum", &[]);
    r.body = r#"{"a":2,"b":40}"#.into();
    assert_eq!(dispatch("sum", r.clone(), &oxidize::NoServices).unwrap().body, "42");
    r.body = "not json".into();
    assert_eq!(dispatch("sum", r, &oxidize::NoServices).unwrap().status, 400);
}

#[test]
fn panic_is_caught_and_reported() {
    let err = dispatch("boom", req("/boom", &[]), &oxidize::NoServices).unwrap_err();
    assert_eq!(err, DispatchError::Panic { route: "boom".into(), message: "kaboom".into() });
}

#[test]
fn unknown_route_is_an_error() {
    let err = dispatch("nope", req("/", &[]), &oxidize::NoServices).unwrap_err();
    assert_eq!(err, DispatchError::UnknownRoute("nope".into()));
}

#[test]
fn service_call_success_failure_and_missing() {
    let ok = dispatch("price", req("/price/A1", &[("sku", "A1")]), &FakeCatalog).unwrap();
    assert_eq!((ok.status, ok.body.as_str()), (200, Some("9.5")));
    let failed = dispatch("price", req("/price/B", &[("sku", "B")]), &FakeCatalog).unwrap();
    assert_eq!(failed.status, 500);
    assert!(failed.body.contains("App\\\\Catalog::price() failed: unknown sku"), "{}", failed.body);
    let missing = dispatch("price", req("/price/A1", &[("sku", "A1")]), &oxidize::NoServices).unwrap();
    assert_eq!(missing.status, 500);
    assert!(missing.body.contains("not exposed to Rust"), "{}", missing.body);
}
