//! A lazy tagged iterator (`ServiceIterator`, Symfony's lazy `#[AutowireIterator]`)
//! and a locator with Symfony's "service not found" error (`try_get`), both over a
//! generic element type whose argument is imported with `use`. Each event type has
//! its own iterator: `Listener<PostPublished>` and `Listener<CommentPosted>` are
//! different traits to the container.

use crate::events::{CommentPosted, Listener, PostPublished};
use std::sync::Arc;
use weld::{service, LocatorError, ServiceIterator, ServiceLocator};

pub struct Dispatcher {
    listeners: ServiceIterator<dyn Listener<PostPublished>>,
    by_key: ServiceLocator<dyn Listener<PostPublished>>,
    comment_listeners: ServiceIterator<dyn Listener<CommentPosted>>,
    moderator: Arc<dyn Listener<CommentPosted>>,
}

#[service]
impl Dispatcher {
    pub fn new(
        #[autowire_iterator("blog.listener")] listeners: ServiceIterator<
            dyn Listener<PostPublished>,
        >,
        #[autowire_locator("blog.listener")] by_key: ServiceLocator<dyn Listener<PostPublished>>,
        // No tag name: the autoconfigured tag of `Listener`, filtered to `CommentPosted`.
        #[autowire_iterator] comment_listeners: ServiceIterator<dyn Listener<CommentPosted>>,
        moderator: Arc<dyn Listener<CommentPosted>>,
    ) -> Self {
        Dispatcher {
            listeners,
            by_key,
            comment_listeners,
            moderator,
        }
    }

    /// Every `Listener<CommentPosted>`, highest priority first.
    pub fn dispatch_comment(&self, event: &CommentPosted) -> Vec<String> {
        self.comment_listeners.iter().map(|l| l.on(event)).collect()
    }

    /// The aliased `Listener<CommentPosted>`.
    pub fn moderate(&self, event: &CommentPosted) -> String {
        self.moderator.on(event)
    }

    /// Counts the listeners without building any.
    pub fn listener_count(&self) -> usize {
        self.listeners.len()
    }

    /// Every listener, highest priority first, each built as it is reached.
    pub fn dispatch(&self, event: &PostPublished) -> Vec<String> {
        self.listeners.iter().map(|l| l.on(event)).collect()
    }

    /// Only the first `n` listeners are built.
    pub fn dispatch_first(&self, n: usize, event: &PostPublished) -> Vec<String> {
        self.listeners.iter().take(n).map(|l| l.on(event)).collect()
    }

    /// One listener by key; an unknown key is Symfony's `ServiceNotFoundException`.
    pub fn dispatch_to(&self, key: &str, event: &PostPublished) -> Result<String, LocatorError> {
        Ok(self.by_key.try_get(key)?.on(event))
    }
}
