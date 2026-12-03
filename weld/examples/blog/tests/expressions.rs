//! Expressions compiled into the container.

use blog::Container;

#[test]
fn expressions_are_evaluated_when_the_service_is_built() {
    let c = Container::new();
    let b = c.branding();
    assert_eq!(b.title, "Weld Blog (dev)");
    assert_eq!(b.retry_limit, 6);
    assert_eq!(b.slug, "weld-blog");
    assert_eq!(b.greeting, "Welcome to Weld Blog!");
    assert_eq!(b.motto, "Compiled, not reflected.");
    assert_eq!(b.footer_note, "(c) Weld Blog");
    assert!(b.weld_named && b.blog_named);
    assert_eq!(b.max_title, blog::expressions::MAX_TITLE_LENGTH);
    // Depends on BLOG_PORT / BLOG_ADMIN_EMAIL defaults (8080, admin@example.com).
    assert_eq!(b.port_label, "high port");
    assert!(b.example_admin);
    assert!(std::sync::Arc::ptr_eq(&b.clock, &c.system_clock()));
}

#[test]
fn a_private_service_used_only_by_an_expression_is_kept() {
    assert!(Container::PRIVATE_IDS.contains(&"blog::expressions::Motto"));
}

#[test]
fn expression_parameters_are_not_listed_as_values() {
    assert_eq!(Container::new().parameter("blog.greeting"), None);
    assert_eq!(
        Container::new().parameter("blog.max_retries"),
        Some(weld::Parameter::Int(3))
    );
}
