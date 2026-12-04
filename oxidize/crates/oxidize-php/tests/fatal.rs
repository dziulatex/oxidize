//! PHP fatal errors and exit() under Rust frames (`oxidize_php::fatal`), with
//! the Oxidize module registered in an embedded engine: PHP code calls
//! `Oxidize\Kernel`, the Rust handler holds a drop probe and calls back into a
//! PHP bridge that dies.
//!
//! Measured before the fix (bridge called with `try_call_method`, no guard),
//! PHP 8.4.28: 7 of these 8 tests failed. The probe of the compile error, the
//! timeout and the nested case was never dropped (0 drops instead of 1, 1, 2);
//! after exit() and PHP 8.4.28's unwinding memory_limit error the handler went
//! on with a "malformed reply" error and could call PHP again; an uncaught
//! exception stayed pending; the leak check lost 967,200 bytes of Rust heap
//! over 400 fatal requests (0 after).

use ext_php_rs::embed::Embed;
use ext_php_rs::ffi::{sapi_module_struct, zend_module_entry, zend_result};
use ext_php_rs::zend::{try_catch, ExecutorGlobals};
use oxidize::prelude::*;
use std::alloc::{GlobalAlloc, Layout, System};
use std::ffi::{c_int, c_void};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

/// One test at a time from start to end: `LOG` and the drop counter are process-wide, and a test reads them after the engine turn (`SERIAL`) is over.
fn turn() -> std::sync::MutexGuard<'static, ()> {
    static TURN: std::sync::Mutex<()> = std::sync::Mutex::new(());
    TURN.lock().unwrap_or_else(|e| e.into_inner())
}

oxidize_php::extension!();

/// Live Rust heap bytes of this test binary (PHP's own memory is not Rust's).
struct Counting;

// Counted per thread: the test harness runs other tests (and their output
// capture) on other threads at the same time, and their allocations must not
// show up in the leak measurement of the thread that drives the engine.
thread_local! {
    static THREAD_LIVE: std::cell::Cell<isize> = const { std::cell::Cell::new(0) };
}

fn count(delta: isize) {
    let _ = THREAD_LIVE.try_with(|c| c.set(c.get() + delta));
}

/// Bytes allocated and not yet freed by the current thread.
fn thread_live() -> isize {
    THREAD_LIVE.with(|c| c.get())
}

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count(layout.size() as isize);
        unsafe { System.alloc(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        count(-(layout.size() as isize));
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static ALLOC: Counting = Counting;

static DROPS: AtomicUsize = AtomicUsize::new(0);
static LOG: Mutex<Vec<String>> = Mutex::new(Vec::new());
/// One engine per process: the tests take turns.
static SERIAL: Mutex<()> = Mutex::new(());

struct Probe;
impl Drop for Probe {
    fn drop(&mut self) {
        DROPS.fetch_add(1, Ordering::SeqCst);
    }
}

fn log(line: String) {
    LOG.lock().unwrap().push(line);
}

/// Calls the bridge's `kind` service, then (whatever happened) tries PHP once more.
#[route("/t/call/{kind}", name = "t_call")]
fn call_php(kind: String, ctx: &Ctx) -> Result<String, HttpError> {
    let _probe = Probe;
    let _owned = vec![0u8; 4096]; // heap owned by the frame: must be freed
    let first: Result<String, ServiceError> = ctx.service("probe").and_then(|s| s.call(&kind, ()));
    log(format!("first: {first:?}"));
    if first.is_err() {
        let again: Result<String, ServiceError> =
            ctx.service("probe").and_then(|s| s.call("ok", ()));
        log(format!("again: {again:?}"));
    }
    Ok(first?)
}

/// Inner entry point of the nested case (PHP -> Rust -> PHP -> Rust -> PHP).
#[rust_fn]
#[fallible]
fn t_inner(kind: String, ctx: &Ctx) -> Result<String, ServiceError> {
    let _probe = Probe;
    let out = ctx.service("probe")?.call(&kind, ());
    log(format!("inner: {out:?}"));
    out
}

const BRIDGE: &str = r#"
if (!class_exists('TestBridge', false)) {
    final class TestBridge {
        public function has(string $id): bool { return true; }
        public function call(string $id, string $method, array $args): array {
            switch ($method) {
                case 'ok': return ['ok' => true, 'value' => 'fine'];
                case 'fatal': eval('function oxidize_twice() {} function oxidize_twice() {}'); break;
                case 'memory':
                    ini_set('memory_limit', '24M');
                    $a = [];
                    while (true) { $a[] = str_repeat('x', 1 << 20); }
                case 'timeout': set_time_limit(1); while (true) {}
                case 'exit': exit(3);
                case 'throw': throw new \RuntimeException('thrown, not caught');
                case 'nested_fatal': return ['ok' => true, 'value' => \Oxidize\Kernel::callFunction('t_inner', ['fatal'], $this)];
                case 'nested_exit': return ['ok' => true, 'value' => \Oxidize\Kernel::callFunction('t_inner', ['exit'], $this)];
            }
            return ['ok' => false, 'error' => 'unknown'];
        }
        public function state(string $op, array $args): array { return ['ok' => true, 'value' => null]; }
    }
}
"#;

/// `Embed::eval` takes an expression: the class goes through PHP's `eval`.
fn define_bridge() -> Result<ext_php_rs::types::Zval, ext_php_rs::embed::EmbedError> {
    Embed::eval(&format!("eval(<<<'OXIDIZE'\n{BRIDGE}\nOXIDIZE\n)"))
}

fn handle(kind: &str) -> String {
    format!(
        "\\Oxidize\\Kernel::handle('t_call', ['method' => 'GET', 'path' => '/t/call/{kind}', 'params' => ['kind' => '{kind}']], new TestBridge())"
    )
}

unsafe extern "C" {
    static mut php_embed_module: sapi_module_struct;
    fn php_module_startup(
        sf: *mut sapi_module_struct,
        additional_module: *mut zend_module_entry,
    ) -> zend_result;
    fn php_request_startup() -> zend_result;
    fn php_request_shutdown(dummy: *mut c_void);
}

unsafe extern "C" fn startup_with_oxidize(sapi: *mut sapi_module_struct) -> c_int {
    unsafe { php_module_startup(sapi, get_module()) }
}

/// Runs `f` in a fresh embedded engine with the Oxidize module registered.
fn engine<R: Default>(f: impl FnOnce() -> R) -> R {
    let _turn = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    // SAFETY: no engine is running (SERIAL); `sapi_startup` copies the struct.
    unsafe {
        let sapi = &raw mut php_embed_module;
        (*sapi).startup = Some(startup_with_oxidize);
    }
    DROPS.store(0, Ordering::SeqCst);
    LOG.lock().unwrap().clear();
    Embed::run(std::panic::AssertUnwindSafe(|| {
        define_bridge().expect("bridge class");
        f()
    }))
}

/// Like the embed worker after a fatal error: a new engine request.
fn restart_request() {
    let _ = try_catch(|| unsafe { php_request_shutdown(std::ptr::null_mut()) });
    let _ = try_catch(|| unsafe { php_request_startup() });
}

fn log_lines() -> Vec<String> {
    LOG.lock().unwrap().clone()
}

fn last_error() -> String {
    Embed::eval("(error_get_last() ?? [])['message'] ?? ''")
        .ok()
        .and_then(|z| z.string())
        .unwrap_or_default()
}

/// How a fatal error reached PHP.
#[derive(Debug, PartialEq)]
enum Reached {
    /// A bailout (here caught by `Embed::eval`'s zend_try).
    Bailout,
    /// PHP reported the error and unwinds the request like `exit()` (the
    /// delayed `memory_limit` handling of PHP 8.4.28+), status 255.
    Unwinding,
}

/// The fatal error reaches PHP the way PHP raised it, after the Rust frames
/// dropped their values; the request is not aborted any more once the entry
/// point has returned.
fn fatal_reached_php(kind: &str, message: &str, drops: usize) -> Reached {
    let (reached, error, drops_seen, aborted) = engine(|| {
        let r = Embed::eval(&handle(kind));
        let reached = match (&r, ExecutorGlobals::pending_exception_class().as_deref()) {
            (Err(_), _) => Some(Reached::Bailout),
            (Ok(_), Some("UnwindExit")) if ExecutorGlobals::get().exit_status == 255 => {
                Some(Reached::Unwinding)
            }
            _ => None,
        };
        let aborted = oxidize_php::fatal::aborted();
        drop(ExecutorGlobals::take_exception()); // so that error_get_last() can run
        (reached, last_error(), DROPS.load(Ordering::SeqCst), aborted)
    });
    assert!(error.contains(message), "{kind}: last error {error:?}");
    assert_eq!(drops_seen, drops, "{kind}: drops");
    assert_eq!(aborted, None, "{kind}: still aborted");
    reached.unwrap_or_else(|| panic!("{kind}: PHP neither bailed out nor unwinds"))
}

fn assert_fatal_reached_php(kind: &str, message: &str, drops: usize) {
    assert_eq!(
        fatal_reached_php(kind, message, drops),
        Reached::Bailout,
        "{kind}"
    );
}

#[test]
fn compile_error_drops_rust_frames_then_bails_out() {
    let _turn = turn();
    assert_fatal_reached_php("fatal", "Cannot redeclare", 1);
    let log = log_lines();
    assert!(log[0].starts_with("first: Err(Fatal("), "{log:?}");
    // The handler ignored the error and tried again: refused without entering PHP.
    assert!(log[1].starts_with("again: Err(Fatal("), "{log:?}");
}

#[test]
fn memory_limit_drops_rust_frames_then_reaches_php() {
    let _turn = turn();
    // A bailout up to PHP 8.4.27, an unwinding fatal error since 8.4.28.
    let reached = fatal_reached_php("memory", "Allowed memory size", 1);
    let log = log_lines();
    assert!(
        log[0].starts_with("first: Err(Fatal("),
        "{reached:?}: {log:?}"
    );
    assert!(
        log[1].starts_with("again: Err(Fatal("),
        "{reached:?}: {log:?}"
    );
}

#[test]
fn max_execution_time_drops_rust_frames_then_bails_out() {
    let _turn = turn();
    assert_fatal_reached_php("timeout", "Maximum execution time", 1);
}

#[test]
fn nested_fatal_unwinds_both_rust_levels() {
    let _turn = turn();
    assert_fatal_reached_php("nested_fatal", "Cannot redeclare", 2);
    let log = log_lines();
    assert!(log[0].starts_with("inner: Err(Fatal("), "{log:?}");
    assert!(log[1].starts_with("first: Err(Fatal("), "{log:?}");
}

/// `exit()` stays the pending unwind-exit exception, with its status, and
/// the handler's result is discarded.
fn assert_exit_reached_php(kind: &str, drops: usize) {
    let (status, pending, drops_seen, aborted, ret) = engine(|| {
        let r = Embed::eval(&handle(kind)).expect("exit is no bailout");
        let pending = ExecutorGlobals::pending_exception_class();
        let status = ExecutorGlobals::get().exit_status;
        (
            status,
            pending,
            DROPS.load(Ordering::SeqCst),
            oxidize_php::fatal::aborted(),
            r.is_null(),
        )
    });
    assert_eq!(status, 3, "{kind}: exit status");
    assert_eq!(
        pending.as_deref(),
        Some("UnwindExit"),
        "{kind}: exit still unwinding"
    );
    assert_eq!(drops_seen, drops, "{kind}: drops");
    assert_eq!(aborted, None, "{kind}: still aborted");
    assert!(ret, "{kind}: the handler's response must not reach PHP");
}

#[test]
fn exit_drops_rust_frames_and_keeps_unwinding() {
    let _turn = turn();
    assert_exit_reached_php("exit", 1);
    let log = log_lines();
    assert!(
        log[0].starts_with("first: Err(Fatal(\"the PHP request is exiting"),
        "{log:?}"
    );
    assert!(log[1].starts_with("again: Err(Fatal("), "{log:?}");
}

#[test]
fn nested_exit_unwinds_both_rust_levels() {
    let _turn = turn();
    assert_exit_reached_php("nested_exit", 2);
}

#[test]
fn healthy_calls_and_uncaught_exceptions_are_unchanged() {
    let _turn = turn();
    let (ok, thrown, pending_after) = engine(|| {
        let ok = Embed::eval(&handle("ok")).expect("ok");
        let ok = ok
            .array()
            .and_then(|a| a.get("body"))
            .and_then(|b| b.string());
        let thrown = Embed::eval(&handle("throw")).expect("throw");
        let status = thrown
            .array()
            .and_then(|a| a.get("status"))
            .and_then(|s| s.long());
        (ok, status, ExecutorGlobals::has_exception())
    });
    assert_eq!(ok.as_deref(), Some("fine"));
    assert_eq!(
        thrown,
        Some(500),
        "an uncaught exception is a failed call, the handler answers"
    );
    assert!(
        !pending_after,
        "the exception was cleared, not left pending"
    );
    let log = log_lines();
    assert!(
        log.iter().any(|l| l.contains("uncaught RuntimeException")),
        "{log:?}"
    );
}

/// The worker keeps serving: fatal requests one after another in one engine
/// (each followed by a request restart, as the embed worker does), then a
/// healthy request. The Rust heap of this process does not grow with them.
#[test]
fn many_fatal_requests_leak_nothing_and_the_engine_keeps_serving() {
    let _turn = turn();
    let (growth, drops, body) = engine(|| {
        let one = |kind: &str| {
            LOG.lock().unwrap().clear();
            let _ = define_bridge();
            let _ = Embed::eval(&handle(kind));
            restart_request();
        };
        for kind in ["fatal", "memory", "exit", "nested_fatal"]
            .iter()
            .cycle()
            .take(40)
        {
            one(kind); // warm-up: lazy statics, thread locals, inventory
        }
        let before = thread_live();
        for kind in ["fatal", "memory", "exit", "nested_fatal"]
            .iter()
            .cycle()
            .take(400)
        {
            one(kind);
        }
        let growth = thread_live() - before;
        let _ = define_bridge();
        let body = Embed::eval(&handle("ok")).ok().and_then(|z| {
            z.array()
                .and_then(|a| a.get("body"))
                .and_then(|b| b.string())
        });
        (growth, DROPS.load(Ordering::SeqCst), body)
    });
    assert_eq!(
        drops,
        440 + 110 + 1,
        "one drop per handler, two per nested request"
    );
    assert!(
        growth <= 0,
        "Rust heap grew by {growth} bytes over 400 fatal requests"
    );
    assert_eq!(body.as_deref(), Some("fine"));
}

/// Cost of the guard per call (`cargo test --release -p oxidize-php --test
/// fatal guard_overhead -- --ignored --nocapture`): a trivial PHP method
/// called with `try_call_method` (no guard) and with `fatal::call_method`,
/// an empty `zend_try` (`fatal::guarded`) and an empty `fatal::entry`.
#[test]
#[ignore]
fn guard_overhead() {
    use std::time::Instant;
    engine(|| {
        let obj = Embed::eval("new class { public function f(string $a): string { return $a; } }")
            .expect("object");
        let n = 200_000u32;
        let time = |label: &str, f: &dyn Fn()| {
            for _ in 0..n / 10 {
                f();
            }
            let t = Instant::now();
            for _ in 0..n {
                f();
            }
            let ns = t.elapsed().as_nanos() as f64 / f64::from(n);
            eprintln!("{label:<36} {ns:>7.1} ns/call");
            ns
        };
        let plain = time("try_call_method (no guard)", &|| {
            drop(obj.try_call_method("f", vec![&"x"]).unwrap())
        });
        let guarded = time("fatal::call_method", &|| {
            drop(oxidize_php::fatal::call_method(&obj, "f", vec![&"x"]).unwrap())
        });
        let empty = time("fatal::guarded(|| ()) (zend_try)", &|| {
            oxidize_php::fatal::guarded(|| ()).unwrap()
        });
        let entry = time("fatal::entry(|| Ok(null))", &|| {
            drop(oxidize_php::fatal::entry(|| {
                Ok(ext_php_rs::types::Zval::null())
            }))
        });
        eprintln!("guarded call vs unguarded: {:+.1} ns; empty zend_try {empty:.1} ns; empty entry {entry:.1} ns", guarded - plain);
    });
}
