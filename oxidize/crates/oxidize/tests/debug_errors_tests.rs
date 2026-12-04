//! `OXIDIZE_DEBUG_ERRORS=1`: a failed service call's detail reaches the client.
//! Its own test binary (one process) because it sets a process-wide variable.

use oxidize::prelude::*;
use oxidize::registry::dispatch;
use oxidize::{ServiceBackend, ServiceError};
use serde_json::{json, Value};
use std::collections::BTreeMap;

#[route("/price/{sku}")]
fn price(sku: String, ctx: &Ctx) -> Result<Json<f64>, HttpError> {
    let p: f64 = ctx.service("App\\Catalog")?.call("price", (sku,))?;
    Ok(Json(p))
}

struct FailingCatalog;

impl ServiceBackend for FailingCatalog {
    fn has(&self, id: &str) -> bool {
        id == "App\\Catalog"
    }
    fn call(&self, id: &str, method: &str, _args: Vec<Value>) -> Result<Value, ServiceError> {
        Err(ServiceError::Call {
            id: id.into(),
            method: method.into(),
            message: "SQLSTATE[HY000]: no such table: prices".into(),
        })
    }
}

#[test]
fn debug_flag_exposes_the_service_error_detail() {
    let req = Request {
        method: "GET".into(),
        path: "/price/B".into(),
        params: BTreeMap::from([("sku".to_string(), "B".to_string())]),
        ..Default::default()
    };
    std::env::remove_var("OXIDIZE_DEBUG_ERRORS");
    let generic = dispatch("price", req.clone(), &FailingCatalog).unwrap();
    assert_eq!(
        generic.body.as_str(),
        Some(r#"{"error":"Internal Server Error"}"#)
    );

    std::env::set_var("OXIDIZE_DEBUG_ERRORS", "1");
    let detailed = dispatch("price", req, &FailingCatalog).unwrap();
    assert_eq!(detailed.status, 500);
    let body: Value = serde_json::from_str(detailed.body.as_str().unwrap()).unwrap();
    assert_eq!(
        body,
        json!({ "error": "Call to App\\Catalog::price() failed: SQLSTATE[HY000]: no such table: prices" })
    );
}
