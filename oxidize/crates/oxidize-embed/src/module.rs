//! Registering the Oxidize extension with the embedded engine.
//!
//! The embed SAPI (`php_embed_init`) starts the engine through
//! `php_embed_module.startup`, which calls `php_module_startup(sapi, NULL)`.
//! Before the engine starts we replace that hook with one that passes our
//! module entry as `additional_module`: PHP then registers it like a
//! statically compiled extension, runs its MINIT (the `Oxidize\Kernel` and
//! `Oxidize\RustHandlerException` classes), and keeps it for the whole engine
//! lifetime. No `.so`, no `extension=` line, no `dl()`.
//!
//! The Rust handlers (`#[route]`, `#[listener]`, `#[rust_service]`, ...) are
//! found through `inventory`, so they are the ones linked into the current
//! binary, exactly as in the mode B server.
//!
//! The module also carries the native functions the scope controller uses
//! to talk to Rust (`oxidize_embed_next`, `oxidize_embed_reply`,
//! `oxidize_embed_opened`; see `scope.rs`).
//!
//! The same hook point also redirects the SAPI's unbuffered output
//! (`ub_write`) to stderr: the worker captures every response body with
//! output buffering, so anything that reaches `ub_write` is stray output
//! (shutdown functions after a fatal error, for example) and must not end
//! up on the host process's stdout.

use ext_php_rs::ffi::{sapi_headers_struct, sapi_module_struct, zend_module_entry, zend_result};
use ext_php_rs::prelude::*;
use std::ffi::{c_char, c_int};
use std::io::Write;

/// `SAPI_HEADER_SENT_SUCCESSFULLY` from `SAPI.h`.
const SAPI_HEADER_SENT_SUCCESSFULLY: u32 = 1;

#[php_module]
pub fn module(module: ModuleBuilder) -> ModuleBuilder {
    oxidize_php::register(module)
        .function(wrap_function!(oxidize_embed_next))
        .function(wrap_function!(oxidize_embed_reply))
        .function(wrap_function!(oxidize_embed_opened))
}

/// Scope controller (glue `scope.php`): blocks until Rust sends the next call
/// of the scope this thread serves; `null` ends the scope. Every scope
/// function needs the scope's nonce (from its meta): other PHP code on the
/// thread cannot take the scope's calls or forge its answers.
#[php_function]
pub fn oxidize_embed_next(nonce: String) -> Option<String> {
    crate::scope::next_call(&nonce)
}

/// Scope controller: the envelope answering the last call.
#[php_function]
pub fn oxidize_embed_reply(json: String, nonce: String) -> bool {
    crate::scope::send(crate::scope::ScopeMsg::Reply(json), &nonce)
}

/// Scope controller: the scope is authorized (`{"user": ..}`).
#[php_function]
pub fn oxidize_embed_opened(json: String, nonce: String) -> bool {
    crate::scope::send(crate::scope::ScopeMsg::Opened(json), &nonce)
}

unsafe extern "C" {
    static mut php_embed_module: sapi_module_struct;
    fn php_module_startup(
        sf: *mut sapi_module_struct,
        additional_module: *mut zend_module_entry,
    ) -> zend_result;
}

unsafe extern "C" fn startup_with_oxidize(sapi: *mut sapi_module_struct) -> c_int {
    unsafe { php_module_startup(sapi, get_module()) }
}

/// Headers are never sent through the SAPI: the worker reads them from the
/// Symfony response. Without this, a PHP `header()` call followed by output
/// would make the engine try to send them.
unsafe extern "C" fn headers_already_handled(_headers: *mut sapi_headers_struct) -> c_int {
    SAPI_HEADER_SENT_SUCCESSFULLY as c_int
}

unsafe extern "C" fn write_to_stderr(data: *const c_char, len: usize) -> usize {
    if !data.is_null() && len > 0 {
        let bytes = unsafe { std::slice::from_raw_parts(data.cast::<u8>(), len) };
        let _ = std::io::stderr().write_all(bytes);
    }
    len
}

/// Installs the hooks. Must run before the engine starts (`Embed::run`), on
/// the thread that will own the engine, while no engine is running.
pub(crate) fn install(sapi_name: Option<&str>) {
    // SAFETY: the engine is not running (guaranteed by the single-worker
    // check in `PhpWorker::start`), so nothing else reads the struct;
    // `sapi_startup` copies it when the engine starts.
    unsafe {
        let sapi = &raw mut php_embed_module;
        (*sapi).startup = Some(startup_with_oxidize);
        (*sapi).ub_write = Some(write_to_stderr);
        (*sapi).send_headers = Some(headers_already_handled);
        if let Some(name) = sapi_name {
            // Read by PHP for the whole process lifetime: leaked on purpose.
            if let Ok(name) = std::ffi::CString::new(name) {
                (*sapi).name = name.into_raw();
            }
        }
    }
}
