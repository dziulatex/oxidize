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
            _ => Err(ServiceError::Call {
                id: id.into(),
                method: method.into(),
                message: "unknown sku".into(),
            }),
        }
    }
}

#[route("/needs-scope", scope = "required")]
fn needs_scope() -> &'static str {
    "scoped"
}

#[route("/may-fall-back", methods = ["POST"], scope = "fallback")]
fn may_fall_back() -> &'static str {
    "either"
}

fn req(path: &str, params: &[(&str, &str)]) -> Request {
    Request {
        method: "GET".into(),
        path: path.into(),
        params: params
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect::<BTreeMap<_, _>>(),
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
fn scope_policy_is_registered_and_resolved() {
    use oxidize::registry::ScopePolicy::{self, Fallback, Inherit, Required};
    assert_eq!(find_route("needs_scope").unwrap().scope, Required);
    assert_eq!(find_route("may_fall_back").unwrap().scope, Fallback);
    assert_eq!(
        find_route("hello").unwrap().scope,
        Inherit,
        "no option = the server's policy"
    );
    // A route's own policy wins; `Inherit` takes the server's; the default is fallback.
    assert_eq!(Inherit.resolve(Required), Required);
    assert_eq!(Inherit.resolve(Fallback), Fallback);
    assert_eq!(Inherit.resolve(Inherit), Fallback);
    assert_eq!(Fallback.resolve(Required), Fallback);
    assert_eq!(Required.resolve(Fallback), Required);
    assert_eq!(ScopePolicy::parse(" Required "), Some(Required));
    assert_eq!(ScopePolicy::parse("fallback"), Some(Fallback));
    assert_eq!(ScopePolicy::parse("inherit"), None);
    assert_eq!(ScopePolicy::parse(""), None);
}

/// Records `end_scope` calls; `has`/`call` refuse after it, like a scope.
struct Ending(std::sync::atomic::AtomicUsize, bool);

impl ServiceBackend for Ending {
    fn has(&self, _id: &str) -> bool {
        false
    }
    fn call(&self, id: &str, _m: &str, _a: Vec<Value>) -> Result<Value, ServiceError> {
        Err(ServiceError::NotFound(id.into()))
    }
    fn end_scope(&self) -> Result<bool, ServiceError> {
        self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(self.1)
    }
}

#[test]
fn end_php_scope_reaches_every_backend_and_is_a_no_op_without_one() {
    let ctx_no_php = Ctx::new(&oxidize::NoServices);
    assert_eq!(
        ctx_no_php.end_php_scope(),
        Ok(()),
        "mode A / no PHP backend: nothing to end"
    );
    let (a, b) = (
        Ending(Default::default(), false),
        Ending(Default::default(), true),
    );
    let chain = oxidize::ChainBackend::new(vec![&a, &b]);
    assert_eq!(
        chain.end_scope(),
        Ok(true),
        "the chain reports whether any backend ended a scope"
    );
    Ctx::new(&chain).end_php_scope().unwrap();
    assert_eq!(
        (
            a.0.load(std::sync::atomic::Ordering::SeqCst),
            b.0.load(std::sync::atomic::Ordering::SeqCst)
        ),
        (2, 2)
    );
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
    let res = dispatch(
        "hello",
        req("/hello/Ann", &[("name", "Ann")]),
        &oxidize::NoServices,
    )
    .unwrap();
    assert_eq!(res.status, 200);
    assert_eq!(res.body, "Hello, Ann!");
    assert_eq!(res.headers["content-type"], "text/plain; charset=utf-8");
}

#[test]
fn typed_param_parse_failure_is_404() {
    let res = dispatch(
        "item_show",
        req("/items/x", &[("id", "x")]),
        &oxidize::NoServices,
    )
    .unwrap();
    assert_eq!(res.status, 404);
}

#[test]
fn handler_error_maps_to_status_and_json() {
    let res = dispatch(
        "item_show",
        req("/items/0", &[("id", "0")]),
        &oxidize::NoServices,
    )
    .unwrap();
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
    assert_eq!(
        dispatch("sum", r.clone(), &oxidize::NoServices)
            .unwrap()
            .body,
        "42"
    );
    r.body = "not json".into();
    assert_eq!(
        dispatch("sum", r, &oxidize::NoServices).unwrap().status,
        400
    );
}

#[test]
fn panic_is_caught_and_reported() {
    let err = dispatch("boom", req("/boom", &[]), &oxidize::NoServices).unwrap_err();
    assert_eq!(
        err,
        DispatchError::Panic {
            route: "boom".into(),
            message: "kaboom".into()
        }
    );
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
    // The detail (PHP exception, SQL, endpoint reply) goes to stderr, not to
    // the client, unless OXIDIZE_DEBUG_ERRORS is on (tests/debug_errors_tests.rs).
    assert_eq!(
        (failed.status, failed.body.as_str()),
        (500, Some(r#"{"error":"Internal Server Error"}"#))
    );
    let missing = dispatch(
        "price",
        req("/price/A1", &[("sku", "A1")]),
        &oxidize::NoServices,
    )
    .unwrap();
    assert_eq!(
        (missing.status, missing.body.as_str()),
        (500, Some(r#"{"error":"Internal Server Error"}"#))
    );
}
