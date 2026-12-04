//! Symfony Serializer from Rust, so output follows the PHP class metadata
//! (`#[Groups]`, `#[SerializedName]`, `#[Ignore]`, name converters, encoders).

use crate::{Ctx, ServiceError};
use serde::{de::DeserializeOwned, Serialize};
use serde_json::Value;

fn groups_value(groups: &[&str]) -> Value {
    if groups.is_empty() {
        Value::Null
    } else {
        serde_json::json!(groups)
    }
}

fn string(v: Value, op: &str) -> Result<String, ServiceError> {
    v.as_str()
        .map(str::to_owned)
        .ok_or_else(|| ServiceError::Codec(format!("{op} did not return a string")))
}

impl Ctx<'_> {
    /// Serializes plain data with Symfony's encoders (`json`, `xml`, `csv`, `yaml`, ...).
    /// Groups apply to objects only: use [`serialize_as`](Self::serialize_as) for them.
    pub fn serialize<T: Serialize + ?Sized>(
        &self,
        value: &T,
        format: &str,
        groups: &[&str],
    ) -> Result<String, ServiceError> {
        let out = self.state_op(
            "serializer.serialize",
            vec![
                crate::ctx::encode(value)?,
                format.into(),
                Value::Null,
                groups_value(groups),
            ],
        )?;
        string(out, "serializer.serialize")
    }

    /// Denormalizes `value` into the PHP class `class`, then serializes the object, so
    /// its groups and serialized names apply.
    pub fn serialize_as<T: Serialize + ?Sized>(
        &self,
        value: &T,
        class: &str,
        format: &str,
        groups: &[&str],
    ) -> Result<String, ServiceError> {
        let out = self.state_op(
            "serializer.serialize",
            vec![
                crate::ctx::encode(value)?,
                format.into(),
                class.into(),
                groups_value(groups),
            ],
        )?;
        string(out, "serializer.serialize")
    }

    /// Deserializes `data` into the PHP class `class` (with groups), then hands the
    /// object to Rust as `T` (normalized with the same groups and serialized names).
    pub fn deserialize<T: DeserializeOwned>(
        &self,
        data: &str,
        class: &str,
        format: &str,
        groups: &[&str],
    ) -> Result<T, ServiceError> {
        let out = self.state_op(
            "serializer.deserialize",
            vec![
                data.into(),
                class.into(),
                format.into(),
                groups_value(groups),
            ],
        )?;
        serde_json::from_value(out)
            .map_err(|e| ServiceError::Codec(format!("deserialize as {class}: {e}")))
    }
}

#[cfg(test)]
mod tests {
    use crate::testing::FakeState;
    use crate::Ctx;
    use serde_json::{json, Value};

    #[derive(serde::Deserialize, Debug, PartialEq)]
    struct Product {
        id: u32,
        product_name: String,
    }

    #[test]
    fn serialize_variants_send_class_and_groups() {
        let fake = FakeState::new(|_, _| Ok(json!("{}")));
        let ctx = Ctx::new(&fake);
        ctx.serialize(&json!({ "a": 1 }), "json", &[]).unwrap();
        ctx.serialize_as(&json!({ "id": 1 }), "App\\Product", "xml", &["public"])
            .unwrap();
        let calls = fake.calls();
        assert_eq!(
            calls[0].1,
            vec![json!({ "a": 1 }), json!("json"), Value::Null, Value::Null]
        );
        assert_eq!(
            calls[1].1,
            vec![
                json!({ "id": 1 }),
                json!("xml"),
                json!("App\\Product"),
                json!(["public"])
            ]
        );
    }

    #[test]
    fn deserialize_decodes_the_normalized_object() {
        let fake = FakeState::new(|_, _| Ok(json!({ "id": 7, "product_name": "Lamp" })));
        let ctx = Ctx::new(&fake);
        let p: Product = ctx
            .deserialize(r#"{"id":7}"#, "App\\Product", "json", &["public"])
            .unwrap();
        assert_eq!(
            p,
            Product {
                id: 7,
                product_name: "Lamp".into()
            }
        );
        assert_eq!(
            fake.calls()[0].1,
            vec![
                json!(r#"{"id":7}"#),
                json!("App\\Product"),
                json!("json"),
                json!(["public"])
            ]
        );
        let bad: Result<Vec<u8>, _> = ctx.deserialize("{}", "App\\Product", "json", &[]);
        assert!(bad
            .unwrap_err()
            .to_string()
            .contains("deserialize as App\\Product"));
    }
}
