//! Where the core's own error lines go (a handler's 500 detail, shared store
//! warnings): stderr with an `oxidize: ` prefix by default (mode A: the PHP
//! log), or a host's logger (the mode B server routes them into its
//! structured logs with [`set_logger`]).

use std::sync::OnceLock;

static LOGGER: OnceLock<fn(&str)> = OnceLock::new();

/// Sends the core's error lines to `logger` instead of stderr. The first call
/// wins; later calls are ignored.
pub fn set_logger(logger: fn(&str)) {
    let _ = LOGGER.set(logger);
}

/// Logs one error line.
pub fn error(message: &str) {
    match LOGGER.get() {
        Some(logger) => logger(message),
        None => eprintln!("oxidize: {message}"),
    }
}
