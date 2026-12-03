//! `on_invalid` behaviours of decorators.
//!
//! * `PrefixedAudit` decorates `AuditLog`, which no service implements, with
//!   `on_invalid = "null"`: it is kept, its `#[inner]` is `None`, and it becomes the
//!   `dyn AuditLog` service.
//! * `CacheWarmer` decorates `Cache` (no implementation) with `on_invalid = "ignore"`:
//!   it is removed from the container.

use std::sync::Arc;
use weld::{as_decorator, service};

pub trait AuditLog: Send + Sync {
    fn record(&self, event: &str) -> String;
}

pub struct PrefixedAudit {
    inner: Option<Arc<dyn AuditLog>>,
}

#[service]
#[as_decorator(AuditLog, on_invalid = "null")]
impl PrefixedAudit {
    pub fn new(#[inner] inner: Option<Arc<dyn AuditLog>>) -> Self {
        PrefixedAudit { inner }
    }
}

impl AuditLog for PrefixedAudit {
    fn record(&self, event: &str) -> String {
        match &self.inner {
            Some(inner) => format!("audit:{}", inner.record(event)),
            None => format!("audit:{event}"),
        }
    }
}

pub trait Cache: Send + Sync {}

#[service]
#[as_decorator(Cache, on_invalid = "ignore")]
pub struct CacheWarmer;

impl Cache for CacheWarmer {}
