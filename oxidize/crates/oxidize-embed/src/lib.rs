//! Mode B without php-fpm: the Symfony app runs inside the Rust process, in
//! an embedded PHP engine (embed SAPI, `libphp`).
//!
//! [`PhpWorker`] is a pool of PHP threads. With a thread-safe (ZTS) libphp
//! there are N threads (default: one per CPU), each with its own engine
//! context and its own booted Symfony kernel; with a non-thread-safe (NTS)
//! libphp there is exactly one. The engine is only ever touched from those
//! threads. Jobs:
//!
//! - [`PhpWorker::handle_http`]: a full Symfony request (`Kernel::handle`,
//!   `terminate` after the reply was handed back, then a services reset).
//!   Multipart bodies become `$request->files` / `$request->request`.
//! - [`PhpWorker::open_scope`]: one PHP thread and one open Symfony request
//!   for a whole Rust request, so that all its PHP calls share the same
//!   container, user, session and transactions (see [`scope`]).
//! - [`PhpWorker::call_service`] / [`PhpWorker::state`]: one-off calls through
//!   the bundle's `ServiceBridge`, outside any request.
//! - [`PhpWorker::control`]: reset services, reboot the kernel, clear the
//!   cache, reset OPcache or restart the engine, rolled across the threads
//!   without failing requests (see [`PhpControl`]).
//!
//! The Oxidize extension (`Oxidize\Kernel`, ...) is registered with the engine
//! at startup (see `module.rs`), so the bundle's `RustController`, listeners
//! and Rust services run the Rust handlers linked into this binary,
//! in-process.
//!
//! A PHP fatal error (engine bailout) fails only the job (or scope) that
//! caused it: that thread's engine request is restarted and its kernel booted
//! again before its next job.
//!
//! At most one `PhpWorker` per process (the embed SAPI is process-global).

mod control;
mod engine;
mod module;
mod pool;
pub mod scope;
mod wire;

pub use control::PhpControl;
pub use pool::PhpWorker;
pub use scope::{PhpScope, ScopeOpen, ScopeRequest};

use serde_json::json;
use std::path::PathBuf;

/// How to boot the Symfony app.
#[derive(Clone, Debug)]
pub struct EmbedConfig {
    /// The Symfony project directory (holds `vendor/` and `.env`).
    pub project_dir: PathBuf,
    /// `APP_ENV`.
    pub env: String,
    /// `APP_DEBUG`.
    pub debug: bool,
    /// The kernel class, `App\Kernel` by default.
    pub kernel_class: String,
    /// Environment variables set (in `$_SERVER`, `$_ENV` and `putenv`) before `.env` is loaded.
    pub env_vars: Vec<(String, String)>,
    /// INI settings applied with `ini_set` before booting.
    pub ini: Vec<(String, String)>,
    /// Stack size of each PHP thread, in bytes.
    pub stack_size: usize,
    /// PHP threads; 0 = one per CPU with a ZTS libphp. Always 1 with NTS.
    pub threads: usize,
    /// `PHP_SAPI`; `embed` by default. OPcache only runs under the SAPI
    /// names it knows (`fpm-fcgi`, `frankenphp`, ...), never under `embed`.
    pub sapi_name: Option<String>,
    /// Jobs (requests, scopes, service calls) that may wait for a PHP thread;
    /// more are refused with [`EmbedError::Busy`]. Default 1024.
    pub queue: usize,
}

impl EmbedConfig {
    pub fn new(project_dir: impl Into<PathBuf>, env: impl Into<String>, debug: bool) -> Self {
        Self {
            project_dir: project_dir.into(),
            env: env.into(),
            debug,
            kernel_class: "App\\Kernel".into(),
            env_vars: Vec::new(),
            ini: Vec::new(),
            stack_size: 64 * 1024 * 1024,
            threads: 0,
            sapi_name: None,
            queue: 1024,
        }
    }

    pub(crate) fn to_json(&self) -> String {
        json!({
            "project_dir": self.project_dir.display().to_string(),
            "app_env": self.env,
            "debug": self.debug,
            "kernel_class": self.kernel_class,
            "env": self.env_vars,
            "ini": self.ini,
        })
        .to_string()
    }
}

/// One HTTP request for Symfony.
#[derive(Clone, Debug, Default)]
pub struct HttpRequest {
    pub method: String,
    /// Path and query string, e.g. `/php/hello/Ann?x=1`.
    pub uri: String,
    /// Header name/value pairs; repeated names are joined (`Cookie` with `; `).
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    /// `REMOTE_ADDR`; `127.0.0.1` when empty.
    pub remote_addr: String,
    /// `REMOTE_PORT`.
    pub remote_port: u16,
    /// Sets `HTTPS=on`.
    pub https: bool,
}

impl HttpRequest {
    pub fn new(method: &str, uri: &str, headers: Vec<(String, String)>, body: Vec<u8>) -> Self {
        Self {
            method: method.into(),
            uri: uri.into(),
            headers,
            body,
            ..Self::default()
        }
    }
}

/// Symfony's response. Every `Set-Cookie` is its own header entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HttpReply {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl HttpReply {
    /// The first header with this name (case-insensitive).
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    /// Every header with this name (case-insensitive), e.g. all `Set-Cookie`s.
    pub fn headers_named<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a str> + 'a {
        self.headers
            .iter()
            .filter(move |(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    /// A plain 500, for turning an [`EmbedError`] into a response.
    pub fn internal_error() -> Self {
        Self {
            status: 500,
            headers: vec![("Content-Type".into(), "text/plain; charset=UTF-8".into())],
            body: b"Internal Server Error".to_vec(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EmbedError {
    /// A `PhpWorker` already runs in this process (the embed SAPI is process-global).
    AlreadyRunning,
    /// The engine or the Symfony kernel failed to start.
    Boot(String),
    /// A PHP fatal error (engine bailout) aborted the job; the engine was restarted.
    Fatal(String),
    /// PHP reported an error (an exception escaping the worker glue, a failed eval).
    Php(String),
    /// The PHP side answered something malformed.
    Protocol(String),
    /// The PHP thread is gone.
    Stopped,
    /// A blocking call was made from a PHP thread itself (it would deadlock).
    OnPhpThread,
    /// The scope was already finished (or ended by an error).
    ScopeEnded,
    /// No PHP thread opened the scope within the timeout given to
    /// [`PhpWorker::open_scope_within`].
    OpenTimeout(std::time::Duration),
    /// The scope hit its time limit ([`ScopeRequest::max_duration`]) and was ended.
    TimeLimit(std::time::Duration),
    /// Too many jobs wait for a PHP thread ([`EmbedConfig::queue`]).
    Busy,
}

impl std::fmt::Display for EmbedError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::AlreadyRunning => write!(f, "a PhpWorker is already running in this process"),
            Self::Boot(m) => write!(f, "PHP worker failed to boot: {m}"),
            Self::Fatal(m) => write!(f, "PHP fatal error: {m}"),
            Self::Php(m) => write!(f, "PHP error: {m}"),
            Self::Protocol(m) => write!(f, "malformed answer from PHP: {m}"),
            Self::Stopped => write!(f, "the PHP worker threads have stopped"),
            Self::OnPhpThread => write!(f, "blocking PhpWorker call from a PHP thread (deadlock)"),
            Self::ScopeEnded => write!(f, "the PHP request scope has ended"),
            Self::OpenTimeout(t) => write!(
                f,
                "no PHP thread opened the request scope within {} ms",
                t.as_millis()
            ),
            Self::TimeLimit(t) => write!(
                f,
                "the request scope hit its time limit ({} ms, OXIDIZE_SCOPE_MAX_MS) and was ended",
                t.as_millis()
            ),
            Self::Busy => write!(
                f,
                "too many requests wait for a PHP thread (the job queue is full)"
            ),
        }
    }
}

impl std::error::Error for EmbedError {}
