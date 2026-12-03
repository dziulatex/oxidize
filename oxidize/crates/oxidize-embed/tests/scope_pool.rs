//! Request scopes, the PHP thread pool and control operations, against the
//! demo app (its `App\Scope\*` services). Needs a ZTS libphp for the pool
//! (`oxidize-embed-zts` image); with NTS the pool has one thread and the
//! concurrency checks are skipped.

use oxidize::ServiceBackend;
use oxidize_embed::{EmbedConfig, EmbedError, HttpRequest, PhpControl, PhpScope, PhpWorker, ScopeOpen, ScopeRequest};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

const THREADS: usize = 4;
const PROBE: &str = "App\\Scope\\ScopeProbe";
const PLAIN: &str = "App\\Scope\\PlainCounter";
const TX: &str = "App\\Scope\\ScopeTransaction";

fn worker() -> &'static PhpWorker {
    static WORKER: OnceLock<PhpWorker> = OnceLock::new();
    WORKER.get_or_init(|| {
        let project = concat!(env!("CARGO_MANIFEST_DIR"), "/../../examples/demo-app");
        let cache = std::env::temp_dir().join(format!("oxidize-scope-test-{}", std::process::id()));
        let mut config = EmbedConfig::new(project, "prod", false);
        config.env_vars.push(("APP_CACHE_DIR".into(), cache.display().to_string()));
        config.env_vars.push(("APP_LOG_DIR".into(), cache.display().to_string()));
        config.threads = THREADS;
        // OPcache refuses to run under the SAPI name "embed".
        config.sapi_name = Some("fpm-fcgi".into());
        PhpWorker::start(config).expect("the demo app boots in every PHP thread")
    })
}

fn pool_size() -> usize {
    worker().threads()
}

fn basic(user: &str) -> (String, String) {
    use std::io::Write;
    let mut raw = Vec::new();
    write!(raw, "{user}:{user}").unwrap();
    ("Authorization".into(), format!("Basic {}", base64(&raw)))
}

fn base64(bytes: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(T[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

fn open(path: &str, headers: Vec<(String, String)>, is_granted: &[&str]) -> ScopeOpen {
    let mut all = vec![("Host".to_string(), "localhost".to_string())];
    all.extend(headers);
    worker()
        .open_scope(ScopeRequest {
            http: HttpRequest::new("GET", path, all, vec![]),
            route: Some("scope_test".into()),
            is_granted: is_granted.iter().map(|s| s.to_string()).collect(),
        })
        .expect("scope opened or answered")
}

fn granted(path: &str, headers: Vec<(String, String)>, is_granted: &[&str]) -> PhpScope {
    match open(path, headers, is_granted) {
        ScopeOpen::Granted(scope) => scope,
        ScopeOpen::Denied(reply) => panic!("scope denied: {} {}", reply.status, String::from_utf8_lossy(&reply.body)),
    }
}

fn call(scope: &PhpScope, id: &str, method: &str, args: Vec<Value>) -> Value {
    scope.call(id, method, args).unwrap_or_else(|e| panic!("{id}::{method}: {e}"))
}

#[test]
fn five_calls_share_one_php_request_and_the_next_scope_starts_clean() {
    let scope = granted("/scope/one", vec![], &[]);
    let counts: Vec<Value> = (0..5).map(|_| call(&scope, PROBE, "increment", vec![])).collect();
    assert_eq!(counts, [json!(1), json!(2), json!(3), json!(4), json!(5)]);
    let first = call(&scope, PROBE, "context", vec![]);
    let again = call(&scope, PROBE, "context", vec![]);
    assert_eq!(first, again, "same request object and container for every call");
    assert_eq!(first["path"], "/scope/one");
    scope.finish().unwrap();
    for _ in 0..pool_size() * 2 {
        let next = granted("/scope/two", vec![], &[]);
        assert_eq!(call(&next, PROBE, "increment", vec![]), json!(1), "services reset after each scope");
        assert_eq!(call(&next, PROBE, "context", vec![])["path"], "/scope/two");
    }
}

#[test]
fn a_transaction_spans_calls_and_a_rollback_persists_nothing() {
    let marker = format!("rollback-{}", std::process::id());
    let scope = granted("/scope/tx", vec![], &[]);
    assert_eq!(call(&scope, TX, "begin", vec![]), json!(true));
    call(&scope, TX, "insert", vec![json!(marker)]);
    assert_eq!(call(&scope, TX, "inTransaction", vec![]), json!(true), "still open in the next call");
    assert_eq!(call(&scope, TX, "count", vec![json!(marker)]), json!(1), "visible inside the transaction");
    call(&scope, TX, "rollback", vec![]);
    scope.finish().unwrap();
    let check = granted("/scope/tx", vec![], &[]);
    assert_eq!(call(&check, TX, "count", vec![json!(marker)]), json!(0));
    // A transaction left open when the Rust request ends is rolled back too.
    call(&check, TX, "begin", vec![]);
    call(&check, TX, "insert", vec![json!(marker)]);
    check.finish().unwrap();
    let last = granted("/scope/tx", vec![], &[]);
    assert_eq!(call(&last, TX, "count", vec![json!(marker)]), json!(0));
    assert_eq!(call(&last, TX, "inTransaction", vec![]), json!(false));
}

#[test]
fn authorization_runs_once_per_scope() {
    let scope = granted("/scope/auth", vec![basic("user")], &["ROLE_USER"]);
    assert_eq!(scope.user().unwrap()["identifier"], "user");
    let before = call(&scope, PROBE, "context", vec![])["main_requests"].clone();
    for _ in 0..5 {
        assert_eq!(ServiceBackend::state(&scope, "is_granted", vec![json!("ROLE_USER")]).unwrap(), Some(json!(true)));
        assert_eq!(ServiceBackend::state(&scope, "user", vec![]).unwrap().unwrap()["identifier"], "user");
    }
    let after = call(&scope, PROBE, "context", vec![])["main_requests"].clone();
    assert_eq!(before, after, "no new main request (firewall run) inside the scope");
    scope.finish().unwrap();
    match open("/scope/auth", vec![basic("user")], &["ROLE_ADMIN"]) {
        ScopeOpen::Denied(reply) => assert_eq!(reply.status, 403),
        ScopeOpen::Granted(_) => panic!("user is not an admin"),
    }
    match open("/scope/auth", vec![], &["ROLE_USER"]) {
        ScopeOpen::Denied(reply) => {
            assert_eq!(reply.status, 401);
            assert!(reply.header("www-authenticate").is_some(), "{:?}", reply.headers);
        }
        ScopeOpen::Granted(_) => panic!("anonymous must not pass"),
    }
}

#[test]
fn scopes_run_in_parallel_up_to_the_pool_size_and_the_next_one_waits() {
    let n = pool_size();
    if n < 2 {
        eprintln!("skipped: the pool has {n} thread (NTS libphp)");
        return;
    }
    let hold = Duration::from_millis(600);
    let start = Instant::now();
    let opened: Vec<Duration> = std::thread::scope(|s| {
        let handles: Vec<_> = (0..n)
            .map(|_| {
                s.spawn(move || {
                    let scope = granted("/scope/slow", vec![], &[]);
                    let at = start.elapsed();
                    std::thread::sleep(hold);
                    call(&scope, PROBE, "increment", vec![]);
                    scope.finish().unwrap();
                    at
                })
            })
            .collect();
        handles.into_iter().map(|h| h.join().unwrap()).collect()
    });
    let slowest = opened.iter().max().unwrap();
    assert!(*slowest < hold / 2, "{n} scopes did not open in parallel: {opened:?}");

    // N holders, then one more: it waits for a free thread and then succeeds.
    let start = Instant::now();
    std::thread::scope(|s| {
        for _ in 0..n {
            s.spawn(move || {
                let scope = granted("/scope/slow", vec![], &[]);
                std::thread::sleep(hold);
                scope.finish().unwrap();
            });
        }
        std::thread::sleep(Duration::from_millis(150));
        let extra = s.spawn(move || {
            let scope = granted("/scope/extra", vec![], &[]);
            let at = start.elapsed();
            assert_eq!(call(&scope, PROBE, "increment", vec![]), json!(1));
            scope.finish().unwrap();
            at
        });
        let at = extra.join().unwrap();
        assert!(at >= hold - Duration::from_millis(50), "the extra scope did not wait: {at:?}");
    });
}

#[test]
fn a_fatal_error_ends_its_scope_only() {
    let scope = granted("/scope/fatal", vec![], &[]);
    call(&scope, PROBE, "increment", vec![]);
    match scope.call_service(PROBE, "fatal", vec![]) {
        Err(EmbedError::Fatal(message)) => assert!(message.contains("deliberate fatal"), "{message}"),
        other => panic!("expected a fatal error, got {other:?}"),
    }
    assert!(matches!(scope.call_service(PROBE, "increment", vec![]), Err(EmbedError::ScopeEnded)));
    assert!(matches!(scope.finish(), Err(EmbedError::ScopeEnded)));
    for _ in 0..pool_size() * 2 {
        let next = granted("/scope/after-fatal", vec![], &[]);
        assert_eq!(call(&next, PROBE, "increment", vec![]), json!(1));
    }
}

#[test]
fn nothing_leaks_from_one_scope_to_the_next() {
    // An admin writes the session; anonymous scopes afterwards, on every thread, see nothing.
    for _ in 0..pool_size() {
        let admin = granted("/scope/admin", vec![basic("admin")], &["ROLE_ADMIN"]);
        ServiceBackend::state(&admin, "session.set", vec![json!("secret"), json!("admin-only")]).unwrap();
        call(&admin, PROBE, "increment", vec![]);
        call(&admin, PLAIN, "increment", vec![]);
        let reply = admin.finish().unwrap();
        assert!(reply.headers_named("set-cookie").any(|c| c.starts_with("PHPSESSID=")), "{:?}", reply.headers);
    }
    for _ in 0..pool_size() * 3 {
        let anon = granted("/scope/anon", vec![], &[]);
        let globals = call(&anon, PROBE, "globals", vec![]);
        assert_eq!(globals, json!([1, "", [], []]), "no session or cookie globals inside a fresh scope");
        assert_eq!(ServiceBackend::state(&anon, "user", vec![]).unwrap(), Some(Value::Null));
        // Reading the session starts a new, empty one: never the admin's.
        assert_eq!(ServiceBackend::state(&anon, "session.get", vec![json!("secret")]).unwrap(), Some(Value::Null));
        assert_eq!(call(&anon, PROBE, "increment", vec![]), json!(1));
        let reply = anon.finish().unwrap();
        assert_eq!(reply.headers_named("set-cookie").count(), 0, "{:?}", reply.headers);
    }
}

#[test]
fn multipart_uploads_reach_symfony() {
    let boundary = "oxidizeBoundary42";
    let mut body = Vec::new();
    for (name, value) in [("title", "hello"), ("tags[]", "a"), ("tags[]", "b")] {
        body.extend(format!("--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n").as_bytes());
    }
    let file: Vec<u8> = (0..=255u8).cycle().take(3000).collect();
    body.extend(format!("--{boundary}\r\nContent-Disposition: form-data; name=\"doc\"; filename=\"bin.dat\"\r\nContent-Type: application/x-test\r\n\r\n").as_bytes());
    body.extend(&file);
    body.extend(format!("\r\n--{boundary}\r\nContent-Disposition: form-data; name=\"more[]\"; filename=\"a.txt\"\r\n\r\nAAA\r\n--{boundary}--\r\n").as_bytes());
    let headers = vec![("Content-Type".into(), format!("multipart/form-data; boundary={boundary}")), ("Host".into(), "localhost".into())];
    let reply = worker().handle_http_blocking(HttpRequest::new("POST", "/php/upload", headers, body)).unwrap();
    assert_eq!(reply.status, 200, "{}", String::from_utf8_lossy(&reply.body));
    let v: Value = serde_json::from_slice(&reply.body).unwrap();
    assert_eq!(v["fields"], json!({ "title": "hello", "tags": ["a", "b"] }));
    let doc = &v["files"][0];
    assert_eq!((doc["name"].as_str(), doc["type"].as_str(), doc["size"].as_u64()), (Some("bin.dat"), Some("application/x-test"), Some(3000)));
    assert_eq!(doc["valid"], true);
    assert_eq!(doc["sha1"].as_str().unwrap().len(), 40);
    assert_eq!(v["files"][1]["name"], "a.txt");
    assert_eq!(v["keys"], json!(["doc", "more"]));
}

fn on_each(code: &str) -> Vec<Value> {
    worker().eval_on_each_thread(code).into_iter().map(|r| r.expect("eval on a PHP thread")).collect()
}

fn bump() -> Vec<Value> {
    on_each(
        "return [\
           $this->bridge->call('App\\\\Scope\\\\ScopeProbe', 'increment', [])['value'],\
           $this->bridge->call('App\\\\Scope\\\\PlainCounter', 'increment', [])['value'],\
           $this->bridge->call('App\\\\Scope\\\\ScopeProbe', 'incrementStatic', [])['value']];",
    )
}

#[test]
fn each_control_level_clears_what_it_promises() {
    let n = pool_size();
    // Start from a clean engine on every thread.
    worker().control(PhpControl::RestartEngine).unwrap();
    bump();
    assert_eq!(bump(), vec![json!([2, 2, 2]); n], "resettable, plain, static");
    assert_eq!(worker().control(PhpControl::ResetServices).unwrap().len(), n);
    assert_eq!(bump(), vec![json!([1, 3, 3]); n], "reset_services clears only resettable services");
    let containers_before = on_each("return spl_object_id($this->kernel->getContainer());");
    worker().control(PhpControl::RebootKernel).unwrap();
    assert_eq!(bump(), vec![json!([1, 1, 4]); n], "reboot_kernel: new services, statics survive");
    assert_ne!(on_each("return spl_object_id($this->kernel->getContainer());"), containers_before);
    worker().control(PhpControl::RestartEngine).unwrap();
    assert_eq!(bump(), vec![json!([1, 1, 1]); n], "restart_engine clears statics too");

    // OPcache: one manual restart, visible from every thread.
    let restarts = "return opcache_get_status(false)['opcache_statistics']['manual_restarts'] ?? null;";
    let before = on_each(restarts);
    assert!(before[0].is_number(), "OPcache must be enabled: {before:?}");
    worker().control(PhpControl::OpcacheReset).unwrap();
    let after = on_each(restarts);
    assert_eq!(after[0].as_u64().unwrap(), before[0].as_u64().unwrap() + 1, "{before:?} -> {after:?}");

    // clear_cache: a config change becomes a new container class on every thread.
    let config = concat!(env!("CARGO_MANIFEST_DIR"), "/../../examples/demo-app/config/packages/zz_oxidize_embed_test.yaml");
    let marker = format!("m{}", std::process::id());
    let class = "return get_class($this->kernel->getContainer());";
    let old_class = on_each(class);
    std::fs::write(config, format!("# Written and removed by oxidize-embed's tests.\nparameters:\n    oxidize_embed_test.marker: {marker}\n")).unwrap();
    let cleared = worker().control(PhpControl::ClearCache);
    let new_class = on_each(class);
    let params = on_each("return $this->bridge->call('App\\\\Scope\\\\ScopeProbe', 'parameter', ['oxidize_embed_test.marker'])['value'];");
    std::fs::remove_file(config).unwrap();
    worker().control(PhpControl::ClearCache).unwrap();
    cleared.unwrap();
    assert_eq!(params, vec![json!(marker); n]);
    assert!(new_class.iter().all(|c| c == &new_class[0]) && new_class[0] != old_class[0], "{old_class:?} -> {new_class:?}");
}

#[test]
fn rolling_controls_under_load_fail_no_request() {
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (ok, failed) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
    let errors = Arc::new(std::sync::Mutex::new(Vec::new()));
    std::thread::scope(|s| {
        for i in 0..6 {
            let (stop, ok, failed, errors) = (stop.clone(), ok.clone(), failed.clone(), errors.clone());
            s.spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    let result: Result<(), String> = if i % 2 == 0 {
                        worker()
                            .handle_http_blocking(HttpRequest::new("GET", "/php/hello/Load", vec![], vec![]))
                            .map_err(|e| e.to_string())
                            .and_then(|r| if r.status == 200 { Ok(()) } else { Err(format!("HTTP {}", r.status)) })
                    } else {
                        match worker().open_scope(ScopeRequest { http: HttpRequest::new("GET", "/scope/load", vec![], vec![]), ..Default::default() }) {
                            Ok(ScopeOpen::Granted(scope)) => {
                                let a = scope.call(PROBE, "increment", vec![]).map_err(|e| e.to_string());
                                let b = scope.call(PROBE, "increment", vec![]).map_err(|e| e.to_string());
                                match (a, b, scope.finish()) {
                                    (Ok(a), Ok(b), Ok(_)) if a == json!(1) && b == json!(2) => Ok(()),
                                    other => Err(format!("{other:?}")),
                                }
                            }
                            Ok(ScopeOpen::Denied(r)) => Err(format!("denied {}", r.status)),
                            Err(e) => Err(e.to_string()),
                        }
                    };
                    match result {
                        Ok(()) => ok.fetch_add(1, Ordering::Relaxed),
                        Err(e) => {
                            errors.lock().unwrap().push(e);
                            failed.fetch_add(1, Ordering::Relaxed)
                        }
                    };
                }
            });
        }
        std::thread::sleep(Duration::from_millis(300));
        for op in [PhpControl::ResetServices, PhpControl::RebootKernel, PhpControl::ClearCache, PhpControl::OpcacheReset, PhpControl::RestartEngine] {
            worker().control(op).unwrap_or_else(|e| panic!("{op}: {e}"));
        }
        std::thread::sleep(Duration::from_millis(300));
        stop.store(true, Ordering::Relaxed);
    });
    let (ok, failed) = (ok.load(Ordering::Relaxed), failed.load(Ordering::Relaxed));
    eprintln!("under load: {ok} requests/scopes ok, {failed} failed");
    assert!(ok > 50, "too little load: {ok}");
    assert_eq!(failed, 0, "{:?}", errors.lock().unwrap().iter().take(5).collect::<Vec<_>>());
}
