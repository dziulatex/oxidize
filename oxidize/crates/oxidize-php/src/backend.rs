//! `ServiceBackend` over the PHP `Oxidize\Bundle\ServiceBridge` object.
//!
//! The bridge catches PHP exceptions itself and answers with an envelope
//! `['ok' => bool, 'value' => mixed, 'error' => string]`, so no exception is
//! ever left pending inside the engine while Rust code runs.
//!
//! Every call goes through [`crate::fatal`]: a PHP fatal error or `exit()`
//! inside the bridge becomes [`ServiceError::Fatal`] and the Rust frames
//! unwind normally.

use crate::fatal::{self, CallError};
use crate::trace;
use crate::zval_json::{json_to_zval, zval_to_json};
use ext_php_rs::types::Zval;
use oxidize::{ServiceBackend, ServiceError};
use serde_json::Value;

pub struct PhpServices<'a> {
    bridge: &'a Zval,
    /// The PHP (NTS) thread; the engine must never be entered from another one.
    owner: std::thread::ThreadId,
}

// SAFETY: the only non-thread-safe field is `bridge`, and it is dereferenced
// exclusively by `bridge()`, which checks that the caller is the owner thread
// (the PHP thread that created this value). Other threads get an error, never
// a reference, so no data race on PHP memory is possible.
unsafe impl Send for PhpServices<'_> {}
unsafe impl Sync for PhpServices<'_> {}

impl<'a> PhpServices<'a> {
    pub fn new(bridge: &'a Zval) -> Self {
        Self {
            bridge,
            owner: std::thread::current().id(),
        }
    }

    fn bridge(&self) -> Result<&'a Zval, String> {
        if std::thread::current().id() == self.owner {
            Ok(self.bridge)
        } else {
            Err(
                "PHP services can only be called from the PHP thread that handles the request"
                    .into(),
            )
        }
    }
}

fn failed(e: CallError, call_err: impl FnOnce(String) -> ServiceError) -> ServiceError {
    match e {
        CallError::Abort(abort) => ServiceError::Fatal(abort.to_string()),
        CallError::Failed(message) => call_err(message),
    }
}

impl ServiceBackend for PhpServices<'_> {
    fn unavailable(&self) -> Option<String> {
        self.bridge().err()
    }

    fn has(&self, id: &str) -> bool {
        let Ok(bridge) = self.bridge() else {
            return false;
        };
        trace::php_has(id, || has_on(bridge, id))
    }

    fn call(&self, id: &str, method: &str, args: Vec<Value>) -> Result<Value, ServiceError> {
        trace::php_call(
            "php.service",
            || format!("{id}::{method}"),
            args,
            |args| self.call_bridge(id, method, args),
            |v| Some(v),
        )
    }

    fn state(&self, op: &str, args: Vec<Value>) -> Result<Option<Value>, ServiceError> {
        trace::php_call(
            "php.state",
            || op.to_string(),
            args,
            |args| self.state_bridge(op, args),
            |v| v.as_ref(),
        )
    }
}

fn has_on(bridge: &Zval, id: &str) -> bool {
    match fatal::call_method(bridge, "has", vec![&id]) {
        Ok(z) => z.bool().unwrap_or(false),
        // Claim the id after a fatal error or exit(): `call` then reports
        // `ServiceError::Fatal` instead of a misleading "not exposed".
        Err(CallError::Abort(_)) => true,
        Err(CallError::Failed(_)) => false,
    }
}

impl PhpServices<'_> {
    fn call_bridge(&self, id: &str, method: &str, args: Vec<Value>) -> Result<Value, ServiceError> {
        let call_err = |message: String| ServiceError::Call {
            id: id.into(),
            method: method.into(),
            message,
        };
        let args = json_to_zval(&Value::Array(args)).map_err(|e| ServiceError::Codec(e.0))?;
        let out = fatal::call_method(
            self.bridge().map_err(call_err)?,
            "call",
            vec![&id, &method, &args],
        )
        .map_err(|e| failed(e, call_err))?;
        let envelope = zval_to_json(&out);
        fatal::release(out).map_err(|a| ServiceError::Fatal(a.to_string()))?;
        let envelope = envelope.map_err(|e| ServiceError::Codec(e.0))?;
        match envelope.get("ok").and_then(Value::as_bool) {
            Some(true) => Ok(envelope.get("value").cloned().unwrap_or(Value::Null)),
            Some(false) => Err(call_err(
                envelope
                    .get("error")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown error")
                    .to_string(),
            )),
            None => Err(ServiceError::Codec(
                "malformed reply from ServiceBridge".into(),
            )),
        }
    }

    fn state_bridge(&self, op: &str, args: Vec<Value>) -> Result<Option<Value>, ServiceError> {
        let err = |message: String| ServiceError::Call {
            id: "php.state".into(),
            method: op.into(),
            message,
        };
        let args = json_to_zval(&Value::Array(args)).map_err(|e| ServiceError::Codec(e.0))?;
        let out = fatal::call_method(self.bridge().map_err(err)?, "state", vec![&op, &args])
            .map_err(|e| failed(e, err))?;
        let envelope = zval_to_json(&out);
        fatal::release(out).map_err(|a| ServiceError::Fatal(a.to_string()))?;
        let envelope = envelope.map_err(|e| ServiceError::Codec(e.0))?;
        match envelope.get("ok").and_then(Value::as_bool) {
            Some(true) => Ok(Some(envelope.get("value").cloned().unwrap_or(Value::Null))),
            Some(false) => Err(err(envelope
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("unknown error")
                .to_string())),
            None => Err(ServiceError::Codec(
                "malformed reply from ServiceBridge::state".into(),
            )),
        }
    }
}
