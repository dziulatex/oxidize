//! The PHP threads: engine start, kernel boot, the job loop, request scopes,
//! control operations and recovery from fatal errors. Everything in `Engine`
//! runs on the one thread that owns that engine context.

use crate::pool::Stats;
use crate::scope::{self, Link, ScopeMsg};
use crate::wire::{parse_http, parse_json, php_single_quoted, request_meta};
use crate::{module, EmbedError, HttpReply, HttpRequest, PhpControl, ScopeRequest};
use crossbeam_channel::{select, Receiver, Sender, TryRecvError};
use ext_php_rs::convert::IntoZvalDyn;
use ext_php_rs::embed::{worker_reset_superglobals, Embed, PhpThreadGuard};
use ext_php_rs::ffi::zend_result;
use ext_php_rs::types::Zval;
use ext_php_rs::zend::{try_catch, ExecutorGlobals, SapiGlobals};
use serde_json::Value;
use std::ffi::c_void;
use std::panic::AssertUnwindSafe;
use std::sync::atomic::Ordering;
use std::sync::{mpsc, Arc, OnceLock};
use std::thread::ThreadId;
use tokio::sync::oneshot;

unsafe extern "C" {
    fn php_request_startup() -> zend_result;
    fn php_request_shutdown(dummy: *mut c_void);
}

/// The worker glue: the traits and the `Worker` class, in one namespace.
fn glue_code() -> &'static str {
    static CODE: OnceLock<String> = OnceLock::new();
    CODE.get_or_init(|| {
        let strip = |s: &'static str| s.trim_start().trim_start_matches("<?php");
        let php = format!(
            "namespace Oxidize\\Embed;\n{}\n{}\n{}\n{}\nreturn new Worker();",
            strip(include_str!("glue/request.php")),
            strip(include_str!("glue/scope.php")),
            strip(include_str!("glue/control.php")),
            strip(include_str!("glue/worker.php")),
        );
        format!("eval('{}')", php_single_quoted(&php))
    })
}

pub(crate) enum Reply<T> {
    Async(oneshot::Sender<T>),
    Blocking(mpsc::SyncSender<T>),
}

impl<T> Reply<T> {
    pub(crate) fn send(self, value: T) {
        match self {
            Reply::Async(tx) => drop(tx.send(value)),
            Reply::Blocking(tx) => drop(tx.send(value)),
        }
    }
}

pub(crate) enum Job {
    Http(HttpRequest, Reply<Result<HttpReply, EmbedError>>),
    /// A JSON payload for the glue's `service()`; answers the envelope.
    Service(String, Reply<Result<Value, EmbedError>>),
    Eval(String, Reply<Result<Value, EmbedError>>),
    Scope(ScopeRequest, Link),
}

impl Job {
    fn fail(self, err: EmbedError) {
        match self {
            Job::Http(_, reply) => reply.send(Err(err)),
            Job::Service(_, reply) | Job::Eval(_, reply) => reply.send(Err(err)),
            Job::Scope(_, link) => drop(link.replies.try_send(ScopeMsg::Finished(Err(err)))),
        }
    }
}

/// Messages to one specific thread (control operations), served before jobs.
pub(crate) enum Control {
    Run(PhpControl, mpsc::SyncSender<Result<Value, EmbedError>>),
    /// PHP code for this very thread (diagnostics and tests).
    Eval(String, mpsc::SyncSender<Result<Value, EmbedError>>),
    /// Acknowledge, wait for `resume`, then run `then` (pool-wide cache clear
    /// and OPcache reset). With `out_of_request`, the thread ends its engine
    /// request before acknowledging and starts a new one after `resume`.
    Pause {
        paused: mpsc::SyncSender<()>,
        resume: mpsc::Receiver<()>,
        out_of_request: bool,
        then: Option<PhpControl>,
    },
}

/// What each thread reports once its kernel is booted.
pub(crate) struct ThreadReady {
    pub id: ThreadId,
    pub control: Sender<Control>,
}

pub(crate) struct PoolSpec {
    pub config_json: String,
    pub threads: usize,
    pub stack_size: usize,
    pub sapi_name: Option<String>,
}

/// Body of the first PHP thread: starts the engine (module registered), boots
/// its kernel, starts the other threads, serves until the pool is dropped.
pub(crate) fn run_pool(
    spec: PoolSpec,
    jobs: Receiver<Job>,
    ready: mpsc::Sender<Result<ThreadReady, EmbedError>>,
    stats: Arc<Stats>,
) {
    module::install(spec.sapi_name.as_deref());
    // If the engine fails to start, the closure never runs and is dropped,
    // which drops `ready`: `PhpWorker::start` then reports a boot error.
    Embed::run(AssertUnwindSafe(move || {
        let mut first = Engine::new(spec.config_json.clone(), stats.clone());
        if !first.boot_and_report(&ready) {
            return;
        }
        let (control, controls) = crossbeam_channel::unbounded();
        let _ = ready.send(Ok(ThreadReady {
            id: std::thread::current().id(),
            control,
        }));
        // The first kernel built the cache; the others boot in parallel from it.
        std::thread::scope(|s| {
            for i in 1..spec.threads {
                let (jobs, thread_ready, stats, config_json) = (
                    jobs.clone(),
                    ready.clone(),
                    stats.clone(),
                    spec.config_json.clone(),
                );
                let spawned = std::thread::Builder::new()
                    .name(format!("oxidize-php-{i}"))
                    .stack_size(spec.stack_size)
                    .spawn_scoped(s, move || {
                        run_thread(config_json, jobs, thread_ready, stats)
                    });
                if let Err(e) = spawned {
                    let _ = ready.send(Err(EmbedError::Boot(format!(
                        "cannot spawn PHP thread {i}: {e}"
                    ))));
                }
            }
            drop(ready);
            serve(&mut first, &jobs, controls);
        });
        first.worker = None; // released while the engine is still alive
    }));
}

/// Body of every other PHP thread (ZTS only): its own engine context.
fn run_thread(
    config_json: String,
    jobs: Receiver<Job>,
    ready: mpsc::Sender<Result<ThreadReady, EmbedError>>,
    stats: Arc<Stats>,
) {
    let _context = PhpThreadGuard::new();
    if unsafe { php_request_startup() } != ext_php_rs::ffi::ZEND_RESULT_CODE_SUCCESS {
        let _ = ready.send(Err(EmbedError::Boot(
            "php_request_startup failed on a PHP thread".into(),
        )));
        return;
    }
    let mut engine = Engine::new(config_json, stats);
    if engine.boot_and_report(&ready) {
        let (control, controls) = crossbeam_channel::unbounded();
        let _ = ready.send(Ok(ThreadReady {
            id: std::thread::current().id(),
            control,
        }));
        drop(ready);
        serve(&mut engine, &jobs, controls);
        engine.worker = None;
    }
    let _ = try_catch(|| unsafe { php_request_shutdown(std::ptr::null_mut()) });
}

/// Control messages first, then jobs from the shared queue, until it closes.
fn serve(engine: &mut Engine, jobs: &Receiver<Job>, controls: Receiver<Control>) {
    let mut controls = Some(controls);
    loop {
        let mut closed = false;
        if let Some(c) = &controls {
            match c.try_recv() {
                Ok(msg) => {
                    engine.control(msg);
                    continue;
                }
                Err(TryRecvError::Disconnected) => closed = true,
                Err(TryRecvError::Empty) => {}
            }
        }
        if closed {
            controls = None;
        }
        match &controls {
            Some(c) => select! {
                recv(c) -> msg => match msg {
                    Ok(msg) => engine.control(msg),
                    Err(_) => closed = true,
                },
                recv(jobs) -> job => match job {
                    Ok(job) => engine.process(job),
                    Err(_) => return,
                },
            },
            None => match jobs.recv() {
                Ok(job) => engine.process(job),
                Err(_) => return,
            },
        }
        if closed {
            controls = None;
        }
    }
}

struct Engine {
    config_json: String,
    /// The glue object; `None` after a fatal error until the next boot.
    worker: Option<Zval>,
    stats: Arc<Stats>,
}

impl Engine {
    fn new(config_json: String, stats: Arc<Stats>) -> Self {
        Self {
            config_json,
            worker: None,
            stats,
        }
    }

    fn boot_and_report(&mut self, ready: &mpsc::Sender<Result<ThreadReady, EmbedError>>) -> bool {
        match self.boot() {
            Ok(()) => true,
            Err(e) => {
                let _ = ready.send(Err(e));
                false
            }
        }
    }

    /// Evaluates the glue and boots the kernel in the current engine request.
    fn boot(&mut self) -> Result<(), EmbedError> {
        let config_json = self.config_json.as_str();
        let booted = try_catch(AssertUnwindSafe(|| -> Result<Zval, EmbedError> {
            let worker = Embed::eval(glue_code())
                .map_err(|e| EmbedError::Boot(format!("worker glue: {e}")))?;
            let message = worker
                .try_call_method("boot", vec![&config_json])
                .map_err(|e| EmbedError::Boot(e.to_string()))?
                .string()
                .unwrap_or_default();
            if message.is_empty() {
                Ok(worker)
            } else {
                Err(EmbedError::Boot(message))
            }
        }));
        match booted {
            Ok(Ok(worker)) => {
                self.worker = Some(worker);
                Ok(())
            }
            Ok(Err(e)) => {
                clear_exception();
                self.restart_request();
                Err(e)
            }
            Err(_) => {
                let message = last_error();
                self.restart_request();
                Err(EmbedError::Boot(format!(
                    "fatal error while booting: {message}"
                )))
            }
        }
    }

    fn process(&mut self, job: Job) {
        struct Busy<'a>(&'a std::sync::atomic::AtomicUsize);
        impl Drop for Busy<'_> {
            fn drop(&mut self) {
                self.0.fetch_sub(1, Ordering::Relaxed);
            }
        }
        let stats = self.stats.clone();
        stats.busy.fetch_add(1, Ordering::Relaxed);
        let _busy = Busy(&stats.busy);
        if self.worker.is_none() {
            if let Err(e) = self.boot() {
                job.fail(e);
                return;
            }
        }
        reset_sapi_headers();
        match job {
            Job::Http(request, reply) => {
                let mut body = Zval::new();
                let meta = request_meta(&request, None, &[], None, &[]);
                body.set_binary(request.body);
                let outcome = self
                    .call("http", vec![&meta, &body])
                    .and_then(|raw| parse_http(&raw).map(|(r, _)| r));
                let ok = outcome.is_ok();
                reply.send(outcome);
                // Like fastcgi_finish_request(): terminate runs after the reply is out.
                if ok {
                    self.after_request();
                }
            }
            // Rust stopped waiting for this scope (open timeout): never run it.
            Job::Scope(_, link) if link.abandoned.load(std::sync::atomic::Ordering::SeqCst) => {}
            Job::Scope(request, link) => self.run_scope(request, link),
            Job::Service(payload, reply) => {
                reply.send(
                    self.call("service", vec![&payload])
                        .and_then(|raw| parse_json(&raw)),
                );
            }
            Job::Eval(code, reply) => reply.send(self.eval(&code)),
        }
    }

    /// Serves one scope: the glue's `scope()` returns only when Rust ends it
    /// (or Symfony answered by itself before the scope opened).
    fn run_scope(&mut self, request: ScopeRequest, link: Link) {
        let replies = link.replies.clone();
        let meta = request_meta(
            &request.http,
            request.route.as_deref(),
            &request.is_granted,
            Some(&link.nonce),
            &request.params,
        );
        let mut body = Zval::new();
        body.set_binary(request.http.body);
        scope::set_link(Some(link));
        let outcome = self
            .call("scope", vec![&meta, &body])
            .and_then(|raw| parse_http(&raw));
        scope::set_link(None);
        match outcome {
            Ok((reply, _opened)) => {
                // Opened or not, the Symfony response ends the scope on the Rust side.
                let _ = replies.try_send(ScopeMsg::Finished(Ok(reply)));
                self.after_request();
            }
            Err(e) => drop(replies.try_send(ScopeMsg::Finished(Err(e)))),
        }
    }

    /// `kernel.terminate`, the per-request globals reset, then a services reset,
    /// so that nothing of this request is visible to the next job.
    fn after_request(&mut self) {
        match self.call("terminate", vec![]) {
            Ok(msg) if !msg.is_empty() => {
                tracing::warn!("kernel.terminate failed: {}", String::from_utf8_lossy(&msg))
            }
            Err(e) => tracing::warn!("kernel.terminate failed: {e}"),
            Ok(_) => {}
        }
        if let Err(e) = self.run_control(PhpControl::ResetServices) {
            tracing::warn!("services reset failed: {e}");
        }
    }

    fn eval(&mut self, code: &str) -> Result<Value, EmbedError> {
        let envelope = self
            .call("evaluate", vec![&code])
            .and_then(|raw| parse_json(&raw))?;
        match envelope["ok"].as_bool() {
            Some(true) => Ok(envelope.get("value").cloned().unwrap_or(Value::Null)),
            _ => Err(EmbedError::Php(
                envelope["error"]
                    .as_str()
                    .unwrap_or("unknown error")
                    .to_string(),
            )),
        }
    }

    fn control(&mut self, msg: Control) {
        match msg {
            Control::Run(op, reply) => drop(reply.send(self.run_control(op).map(Value::String))),
            Control::Eval(code, reply) => {
                if self.worker.is_none() {
                    if let Err(e) = self.boot() {
                        let _ = reply.send(Err(e));
                        return;
                    }
                }
                drop(reply.send(self.eval(&code)));
            }
            Control::Pause {
                paused,
                resume,
                out_of_request,
                then,
            } => {
                if out_of_request {
                    if let Some(worker) = self.worker.take() {
                        std::mem::forget(worker); // freed by the request shutdown
                    }
                    let _ = try_catch(|| unsafe { php_request_shutdown(std::ptr::null_mut()) });
                }
                let _ = paused.send(());
                let _ = resume.recv();
                if out_of_request {
                    let started = try_catch(|| unsafe { php_request_startup() });
                    if !matches!(started, Ok(ext_php_rs::ffi::ZEND_RESULT_CODE_SUCCESS)) {
                        tracing::warn!("php_request_startup failed after a pause");
                    }
                    worker_reset_superglobals();
                    if let Err(e) = self.boot() {
                        tracing::warn!("boot after a pause failed: {e}");
                    }
                }
                if let Some(op) = then {
                    if let Err(e) = self.run_control(op) {
                        tracing::warn!("{op} after pause failed: {e}");
                    }
                }
            }
        }
    }

    fn run_control(&mut self, op: PhpControl) -> Result<String, EmbedError> {
        if op == PhpControl::RestartEngine {
            self.restart_request();
            self.boot()?;
            return Ok("engine restarted".into());
        }
        if self.worker.is_none() {
            self.boot()?;
        }
        let envelope = self
            .call("control", vec![&op.as_str()])
            .and_then(|raw| parse_json(&raw))?;
        let value = match envelope["ok"].as_bool() {
            Some(true) => match &envelope["value"] {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            },
            _ => {
                return Err(EmbedError::Php(
                    envelope["error"]
                        .as_str()
                        .unwrap_or("unknown error")
                        .to_string(),
                ))
            }
        };
        if op == PhpControl::OpcacheReset {
            // opcache_reset() only schedules the reset; OPcache performs it when
            // a request starts. The pool keeps every other thread out of its
            // request meanwhile (see PhpWorker::control).
            self.restart_request();
            self.boot()?;
        }
        Ok(value)
    }

    /// Calls a glue method that returns a string. A bailout restarts the
    /// engine request and becomes `EmbedError::Fatal`.
    fn call(&mut self, method: &str, args: Vec<&dyn IntoZvalDyn>) -> Result<Vec<u8>, EmbedError> {
        let worker = self.worker.as_ref().ok_or(EmbedError::Stopped)?;
        let result = try_catch(AssertUnwindSafe(|| {
            std::panic::catch_unwind(AssertUnwindSafe(|| worker.try_call_method(method, args)))
        }));
        match result {
            Ok(Ok(Ok(value))) => match value.zend_str() {
                Some(s) => Ok(s.as_bytes().to_vec()),
                None => Err(EmbedError::Protocol(format!(
                    "{method}() returned {:?}",
                    value.get_type()
                ))),
            },
            Ok(Ok(Err(e))) => {
                clear_exception();
                Err(EmbedError::Php(format!("{method}(): {e}")))
            }
            Ok(Err(_panic)) => Err(EmbedError::Php(format!("{method}(): Rust panic"))),
            Err(_bailout) => {
                let message = last_error();
                tracing::error!("PHP fatal error, restarting the engine request: {message}");
                self.restart_request();
                Err(EmbedError::Fatal(message))
            }
        }
    }

    /// Full `php_request_shutdown` + `php_request_startup` on this thread:
    /// after a bailout the engine state is unclean and must not be used again.
    /// The kernel is booted again lazily, by the next job.
    fn restart_request(&mut self) {
        // The request's memory is freed wholesale by the shutdown; dropping
        // the zval afterwards would touch freed memory.
        if let Some(worker) = self.worker.take() {
            std::mem::forget(worker);
        }
        let _ = try_catch(|| unsafe { php_request_shutdown(std::ptr::null_mut()) });
        let started = try_catch(|| unsafe { php_request_startup() });
        if !matches!(started, Ok(ext_php_rs::ffi::ZEND_RESULT_CODE_SUCCESS)) {
            tracing::warn!("php_request_startup failed after a restart");
        }
        worker_reset_superglobals();
        self.stats.restarts.fetch_add(1, Ordering::Relaxed);
    }
}

/// `php_embed_init` marks headers as already sent (`SG(headers_sent) = 1`,
/// `no_headers = 1`), which makes `headers_sent()` true and breaks
/// `session_start()` (Symfony's NativeSessionStorage refuses to start).
/// Every job starts with a clean SAPI header state instead; the headers PHP
/// collects are read back by the glue (`headers_list()`) and never sent
/// through the SAPI (see `module.rs`).
fn reset_sapi_headers() {
    let mut sg = SapiGlobals::get_mut();
    sg.headers_sent = 0;
    sg.request_info.no_headers = false;
    sg.sapi_headers.http_response_code = 200;
}

fn clear_exception() {
    drop(ExecutorGlobals::take_exception());
}

/// The last PHP error message (after a bailout, before the restart).
fn last_error() -> String {
    try_catch(|| {
        Embed::eval("(error_get_last() ?? [])['message'] ?? 'unknown error'")
            .ok()
            .and_then(|z| z.string())
    })
    .ok()
    .flatten()
    .unwrap_or_else(|| "unknown error".into())
}

#[cfg(test)]
mod tests {
    #[test]
    fn glue_is_one_namespace_with_the_worker_returned_last() {
        let code = super::glue_code();
        assert!(code.starts_with("eval('namespace Oxidize\\\\Embed;"));
        assert!(code.ends_with("return new Worker();')"));
        assert!(!code.contains("<?php"));
    }
}
