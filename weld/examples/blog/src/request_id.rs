//! A non-shared service: every `container.request_id()` call builds a new instance.

use std::sync::atomic::{AtomicU64, Ordering};
use weld::service;

static NEXT: AtomicU64 = AtomicU64::new(1);

#[service(shared = false)]
pub struct RequestId {
    pub value: u64,
}

impl Default for RequestId {
    fn default() -> Self {
        RequestId {
            value: NEXT.fetch_add(1, Ordering::Relaxed),
        }
    }
}
