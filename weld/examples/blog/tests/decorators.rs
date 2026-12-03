//! Decorators in the blog example.

use blog::audit::AuditLog;
use blog::transport::{LoggingTransport, MetricsTransport, SmtpTransport, Transport};
use blog::Container;

#[test]
fn trait_consumers_get_the_outermost_decorator() {
    let c = Container::new();
    let receipt = c.mailer().notify_admin("hello");
    assert!(receipt.starts_with("smtp:"), "{receipt}");
    // The chain Metrics(Logging(Smtp)) saw the message at every level.
    assert_eq!(c.get::<MetricsTransport>().sent_count(), 1);
    assert_eq!(c.get::<LoggingTransport>().log().len(), 1);
    assert_eq!(c.get::<SmtpTransport>().sent().len(), 1);
    assert!(c.get::<dyn Transport>().send("x", "y").starts_with("smtp:"));
    assert_eq!(c.get::<MetricsTransport>().sent_count(), 2);
}

#[test]
fn alias_points_to_outermost_decorator() {
    let aliases = Container::ALIASES;
    assert!(
        aliases.contains(&(
            "blog::transport::Transport",
            "blog::transport::MetricsTransport"
        )),
        "{aliases:?}"
    );
}

#[test]
fn on_invalid_null_keeps_decorator_with_none() {
    let c = Container::new();
    assert_eq!(c.get::<dyn AuditLog>().record("login"), "audit:login");
    assert!(Container::ALIASES.contains(&("blog::audit::AuditLog", "blog::audit::PrefixedAudit")));
}

#[test]
fn on_invalid_ignore_removes_decorator() {
    assert!(!Container::SERVICE_IDS.contains(&"blog::audit::CacheWarmer"));
    assert!(Container::SERVICE_IDS.contains(&"blog::audit::PrefixedAudit"));
}
