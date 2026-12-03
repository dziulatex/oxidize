//! A lazy tagged iterator (`ServiceIterator`, Symfony's lazy `#[AutowireIterator]`)
//! and a locator with Symfony's "service not found" error (`try_get`), both over a
//! generic element type whose argument is imported with `use`.

use crate::events::{Listener, PostPublished};
use weld::{service, LocatorError, ServiceIterator, ServiceLocator};

pub struct Dispatcher {
    listeners: ServiceIterator<dyn Listener<PostPublished>>,
    by_key: ServiceLocator<dyn Listener<PostPublished>>,
}

#[service]
impl Dispatcher {
    pub fn new(
        #[autowire_iterator("blog.listener")] listeners: ServiceIterator<
            dyn Listener<PostPublished>,
        >,
        #[autowire_locator("blog.listener")] by_key: ServiceLocator<dyn Listener<PostPublished>>,
    ) -> Self {
        Dispatcher { listeners, by_key }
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
