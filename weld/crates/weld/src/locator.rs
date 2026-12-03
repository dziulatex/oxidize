//! Lazy service locators (Symfony's `ServiceLocator`, used by `#[autowire_locator]`
//! and service subscribers). Entries are built on first `get`; shared services are
//! still cached by the container.
//!
//! Symfony's `get()` throws `ServiceNotFoundException` for an unknown id. Here
//! [`ServiceLocator::get`] returns `Option` (like `HashMap::get`) and
//! [`ServiceLocator::try_get`] returns a [`LocatorError`] carrying Symfony's
//! message, for `?` propagation.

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

    /// The service registered under `key`, or Symfony's "service not found" error
    /// listing the keys this locator knows.
    pub fn try_get(&self, key: &str) -> Result<Arc<T>, LocatorError> {
        self.get(key).ok_or_else(|| LocatorError::NotFound {
            key: key.to_owned(),
            known: self.keys().collect(),
        })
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

    /// [`get_as`](Self::get_as) with an error telling a missing key from a service of
    /// another type.
    pub fn try_get_as<U: Any + Send + Sync>(&self, key: &str) -> Result<Arc<U>, LocatorError> {
        self.try_get(key)?
            .downcast::<U>()
            .map_err(|_| LocatorError::WrongType {
                key: key.to_owned(),
                expected: std::any::type_name::<U>(),
            })
    }
}

/// Why [`ServiceLocator::try_get`] / [`ServiceLocator::try_get_as`] failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LocatorError {
    /// No entry under `key` (Symfony's `ServiceNotFoundException`); `known` lists the
    /// locator's keys in order.
    NotFound {
        key: String,
        known: Vec<&'static str>,
    },
    /// The entry exists but is not an `expected` (heterogeneous locators only).
    WrongType { key: String, expected: &'static str },
}

impl fmt::Display for LocatorError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LocatorError::NotFound { key, known } => {
                write!(
                    f,
                    "Service \"{key}\" not found: the current service locator "
                )?;
                match known.as_slice() {
                    [] => write!(f, "is empty..."),
                    [only] => write!(f, "only knows about the \"{only}\" service."),
                    [init @ .., last] => write!(
                        f,
                        "only knows about the \"{}\" and \"{last}\" services.",
                        init.join("\", \"")
                    ),
                }
            }
            LocatorError::WrongType { key, expected } => {
                write!(f, "Service \"{key}\" is not of type \"{expected}\".")
            }
        }
    }
}

impl std::error::Error for LocatorError {}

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
        assert_eq!(*loc.try_get_as::<u8>("n").unwrap(), 5);
        let wrong = loc.try_get_as::<u16>("n").unwrap_err();
        assert_eq!(
            wrong,
            LocatorError::WrongType {
                key: "n".into(),
                expected: "u16"
            }
        );
        assert_eq!(wrong.to_string(), "Service \"n\" is not of type \"u16\".");
        assert!(matches!(
            loc.try_get_as::<u8>("x"),
            Err(LocatorError::NotFound { .. })
        ));
    }

    fn named(keys: &[&'static str]) -> ServiceLocator<dyn Named> {
        ServiceLocator::new(
            keys.iter()
                .map(|k| entry(k, || -> Arc<dyn Named> { Arc::new(A) }))
                .collect(),
        )
    }

    #[test]
    fn try_get_returns_the_service_or_symfony_not_found_message() {
        let msg = |keys: &[&'static str]| named(keys).try_get("x").err().unwrap().to_string();
        assert_eq!(named(&["a"]).try_get("a").unwrap().name(), "a");
        assert_eq!(
            msg(&[]),
            "Service \"x\" not found: the current service locator is empty..."
        );
        assert_eq!(
            msg(&["a"]),
            "Service \"x\" not found: the current service locator only knows about the \"a\" service."
        );
        assert_eq!(
            msg(&["a", "b", "c"]),
            "Service \"x\" not found: the current service locator only knows about the \"a\", \"b\" and \"c\" services."
        );
        let err: Box<dyn std::error::Error> = Box::new(named(&["a"]).try_get("x").err().unwrap());
        assert!(err.to_string().starts_with("Service \"x\""));
    }

    proptest::proptest! {
        /// `try_get` agrees with `get`/`has` for every key, and a miss names the key
        /// and every known key.
        #[test]
        fn try_get_agrees_with_get(
            keys in proptest::collection::btree_set("[a-c]{1,2}", 0..6),
            probe in "[a-c]{1,2}",
        ) {
            let keys: Vec<&'static str> =
                keys.into_iter().map(|k| &*Box::leak(k.into_boxed_str())).collect();
            let loc = named(&keys);
            match loc.try_get(&probe) {
                Ok(_) => proptest::prop_assert!(loc.has(&probe) && loc.get(&probe).is_some()),
                Err(e) => {
                    proptest::prop_assert!(!loc.has(&probe) && loc.get(&probe).is_none());
                    proptest::prop_assert_eq!(
                        &e,
                        &LocatorError::NotFound { key: probe.clone(), known: keys.clone() }
                    );
                    let text = e.to_string();
                    let names_probe = text.contains(&format!("\"{probe}\""));
                    proptest::prop_assert!(names_probe);
                    for k in &keys {
                        let names_key = text.contains(&format!("\"{k}\""));
                        proptest::prop_assert!(names_key);
                    }
                }
            }
        }
    }
}
