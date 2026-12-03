//! Lazy tagged iterators (Symfony's `RewindableGenerator`, injected by
//! `#[autowire_iterator] v: ServiceIterator<dyn Trait>`). Nothing is built when the
//! iterator is injected; each service is built as iteration reaches it, and every
//! new `iter()` starts again from the first service (rewindable). Shared services
//! are still cached by the container.

use crate::locator::Factory;
use std::fmt;
use std::iter::FusedIterator;
use std::sync::Arc;

/// An ordered, lazy collection of services of type `T` (usually `dyn Trait`), in
/// tag priority order.
pub struct ServiceIterator<T: ?Sized> {
    factories: Vec<Factory<T>>,
}

impl<T: ?Sized> ServiceIterator<T> {
    pub fn new(factories: Vec<Factory<T>>) -> Self {
        ServiceIterator { factories }
    }

    /// The services in priority order, each built when the iterator reaches it.
    pub fn iter(&self) -> Iter<'_, T> {
        Iter {
            inner: self.factories.iter(),
        }
    }

    /// The number of services, without building any (Symfony's `count()`).
    pub fn len(&self) -> usize {
        self.factories.len()
    }

    pub fn is_empty(&self) -> bool {
        self.factories.is_empty()
    }

    /// The service at `index` in priority order, built now if needed.
    pub fn get(&self, index: usize) -> Option<Arc<T>> {
        self.factories.get(index).map(|f| f())
    }
}

/// Iterator returned by [`ServiceIterator::iter`].
pub struct Iter<'a, T: ?Sized> {
    inner: std::slice::Iter<'a, Factory<T>>,
}

impl<T: ?Sized> Iterator for Iter<'_, T> {
    type Item = Arc<T>;

    fn next(&mut self) -> Option<Arc<T>> {
        self.inner.next().map(|f| f())
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        self.inner.size_hint()
    }

    fn nth(&mut self, n: usize) -> Option<Arc<T>> {
        // Skipped services are not built.
        self.inner.nth(n).map(|f| f())
    }
}

impl<T: ?Sized> DoubleEndedIterator for Iter<'_, T> {
    fn next_back(&mut self) -> Option<Arc<T>> {
        self.inner.next_back().map(|f| f())
    }
}

impl<T: ?Sized> ExactSizeIterator for Iter<'_, T> {}
impl<T: ?Sized> FusedIterator for Iter<'_, T> {}

impl<'a, T: ?Sized> IntoIterator for &'a ServiceIterator<T> {
    type Item = Arc<T>;
    type IntoIter = Iter<'a, T>;

    fn into_iter(self) -> Iter<'a, T> {
        self.iter()
    }
}

impl<T: ?Sized> fmt::Debug for ServiceIterator<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ServiceIterator")
            .field("len", &self.len())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Mutex;

    fn counting(n: usize, built: Arc<Mutex<Vec<usize>>>) -> ServiceIterator<usize> {
        ServiceIterator::new(
            (0..n)
                .map(|i| {
                    let built = Arc::clone(&built);
                    Box::new(move || {
                        built.lock().unwrap().push(i);
                        Arc::new(i)
                    }) as Factory<usize>
                })
                .collect(),
        )
    }

    #[test]
    fn builds_nothing_until_iterated_and_rewinds() {
        static BUILT: AtomicUsize = AtomicUsize::new(0);
        let it: ServiceIterator<str> = ServiceIterator::new(vec![
            Box::new(|| -> Arc<str> {
                BUILT.fetch_add(1, Ordering::SeqCst);
                Arc::from("a")
            }),
            Box::new(|| -> Arc<str> {
                BUILT.fetch_add(1, Ordering::SeqCst);
                Arc::from("b")
            }),
        ]);
        assert_eq!((it.len(), it.is_empty()), (2, false));
        assert_eq!(BUILT.load(Ordering::SeqCst), 0);
        let mut first = it.iter();
        assert_eq!(first.len(), 2);
        assert_eq!(&*first.next().unwrap(), "a");
        assert_eq!(BUILT.load(Ordering::SeqCst), 1, "only the first is built");
        let all: Vec<String> = it.iter().map(|s| s.to_string()).collect();
        assert_eq!(all, ["a", "b"], "a new iter() starts over");
        assert_eq!(&*it.get(1).unwrap(), "b");
        assert!(it.get(2).is_none());
        assert_eq!(&*(&it).into_iter().next_back().unwrap(), "b");
        assert_eq!(format!("{it:?}"), "ServiceIterator { len: 2 }");
        let empty: ServiceIterator<str> = ServiceIterator::new(Vec::new());
        assert!(empty.is_empty() && empty.iter().next().is_none());
    }

    proptest! {
        /// Taking `k` items builds exactly the first `k` services, in order; `nth`
        /// skips without building; full iteration yields every service in order.
        #[test]
        fn builds_exactly_what_is_consumed(n in 0usize..20, k in 0usize..25, skip in 0usize..25) {
            let built = Arc::new(Mutex::new(Vec::new()));
            let it = counting(n, Arc::clone(&built));
            let taken: Vec<usize> = it.iter().take(k).map(|v| *v).collect();
            let expect: Vec<usize> = (0..n.min(k)).collect();
            prop_assert_eq!(&taken, &expect);
            prop_assert_eq!(&*built.lock().unwrap(), &expect);

            built.lock().unwrap().clear();
            let got = it.iter().nth(skip).map(|v| *v);
            prop_assert_eq!(got, (skip < n).then_some(skip));
            let expect_built: Vec<usize> = (skip < n).then_some(skip).into_iter().collect();
            prop_assert_eq!(&*built.lock().unwrap(), &expect_built);

            let all: Vec<usize> = it.iter().map(|v| *v).collect();
            prop_assert_eq!(all, (0..n).collect::<Vec<_>>());
            prop_assert_eq!(it.iter().len(), n);
        }
    }
}
