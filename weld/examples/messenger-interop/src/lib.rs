//! A Rust worker that shares Symfony Messenger queues with the PHP demo app
//! (`oxidize/examples/demo-app`): it handles `OrderPlaced` and `FailingTask` from PHP and
//! dispatches `InvoiceRequested` to PHP. Every handled message is recorded in the
//! `interop_log` table, which the PHP handlers write too.

pub mod config;
pub mod handlers;
pub mod interop_log;
pub mod messages;

weld::include_container!();
