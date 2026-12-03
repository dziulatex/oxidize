//! A decorator whose target trait has no service (default on_invalid = "exception").
use std::sync::Arc;
use weld::{as_decorator, service};

pub trait Cache: Send + Sync {}

pub struct LoggingCache {
    inner: Arc<dyn Cache>,
}

#[service]
#[as_decorator(Cache)]
impl LoggingCache {
    pub fn new(#[inner] inner: Arc<dyn Cache>) -> Self {
        LoggingCache { inner }
    }
}

impl Cache for LoggingCache {}

impl LoggingCache {
    pub fn inner(&self) -> &Arc<dyn Cache> {
        &self.inner
    }
}

weld::include_container!();
