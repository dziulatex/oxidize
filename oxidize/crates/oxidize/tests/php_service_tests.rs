//! `#[php_service]` typed proxies against a fake backend.

use oxidize::prelude::*;
use oxidize::registry::dispatch;
use oxidize::{NoServices, ServiceBackend};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::sync::Mutex;

#[derive(Serialize, Deserialize, Debug, PartialEq)]
pub struct Sale {
    pub id: u32,
    pub amount: f64,
}

#[php_service("App\\Repository\\SaleRepository")]
pub trait SaleRepository {
    fn find_for_report(&self, region: &str, limit: u32) -> Result<Vec<Sale>, ServiceError>;
    #[php(name = "count")]
    fn total(&self) -> Result<u64, ServiceError>;
    fn touch(&self) -> Result<(), HttpError>;
}

#[route("/report/{region}")]
fn report(region: String, ctx: &Ctx) -> Result<Json<f64>, HttpError> {
    let repo: SaleRepositoryProxy = ctx.get()?;
    let sales = repo.find_for_report(&region, 2)?;
    Ok(Json(sales.iter().map(|s| s.amount).sum()))
}

#[derive(Default)]
struct Recorder {
    calls: Mutex<Vec<(String, String, Vec<Value>)>>,
}

impl ServiceBackend for Recorder {
    fn has(&self, id: &str) -> bool {
        id == "App\\Repository\\SaleRepository"
    }
    fn call(
        &self,
        id: &str,
        method: &str,
        args: Vec<Value>,
    ) -> Result<Value, oxidize::ServiceError> {
        self.calls
            .lock()
            .unwrap()
            .push((id.into(), method.into(), args));
        Ok(match method {
            "findForReport" => json!([{"id": 1, "amount": 1.5}, {"id": 2, "amount": 2.0}]),
            "count" => json!(7),
            _ => Value::Null,
        })
    }
}

#[test]
fn proxy_maps_names_and_arguments() {
    let rec = Recorder::default();
    let ctx = Ctx::new(&rec);
    let repo: SaleRepositoryProxy = ctx.get().unwrap();
    assert_eq!(
        repo.find_for_report("eu", 2).unwrap(),
        vec![Sale { id: 1, amount: 1.5 }, Sale { id: 2, amount: 2.0 }]
    );
    assert_eq!(repo.total().unwrap(), 7);
    repo.touch().unwrap();
    let calls = rec.calls.lock().unwrap();
    assert_eq!(
        calls[0],
        (
            "App\\Repository\\SaleRepository".into(),
            "findForReport".into(),
            vec![json!("eu"), json!(2)]
        )
    );
    assert_eq!(calls[1].1, "count");
    assert_eq!((calls[2].1.as_str(), calls[2].2.len()), ("touch", 0));
}

#[test]
fn proxy_is_unavailable_when_service_is_not_exposed() {
    let ctx = Ctx::new(&NoServices);
    assert!(matches!(
        ctx.get::<SaleRepositoryProxy>(),
        Err(ServiceError::NotFound(_))
    ));
}

#[test]
fn proxy_in_a_route_handler() {
    let req = Request {
        params: [("region".to_string(), "eu".to_string())].into(),
        ..Default::default()
    };
    assert_eq!(
        dispatch("report", req, &Recorder::default()).unwrap().body,
        "3.5"
    );
}
