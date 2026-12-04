//! Plain Rust functions callable from PHP and Twig, declared with `#[rust_fn]`.

use crate::{Ctx, ServiceBackend};
use serde_json::Value;
use std::panic::{catch_unwind, AssertUnwindSafe};

/// How a function is exposed to Twig.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Twig {
    None,
    Filter,
    Function,
}

impl Twig {
    pub fn as_str(self) -> &'static str {
        match self {
            Twig::None => "",
            Twig::Filter => "filter",
            Twig::Function => "function",
        }
    }
}

pub struct RustFn {
    /// Name used from PHP (`$rust->name(...)`) and Twig.
    pub name: &'static str,
    pub twig: Twig,
    pub func: crate::services::MethodFn,
}

inventory::collect!(RustFn);

pub fn functions() -> Vec<&'static RustFn> {
    let mut all: Vec<_> = inventory::iter::<RustFn>.into_iter().collect();
    all.sort_by_key(|f| f.name);
    all
}

pub fn duplicate_functions() -> Vec<&'static str> {
    let all = functions();
    let mut d: Vec<_> = all
        .windows(2)
        .filter(|w| w[0].name == w[1].name)
        .map(|w| w[0].name)
        .collect();
    d.dedup();
    d
}

pub fn call_function(
    name: &str,
    args: Vec<Value>,
    backend: &dyn ServiceBackend,
) -> Result<Value, String> {
    call_function_with(name, &mut crate::services::JsonArgs(args), backend)
}

/// Like [`call_function`], with arguments from any [`crate::services::ArgSource`].
pub fn call_function_with(
    name: &str,
    args: &mut dyn crate::services::ArgSource,
    backend: &dyn ServiceBackend,
) -> Result<Value, String> {
    let mut out = crate::services::JsonSink::default();
    call_function_into(name, args, backend, &mut out)?;
    Ok(out.0.unwrap_or(Value::Null))
}

/// Like [`call_function_with`], with the result written to `out`.
pub fn call_function_into(
    name: &str,
    args: &mut dyn crate::services::ArgSource,
    backend: &dyn ServiceBackend,
    out: &mut dyn crate::services::ResultSink,
) -> Result<(), String> {
    let f = inventory::iter::<RustFn>
        .into_iter()
        .find(|f| f.name == name)
        .ok_or_else(|| format!("No Rust function named \"{name}\""))?;
    let ctx = Ctx::new(backend);
    catch_unwind(AssertUnwindSafe(|| (f.func)(args, &ctx, out))).unwrap_or_else(|p| {
        Err(format!(
            "Rust function {name}() panicked: {}",
            crate::registry::panic_message(p.as_ref())
        ))
    })
}
