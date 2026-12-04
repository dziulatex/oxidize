//! Dispatching PHP events from Rust: `ctx.dispatch_event("App\\Event\\OrderPlaced", &payload)`.
//! Listening to them is `#[listener(event = "App\\Event\\OrderPlaced")]`.

use crate::{Ctx, ServiceError};
use serde::{de::DeserializeOwned, Serialize};
use serde_json::Value;

impl Ctx<'_> {
    /// Denormalizes `payload` into the PHP event class, dispatches it with Symfony's
    /// event dispatcher (PHP and Rust listeners run), and returns the event after
    /// dispatch, normalized (listeners' changes included).
    pub fn dispatch_event<P: Serialize + ?Sized>(
        &self,
        class: &str,
        payload: &P,
    ) -> Result<Value, ServiceError> {
        self.state_op(
            "event.dispatch",
            vec![class.into(), crate::ctx::encode(payload)?],
        )
    }

    /// [`dispatch_event`](Self::dispatch_event), decoding the dispatched event into `E`.
    pub fn dispatch_event_as<E: DeserializeOwned, P: Serialize + ?Sized>(
        &self,
        class: &str,
        payload: &P,
    ) -> Result<E, ServiceError> {
        let out = self.dispatch_event(class, payload)?;
        serde_json::from_value(out)
            .map_err(|e| ServiceError::Codec(format!("dispatched {class}: {e}")))
    }
}

#[cfg(test)]
mod tests {
    use crate::testing::FakeState;
    use crate::Ctx;
    use serde_json::json;

    #[derive(serde::Deserialize, Debug, PartialEq)]
    struct Placed {
        status: String,
    }

    #[test]
    fn dispatches_class_and_payload_and_decodes_the_result() {
        let fake = FakeState::new(|_, args| {
            let mut ev = args[1].clone();
            ev["status"] = json!("review");
            Ok(ev)
        });
        let ctx = Ctx::new(&fake);
        let ev: Placed = ctx
            .dispatch_event_as("App\\Event\\OrderPlaced", &json!({ "status": "new" }))
            .unwrap();
        assert_eq!(
            ev,
            Placed {
                status: "review".into()
            }
        );
        assert_eq!(
            fake.calls()[0],
            (
                "event.dispatch".to_string(),
                vec![json!("App\\Event\\OrderPlaced"), json!({ "status": "new" })]
            )
        );
        assert!(ctx.dispatch_event_as::<Vec<u8>, _>("X", &()).is_err());
    }
}
