//! The compiled container of the blog example, used as an application would.

use blog::repository::PostRepository;
use blog::transport::{SmtpTransport, Transport};
use blog::Container;
use std::sync::Arc;

#[test]
fn shared_services_are_the_same_instance() {
    let c = Container::new();
    assert!(Arc::ptr_eq(&c.mailer(), &c.mailer()));
    assert!(Arc::ptr_eq(&c.blog(), &c.get::<blog::blog::Blog>()));
    // A second container has its own instances.
    assert!(!Arc::ptr_eq(&c.mailer(), &Container::new().mailer()));
}

#[test]
fn non_shared_service_is_new_per_call() {
    let c = Container::new();
    let (a, b) = (c.request_id(), c.request_id());
    assert!(!Arc::ptr_eq(&a, &b));
    assert_ne!(a.value, b.value);
}

#[test]
fn trait_aliases_autowire() {
    let c = Container::new();
    // #[as_alias] picks SmtpTransport among two implementors.
    assert_eq!(c.get::<dyn Transport>().send("x", "y"), "smtp:x");
    // The only implementor of PostRepository is used without an alias.
    let repo = c.get::<dyn PostRepository>();
    assert_eq!(repo.all(), vec![]);
    assert_eq!(
        Container::ALIASES,
        &[
            ("blog::audit::AuditLog", "blog::audit::PrefixedAudit"),
            // One instantiation of a generic trait (see tests/iterators.rs).
            (
                "blog::events::Listener<blog::events::CommentPosted>",
                "blog::events::ModerationListener"
            ),
            (
                "blog::repository::PostRepository",
                "blog::repository::InMemoryPostRepository"
            ),
            // Decorated: see tests/decorators.rs.
            (
                "blog::transport::Transport",
                "blog::transport::MetricsTransport"
            ),
        ]
    );
}

#[test]
fn services_share_dependencies_through_the_graph() {
    let c = Container::new();
    let (post, receipt) = c.blog().publish("First");
    assert_eq!(post.id, 1);
    // The address comes from an env var another test changes, so only the transport is checked.
    assert!(receipt.starts_with("smtp:"), "{receipt}");
    // Blog's repository is the shared one, and so is the transport the mailer used.
    assert_eq!(c.get::<dyn PostRepository>().all(), vec![post]);
    let sent = c.get::<SmtpTransport>().sent();
    assert_eq!(sent.len(), 1);
    assert!(
        sent[0].ends_with(": [Weld Blog] published \"First\""),
        "{sent:?}"
    );
}

#[test]
fn ids_and_parameters() {
    let c = Container::new();
    assert!(c.has("blog::mailer::Mailer"));
    assert!(c.has("blog::transport::Transport"));
    assert!(!c.has("blog::Nope"));
    assert_eq!(
        c.parameter("app.name"),
        Some(weld::Parameter::String("Weld Blog"))
    );
    assert_eq!(
        c.parameter("app.default_port"),
        Some(weld::Parameter::Int(8080))
    );
    assert_eq!(
        c.parameter("app.admin_email"),
        None,
        "env-backed parameters are resolved at runtime"
    );
}

/// The only test touching BLOG_* variables (tests run in parallel threads).
#[test]
fn env_vars_are_read_at_first_access() {
    let c = Container::new();
    std::env::set_var("BLOG_PORT", "9100");
    std::env::set_var("BLOG_DEBUG", "on");
    std::env::set_var("BLOG_ADMIN_EMAIL", "ops@example.com");
    let config = c.app_config();
    assert_eq!(
        (config.port, config.debug, config.admin_email.as_str()),
        (9100, true, "ops@example.com")
    );
    std::env::set_var("BLOG_PORT", "1");
    assert_eq!(
        c.app_config().port,
        9100,
        "shared service keeps the value of its first access"
    );
    std::env::remove_var("BLOG_PORT");
    std::env::set_var("BLOG_DEBUG", "");
    assert_eq!(
        Container::new().app_config().port,
        8080,
        "default: falls back to app.default_port"
    );
    assert!(
        !Container::new().app_config().debug,
        "empty value falls back to app.debug_default"
    );
    std::env::remove_var("BLOG_ADMIN_EMAIL");
}
