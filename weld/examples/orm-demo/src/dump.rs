//! The canonical JSON of the demo tables as weld-orm reads them (mirror of the PHP
//! command `app:orm-e2e dump`).

use crate::entity::{Customer, Order, OrderItem, Profile, Tag};
use serde_json::{json, Value as Json};
use weld_orm::chrono::Utc;
use weld_orm::{DbValue, Direction, EntityManager, Result};

fn dec(d: weld_orm::rust_decimal::Decimal) -> String {
    d.normalize().to_string()
}

/// Every row with its associations, loaded explicitly with `with(..)`.
pub async fn dump(em: &EntityManager) -> Result<Json> {
    em.clear();
    let customers = em
        .query::<Customer>()
        .order_by(Customer::fields().id, Direction::Asc)
        .with("orders")
        .with("profile")
        .get_result()
        .await?;
    let orders = em
        .query::<Order>()
        .order_by(Order::fields().id, Direction::Asc)
        .with("customer")
        .with("items")
        .with("tags")
        .get_result()
        .await?;
    let items = em
        .query::<OrderItem>()
        .order_by(OrderItem::fields().id, Direction::Asc)
        .get_result()
        .await?;
    let mut tags = em.repository::<Tag>().find_all().await?;
    em.load(&tags, "orders").await?;
    tags.sort_by(|a, b| a.read().name.cmp(&b.read().name));
    let profiles = em
        .query::<Profile>()
        .order_by(Profile::fields().id, Direction::Asc)
        .get_result()
        .await?;

    let customers: Vec<Json> = customers
        .iter()
        .map(|c| {
            let c = c.read();
            json!({
                "id": c.id,
                "email": c.email,
                "created_at": c.created_at.format("%Y-%m-%d %H:%M:%S").to_string(),
                "address": { "street": c.address.street, "city": c.address.city, "zip": c.address.zip },
                "order_numbers": c.orders.iter().map(|o| o.read().number.clone()).collect::<Vec<_>>(),
                "profile_id": c.profile.get().map(|p| p.read().id),
            })
        })
        .collect();
    let orders: Vec<Json> = orders
        .iter()
        .map(|o| {
            let o = o.read();
            let mut item_ids: Vec<i32> = o.items.iter().filter_map(|i| i.read().id).collect();
            item_ids.sort();
            let mut tag_names: Vec<String> = o.tags.iter().map(|t| t.read().name.clone()).collect();
            tag_names.sort();
            let customer = o.customer.get().expect("customer loaded").read();
            json!({
                "id": o.id,
                "number": o.number,
                "status": o.status.to_value_json(),
                "priority": o.priority.map(|p| p.to_value_json()),
                "total": dec(o.total),
                "placed_at": o.placed_at.with_timezone(&Utc).format("%Y-%m-%dT%H:%M:%S+00:00").to_string(),
                "meta": o.meta,
                "labels": o.labels,
                "note": o.note,
                "updated_at": o.updated_at.map(|t| t.format("%Y-%m-%d %H:%M:%S").to_string()),
                "customer_id": customer.id,
                "customer_email": customer.email,
                "item_ids": item_ids,
                "tag_names": tag_names,
            })
        })
        .collect();
    let items: Vec<Json> = items
        .iter()
        .map(|i| {
            let i = i.read();
            json!({
                "id": i.id, "order_id": i.order.id().to_json(), "product": i.product, "quantity": i.quantity,
                "discount": i.discount, "stock_ref": i.stock_ref, "gift": i.gift,
            })
        })
        .collect();
    let tags: Vec<Json> = tags
        .iter()
        .map(|t| {
            let t = t.read();
            let mut numbers: Vec<String> = t.orders.iter().map(|o| o.read().number.clone()).collect();
            numbers.sort();
            json!({ "id": t.id.map(|u| u.hyphenated().to_string()), "name": t.name, "order_numbers": numbers })
        })
        .collect();
    let profiles: Vec<Json> = profiles
        .iter()
        .map(|p| {
            let p = p.read();
            json!({
                "id": p.id,
                "customer_id": p.customer.id().to_json(),
                "birthday": p.birthday.map(|d| d.format("%Y-%m-%d").to_string()),
                "external_id": p.external_id.map(|u| u.hyphenated().to_string()),
                "opens_at": p.opens_at.map(|t| t.format("%H:%M:%S").to_string()),
            })
        })
        .collect();
    Ok(
        json!({ "customers": customers, "orders": orders, "items": items, "tags": tags, "profiles": profiles }),
    )
}

/// JSON of a scalar column value (enum backing values, foreign keys).
trait ToJson {
    fn to_json(&self) -> Json;
}

impl ToJson for weld_orm::Value {
    fn to_json(&self) -> Json {
        match self {
            weld_orm::Value::Null => Json::Null,
            weld_orm::Value::Int(i) => json!(i),
            weld_orm::Value::String(s) => json!(s),
            other => json!(other.describe()),
        }
    }
}

trait EnumJson {
    fn to_value_json(&self) -> Json;
}

impl<T: DbValue> EnumJson for T {
    fn to_value_json(&self) -> Json {
        self.to_value().to_json()
    }
}
