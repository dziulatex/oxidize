//! Lazy references, closures, callables, optional dependencies, visibility,
//! synthetic/abstract/parent definitions and bindings.

use blog::lazy::INDEXES_BUILT;
use blog::visibility::CurrentRequest;
use blog::Container;
use std::sync::atomic::Ordering;
use std::sync::Arc;

#[test]
fn lazy_reference_builds_on_first_use() {
    let c = Container::new();
    let page = c.search_page();
    let before = INDEXES_BUILT.load(Ordering::SeqCst);
    assert_eq!(page.render("weld"), "results for weld in 2 documents");
    assert_eq!(INDEXES_BUILT.load(Ordering::SeqCst), before + 1);
    page.render("again");
    assert_eq!(
        INDEXES_BUILT.load(Ordering::SeqCst),
        before + 1,
        "resolved once"
    );
}

#[test]
fn lazy_breaks_a_circular_reference() {
    let c = Container::new();
    let author = c.author();
    assert_eq!(author.bibliography(), 2);
    assert!(Arc::ptr_eq(&c.catalog().author, &author));
}

#[test]
fn service_closure_and_callable() {
    let c = Container::new();
    c.blog().publish("Closures Are Fun");
    assert_eq!(c.exporter().export(), ["closures-are-fun"]);
}

#[test]
fn optional_dependencies_are_none_when_missing() {
    let a = Container::new().analytics();
    assert!(a.tracker.is_none());
    assert!(a.clock.is_some());
}

#[test]
fn private_services_are_kept_when_used_and_removed_otherwise() {
    let c = Container::new();
    assert_eq!(c.stats().record(), 1);
    assert_eq!(c.stats().record(), 2);
    assert!(Container::PRIVATE_IDS.contains(&"blog::visibility::HitCounter"));
    assert!(!Container::SERVICE_IDS.contains(&"blog::visibility::HitCounter"));
    assert!(!c.has("blog::visibility::HitCounter"));
    assert!(!Container::PRIVATE_IDS.contains(&"blog::visibility::UnusedHelper"));
    assert!(!Container::SERVICE_IDS.contains(&"blog::visibility::UnusedHelper"));
}

#[test]
fn synthetic_service_is_set_at_runtime() {
    let c = Container::new();
    let logger = c.request_logger();
    assert!(c
        .set_current_request(Arc::new(CurrentRequest {
            path: "/posts".into()
        }))
        .is_ok());
    assert!(c
        .set_current_request(Arc::new(CurrentRequest {
            path: "/again".into()
        }))
        .is_err());
    assert_eq!(logger.line(), "GET /posts");
}

#[test]
#[should_panic(
    expected = "You have requested a synthetic service (\"blog::visibility::CurrentRequest\")"
)]
fn unset_synthetic_service_panics() {
    Container::new().current_request();
}

#[test]
fn children_inherit_tags_and_configurator_and_abstract_is_gone() {
    let c = Container::new();
    assert_eq!(
        c.sidebar().titles(),
        [
            "Recent posts (configured: true)",
            "Tag cloud (configured: true)"
        ]
    );
    assert!(!Container::SERVICE_IDS.contains(&"blog::visibility::WidgetDefaults"));
}

#[test]
fn bindings_by_name_and_by_type_and_name() {
    let footer = Container::new().footer();
    assert_eq!(footer.site_name, "Weld Blog");
    assert_eq!(footer.render(), "audit:footer of Weld Blog");
}
