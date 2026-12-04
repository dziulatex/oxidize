//! Integration with the Weld container.
//!
//! Handlers come from two places:
//!
//! - **Free functions** with `#[as_message_handler]` have no dependencies. They register
//!   themselves at link time (`inventory`), so they work with or without a container —
//!   `HandlersLocator::from_inventory()` finds them.
//! - **Services**: `#[as_message_handler]` on the `impl` block of a Weld `#[service]` makes it a
//!   [`HandlerProvider`]. The build-time bundle `weld-messenger-bundle` tags such services
//!   `messenger.message_handler` (Weld's tags and autoconfiguration, like Symfony's
//!   `AsMessageHandler` autoconfiguration) and adds the public service
//!   [`MessengerHandlers`], which receives them through a tagged iterator.
//!
//! ```ignore
//! // build.rs
//! weld_build::ContainerBuilder::new()
//!     .scan("src")
//!     .bundle(weld_messenger_bundle::MessengerBundle)
//!     .build();
//!
//! // src/handlers.rs
//! pub struct SendConfirmation { mailer: Arc<Mailer> }
//! #[service]
//! impl SendConfirmation { pub fn new(mailer: Arc<Mailer>) -> Self { .. } }
//! #[as_message_handler(from_transport = "orders")]
//! impl SendConfirmation {
//!     async fn __invoke(&self, msg: OrderPlaced) -> Result<(), HandlerError> { .. }
//! }
//!
//! // main.rs
//! let container = Container::new();
//! let messenger = Messenger::builder().handlers(container.messenger_handlers().locator()) ..
//! ```
//!
//! Why both: Weld resolves services at build time from the source, so a service handler gets
//! its constructor dependencies injected and is checked by the compiler; a free function needs
//! nothing, and `inventory` lets it work in binaries without a container (tests, small workers).

use std::sync::Arc;

use crate::handler::{HandlerProvider, HandlersLocator};

/// Every handler service of the container (Symfony's handlers locator, built by the bundle).
#[derive(Clone)]
pub struct MessengerHandlers {
    providers: Vec<Arc<dyn HandlerProvider>>,
}

impl MessengerHandlers {
    /// Called by the generated container with the `messenger.message_handler` services.
    pub fn new(handlers: Vec<Arc<dyn HandlerProvider>>) -> Self {
        MessengerHandlers {
            providers: handlers,
        }
    }

    /// The service handlers plus the free-function handlers of the binary.
    pub fn locator(&self) -> HandlersLocator {
        HandlersLocator::from_inventory().with_providers(self.providers.iter().cloned())
    }

    /// The service handlers only.
    pub fn services_locator(&self) -> HandlersLocator {
        HandlersLocator::new().with_providers(self.providers.iter().cloned())
    }

    pub fn len(&self) -> usize {
        self.providers.len()
    }

    pub fn is_empty(&self) -> bool {
        self.providers.is_empty()
    }
}
