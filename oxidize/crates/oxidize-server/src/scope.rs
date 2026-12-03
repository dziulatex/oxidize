//! Request scopes and PHP control, as transport capabilities.
//!
//! A scope keeps ONE PHP request open for one native Rust request: every PHP
//! call of the handler (services, session, user, `is_granted`, the
//! authorization of `#[is_granted]` routes) hits the same Symfony request and
//! container. The embedded transport holds a thread of `oxidize-embed`'s pool
//! (`embed.rs`); php-fpm holds one FastCGI request used as a duplex channel
//! (`fpm_scope.rs`), and falls back to per-call internal requests
//! (`services.rs`) when it cannot open one. `PhpTransport::open_scope` returns
//! `None` when scopes are off: every PHP call is then its own request.

use crate::fpm::{BoxFuture, FpmReply};
use oxidize::ServiceBackend;

/// The native request a scope is opened for.
#[derive(Clone, Debug, Default)]
pub struct ScopeParts {
    pub method: String,
    /// Path and query string.
    pub uri: String,
    /// The client's headers (internal `x-oxidize-*` ones already removed).
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    /// The Rust route name.
    pub route: String,
    /// `#[is_granted]` attributes of the route.
    pub is_granted: Vec<String>,
}

/// Outcome of opening a scope.
pub enum ScopeAuth {
    /// The handler may run; the user Symfony authenticated, if any.
    Granted(Option<oxidize::User>),
    /// Symfony answered by itself (401, 403, redirect): relay it as is.
    Answer(FpmReply),
}

/// One PHP request held open for one native Rust request. As a
/// [`ServiceBackend`] it serves the handler's PHP calls; it opens the PHP side
/// lazily, on the first call, unless [`authorize`](PhpScope::authorize) did.
pub trait PhpScope: ServiceBackend {
    /// Opens the PHP side now: firewall and `#[is_granted]` checks run once.
    fn authorize(&self) -> Result<ScopeAuth, String>;
    /// Ends the PHP request (`kernel.response`, terminate, resets) and returns
    /// the `Set-Cookie` headers it produced, for the client's response.
    fn finish(self: Box<Self>) -> Vec<String>;
}

/// Names of the PHP control operations (see `oxidize_embed::PhpControl`).
pub const CONTROL_OPS: [&str; 5] = ["reset_services", "reboot_kernel", "clear_cache", "opcache_reset", "restart_engine"];

/// Header carrying `OXIDIZE_ADMIN_SECRET` for `POST /_oxidize/admin/php/{op}`.
pub const ADMIN_HEADER: &str = "x-oxidize-admin";

/// What a transport needs to run a control operation.
#[derive(Clone, Debug, Default)]
pub struct ControlContext {
    /// The service endpoint secret (php-fpm: the internal endpoint runs the op).
    pub service_secret: Option<String>,
    /// php-fpm master pid file, for graceful reloads (`OXIDIZE_FPM_PID_FILE`).
    pub fpm_pid_file: Option<String>,
}

/// Result type of `PhpTransport::control`: one line per PHP thread/process
/// that ran the operation.
pub type ControlResult<'a> = BoxFuture<'a, Result<Vec<String>, String>>;

/// Constant-time comparison for secrets.
pub fn same_secret(given: &str, expected: &str) -> bool {
    let (a, b) = (given.as_bytes(), expected.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

#[cfg(test)]
mod tests {
    use super::same_secret;

    #[test]
    fn secrets_compare_exactly() {
        assert!(same_secret("abc", "abc"));
        assert!(!same_secret("abc", "abd"));
        assert!(!same_secret("ab", "abc"));
        assert!(!same_secret("", "abc"));
    }
}
