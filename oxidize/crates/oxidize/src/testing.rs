//! Test doubles for code that uses `Ctx`.

use crate::{ServiceBackend, ServiceError};
use serde_json::Value;
use std::sync::Mutex;

type Reply = Box<dyn Fn(&str, &[Value]) -> Result<Value, ServiceError> + Send + Sync>;

/// A backend whose PHP request state is a closure: `state(op, args)` calls it and
/// records the call. No services.
///
/// ```
/// use oxidize::{testing::FakeState, Ctx};
/// let fake = FakeState::new(|op, _args| Ok(serde_json::json!(op)));
/// let ctx = Ctx::new(&fake);
/// assert_eq!(ctx.render("a.html.twig", &()).unwrap(), "twig.render");
/// assert_eq!(fake.calls()[0].0, "twig.render");
/// ```
pub struct FakeState {
    reply: Reply,
    calls: Mutex<Vec<(String, Vec<Value>)>>,
}

impl FakeState {
    pub fn new(
        reply: impl Fn(&str, &[Value]) -> Result<Value, ServiceError> + Send + Sync + 'static,
    ) -> Self {
        FakeState {
            reply: Box::new(reply),
            calls: Mutex::new(Vec::new()),
        }
    }

    /// Every `(op, args)` received, in order.
    pub fn calls(&self) -> Vec<(String, Vec<Value>)> {
        self.calls.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }

    /// The operations received, in order.
    pub fn ops(&self) -> Vec<String> {
        self.calls().into_iter().map(|(op, _)| op).collect()
    }
}

impl ServiceBackend for FakeState {
    fn has(&self, _id: &str) -> bool {
        false
    }
    fn call(&self, id: &str, _method: &str, _args: Vec<Value>) -> Result<Value, ServiceError> {
        Err(ServiceError::NotFound(id.to_string()))
    }
    fn state(&self, op: &str, args: Vec<Value>) -> Result<Option<Value>, ServiceError> {
        self.calls
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push((op.to_string(), args.clone()));
        (self.reply)(op, &args).map(Some)
    }
}
