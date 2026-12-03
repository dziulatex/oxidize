//! Lazy references, service closures, callables and optional dependencies.

use crate::clock::SystemClock;
use crate::repository::PostRepository;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use weld::{service, Lazy};

/// Counts constructions, to show what lazy references avoid.
pub static INDEXES_BUILT: AtomicUsize = AtomicUsize::new(0);

/// Not a unit struct: unit structs are built as `SearchIndex` without calling `Default`.
#[service]
pub struct SearchIndex {
    documents: usize,
}

impl Default for SearchIndex {
    fn default() -> Self {
        INDEXES_BUILT.fetch_add(1, Ordering::SeqCst);
        SearchIndex { documents: 2 }
    }
}

impl SearchIndex {
    pub fn search(&self, q: &str) -> String {
        format!("results for {q} in {} documents", self.documents)
    }
}

/// `Lazy<T>`: the index is built on the first search, not with the page.
pub struct SearchPage {
    index: Lazy<SearchIndex>,
}

#[service]
impl SearchPage {
    pub fn new(index: Lazy<SearchIndex>) -> Self {
        SearchPage { index }
    }

    pub fn render(&self, q: &str) -> String {
        self.index.search(q)
    }
}

/// A circular reference broken by `Lazy`: Author -> (lazy) Catalog -> Author.
pub struct Author {
    catalog: Lazy<Catalog>,
}

#[service]
impl Author {
    pub fn new(catalog: Lazy<Catalog>) -> Self {
        Author { catalog }
    }

    pub fn bibliography(&self) -> usize {
        self.catalog.titles.len()
    }
}

pub struct Catalog {
    pub titles: Vec<&'static str>,
    pub author: Arc<Author>,
}

#[service]
impl Catalog {
    pub fn new(author: Arc<Author>) -> Self {
        Catalog {
            titles: vec!["Rust in Action", "Weld Patterns"],
            author,
        }
    }
}

/// `#[autowire_service_closure]` (a closure returning the service) and
/// `#[autowire_callable]` (a closure calling one method of a service).
pub struct Exporter {
    posts: Arc<dyn Fn() -> Arc<dyn PostRepository> + Send + Sync>,
    slugify: Box<dyn Fn(&str) -> String + Send + Sync>,
}

#[service]
impl Exporter {
    pub fn new(
        #[autowire_service_closure] posts: Arc<dyn Fn() -> Arc<dyn PostRepository> + Send + Sync>,
        #[autowire_callable(service = crate::factory::Slugifier, method = "slugify")] slugify: Box<
            dyn Fn(&str) -> String + Send + Sync,
        >,
    ) -> Self {
        Exporter { posts, slugify }
    }

    pub fn export(&self) -> Vec<String> {
        (self.posts)()
            .all()
            .iter()
            .map(|p| (self.slugify)(&p.title))
            .collect()
    }
}

/// No service implements `Tracker`: `Option<Arc<dyn Tracker>>` is `None`.
pub trait Tracker: Send + Sync {
    fn track(&self, event: &str);
}

pub struct Analytics {
    pub tracker: Option<Arc<dyn Tracker>>,
    pub clock: Option<Arc<SystemClock>>,
}

#[service]
impl Analytics {
    pub fn new(tracker: Option<Arc<dyn Tracker>>, clock: Option<Arc<SystemClock>>) -> Self {
        Analytics { tracker, clock }
    }
}
