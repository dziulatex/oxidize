//! Transport DSNs and the database, from the same env vars the PHP app reads.

use std::sync::Arc;

use weld::service;
use weld_messenger::weld::MessengerHandlers;
use weld_messenger::{Messenger, MultiplierRetryStrategy};

use crate::messages::{FailingTask, InvoiceRequested, OrderPlaced};

pub struct InteropConfig {
    pub database_url: String,
    pub rust_dsn: String,
    pub php_dsn: String,
    pub failed_dsn: String,
}

#[service]
impl InteropConfig {
    pub fn new(
        #[env("default:interop.database_url:DATABASE_URL")] database_url: String,
        #[env("default:interop.rust_dsn:INTEROP_RUST_DSN")] rust_dsn: String,
        #[env("default:interop.php_dsn:INTEROP_PHP_DSN")] php_dsn: String,
        #[env("default:interop.failed_dsn:INTEROP_FAILED_DSN")] failed_dsn: String,
    ) -> Self {
        InteropConfig {
            database_url,
            rust_dsn,
            php_dsn,
            failed_dsn,
        }
    }
}

/// The messenger, configured like the demo app's `config/packages/messenger.yaml`.
#[service(public = true)]
pub fn messenger(config: Arc<InteropConfig>, handlers: Arc<MessengerHandlers>) -> Messenger {
    let retry = || MultiplierRetryStrategy::new(2, 200, 2.0, 0);
    Messenger::builder()
        .handlers(handlers.locator())
        .doctrine_connection("default", &config.database_url)
        .transport_dsn("interop_rust", &config.rust_dsn)
        .transport_dsn("interop_php", &config.php_dsn)
        .transport_dsn("failed", &config.failed_dsn)
        .retry_strategy("interop_rust", retry())
        .retry_strategy("interop_php", retry())
        .failure_transport("failed")
        .route_type::<OrderPlaced, _, _>(["interop_rust"])
        .route_type::<FailingTask, _, _>(["interop_rust"])
        .route_type::<InvoiceRequested, _, _>(["interop_php"])
        .build()
        .unwrap_or_else(|e| panic!("invalid messenger configuration: {e}"))
}
