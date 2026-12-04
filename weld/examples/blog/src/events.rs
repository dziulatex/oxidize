//! A generic listener trait and two event types, consumed from `crate::dispatcher`
//! as `dyn Listener<PostPublished>` and `dyn Listener<CommentPosted>` (generic element
//! types resolved through `use`).
//!
//! Autowiring by generic arguments: `Listener<PostPublished>` and
//! `Listener<CommentPosted>` are two traits. `#[autoconfigure_tag]` on the generic
//! trait gives every implementor one `blog.listener` tag per implemented event (with a
//! `type_args` attribute naming it); an iterator of `dyn Listener<X>` only gets the
//! services implementing `Listener<X>`.

use crate::dispatcher::Dispatcher;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use weld::{as_alias, as_tagged_item, autoconfigure_tag, service, tag};

pub struct PostPublished {
    pub title: String,
}

pub struct CommentPosted {
    pub author: String,
}

#[autoconfigure_tag("blog.listener")]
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

/// Listens to both events; its explicit `blog.listener` tag covers both.
impl Listener<CommentPosted> for SearchIndexer {
    fn on(&self, event: &CommentPosted) -> String {
        format!("indexed:comments:{}", event.author)
    }
}

/// Listens to comments only: tagged `blog.listener` by autoconfiguration (with
/// `type_args = "blog::events::CommentPosted"`), so it is in the comment iterator and
/// not in the `PostPublished` one. The only `#[as_alias]` of `Listener<CommentPosted>`,
/// so `Arc<dyn Listener<CommentPosted>>` autowires to it.
#[service]
#[as_tagged_item(index = "moderation", priority = 5)]
pub struct ModerationListener;

#[as_alias]
impl Listener<CommentPosted> for ModerationListener {
    fn on(&self, event: &CommentPosted) -> String {
        format!("moderated:{}", event.author)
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
