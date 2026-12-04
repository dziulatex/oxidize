//! Message types shared by the integration tests: the demo app's interop classes.
#![allow(dead_code)]

use weld_messenger::prelude::*;

#[message(php = "App\\Message\\Interop\\OrderPlaced")]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OrderPlaced {
    pub order_id: String,
    pub amount_cents: i64,
    #[serde(default)]
    pub items: Vec<String>,
    #[serde(default)]
    pub note: Option<String>,
}

#[message(php = "App\\Message\\Interop\\InvoiceRequested")]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InvoiceRequested {
    pub order_id: String,
    pub total_cents: i64,
    pub currency: String,
}

#[message(php = "App\\Message\\Interop\\FailingTask")]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FailingTask {
    pub id: String,
}

pub fn fixture(name: &str) -> weld_messenger::EncodedEnvelope {
    let path = format!(
        "{}/tests/fixtures/php/{name}.json",
        env!("CARGO_MANIFEST_DIR")
    );
    serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap()
}

pub fn order(id: &str) -> OrderPlaced {
    OrderPlaced {
        order_id: id.into(),
        amount_cents: 4250,
        items: vec!["book".into(), "pen / ink".into(), "zażółć".into()],
        note: Some("gift \"wrap\"".into()),
    }
}
