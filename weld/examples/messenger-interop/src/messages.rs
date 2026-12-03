//! The demo app's `App\Message\Interop\*` classes, field for field.

use serde::{Deserialize, Serialize};
use weld_messenger::message;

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
