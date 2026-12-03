//! `Lazy<T>`: a service reference resolved on first use (Symfony's lazy services /
//! `#[Autowire(lazy: true)]`). Lazy references do not count as construction-time
//! dependencies, so they can break circular references.

use std::fmt;
use std::ops::Deref;
use std::sync::{Arc, OnceLock};

/// A lazily resolved `Arc<T>`.
pub struct Lazy<T: ?Sized> {
    cell: OnceLock<Arc<T>>,
    init: Box<dyn Fn() -> Arc<T> + Send + Sync>,
}

impl<T: ?Sized> Lazy<T> {
    pub fn new(init: impl Fn() -> Arc<T> + Send + Sync + 'static) -> Self {
        Lazy {
            cell: OnceLock::new(),
            init: Box::new(init),
        }
    }

    /// The service, resolved now if needed.
    pub fn get(&self) -> Arc<T> {
        Arc::clone(self.cell.get_or_init(|| (self.init)()))
    }

    pub fn is_initialized(&self) -> bool {
        self.cell.get().is_some()
    }
}

impl<T: ?Sized> Deref for Lazy<T> {
    type Target = T;

    fn deref(&self) -> &T {
        self.cell.get_or_init(|| (self.init)())
    }
}

impl<T: ?Sized> fmt::Debug for Lazy<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Lazy")
            .field("initialized", &self.is_initialized())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn resolves_once_on_first_use() {
        static CALLS: AtomicUsize = AtomicUsize::new(0);
        let lazy: Lazy<str> = Lazy::new(|| {
            CALLS.fetch_add(1, Ordering::SeqCst);
            Arc::from("value")
        });
        assert!(!lazy.is_initialized());
        assert_eq!(format!("{lazy:?}"), "Lazy { initialized: false }");
        assert_eq!(&*lazy, "value");
        assert_eq!(&*lazy.get(), "value");
        assert!(lazy.is_initialized());
        assert_eq!(CALLS.load(Ordering::SeqCst), 1);
    }
}
