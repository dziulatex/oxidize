//! Rust services callable from PHP, declared with `#[rust_service]`.
//!
//! The bundle generates a PHP adapter class implementing the PHP interface
//! named by `implements`, and aliases the interface to it, so every PHP
//! caller that autowires the interface runs the Rust implementation.

use crate::{Ctx, ServiceBackend};
use serde_json::Value;
use std::panic::{catch_unwind, AssertUnwindSafe};

/// Generated wrapper of a `#[rust_service]` method or `#[rust_fn]`: decodes the
/// arguments, calls the function and hands its result to the sink.
pub type MethodFn = fn(&mut dyn ArgSource, &Ctx<'_>, &mut dyn ResultSink) -> Result<(), String>;

/// Where a call's result goes: a JSON value ([`JsonSink`]: mode B, tests) or
/// straight into a PHP value (the extension), with no intermediate JSON tree.
pub trait ResultSink {
    /// Called once with the (successful) result.
    fn put(&mut self, value: &dyn erased_serde::Serialize) -> Result<(), String>;

    /// A builder the result is written into instead of `put`, without
    /// type-erased dispatch per value (see [`crate::tree`]). The sink takes
    /// the finished value from it.
    fn builder(&mut self) -> Option<&mut dyn crate::tree::Builder> {
        None
    }
}

/// Collects the result as a `serde_json::Value`.
#[derive(Default)]
pub struct JsonSink(pub Option<Value>);

impl ResultSink for JsonSink {
    fn put(&mut self, value: &dyn erased_serde::Serialize) -> Result<(), String> {
        self.0 =
            Some(serde_json::to_value(value).map_err(|e| format!("result encoding failed: {e}"))?);
        Ok(())
    }
}

/// Where call arguments come from: JSON values (mode B, tests) or PHP values
/// decoded directly (the extension), with no intermediate JSON tree.
pub trait ArgSource {
    fn len(&self) -> usize;
    fn is_empty(&self) -> bool {
        self.len() == 0
    }
    /// A deserializer for argument `i` (each argument is taken at most once).
    fn deserializer<'a>(
        &'a mut self,
        i: usize,
    ) -> Option<Box<dyn erased_serde::Deserializer<'a> + 'a>>;

    /// Argument `i` as a host value read without type-erased dispatch per
    /// value (see [`crate::tree`]); preferred over `deserializer` when given.
    fn node<'a>(&'a self, _i: usize) -> Option<&'a dyn crate::tree::Node<'a>> {
        None
    }
}

/// Arguments as JSON values.
pub struct JsonArgs(pub Vec<Value>);

impl ArgSource for JsonArgs {
    fn len(&self) -> usize {
        self.0.len()
    }
    fn deserializer<'a>(
        &'a mut self,
        i: usize,
    ) -> Option<Box<dyn erased_serde::Deserializer<'a> + 'a>> {
        let v = self.0.get_mut(i)?.take();
        Some(Box::new(<dyn erased_serde::Deserializer>::erase(v)))
    }
}

pub struct RustMethod {
    /// PHP (camelCase) method name.
    pub name: &'static str,
    pub func: MethodFn,
}

pub struct RustService {
    /// FQCN of the PHP interface this service implements (also its id).
    pub implements: &'static str,
    /// Rust type name, for messages.
    pub rust_type: &'static str,
    pub methods: &'static [RustMethod],
}

inventory::collect!(RustService);

pub fn rust_services() -> Vec<&'static RustService> {
    let mut all: Vec<_> = inventory::iter::<RustService>.into_iter().collect();
    all.sort_by_key(|s| s.implements);
    all
}

/// Interfaces implemented by more than one Rust service (a configuration error).
pub fn duplicate_interfaces() -> Vec<&'static str> {
    let all = rust_services();
    let mut d: Vec<_> = all
        .windows(2)
        .filter(|w| w[0].implements == w[1].implements)
        .map(|w| w[0].implements)
        .collect();
    d.dedup();
    d
}

pub fn call_service(
    implements: &str,
    method: &str,
    args: Vec<Value>,
    backend: &dyn ServiceBackend,
) -> Result<Value, String> {
    call_service_with(implements, method, &mut JsonArgs(args), backend)
}

/// Like [`call_service`], with arguments from any [`ArgSource`].
pub fn call_service_with(
    implements: &str,
    method: &str,
    args: &mut dyn ArgSource,
    backend: &dyn ServiceBackend,
) -> Result<Value, String> {
    let mut out = JsonSink::default();
    call_service_into(implements, method, args, backend, &mut out)?;
    Ok(out.0.unwrap_or(Value::Null))
}

/// Like [`call_service_with`], with the result written to `out`.
pub fn call_service_into(
    implements: &str,
    method: &str,
    args: &mut dyn ArgSource,
    backend: &dyn ServiceBackend,
    out: &mut dyn ResultSink,
) -> Result<(), String> {
    let svc = inventory::iter::<RustService>
        .into_iter()
        .find(|s| s.implements == implements)
        .ok_or_else(|| format!("No Rust service implements \"{implements}\""))?;
    let m = svc
        .methods
        .iter()
        .find(|m| m.name == method)
        .ok_or_else(|| format!("Rust service {} has no method {method}()", svc.rust_type))?;
    let ctx = Ctx::new(backend);
    catch_unwind(AssertUnwindSafe(|| (m.func)(args, &ctx, out))).unwrap_or_else(|p| {
        Err(format!(
            "{}::{method}() panicked: {}",
            svc.rust_type,
            crate::registry::panic_message(p.as_ref())
        ))
    })
}

/// Decodes argument `i` of a call; used by generated code.
#[doc(hidden)]
pub fn arg<T: serde::de::DeserializeOwned>(
    args: &mut dyn ArgSource,
    i: usize,
    name: &str,
) -> Result<T, String> {
    if let Some(node) = args.node(i) {
        return T::deserialize(crate::tree::NodeDeserializer::new(node))
            .map_err(|e| format!("argument ${name}: {e}"));
    }
    match args.deserializer(i) {
        Some(mut d) => {
            erased_serde::deserialize::<T>(&mut *d).map_err(|e| format!("argument ${name}: {e}"))
        }
        // Missing trailing arguments behave like null (Option<T> = None).
        None => serde_json::from_value(Value::Null).map_err(|e| format!("argument ${name}: {e}")),
    }
}

/// What a Rust service method may return.
pub trait IntoServiceResult {
    fn into_service_result(self) -> Result<Value, String>;

    /// Hands the result to `out` (generated code); the default goes through JSON.
    fn emit(self, out: &mut dyn ResultSink) -> Result<(), String>
    where
        Self: Sized,
    {
        out.put(&self.into_service_result()?)
    }
}

impl<T: serde::Serialize, E: std::fmt::Display> IntoServiceResult for Result<T, E> {
    fn into_service_result(self) -> Result<Value, String> {
        let v = self.map_err(|e| e.to_string())?;
        serde_json::to_value(v).map_err(|e| format!("result encoding failed: {e}"))
    }

    fn emit(self, out: &mut dyn ResultSink) -> Result<(), String> {
        emit(out, self.map_err(|e| e.to_string())?)
    }
}

/// Wraps plain (infallible) return values.
#[doc(hidden)]
pub fn ok<T: serde::Serialize>(v: T) -> Result<Value, String> {
    serde_json::to_value(v).map_err(|e| format!("result encoding failed: {e}"))
}

/// Hands a plain (infallible) return value to `out`; used by generated code.
#[doc(hidden)]
pub fn emit<T: serde::Serialize>(out: &mut dyn ResultSink, v: T) -> Result<(), String> {
    match out.builder() {
        Some(b) => v
            .serialize(crate::tree::BuilderSerializer(b))
            .map_err(|e| format!("result encoding failed: {e}")),
        None => out.put(&v),
    }
}

/// `ServiceBackend` over the `#[rust_service]` registry: ids are the PHP
/// interface names. Put it before the PHP backend in a `ChainBackend`, so a
/// service moved to Rust is called directly, with no PHP round trip.
pub struct RustServices;

impl ServiceBackend for RustServices {
    fn has(&self, id: &str) -> bool {
        inventory::iter::<RustService>
            .into_iter()
            .any(|s| s.implements == id)
    }
    fn call(&self, id: &str, method: &str, args: Vec<Value>) -> Result<Value, crate::ServiceError> {
        call_service(id, method, args, &crate::NoServices).map_err(|message| {
            crate::ServiceError::Call {
                id: id.into(),
                method: method.into(),
                message,
            }
        })
    }
}
