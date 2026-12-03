//! Factories, configurators, setter injection, #[when] and #[exclude].

use blog::factory::{Draft, HttpClient, Slugifier};
use blog::Container;
use std::sync::Arc;

#[test]
fn static_factory_function_builds_the_service() {
    let c = Container::new();
    let client = c.http_client();
    assert_eq!(client.user_agent, "Weld Blog/1.0");
    assert!(
        Arc::ptr_eq(&client, &c.get::<HttpClient>()),
        "shared by default"
    );
}

#[test]
fn service_factory_method_builds_the_service() {
    let c = Container::new();
    assert_eq!(
        c.get::<Slugifier>().slugify("Hello, Weld World"),
        "hello-weld-world"
    );
}

#[test]
fn non_shared_static_factory_method() {
    let c = Container::new();
    assert_eq!(
        *c.draft(),
        Draft {
            title: "Untitled".into()
        }
    );
    assert!(!Arc::ptr_eq(&c.draft(), &c.draft()));
}

#[test]
fn function_and_service_configurators_run() {
    let c = Container::new();
    assert_eq!(c.markdown_renderer().extensions, ["tables", "footnotes"]);
    assert_eq!(c.theme().name, "solarized");
}

#[test]
fn setter_injection_runs_after_construction() {
    let c = Container::new();
    assert_eq!(
        c.newsletter().send("Big News!"),
        "audit:newsletter big-news"
    );
}

#[test]
fn when_and_exclude_filter_services() {
    let ids = Container::SERVICE_IDS;
    // `cargo test` builds in the dev environment.
    assert_eq!(
        Container::new().parameter("kernel.environment"),
        Some(weld::Parameter::String("dev"))
    );
    assert!(ids.contains(&"blog::environments::DebugToolbar"));
    assert!(!ids.contains(&"blog::environments::ErrorReporter"));
    assert!(ids.contains(&"blog::environments::RealPaymentGateway"));
    assert!(!ids.contains(&"blog::environments::LegacyMailer"));
    assert!(!ids.contains(&"blog::environments::legacy::OldSearchIndex"));
}
