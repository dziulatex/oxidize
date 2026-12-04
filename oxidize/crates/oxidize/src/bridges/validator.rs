//! Symfony Validator from Rust: `ctx.validate(&value, "App\\Dto\\Signup")`.

use crate::{Ctx, ServiceError};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// One constraint violation, as Symfony reports it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Violation {
    /// Property path (`email`, `address.city`, `items[0].qty`).
    pub path: String,
    pub message: String,
    /// The constraint's error code (e.g. `Email::INVALID_FORMAT_ERROR`); values of the
    /// wrong type use `Type::INVALID_TYPE_ERROR`.
    pub code: Option<String>,
}

impl Ctx<'_> {
    /// Denormalizes `value` into the PHP class `class` with the serializer and
    /// validates it against the class constraints (`Default` group).
    pub fn validate<T: Serialize + ?Sized>(
        &self,
        value: &T,
        class: &str,
    ) -> Result<Vec<Violation>, ServiceError> {
        self.validate_groups(value, class, &[])
    }

    /// Like [`validate`](Self::validate), with validation groups.
    pub fn validate_groups<T: Serialize + ?Sized>(
        &self,
        value: &T,
        class: &str,
        groups: &[&str],
    ) -> Result<Vec<Violation>, ServiceError> {
        let groups = if groups.is_empty() {
            Value::Null
        } else {
            serde_json::json!(groups)
        };
        let out = self.state_op(
            "validate",
            vec![crate::ctx::encode(value)?, class.into(), groups],
        )?;
        serde_json::from_value(out).map_err(|e| ServiceError::Codec(format!("validate: {e}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::FakeState;
    use serde_json::json;

    #[test]
    fn sends_data_class_and_groups_and_decodes_violations() {
        let fake = FakeState::new(|_, args| {
            Ok(if args[0]["email"] == "nope" {
                json!([{ "path": "email", "message": "This value is not a valid email address.", "code": "bd79c0ab" }])
            } else {
                json!([])
            })
        });
        let ctx = Ctx::new(&fake);
        let bad = ctx
            .validate(&json!({ "email": "nope" }), "App\\Dto\\Signup")
            .unwrap();
        assert_eq!(
            bad,
            vec![Violation {
                path: "email".into(),
                message: "This value is not a valid email address.".into(),
                code: Some("bd79c0ab".into()),
            }]
        );
        assert!(ctx
            .validate_groups(
                &json!({ "email": "a@b.c" }),
                "App\\Dto\\Signup",
                &["strict"]
            )
            .unwrap()
            .is_empty());
        let calls = fake.calls();
        assert_eq!(
            calls[0].1,
            vec![
                json!({ "email": "nope" }),
                json!("App\\Dto\\Signup"),
                Value::Null
            ]
        );
        assert_eq!(calls[1].1[2], json!(["strict"]));
    }

    #[test]
    fn malformed_replies_are_codec_errors() {
        let fake = FakeState::new(|_, _| Ok(json!("not a list")));
        assert!(matches!(
            Ctx::new(&fake).validate(&(), "X"),
            Err(ServiceError::Codec(_))
        ));
    }
}
