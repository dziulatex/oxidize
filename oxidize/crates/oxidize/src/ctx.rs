//! Per-call context: access to services that live in the host container
//! (the Symfony container in mode A; Weld, then PHP, in mode B).

use serde::{de::DeserializeOwned, Serialize};
use serde_json::Value;

/// Error raised when a host service cannot be reached or a call fails.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServiceError {
    /// The id is not exposed to Rust (see `#[AsRustService]` / `oxidize.services`).
    NotFound(String),
    /// The host method threw or the call itself failed.
    Call {
        id: String,
        method: String,
        message: String,
    },
    /// Arguments or the return value could not be (de)serialized.
    Codec(String),
    /// PHP hit a fatal error (or `exit()`) during the call: the PHP request is
    /// ending. Every further PHP call fails the same way; return, and the
    /// extension hands the fatal error back to PHP once Rust has unwound.
    Fatal(String),
}

impl std::fmt::Display for ServiceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ServiceError::NotFound(id) => write!(
                f,
                "Service \"{id}\" is not exposed to Rust. Mark it with #[AsRustService] or list it under oxidize.services."
            ),
            ServiceError::Call { id, method, message } => {
                write!(f, "Call to {id}::{method}() failed: {message}")
            }
            ServiceError::Codec(m) => write!(f, "Service value conversion failed: {m}"),
            ServiceError::Fatal(m) => f.write_str(m),
        }
    }
}

impl std::error::Error for ServiceError {}

/// Implemented by each transport (PHP extension, native server, test double).
/// `Send + Sync` so that proxies can implement `Send + Sync` traits (as Weld
/// services must); backends bound to one thread enforce it at call time.
pub trait ServiceBackend: Send + Sync {
    fn has(&self, id: &str) -> bool;
    fn call(&self, id: &str, method: &str, args: Vec<Value>) -> Result<Value, ServiceError>;

    /// A natively implemented service for a type key (`TypeId` of e.g.
    /// `dyn Greeter + Send + Sync`), boxed as `Arc<T>`. Used by `<Trait>Service`
    /// to prefer a Rust implementation (e.g. from a Weld container) over PHP.
    fn native(&self, _type_id: std::any::TypeId) -> Option<Box<dyn std::any::Any>> {
        None
    }

    /// Why this backend cannot serve anything right now (e.g. called from a
    /// thread that is not the PHP thread). Turns a misleading "not exposed"
    /// into the real cause.
    fn unavailable(&self) -> Option<String> {
        None
    }

    /// State of the current PHP request (`session.get`, `user`, `is_granted`, ...).
    /// `Ok(None)` = this backend has no PHP request state.
    fn state(&self, _op: &str, _args: Vec<Value>) -> Result<Option<Value>, ServiceError> {
        Ok(None)
    }

    /// Ends the PHP request this backend holds for the native request (mode B
    /// request scope): `kernel.response` and `kernel.terminate` run, the
    /// session is saved and the PHP worker is released. Later PHP calls fail.
    /// `Ok(false)` = nothing to end here (mode A, no PHP backend, already ended).
    fn end_scope(&self) -> Result<bool, ServiceError> {
        Ok(false)
    }
}

/// `NotFound`, unless a backend reports why it cannot answer at all.
fn missing(backend: &dyn ServiceBackend, id: &str, method: &str) -> ServiceError {
    match backend.unavailable() {
        Some(message) => ServiceError::Call {
            id: id.into(),
            method: method.into(),
            message,
        },
        None => ServiceError::NotFound(id.to_string()),
    }
}

/// Asks several backends in order: the first that has an id answers for it.
pub struct ChainBackend<'a> {
    backends: Vec<&'a dyn ServiceBackend>,
}

impl<'a> ChainBackend<'a> {
    pub fn new(backends: Vec<&'a dyn ServiceBackend>) -> Self {
        Self { backends }
    }
}

impl ServiceBackend for ChainBackend<'_> {
    fn has(&self, id: &str) -> bool {
        self.backends.iter().any(|b| b.has(id))
    }
    fn call(&self, id: &str, method: &str, args: Vec<Value>) -> Result<Value, ServiceError> {
        match self.backends.iter().find(|b| b.has(id)) {
            Some(b) => b.call(id, method, args),
            None => Err(missing(self, id, method)),
        }
    }
    fn unavailable(&self) -> Option<String> {
        self.backends.iter().find_map(|b| b.unavailable())
    }
    fn native(&self, type_id: std::any::TypeId) -> Option<Box<dyn std::any::Any>> {
        self.backends.iter().find_map(|b| b.native(type_id))
    }
    fn state(&self, op: &str, args: Vec<Value>) -> Result<Option<Value>, ServiceError> {
        for b in &self.backends {
            if let Some(v) = b.state(op, args.clone())? {
                return Ok(Some(v));
            }
        }
        Ok(None)
    }
    fn end_scope(&self) -> Result<bool, ServiceError> {
        let mut ended = false;
        for b in &self.backends {
            ended |= b.end_scope()?;
        }
        Ok(ended)
    }
}

type NativeFactory = Box<dyn Fn() -> Box<dyn std::any::Any> + Send + Sync>;

/// Natively implemented services, keyed by type. Fill it from any container:
/// `Natives::new().provide::<dyn Greeter>({ let c = c.clone(); move || c.get() })`.
#[derive(Default)]
pub struct Natives {
    factories: std::collections::HashMap<std::any::TypeId, NativeFactory>,
}

impl std::fmt::Debug for Natives {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Natives({} services)", self.factories.len())
    }
}

impl Natives {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn provide<T: ?Sized + 'static>(
        mut self,
        f: impl Fn() -> std::sync::Arc<T> + Send + Sync + 'static,
    ) -> Self {
        self.factories
            .insert(std::any::TypeId::of::<T>(), Box::new(move || Box::new(f())));
        self
    }

    pub fn len(&self) -> usize {
        self.factories.len()
    }

    pub fn is_empty(&self) -> bool {
        self.factories.is_empty()
    }
}

impl ServiceBackend for Natives {
    fn has(&self, _id: &str) -> bool {
        false
    }
    fn call(&self, id: &str, _method: &str, _args: Vec<Value>) -> Result<Value, ServiceError> {
        Err(ServiceError::NotFound(id.to_string()))
    }
    fn native(&self, type_id: std::any::TypeId) -> Option<Box<dyn std::any::Any>> {
        self.factories.get(&type_id).map(|f| f())
    }
}

/// A backend with no services; used when a call has no host container.
pub struct NoServices;

impl ServiceBackend for NoServices {
    fn has(&self, _id: &str) -> bool {
        false
    }
    fn call(&self, id: &str, _method: &str, _args: Vec<Value>) -> Result<Value, ServiceError> {
        Err(ServiceError::NotFound(id.to_string()))
    }
}

/// Context handed to every handler.
pub struct Ctx<'a> {
    backend: &'a dyn ServiceBackend,
}

impl<'a> Ctx<'a> {
    pub fn new(backend: &'a dyn ServiceBackend) -> Self {
        Self { backend }
    }

    /// A natively implemented service of type `T` (`dyn Trait + Send + Sync` or a concrete type).
    pub fn native<T: ?Sized + 'static>(&self) -> Option<std::sync::Arc<T>> {
        self.backend
            .native(std::any::TypeId::of::<T>())
            .and_then(|b| b.downcast::<std::sync::Arc<T>>().ok())
            .map(|b| *b)
    }

    pub(crate) fn state_op(&self, op: &str, args: Vec<Value>) -> Result<Value, ServiceError> {
        self.backend
            .state(op, args)?
            .ok_or_else(|| ServiceError::Call {
                id: "php.state".into(),
                method: op.into(),
                message: "no PHP request state is available here".into(),
            })
    }

    /// The session of the current PHP request (shared with PHP code).
    pub fn session(&self) -> Session<'_, 'a> {
        Session { ctx: self }
    }

    /// Attributes of the current Symfony request (`_route`, values set by listeners, ...).
    pub fn attributes(&self) -> Attributes<'_, 'a> {
        Attributes { ctx: self }
    }

    /// The user Symfony authenticated for the current request.
    pub fn current_user(&self) -> Result<Option<crate::User>, ServiceError> {
        let v = self.state_op("user", vec![])?;
        serde_json::from_value(v).map_err(|e| ServiceError::Codec(e.to_string()))
    }

    /// Symfony's `isGranted()` for the current user.
    pub fn is_granted(&self, attribute: &str) -> Result<bool, ServiceError> {
        Ok(self
            .state_op("is_granted", vec![Value::String(attribute.into())])?
            .as_bool()
            .unwrap_or(false))
    }

    /// Adds a flash message to the session.
    pub fn flash(&self, kind: &str, message: &str) -> Result<(), ServiceError> {
        self.state_op(
            "flash.add",
            vec![Value::String(kind.into()), Value::String(message.into())],
        )
        .map(|_| ())
    }

    /// Mode B: ends the request scope now instead of when the handler returns.
    /// The Symfony request finishes (`kernel.response`, `kernel.terminate`,
    /// the session is saved and its cookie relayed) and its PHP worker is
    /// released, so the rest of the handler (and the Rust response listeners)
    /// can do non-PHP work without holding it. Every PHP call after this fails
    /// with an error saying so (services, session, user, DBAL); a new scope is
    /// never opened. An open DBAL transaction is rolled back, as at the end of
    /// any PHP request. Calling it again is a no-op; so is calling it in mode A
    /// (the handler runs inside its PHP request there) or on a route whose
    /// handler never called PHP. On the per-call fallback path it holds no
    /// worker, but later PHP calls fail the same way, so a handler behaves the
    /// same under load.
    pub fn end_php_scope(&self) -> Result<(), ServiceError> {
        self.backend.end_scope().map(|_| ())
    }

    /// Looks up a host service by id (in Symfony: the service id or FQCN).
    pub fn service(&self, id: &str) -> Result<ServiceRef<'_>, ServiceError> {
        if self.backend.has(id) {
            Ok(ServiceRef {
                backend: self.backend,
                id: id.to_string(),
            })
        } else {
            Err(missing(self.backend, id, ""))
        }
    }
}

pub(crate) fn encode<T: Serialize + ?Sized>(v: &T) -> Result<Value, ServiceError> {
    serde_json::to_value(v).map_err(|e| ServiceError::Codec(e.to_string()))
}

pub(crate) fn decode<T: DeserializeOwned>(v: Value) -> Result<Option<T>, ServiceError> {
    if v.is_null() {
        return Ok(None);
    }
    serde_json::from_value(v)
        .map(Some)
        .map_err(|e| ServiceError::Codec(e.to_string()))
}

/// The PHP session of the current request; reads and writes are shared with PHP.
pub struct Session<'c, 'a> {
    ctx: &'c Ctx<'a>,
}

impl Session<'_, '_> {
    pub fn get<T: DeserializeOwned>(&self, key: &str) -> Result<Option<T>, ServiceError> {
        decode(
            self.ctx
                .state_op("session.get", vec![Value::String(key.into())])?,
        )
    }
    pub fn set<T: Serialize + ?Sized>(&self, key: &str, value: &T) -> Result<(), ServiceError> {
        self.ctx
            .state_op(
                "session.set",
                vec![Value::String(key.into()), encode(value)?],
            )
            .map(|_| ())
    }
    pub fn remove(&self, key: &str) -> Result<(), ServiceError> {
        self.ctx
            .state_op("session.remove", vec![Value::String(key.into())])
            .map(|_| ())
    }
    pub fn all(&self) -> Result<Value, ServiceError> {
        self.ctx.state_op("session.all", vec![])
    }
}

/// Attributes of the current Symfony request.
pub struct Attributes<'c, 'a> {
    ctx: &'c Ctx<'a>,
}

impl Attributes<'_, '_> {
    pub fn get<T: DeserializeOwned>(&self, key: &str) -> Result<Option<T>, ServiceError> {
        decode(
            self.ctx
                .state_op("attributes.get", vec![Value::String(key.into())])?,
        )
    }
    pub fn set<T: Serialize + ?Sized>(&self, key: &str, value: &T) -> Result<(), ServiceError> {
        self.ctx
            .state_op(
                "attributes.set",
                vec![Value::String(key.into()), encode(value)?],
            )
            .map(|_| ())
    }
}

/// Typed access to a host service; implemented by proxies generated with
/// `#[php_service]` (and, in mode B, by native implementations).
pub trait FromCtx<'a>: Sized {
    fn from_ctx(ctx: &'a Ctx<'_>) -> Result<Self, ServiceError>;
}

impl<'a> Ctx<'a> {
    /// Returns a typed proxy: `let greeter: GreeterProxy = ctx.get()?;`
    pub fn get<'s, T: FromCtx<'s>>(&'s self) -> Result<T, ServiceError> {
        T::from_ctx(self)
    }
}

/// An untyped handle to a host service. Typed proxies are generated by
/// `#[php_service]`; this is the escape hatch.
pub struct ServiceRef<'a> {
    backend: &'a dyn ServiceBackend,
    id: String,
}

impl ServiceRef<'_> {
    /// Calls `method` with `args` (a tuple, e.g. `(id,)`, or `()`), decoding the result into `R`.
    pub fn call<A: Serialize, R: DeserializeOwned>(
        &self,
        method: &str,
        args: A,
    ) -> Result<R, ServiceError> {
        let args =
            match serde_json::to_value(args).map_err(|e| ServiceError::Codec(e.to_string()))? {
                Value::Array(items) => items,
                Value::Null => Vec::new(),
                single => vec![single],
            };
        let out = self.backend.call(&self.id, method, args)?;
        serde_json::from_value(out).map_err(|e| {
            ServiceError::Codec(format!("return value of {}::{method}(): {e}", self.id))
        })
    }
}
