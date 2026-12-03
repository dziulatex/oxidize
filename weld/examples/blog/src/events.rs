//! A generic listener trait and an event type, consumed from `crate::dispatcher`
//! as `dyn Listener<PostPublished>` (generic element types resolved through `use`).

use crate::dispatcher::Dispatcher;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use weld::{service, tag};

pub struct PostPublished {
    pub title: String,
}

pub trait Listener<E>: Send + Sync {
    fn on(&self, event: &E) -> String;
}

/// How many `SearchIndexer`s were built (shows that the lazy iterator is lazy).
pub static INDEXERS_BUILT: AtomicUsize = AtomicUsize::new(0);

/// Highest priority, so a lazy iteration that stops after one item builds only this.
#[service]
#[tag("blog.listener", priority = 10, key = "slug")]
pub struct SlugListener;

impl Listener<PostPublished> for SlugListener {
    fn on(&self, event: &PostPublished) -> String {
        format!("slug:{}", event.title.to_lowercase().replace(' ', "-"))
    }
}

#[service]
#[tag("blog.listener", key = "search")]
pub struct SearchIndexer {
    index: &'static str,
}

impl Default for SearchIndexer {
    fn default() -> Self {
        INDEXERS_BUILT.fetch_add(1, Ordering::SeqCst);
        SearchIndexer { index: "posts" }
    }
}

impl Listener<PostPublished> for SearchIndexer {
    fn on(&self, event: &PostPublished) -> String {
        format!("indexed:{}:{}", self.index, event.title)
    }
}

/// Depends on the dispatcher that iterates over it: Dispatcher -> (lazy iterator)
/// AuditListener -> Dispatcher. Legal because a `ServiceIterator` is not a
/// construction-time dependency (an eager `Vec` here is a circular-reference error).
pub struct AuditListener {
    dispatcher: Arc<Dispatcher>,
}

#[service]
#[tag("blog.listener", priority = -10, key = "audit")]
impl AuditListener {
    pub fn new(dispatcher: Arc<Dispatcher>) -> Self {
        AuditListener { dispatcher }
    }
}

impl Listener<PostPublished> for AuditListener {
    fn on(&self, event: &PostPublished) -> String {
        format!(
            "audit:{} of {} listeners",
            event.title,
            self.dispatcher.listener_count()
        )
    }
}
