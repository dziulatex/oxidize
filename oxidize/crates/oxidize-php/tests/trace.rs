//! Boundary trace for the profiler (`oxidize_php::trace`), through the real
//! `Oxidize\Kernel` methods in an embedded engine: PHP calls a Rust route,
//! the route calls a PHP bridge, the bridge calls back into a `#[rust_fn]`.

use ext_php_rs::embed::Embed;
use ext_php_rs::ffi::{sapi_module_struct, zend_module_entry, zend_result};
use oxidize::prelude::*;
use serde_json::Value;
use std::ffi::c_int;
use std::sync::Mutex;

oxidize_php::extension!();

/// One engine per process: the tests take turns.
static SERIAL: Mutex<()> = Mutex::new(());

#[route("/t/nest", name = "t_nest")]
fn nest(ctx: &Ctx) -> Result<String, HttpError> {
    let user = ctx.current_user()?;
    let inner: String = ctx.service("probe")?.call("nested", ())?;
    Ok(format!("{inner}:{}", user.is_some()))
}

#[route("/t/panic", name = "t_panic")]
fn boom() -> String {
    panic!("boom")
}

#[route("/t/throw", name = "t_throw")]
fn throw(ctx: &Ctx) -> Result<String, HttpError> {
    let r: Result<String, ServiceError> = ctx.service("probe").and_then(|s| s.call("throw", ()));
    Ok(format!("{}", r.is_err()))
}

#[route("/t/fatal", name = "t_fatal")]
fn fatal(ctx: &Ctx) -> Result<String, HttpError> {
    let r: Result<String, ServiceError> = ctx.service("probe").and_then(|s| s.call("fatal", ()));
    Ok(format!("{}", r.is_err()))
}

#[rust_fn]
#[fallible]
fn t_inner(ctx: &Ctx) -> Result<String, ServiceError> {
    ctx.service("probe")?.call("ok", ())
}

const BRIDGE: &str = r#"
if (!class_exists('TraceBridge', false)) {
    final class TraceBridge {
        public function has(string $id): bool { return 'probe' === $id; }
        public function call(string $id, string $method, array $args): array {
            switch ($method) {
                case 'ok': return ['ok' => true, 'value' => 'fine'];
                case 'nested': return ['ok' => true, 'value' => \Oxidize\Kernel::callFunction('t_inner', [], $this)];
                case 'throw': return ['ok' => false, 'error' => 'it threw'];
                case 'fatal': eval('function oxidize_trace_twice() {} function oxidize_trace_twice() {}'); break;
            }
            return ['ok' => false, 'error' => 'unknown'];
        }
        public function state(string $op, array $args): array {
            return ['ok' => true, 'value' => 'user' === $op ? ['identifier' => 'ann', 'roles' => ['ROLE_USER']] : null];
        }
    }
}
"#;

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

/// Runs `f` in a fresh embedded engine with the Oxidize module registered.
fn engine<R: Default>(f: impl FnOnce() -> R) -> R {
    let _turn = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    // SAFETY: no engine is running (SERIAL); `sapi_startup` copies the struct.
    unsafe {
        let sapi = &raw mut php_embed_module;
        (*sapi).startup = Some(startup_with_oxidize);
    }
    Embed::run(std::panic::AssertUnwindSafe(|| {
        Embed::eval(&format!("eval(<<<'OXIDIZE'\n{BRIDGE}\nOXIDIZE\n)")).expect("bridge class");
        let r = f();
        oxidize_php::trace::stop();
        r
    }))
}

fn eval(code: &str) -> ext_php_rs::types::Zval {
    Embed::eval(code).unwrap_or_else(|e| panic!("PHP eval failed: {e:?}\n{code}"))
}

fn handle(route: &str) -> String {
    format!("\\Oxidize\\Kernel::handle('{route}', ['method' => 'GET', 'path' => '/t'], new TraceBridge())")
}

/// `Kernel::traceDrain()` as JSON.
fn drain() -> Value {
    let z = eval("\\Oxidize\\Kernel::traceDrain()");
    oxidize_php::zval_json::zval_to_json(&z).expect("trace array")
}

/// (kind, name, parent, depth, status) of every event but `php.has`.
fn shape(trace: &Value) -> Vec<(String, String, Value, i64, String)> {
    trace["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["kind"] != "php.has")
        .map(|e| {
            (
                e["kind"].as_str().unwrap().to_string(),
                e["name"].as_str().unwrap().to_string(),
                e["parent"].clone(),
                e["depth"].as_i64().unwrap(),
                e["status"].as_str().unwrap().to_string(),
            )
        })
        .collect()
}

fn s(v: &str) -> String {
    v.to_string()
}

#[test]
fn nothing_is_recorded_unless_started() {
    let trace = engine(|| {
        let body = eval(&format!("{}['body']", handle("t_nest")));
        assert_eq!(body.string().as_deref(), Some("fine:true"));
        drain()
    });
    assert_eq!(trace["events"], Value::Array(vec![]));
    assert_eq!(trace["dropped"], 0);
}

#[test]
fn nested_calls_are_recorded_in_order_with_parents() {
    let trace = engine(|| {
        eval("\\Oxidize\\Kernel::traceStart()");
        eval(&handle("t_nest"));
        drain()
    });
    assert_eq!(
        shape(&trace),
        [
            (s("route"), s("t_nest"), Value::Null, 0, s("ok")),
            (s("php.state"), s("user"), Value::from(0), 1, s("ok")),
            (
                s("php.service"),
                s("probe::nested"),
                Value::from(0),
                1,
                s("ok")
            ),
            (s("function"), s("t_inner"), Value::from(4), 2, s("ok")),
            (s("php.service"), s("probe::ok"), Value::from(5), 3, s("ok")),
        ],
        "{trace:#}"
    );
    let events = trace["events"].as_array().unwrap();
    // ctx.service() and ChainBackend::call each ask the bridge first (ids 1, 2 and 6, 7).
    assert_eq!(events.iter().filter(|e| e["kind"] == "php.has").count(), 4);
    let route = &events[0];
    assert_eq!(route["http_status"], 200);
    // ['method' => 'GET', 'path' => '/t']: 6 + 3 + 4 + 2 bytes.
    assert_eq!(route["arg_bytes"], 15);
    assert!(route["result_bytes"].as_u64().unwrap() > 0);
    assert_eq!(route["args"], Value::Null, "no contents by default");
    // Children start after and end before their parent.
    let start = |e: &Value| e["start_us"].as_f64().unwrap();
    let dur = |e: &Value| e["duration_us"].as_f64().unwrap();
    for e in events.iter().skip(1) {
        let parent = &events[e["parent"].as_u64().unwrap() as usize];
        assert!(start(e) >= start(parent), "{e}");
        assert!(
            start(e) + dur(e) <= start(parent) + dur(parent) + 1.0,
            "{e}"
        );
    }
}

#[test]
fn panics_and_errors_are_marked_with_their_messages() {
    let trace = engine(|| {
        eval("\\Oxidize\\Kernel::traceStart()");
        for route in ["t_panic", "t_throw", "t_missing"] {
            eval(&format!(
                "(function () {{ try {{ {}; }} catch (\\Throwable $e) {{}} }})()",
                handle(route)
            ));
        }
        drain()
    });
    let events = trace["events"].as_array().unwrap();
    let by_name = |kind: &str, name: &str| {
        events
            .iter()
            .find(|e| e["kind"] == kind && e["name"] == name)
            .unwrap_or_else(|| panic!("no {kind} {name}: {trace:#}"))
    };
    let panic = by_name("route", "t_panic");
    assert_eq!(panic["status"], "panic");
    assert!(
        panic["error"].as_str().unwrap().contains("panicked: boom"),
        "{panic}"
    );
    let thrown = by_name("php.service", "probe::throw");
    assert_eq!(thrown["status"], "error");
    assert!(thrown["error"].as_str().unwrap().contains("it threw"));
    // The route handled the failed call itself.
    assert_eq!(by_name("route", "t_throw")["status"], "ok");
    let missing = by_name("route", "t_missing");
    assert_eq!(missing["status"], "error");
    assert!(missing["error"].as_str().unwrap().contains("t_missing"));
}

#[test]
fn drain_clears_and_stop_ends_recording() {
    let (first, second, after_stop) = engine(|| {
        eval("\\Oxidize\\Kernel::traceStart()");
        eval(&handle("t_throw"));
        let first = drain();
        let second = drain();
        eval("\\Oxidize\\Kernel::traceStop()");
        eval(&handle("t_throw"));
        (first, second, drain())
    });
    assert!(!first["events"].as_array().unwrap().is_empty());
    assert_eq!(second["events"], Value::Array(vec![]));
    assert_eq!(after_stop["events"], Value::Array(vec![]));
}

#[test]
fn a_new_start_discards_the_previous_trace() {
    let trace = engine(|| {
        eval("\\Oxidize\\Kernel::traceStart()");
        eval(&handle("t_throw"));
        eval("\\Oxidize\\Kernel::traceStart()");
        eval(&handle("t_nest"));
        drain()
    });
    assert_eq!(shape(&trace)[0].1, "t_nest");
}

#[test]
fn contents_are_kept_only_when_asked_and_cut() {
    let trace = engine(|| {
        eval("\\Oxidize\\Kernel::traceStart(true, 12)");
        eval(&handle("t_nest"));
        drain()
    });
    let route = &trace["events"][0];
    assert_eq!(route["args"], "{\"method\":\"G…");
    let ok = trace["events"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["name"] == "probe::ok")
        .unwrap();
    assert_eq!(ok["args"], "[]");
    assert_eq!(ok["result"], "\"fine\"");
}

// Security review 2 INFO: the payload size estimate walked every path of a
// value, so an array nesting one shared array in itself level after level
// (copy-on-write: no copy is made), or holding itself twice by reference,
// cost 2^depth steps (a hang in the profiler). Now it visits at most
// MAX_BYTES_VISITS values.
#[test]
fn the_size_estimate_of_shared_or_cyclic_arrays_is_bounded() {
    // Each value costs at most a key (8) and 8 bytes: bounded by the budget.
    let bound = oxidize_php::trace::MAX_BYTES_VISITS * 16;
    let cyclic = engine(|| {
        let shared = eval("(function () { $x = ['leaf']; for ($i = 0; $i < 26; $i++) { $x = [$x, $x]; } return $x; })()");
        let shared = oxidize_php::trace::zval_bytes(&shared);
        assert!(shared > 0 && shared <= bound, "{shared}");
        let cyclic = eval("(function () { $a = []; $a[0] = &$a; $a[1] = &$a; return $a; })()");
        oxidize_php::trace::zval_bytes(&cyclic)
    });
    assert!(cyclic <= bound, "{cyclic}");
}

#[test]
fn shared_store_calls_from_php_are_recorded() {
    let trace = engine(|| {
        eval("\\Oxidize\\Kernel::traceStart()");
        // Whether the store opens here or not, the call is recorded.
        eval("(function () { try { \\Oxidize\\Shared::get('trace-key'); } catch (\\Throwable $e) {} })()");
        drain()
    });
    let e = &trace["events"][0];
    assert_eq!(e["kind"], "shared");
    assert_eq!(e["name"], "get trace-key");
}

#[test]
fn a_php_fatal_error_in_a_callback_marks_the_call_and_the_route() {
    let (reached, trace) = engine(|| {
        eval("\\Oxidize\\Kernel::traceStart()");
        // The fatal error bails out of the entry point up to Embed::eval.
        let reached = Embed::eval(&handle("t_fatal")).is_err();
        (reached, drain())
    });
    assert!(reached, "the fatal error reached PHP");
    assert_eq!(
        shape(&trace),
        [
            (s("route"), s("t_fatal"), Value::Null, 0, s("fatal")),
            (
                s("php.service"),
                s("probe::fatal"),
                Value::from(0),
                1,
                s("fatal")
            ),
        ],
        "{trace:#}"
    );
}
