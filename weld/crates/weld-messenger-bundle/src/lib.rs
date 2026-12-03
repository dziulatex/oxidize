//! The Weld bundle of weld-messenger, used from a build script:
//!
//! ```ignore
//! // build.rs
//! weld_build::ContainerBuilder::new()
//!     .scan("src")
//!     .bundle(weld_messenger_bundle::MessengerBundle)
//!     .build();
//! ```
//!
//! What it does, mirroring FrameworkBundle's Messenger integration:
//! - every `#[service]` whose struct or `impl` block carries `#[as_message_handler]` gets
//!   the tag `messenger.message_handler` (Symfony:
//!   `registerAttributeForAutoconfiguration(AsMessageHandler)`); `#[as_message_handler]`
//!   on an `impl` of a type that is not a service is a build error;
//! - a public service `weld_messenger::weld::MessengerHandlers` (getter
//!   `messenger_handlers()`) receives every tagged service as `Arc<dyn HandlerProvider>`,
//!   plus the free-function handlers from the inventory (Symfony: `MessengerPass` building
//!   the handlers locator).

use weld_build::definition::Tag;
use weld_build::{Bundle, ContainerBuilder};

/// The tag on handler services (same value as `weld_messenger::HANDLER_TAG`).
pub const HANDLER_TAG: &str = "messenger.message_handler";
/// Id and class of the service collecting the handlers.
pub const HANDLERS_SERVICE: &str = "weld_messenger::weld::MessengerHandlers";

/// The messenger bundle (no configuration: transports and routing are runtime config).
#[derive(Debug, Clone, Copy, Default)]
pub struct MessengerBundle;

impl Bundle for MessengerBundle {
    type Config = ();

    fn name(&self) -> &str {
        "messenger"
    }

    fn register(&self, builder: &mut ContainerBuilder) {
        builder.autoconfigure_attribute(
            "as_message_handler",
            Tag::new(HANDLER_TAG),
            Some("or put #[as_message_handler] on a free function"),
        );
        // MessengerHandlers::new(#[autowire_iterator("messenger.message_handler")] Vec<Arc<dyn HandlerProvider>>)
        builder
            .register(HANDLERS_SERVICE)
            .factory(&format!("{HANDLERS_SERVICE}::new"))
            .tagged_iterator("handlers", HANDLER_TAG, "weld_messenger::HandlerProvider")
            .public(true);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use weld_build::definition::{ArgKind, Constructor, ContainerDefinition};
    use weld_build::MemTree;

    fn compile(tree: MemTree) -> Result<(ContainerDefinition, String), String> {
        ContainerBuilder::new()
            .crate_name("app")
            .scan_tree(tree)
            .bundle(MessengerBundle)
            .compile()
            .map(|c| (c.container, c.code))
            .map_err(|e| e.to_string())
    }

    const LIB: &str = "mod handlers;\nweld::include_container!();\n";
    const HANDLERS: &str = r#"
        use std::sync::Arc;
        use weld::service;
        use weld_messenger::as_message_handler;
        pub struct Db;
        #[service] impl Db { pub fn new() -> Self { Db } }
        pub struct OnOrder { db: Arc<Db> }
        #[service] impl OnOrder { pub fn new(db: Arc<Db>) -> Self { OnOrder { db } } }
        #[as_message_handler] impl OnOrder { async fn __invoke(&self, m: Order) {} }
        mod inner {
            #[weld::service] #[derive(Default)] pub struct Nested;
            #[weld_messenger::as_message_handler] impl Nested { fn handle(&self, m: super::Order) {} }
        }
    "#;

    #[test]
    fn tags_handler_services_and_collects_them() {
        let (c, code) = compile(
            MemTree::default()
                .with("lib.rs", LIB)
                .with("handlers.rs", HANDLERS),
        )
        .unwrap();
        let tagged: Vec<&str> = c
            .definitions
            .values()
            .filter(|d| d.tags_named(HANDLER_TAG).next().is_some())
            .map(|d| d.id.as_str())
            .collect();
        assert_eq!(
            tagged,
            ["app::handlers::OnOrder", "app::handlers::inner::Nested"]
        );
        let h = &c.definitions[HANDLERS_SERVICE];
        match &h.constructor {
            Constructor::Function { args, .. } => match &args[0].kind {
                ArgKind::ServiceList { ids, .. } => assert_eq!(ids.len(), 2),
                other => panic!("{other:?}"),
            },
            other => panic!("{other:?}"),
        }
        assert!(
            code.contains("::weld_messenger::weld::MessengerHandlers::new("),
            "{code}"
        );
        assert!(
            code.contains("as ::std::sync::Arc<dyn ::weld_messenger::HandlerProvider>"),
            "{code}"
        );
        assert_eq!(c.bundles, ["messenger"]);
    }

    #[test]
    fn a_handler_impl_without_service_is_an_error() {
        let src = "pub struct Lonely;\n#[as_message_handler] impl Lonely { fn handle(&self, m: Order) {} }\n";
        let err = compile(MemTree::default().with("lib.rs", src)).unwrap_err();
        assert!(
            err.contains(
                "\"app::Lonely\" has #[as_message_handler] but is not a service; add #[service] \
                 (or put #[as_message_handler] on a free function)."
            ),
            "{err}"
        );
    }

    #[test]
    fn no_handlers_still_provides_the_service() {
        let (c, _) = compile(MemTree::default().with("lib.rs", "pub fn x() {}\n")).unwrap();
        assert!(c.definitions.contains_key(HANDLERS_SERVICE));
    }

    #[test]
    fn excluded_and_test_modules_are_ignored() {
        let src = "#[cfg(test)] mod t { pub struct X; #[as_message_handler] impl X {} }\n\
                   #[exclude] mod old { pub struct Y; #[as_message_handler] impl Y {} }\n";
        assert!(compile(MemTree::default().with("lib.rs", src)).is_ok());
    }
}
