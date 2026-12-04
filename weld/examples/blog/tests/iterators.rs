//! Lazy tagged iterators, `try_get` on locators and generic element types
//! (src/dispatcher.rs, src/events.rs).

use blog::events::{CommentPosted, Listener, PostPublished, INDEXERS_BUILT};
use blog::Container;
use std::sync::atomic::Ordering;
use weld::LocatorError;

/// One test at a time: the build counters (e.g. `INDEXERS_BUILT`) are process-wide.
fn turn() -> std::sync::MutexGuard<'static, ()> {
    static TURN: std::sync::Mutex<()> = std::sync::Mutex::new(());
    TURN.lock().unwrap_or_else(|e| e.into_inner())
}

fn event(title: &str) -> PostPublished {
    PostPublished {
        title: title.into(),
    }
}

#[test]
fn lazy_iterator_builds_only_what_is_iterated() {
    let _turn = turn();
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
    let _turn = turn();
    // Dispatcher -> (lazy) AuditListener -> Dispatcher: the listener gets the
    // container's shared dispatcher.
    let c = Container::new();
    let out = c.dispatcher().dispatch_to("audit", &event("Loop")).unwrap();
    assert_eq!(out, "audit:Loop of 3 listeners");
}

#[test]
fn locator_try_get_reports_symfony_not_found() {
    let _turn = turn();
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

fn comment(author: &str) -> CommentPosted {
    CommentPosted {
        author: author.into(),
    }
}

#[test]
fn each_event_type_has_its_own_iterator() {
    let _turn = turn();
    let c = Container::new();
    let d = c.dispatcher();
    // ModerationListener carries the `blog.listener` tag too, but implements only
    // `Listener<CommentPosted>`: it is not one of the `PostPublished` listeners.
    assert_eq!(d.listener_count(), 3);
    // Priority 5 (`#[as_tagged_item]`) before 0; Slug/Audit listen to posts only.
    assert_eq!(
        d.dispatch_comment(&comment("ann")),
        ["moderated:ann", "indexed:comments:ann"]
    );
    assert_eq!(d.moderate(&comment("bob")), "moderated:bob");
}

#[test]
fn generic_trait_instantiations_are_separate_autowiring_types() {
    let _turn = turn();
    let c = Container::new();
    // `#[as_alias]` on `impl Listener<CommentPosted>` aliases that instantiation only.
    let l: std::sync::Arc<dyn Listener<CommentPosted>> = c.get::<dyn Listener<CommentPosted>>();
    assert_eq!(l.on(&comment("cy")), "moderated:cy");
    assert!(c.has("blog::events::Listener<blog::events::CommentPosted>"));
    assert!(!c.has("blog::events::Listener<blog::events::PostPublished>"));
    let aliases: Vec<&str> = Container::ALIASES.iter().map(|(a, _)| *a).collect();
    assert!(aliases.contains(&"blog::events::Listener<blog::events::CommentPosted>"));
}
