//! `#[rust_service]` registration and calls, without PHP.

use oxidize::prelude::*;
use oxidize::services::{call_service, duplicate_interfaces, rust_services};
use oxidize::{NoServices, ServiceBackend};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

#[derive(Deserialize)]
pub struct Line {
    pub price: f64,
    pub qty: u32,
}

#[derive(Serialize)]
pub struct Total {
    pub net: f64,
    pub gross: f64,
}

#[derive(Default)]
pub struct Pricing;

#[rust_service(implements = "App\\Pricing\\PricingInterface")]
impl Pricing {
    pub fn total(&self, lines: Vec<Line>, vat_rate: f64) -> Total {
        let net: f64 = lines.iter().map(|l| l.price * f64::from(l.qty)).sum();
        Total {
            net,
            gross: (net * (1.0 + vat_rate) * 100.0).round() / 100.0,
        }
    }

    #[fallible]
    pub fn discount(&self, code: String) -> Result<f64, String> {
        if code == "TEN" {
            Ok(0.1)
        } else {
            Err(format!("unknown code {code}"))
        }
    }

    pub fn region(&self, ctx: &Ctx, country: String) -> String {
        let svc = ctx.service("geo").map(|_| "with-geo").unwrap_or("no-geo");
        format!("{country}:{svc}")
    }

    pub fn boom(&self) -> u8 {
        panic!("pricing exploded")
    }

    fn private_helper(&self) {}

    pub fn new_associated() -> Self {
        Pricing
    }
}

struct Geo;

impl ServiceBackend for Geo {
    fn has(&self, id: &str) -> bool {
        id == "geo"
    }
    fn call(&self, _: &str, _: &str, _: Vec<Value>) -> Result<Value, oxidize::ServiceError> {
        Ok(Value::Null)
    }
}

#[test]
fn only_public_self_methods_are_exposed_in_camel_case() {
    let svc = rust_services()
        .into_iter()
        .find(|s| s.implements == "App\\Pricing\\PricingInterface")
        .unwrap();
    let names: Vec<_> = svc.methods.iter().map(|m| m.name).collect();
    assert_eq!(names, ["total", "discount", "region", "boom"]);
    assert_eq!(svc.rust_type, "Pricing");
    assert!(duplicate_interfaces().is_empty());
    Pricing::new_associated().private_helper();
}

#[test]
fn arguments_are_decoded_and_result_encoded() {
    let out = call_service(
        "App\\Pricing\\PricingInterface",
        "total",
        vec![
            json!([{"price": 10.0, "qty": 2}, {"price": 5.5, "qty": 1}]),
            json!(0.23),
        ],
        &NoServices,
    );
    assert_eq!(out, Ok(json!({"net": 25.5, "gross": 31.37})));
}

#[test]
fn fallible_methods_map_errors() {
    let id = "App\\Pricing\\PricingInterface";
    assert_eq!(
        call_service(id, "discount", vec![json!("TEN")], &NoServices),
        Ok(json!(0.1))
    );
    assert_eq!(
        call_service(id, "discount", vec![json!("X")], &NoServices),
        Err("unknown code X".into())
    );
}

#[test]
fn ctx_argument_is_not_counted_as_php_argument() {
    let id = "App\\Pricing\\PricingInterface";
    assert_eq!(
        call_service(id, "region", vec![json!("PL")], &Geo),
        Ok(json!("PL:with-geo"))
    );
    assert_eq!(
        call_service(id, "region", vec![json!("PL")], &NoServices),
        Ok(json!("PL:no-geo"))
    );
}

#[test]
fn bad_arguments_unknown_method_service_and_panics_are_errors() {
    let id = "App\\Pricing\\PricingInterface";
    let e = call_service(id, "total", vec![json!("nope"), json!(0.2)], &NoServices).unwrap_err();
    assert!(e.starts_with("argument $lines:"), "{e}");
    assert_eq!(
        call_service(id, "missing", vec![], &NoServices).unwrap_err(),
        "Rust service Pricing has no method missing()"
    );
    assert_eq!(
        call_service("X", "total", vec![], &NoServices).unwrap_err(),
        "No Rust service implements \"X\""
    );
    assert_eq!(
        call_service(id, "boom", vec![], &NoServices).unwrap_err(),
        "Pricing::boom() panicked: pricing exploded"
    );
}
