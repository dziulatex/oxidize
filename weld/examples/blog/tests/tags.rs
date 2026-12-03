//! Tags, autoconfiguration, tagged iterators and locators in the blog example.

use blog::console::LIST_COMMANDS_BUILT;
use blog::Container;
use std::sync::atomic::Ordering;

#[test]
fn iterator_is_ordered_by_priority() {
    let c = Container::new();
    let out = c.notifier().broadcast("hi");
    // slack (explicit tag, 20), email (#[as_tagged_item] 10), log (0).
    assert_eq!(out.len(), 3);
    assert_eq!(out[0], "slack:hi");
    assert!(out[1].starts_with("smtp:"), "{out:?}");
    assert_eq!(out[2], "log:hi");
}

#[test]
fn locator_keys_and_lookup() {
    let c = Container::new();
    let reg = c.channel_registry();
    assert_eq!(reg.keys(), ["slack", "email", "blog::notifier::LogChannel"]);
    assert_eq!(reg.send("slack", "x").as_deref(), Some("slack:x"));
    assert_eq!(reg.send("nope", "x"), None);
}

#[test]
fn locator_with_index_by_is_lazy() {
    let c = Container::new();
    let console = c.console();
    let before = LIST_COMMANDS_BUILT.load(Ordering::SeqCst);
    assert_eq!(
        console.run("blog:publish", "Tagged"),
        Ok("published #1".into())
    );
    assert_eq!(
        LIST_COMMANDS_BUILT.load(Ordering::SeqCst),
        before,
        "blog:list not built yet"
    );
    assert_eq!(console.run("blog:list", ""), Ok("Tagged".into()));
    assert!(LIST_COMMANDS_BUILT.load(Ordering::SeqCst) > before);
    let err = console.run("blog:nope", "").unwrap_err();
    assert!(err.contains("\"blog:nope\" is not defined"), "{err}");
}

#[test]
fn subscriber_locator_downcasts_to_concrete_services() {
    let c = Container::new();
    c.blog().publish("One");
    let summary = c.dashboard().summary();
    assert!(summary.starts_with("1 posts; smtp:"), "{summary}");
}

#[test]
fn locator_entries_share_the_container_instances() {
    let c = Container::new();
    let console = c.console();
    console.run("blog:publish", "Shared").unwrap();
    // The command used the container's shared Blog, so its post is visible here.
    assert_eq!(c.blog().posts().len(), 1);
}

#[test]
#[should_panic(expected = "a lazy service reference outlived its container")]
fn locator_outliving_container_panics_clearly() {
    let console = Container::new().console();
    let _ = console.run("blog:list", "");
}
