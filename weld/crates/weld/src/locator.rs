//! Lazy service locators (Symfony's `ServiceLocator`, used by `#[autowire_locator]`
//! and service subscribers). Entries are built on first `get`; shared services are
//! still cached by the container.

use std::any::Any;
use std::fmt;
use std::sync::Arc;

/// Builds one entry's service.
pub type Factory<T> = Box<dyn Fn() -> Arc<T> + Send + Sync>;

/// A keyed, lazy collection of services of type `T` (usually `dyn Trait`).
pub struct ServiceLocator<T: ?Sized> {
    entries: Vec<(&'static str, Factory<T>)>,
}

/// Helper used by generated code: pairs a key with its factory.
pub fn entry<T: ?Sized, F>(key: &'static str, factory: F) -> (&'static str, Factory<T>)
where
    F: Fn() -> Arc<T> + Send + Sync + 'static,
{
    (key, Box::new(factory))
}

impl<T: ?Sized> ServiceLocator<T> {
    /// Entries keep their order (priority order for tag locators).
    pub fn new(entries: Vec<(&'static str, Factory<T>)>) -> Self {
        ServiceLocator { entries }
    }

    /// The service registered under `key`, built now if needed.
    pub fn get(&self, key: &str) -> Option<Arc<T>> {
        self.entries
            .iter()
            .find(|(k, _)| *k == key)
            .map(|(_, f)| f())
    }

    pub fn has(&self, key: &str) -> bool {
        self.entries.iter().any(|(k, _)| *k == key)
    }

    pub fn keys(&self) -> impl Iterator<Item = &'static str> + '_ {
        self.entries.iter().map(|(k, _)| *k)
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Every service with its key, built one by one as the iterator advances.
    pub fn iter(&self) -> impl Iterator<Item = (&'static str, Arc<T>)> + '_ {
        self.entries.iter().map(|(k, f)| (*k, f()))
    }
}

impl ServiceLocator<dyn Any + Send + Sync> {
    /// Typed access for heterogeneous locators (service subscribers).
    pub fn get_as<U: Any + Send + Sync>(&self, key: &str) -> Option<Arc<U>> {
        self.get(key)?.downcast::<U>().ok()
    }
}

impl<T: ?Sized> fmt::Debug for ServiceLocator<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ServiceLocator")
            .field("keys", &self.keys().collect::<Vec<_>>())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    trait Named: Send + Sync {
        fn name(&self) -> &'static str;
    }
    struct A;
    impl Named for A {
        fn name(&self) -> &'static str {
            "a"
        }
    }

    #[test]
    fn builds_entries_lazily_and_on_each_get() {
        static BUILT: AtomicUsize = AtomicUsize::new(0);
        let loc: ServiceLocator<dyn Named> =
            ServiceLocator::new(vec![entry("a", || -> Arc<dyn Named> {
                BUILT.fetch_add(1, Ordering::SeqCst);
                Arc::new(A)
            })]);
        assert_eq!(BUILT.load(Ordering::SeqCst), 0);
        assert!(loc.has("a") && !loc.has("b"));
        assert_eq!(loc.get("a").unwrap().name(), "a");
        assert!(loc.get("b").is_none());
        assert_eq!(loc.keys().collect::<Vec<_>>(), ["a"]);
        assert_eq!((loc.len(), loc.is_empty()), (1, false));
        assert_eq!(loc.iter().count(), 1);
        assert_eq!(BUILT.load(Ordering::SeqCst), 2);
        assert_eq!(format!("{loc:?}"), "ServiceLocator { keys: [\"a\"] }");
    }

    #[test]
    fn any_locator_downcasts() {
        let loc: ServiceLocator<dyn Any + Send + Sync> =
            ServiceLocator::new(vec![entry("n", || -> Arc<dyn Any + Send + Sync> {
                Arc::new(5u8)
            })]);
        assert_eq!(*loc.get_as::<u8>("n").unwrap(), 5);
        assert!(loc.get_as::<u16>("n").is_none());
    }
}
