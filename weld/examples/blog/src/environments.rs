//! `#[when(env = ..)]`, `#[when_not(env = ..)]` and `#[exclude]`. The environment is
//! `WELD_ENV`, else `prod` for release builds and `dev` otherwise.

use weld::{exclude, service, when, when_not};

/// Only in `dev` (the default for `cargo build` / `cargo test`).
#[service]
#[when(env = "dev")]
pub struct DebugToolbar;

/// Only in `prod`.
#[service]
#[when(env = "prod")]
pub struct ErrorReporter;

/// Everywhere except `test`.
#[service]
#[when_not(env = "test")]
pub struct RealPaymentGateway;

/// Annotated, but excluded from the container.
#[service]
#[exclude]
pub struct LegacyMailer;

/// A whole inline module excluded from the scan.
#[exclude]
pub mod legacy {
    use weld::service;

    #[service]
    pub struct OldSearchIndex;
}
