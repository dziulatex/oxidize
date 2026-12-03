//! Lazy tagged iterators, `try_get` on locators and generic element types
//! (src/dispatcher.rs, src/events.rs).

use blog::events::{PostPublished, INDEXERS_BUILT};
use blog::Container;
use std::sync::atomic::Ordering;
use weld::LocatorError;

fn event(title: &str) -> PostPublished {
    PostPublished {
        title: title.into(),
    }
}

#[test]
fn lazy_iterator_builds_only_what_is_iterated() {
    let c = Container::new();
    let before = INDEXERS_BUILT.load(Ordering::SeqCst);
    let dispatcher = c.dispatcher();
    assert_eq!(dispatcher.listener_count(), 3);
    assert_eq!(
        dispatcher.dispatch_first(1, &event("Hello World")),
        ["slug:hello-world"]
    );
    assert_eq!(
        INDEXERS_BUILT.load(Ordering::SeqCst),
        before,
        "the second listener is not built until iteration reaches it"
    );
    // Rewindable: a new iteration starts over, in priority order (10, 0, -10).
    assert_eq!(
        dispatcher.dispatch(&event("Hi")),
        ["slug:hi", "indexed:posts:Hi", "audit:Hi of 3 listeners"]
    );
    assert!(INDEXERS_BUILT.load(Ordering::SeqCst) > before);
}

#[test]
fn lazy_iterator_breaks_a_circular_reference() {
    // Dispatcher -> (lazy) AuditListener -> Dispatcher: the listener gets the
    // container's shared dispatcher.
    let c = Container::new();
    let out = c.dispatcher().dispatch_to("audit", &event("Loop")).unwrap();
    assert_eq!(out, "audit:Loop of 3 listeners");
}

#[test]
fn locator_try_get_reports_symfony_not_found() {
    let c = Container::new();
    let d = c.dispatcher();
    assert_eq!(
        d.dispatch_to("slug", &event("A B")).as_deref(),
        Ok("slug:a-b")
    );
    let err = d.dispatch_to("nope", &event("x")).unwrap_err();
    assert_eq!(
        err,
        LocatorError::NotFound {
            key: "nope".into(),
            known: vec!["slug", "search", "audit"],
        }
    );
    assert_eq!(
        err.to_string(),
        "Service \"nope\" not found: the current service locator only knows about the \"slug\", \"search\" and \"audit\" services."
    );
}
