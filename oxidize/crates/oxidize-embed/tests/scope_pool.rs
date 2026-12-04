//! Request scopes, the PHP thread pool and control operations, against the
//! demo app (its `App\Scope\*` services). Needs a ZTS libphp for the pool
//! (`oxidize-embed-zts` image); with NTS the pool has one thread and the
//! concurrency checks are skipped.

use oxidize::ServiceBackend;
use oxidize_embed::{
    EmbedConfig, EmbedError, HttpRequest, PhpControl, PhpScope, PhpWorker, ScopeOpen, ScopeRequest,
};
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
        config
            .env_vars
            .push(("APP_CACHE_DIR".into(), cache.display().to_string()));
        config
            .env_vars
            .push(("APP_LOG_DIR".into(), cache.display().to_string()));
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
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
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
            ..Default::default()
        })
        .expect("scope opened or answered")
}

fn granted(path: &str, headers: Vec<(String, String)>, is_granted: &[&str]) -> PhpScope {
    match open(path, headers, is_granted) {
        ScopeOpen::Granted(scope) => scope,
        ScopeOpen::Denied(reply) => panic!(
            "scope denied: {} {}",
            reply.status,
            String::from_utf8_lossy(&reply.body)
        ),
    }
}

fn call(scope: &PhpScope, id: &str, method: &str, args: Vec<Value>) -> Value {
    scope
        .call(id, method, args)
        .unwrap_or_else(|e| panic!("{id}::{method}: {e}"))
}

#[test]
fn five_calls_share_one_php_request_and_the_next_scope_starts_clean() {
    let scope = granted("/scope/one", vec![], &[]);
    let counts: Vec<Value> = (0..5)
        .map(|_| call(&scope, PROBE, "increment", vec![]))
        .collect();
    assert_eq!(counts, [json!(1), json!(2), json!(3), json!(4), json!(5)]);
    let first = call(&scope, PROBE, "context", vec![]);
    let again = call(&scope, PROBE, "context", vec![]);
    assert_eq!(
        first, again,
        "same request object and container for every call"
    );
    assert_eq!(first["path"], "/scope/one");
    scope.finish().unwrap();
    for _ in 0..pool_size() * 2 {
        let next = granted("/scope/two", vec![], &[]);
        assert_eq!(
            call(&next, PROBE, "increment", vec![]),
            json!(1),
            "services reset after each scope"
        );
        assert_eq!(call(&next, PROBE, "context", vec![])["path"], "/scope/two");
    }
}

#[test]
fn a_transaction_spans_calls_and_a_rollback_persists_nothing() {
    let marker = format!("rollback-{}", std::process::id());
    let scope = granted("/scope/tx", vec![], &[]);
    assert_eq!(call(&scope, TX, "begin", vec![]), json!(true));
    call(&scope, TX, "insert", vec![json!(marker)]);
    assert_eq!(
        call(&scope, TX, "inTransaction", vec![]),
        json!(true),
        "still open in the next call"
    );
    assert_eq!(
        call(&scope, TX, "count", vec![json!(marker)]),
        json!(1),
        "visible inside the transaction"
    );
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
        assert_eq!(
            ServiceBackend::state(&scope, "is_granted", vec![json!("ROLE_USER")]).unwrap(),
            Some(json!(true))
        );
        assert_eq!(
            ServiceBackend::state(&scope, "user", vec![])
                .unwrap()
                .unwrap()["identifier"],
            "user"
        );
    }
    let after = call(&scope, PROBE, "context", vec![])["main_requests"].clone();
    assert_eq!(
        before, after,
        "no new main request (firewall run) inside the scope"
    );
    scope.finish().unwrap();
    match open("/scope/auth", vec![basic("user")], &["ROLE_ADMIN"]) {
        ScopeOpen::Denied(reply) => assert_eq!(reply.status, 403),
        ScopeOpen::Granted(_) => panic!("user is not an admin"),
    }
    match open("/scope/auth", vec![], &["ROLE_USER"]) {
        ScopeOpen::Denied(reply) => {
            assert_eq!(reply.status, 401);
            assert!(
                reply.header("www-authenticate").is_some(),
                "{:?}",
                reply.headers
            );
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
    assert!(
        *slowest < hold / 2,
        "{n} scopes did not open in parallel: {opened:?}"
    );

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
        assert!(
            at >= hold - Duration::from_millis(50),
            "the extra scope did not wait: {at:?}"
        );
    });
}

/// `open_scope_within` (used for `scope = "required"` routes): with every PHP
/// thread held it gives up after the timeout; the abandoned scope ends on its
/// own once a thread picks it up, and the pool keeps serving.
#[test]
fn opening_within_a_timeout_gives_up_when_every_thread_is_busy() {
    let held: Vec<PhpScope> = (0..pool_size())
        .map(|_| granted("/scope/held", vec![], &[]))
        .collect();
    let t = Instant::now();
    let request = ScopeRequest {
        http: HttpRequest::new("GET", "/scope/late", vec![], vec![]),
        ..Default::default()
    };
    match worker().open_scope_within(request, Some(Duration::from_millis(200))) {
        Err(EmbedError::OpenTimeout(t)) => assert_eq!(t, Duration::from_millis(200)),
        other => panic!("expected OpenTimeout, got {other:?}"),
    }
    assert!(
        t.elapsed() >= Duration::from_millis(200) && t.elapsed() < Duration::from_secs(2),
        "{:?}",
        t.elapsed()
    );
    drop(held);
    for _ in 0..pool_size() * 2 {
        let next = granted("/scope/after-timeout", vec![], &[]);
        assert_eq!(call(&next, PROBE, "increment", vec![]), json!(1));
    }
    let request = ScopeRequest {
        http: HttpRequest::new("GET", "/scope/free", vec![], vec![]),
        ..Default::default()
    };
    assert!(matches!(
        worker().open_scope_within(request, Some(Duration::from_secs(5))),
        Ok(ScopeOpen::Granted(_))
    ));
}

// Security review LOW 13 / HIGH 1 (embedded): any PHP code could call
// oxidize_embed_reply() and answer the scope's call itself; "forged" came
// back to Rust before the scope functions needed the scope's nonce.
#[test]
fn php_code_cannot_answer_a_scope_call_without_the_nonce() {
    let scope = granted("/scope/forge", vec![], &[]);
    assert_eq!(
        call(&scope, PROBE, "forgeScopeReply", vec![]),
        json!("real")
    );
    assert_eq!(
        call(&scope, PROBE, "increment", vec![]),
        json!(1),
        "later calls are not shifted"
    );
    scope.finish().unwrap();
}

fn state(scope: &PhpScope, op: &str, args: Vec<Value>) -> Value {
    let envelope = scope
        .state(op, args)
        .unwrap_or_else(|e| panic!("{op}: {e}"));
    assert_eq!(envelope["ok"], json!(true), "{op}: {envelope}");
    envelope["value"].clone()
}

// Security review 2 MEDIUM 2: a `ctx.dbal()` transaction left open (a panic,
// OXIDIZE_SCOPE_MAX_MS, no commit) survived on the PHP thread: the kernel
// stays booted and DoctrineBundle's reset does not roll connections back, so
// the next request (another user) saw the uncommitted rows and its own
// begin/commit only nested. Now the glue rolls back after every request.
#[test]
fn a_dbal_transaction_left_open_never_reaches_the_next_request() {
    let marker = format!("left-open-{}", std::process::id());
    let setup = granted("/scope/dbal", vec![], &[]);
    state(
        &setup,
        "dbal.execute",
        vec![json!(
            "CREATE TABLE IF NOT EXISTS oxidize_left_open (v TEXT NOT NULL)"
        )],
    );
    setup.finish().unwrap();
    // One open transaction on every PHP thread: hold the scopes together.
    let open: Vec<PhpScope> = (0..pool_size())
        .map(|_| {
            let scope = granted("/scope/dbal", vec![], &[]);
            assert_eq!(state(&scope, "dbal.begin", vec![]), json!(1));
            state(
                &scope,
                "dbal.execute",
                vec![
                    json!("INSERT INTO oxidize_left_open (v) VALUES (?)"),
                    json!([marker]),
                ],
            );
            scope
        })
        .collect();
    for scope in open {
        scope.finish().unwrap(); // no commit
    }
    let next: Vec<PhpScope> = (0..pool_size())
        .map(|_| granted("/scope/dbal", vec![], &[]))
        .collect();
    for scope in &next {
        assert_eq!(state(scope, "dbal.in_transaction", vec![]), json!(false));
        let rows = state(
            scope,
            "dbal.fetch_all",
            vec![
                json!("SELECT COUNT(*) AS n FROM oxidize_left_open WHERE v = ?"),
                json!([marker]),
            ],
        );
        let n = &rows[0]["n"];
        assert!(
            n == &json!(0) || n == &json!("0"),
            "uncommitted rows: {rows}"
        );
    }
    for scope in next {
        scope.finish().unwrap();
    }
}

// Security review 2 LOW 3: the embedded glue built its request with
// Request::create(), which reads `//evil/_oxidize/services` as host "evil" and
// path "/_oxidize/services" (php-fpm keeps it as the path): an internal path
// reached the bundle. Now the path stays what the client sent.
#[test]
fn a_double_slash_path_is_never_read_as_a_host() {
    let scope = granted("//evil/scope/x?q=1", vec![], &[]);
    let seen = call(&scope, PROBE, "request", vec![]);
    assert_eq!(seen["path"], "//evil/scope/x");
    assert_eq!(seen["query"], json!({ "q": "1" }));
    scope.finish().unwrap();
    let scope = granted("/scope/x?q=2", vec![], &[]);
    let seen = call(&scope, PROBE, "request", vec![]);
    assert_eq!(seen["path"], "/scope/x", "single-slash paths unchanged");
    assert_eq!(seen["query"], json!({ "q": "2" }));
    scope.finish().unwrap();
}

fn open_with(method: &str, uri: &str, headers: Vec<(String, String)>, body: &str) -> ScopeOpen {
    let mut all = vec![("Host".to_string(), "localhost".to_string())];
    all.extend(headers);
    worker()
        .open_scope(ScopeRequest {
            http: HttpRequest::new(method, uri, all, body.as_bytes().to_vec()),
            route: Some("scope_test".into()),
            ..Default::default()
        })
        .expect("scope opened or answered")
}

// Security review 2 HIGH 1: Symfony judges the overridden method
// (X-HTTP-Method-Override; `_method` with framework.http_method_override, on
// in the demo app) while Rust evaluated access_control with the real POST.
// Before: the scope opened (the firewall granted the PATCH). Now: 400, never opened.
#[test]
fn an_overridden_method_never_opens_the_scope() {
    let form = || {
        vec![(
            "Content-Type".to_string(),
            "application/x-www-form-urlencoded".to_string(),
        )]
    };
    let header = vec![("X-HTTP-Method-Override".to_string(), "PATCH".to_string())];
    for (uri, headers, body) in [
        ("/scope/override", header, ""),
        ("/scope/override", form(), "_method=PATCH"),
        ("/scope/override?_method=DELETE", vec![], ""),
    ] {
        match open_with("POST", uri, headers, body) {
            ScopeOpen::Denied(reply) => {
                assert_eq!(reply.status, 400, "{uri} {body}");
                assert!(String::from_utf8_lossy(&reply.body).contains("method override"));
            }
            ScopeOpen::Granted(_) => panic!("{uri} {body}: the scope opened"),
        }
    }
    // The real method alone opens the scope as before.
    match open_with("POST", "/scope/override", form(), "a=1") {
        ScopeOpen::Granted(scope) => {
            assert_eq!(call(&scope, PROBE, "increment", vec![]), json!(1));
            scope.finish().unwrap();
        }
        ScopeOpen::Denied(reply) => panic!("denied: {}", reply.status),
    }
}

// Security review MEDIUM 7: embedded scopes had no time limit (a handler could
// hold a PHP thread forever). Past `max_duration` the scope is ended and its
// thread goes back to the pool.
#[test]
fn a_scope_over_its_time_limit_is_ended_and_frees_its_thread() {
    let limited = |path: &str| ScopeRequest {
        http: HttpRequest::new(
            "GET",
            path,
            vec![("Host".into(), "localhost".into())],
            vec![],
        ),
        max_duration: Some(Duration::from_millis(300)),
        ..Default::default()
    };
    let ScopeOpen::Granted(idle) = worker().open_scope(limited("/scope/limit")).unwrap() else {
        panic!("denied")
    };
    assert_eq!(call(&idle, PROBE, "increment", vec![]), json!(1));
    std::thread::sleep(Duration::from_millis(450));
    let err = idle.call_service(PROBE, "increment", vec![]).unwrap_err();
    assert!(matches!(err, EmbedError::TimeLimit(_)), "{err}");
    assert!(
        matches!(
            idle.call_service(PROBE, "increment", vec![]),
            Err(EmbedError::TimeLimit(_))
        ),
        "stays ended"
    );
    // A watchdog may end an idle scope (oxidize-server does at the limit).
    let ScopeOpen::Granted(watched) = worker().open_scope(limited("/scope/watched")).unwrap()
    else {
        panic!("denied")
    };
    watched.expiry().expire();
    assert!(matches!(
        watched.call_service(PROBE, "increment", vec![]),
        Err(EmbedError::TimeLimit(_))
    ));
    let t = Instant::now();
    drop((idle, watched));
    assert!(
        t.elapsed() < Duration::from_millis(200),
        "dropping an expired scope does not wait for PHP"
    );
    // Both threads are back: the whole pool opens scopes again.
    let all: Vec<PhpScope> = (0..pool_size())
        .map(|_| granted("/scope/after-limit", vec![], &[]))
        .collect();
    assert_eq!(all.len(), pool_size());
}

// Security review 2 LOW 7: a scope ended at its time limit (or by the
// shutdown) let PHP finish the request: kernel.response saved the session
// the handler had half modified, and its cookie never reached the client.
// Now a scope that ends without `end` saves nothing.
#[test]
fn a_scope_cut_at_its_time_limit_never_saves_its_session() {
    let first = granted("/scope/session", vec![], &[]);
    state(&first, "session.set", vec![json!("k"), json!("before")]);
    let reply = first.finish().unwrap();
    let cookie = reply
        .headers_named("set-cookie")
        .next()
        .expect("a session cookie")
        .split(';')
        .next()
        .unwrap()
        .to_string();
    let with_cookie = || vec![("Cookie".to_string(), cookie.clone())];
    let ScopeOpen::Granted(cut) = worker()
        .open_scope(ScopeRequest {
            http: HttpRequest::new(
                "GET",
                "/scope/session",
                vec![
                    ("Host".into(), "localhost".into()),
                    ("Cookie".into(), cookie.clone()),
                ],
                vec![],
            ),
            max_duration: Some(Duration::from_secs(30)),
            ..Default::default()
        })
        .unwrap()
    else {
        panic!("denied")
    };
    state(&cut, "session.set", vec![json!("k"), json!("half")]);
    cut.expiry().expire(); // what oxidize-server's watchdog does at the limit
    drop(cut);
    // Every thread back in the pool: the cut request is over.
    let all: Vec<PhpScope> = (0..pool_size())
        .map(|_| granted("/scope/session", with_cookie(), &[]))
        .collect();
    assert_eq!(
        state(&all[0], "session.get", vec![json!("k")]),
        json!("before"),
        "nothing of the cut scope was saved"
    );
    for scope in all {
        scope.finish().unwrap();
    }
}

#[test]
fn a_fatal_error_ends_its_scope_only() {
    let scope = granted("/scope/fatal", vec![], &[]);
    call(&scope, PROBE, "increment", vec![]);
    match scope.call_service(PROBE, "fatal", vec![]) {
        Err(EmbedError::Fatal(message)) => {
            assert!(message.contains("deliberate fatal"), "{message}")
        }
        other => panic!("expected a fatal error, got {other:?}"),
    }
    assert!(matches!(
        scope.call_service(PROBE, "increment", vec![]),
        Err(EmbedError::ScopeEnded)
    ));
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
        ServiceBackend::state(
            &admin,
            "session.set",
            vec![json!("secret"), json!("admin-only")],
        )
        .unwrap();
        call(&admin, PROBE, "increment", vec![]);
        call(&admin, PLAIN, "increment", vec![]);
        let reply = admin.finish().unwrap();
        assert!(
            reply
                .headers_named("set-cookie")
                .any(|c| c.starts_with("PHPSESSID=")),
            "{:?}",
            reply.headers
        );
    }
    for _ in 0..pool_size() * 3 {
        let anon = granted("/scope/anon", vec![], &[]);
        let globals = call(&anon, PROBE, "globals", vec![]);
        assert_eq!(
            globals,
            json!([1, "", [], []]),
            "no session or cookie globals inside a fresh scope"
        );
        assert_eq!(
            ServiceBackend::state(&anon, "user", vec![]).unwrap(),
            Some(Value::Null)
        );
        // Reading the session starts a new, empty one: never the admin's.
        assert_eq!(
            ServiceBackend::state(&anon, "session.get", vec![json!("secret")]).unwrap(),
            Some(Value::Null)
        );
        assert_eq!(call(&anon, PROBE, "increment", vec![]), json!(1));
        let reply = anon.finish().unwrap();
        assert_eq!(
            reply.headers_named("set-cookie").count(),
            0,
            "{:?}",
            reply.headers
        );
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
    let headers = vec![
        (
            "Content-Type".into(),
            format!("multipart/form-data; boundary={boundary}"),
        ),
        ("Host".into(), "localhost".into()),
    ];
    let reply = worker()
        .handle_http_blocking(HttpRequest::new("POST", "/php/upload", headers, body))
        .unwrap();
    assert_eq!(
        reply.status,
        200,
        "{}",
        String::from_utf8_lossy(&reply.body)
    );
    let v: Value = serde_json::from_slice(&reply.body).unwrap();
    assert_eq!(v["fields"], json!({ "title": "hello", "tags": ["a", "b"] }));
    let doc = &v["files"][0];
    assert_eq!(
        (
            doc["name"].as_str(),
            doc["type"].as_str(),
            doc["size"].as_u64()
        ),
        (Some("bin.dat"), Some("application/x-test"), Some(3000))
    );
    assert_eq!(doc["valid"], true);
    assert_eq!(doc["sha1"].as_str().unwrap().len(), 40);
    assert_eq!(v["files"][1]["name"], "a.txt");
    assert_eq!(v["keys"], json!(["doc", "more"]));
}

// Security review MEDIUM 7: every file part became a temp file (21 of 21),
// before the firewall; now PHP's max_file_uploads (20) applies.
#[test]
fn multipart_uploads_honour_max_file_uploads() {
    let boundary = "oxidizeBoundary43";
    let mut body = Vec::new();
    for i in 0..21 {
        body.extend(format!("--{boundary}\r\nContent-Disposition: form-data; name=\"f{i}\"; filename=\"{i}.txt\"\r\n\r\nx\r\n").as_bytes());
    }
    body.extend(format!("--{boundary}--\r\n").as_bytes());
    let headers = vec![
        (
            "Content-Type".into(),
            format!("multipart/form-data; boundary={boundary}"),
        ),
        ("Host".into(), "localhost".into()),
    ];
    let reply = worker()
        .handle_http_blocking(HttpRequest::new("POST", "/php/upload", headers, body))
        .unwrap();
    assert_eq!(
        reply.status,
        200,
        "{}",
        String::from_utf8_lossy(&reply.body)
    );
    let v: Value = serde_json::from_slice(&reply.body).unwrap();
    assert_eq!(v["files"].as_array().map(Vec::len), Some(20), "{v}");
}

fn on_each(code: &str) -> Vec<Value> {
    worker()
        .eval_on_each_thread(code)
        .into_iter()
        .map(|r| r.expect("eval on a PHP thread"))
        .collect()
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
    assert_eq!(
        bump(),
        vec![json!([2, 2, 2]); n],
        "resettable, plain, static"
    );
    assert_eq!(
        worker().control(PhpControl::ResetServices).unwrap().len(),
        n
    );
    assert_eq!(
        bump(),
        vec![json!([1, 3, 3]); n],
        "reset_services clears only resettable services"
    );
    let containers_before = on_each("return spl_object_id($this->kernel->getContainer());");
    worker().control(PhpControl::RebootKernel).unwrap();
    assert_eq!(
        bump(),
        vec![json!([1, 1, 4]); n],
        "reboot_kernel: new services, statics survive"
    );
    assert_ne!(
        on_each("return spl_object_id($this->kernel->getContainer());"),
        containers_before
    );
    worker().control(PhpControl::RestartEngine).unwrap();
    assert_eq!(
        bump(),
        vec![json!([1, 1, 1]); n],
        "restart_engine clears statics too"
    );

    // OPcache: one manual restart, visible from every thread.
    let restarts =
        "return opcache_get_status(false)['opcache_statistics']['manual_restarts'] ?? null;";
    let before = on_each(restarts);
    assert!(before[0].is_number(), "OPcache must be enabled: {before:?}");
    worker().control(PhpControl::OpcacheReset).unwrap();
    let after = on_each(restarts);
    assert_eq!(
        after[0].as_u64().unwrap(),
        before[0].as_u64().unwrap() + 1,
        "{before:?} -> {after:?}"
    );

    // clear_cache: a config change becomes a new container class on every thread.
    let config = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../examples/demo-app/config/packages/zz_oxidize_embed_test.yaml"
    );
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
    assert!(
        new_class.iter().all(|c| c == &new_class[0]) && new_class[0] != old_class[0],
        "{old_class:?} -> {new_class:?}"
    );
}

#[test]
fn rolling_controls_under_load_fail_no_request() {
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (ok, failed) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
    let errors = Arc::new(std::sync::Mutex::new(Vec::new()));
    std::thread::scope(|s| {
        for i in 0..6 {
            let (stop, ok, failed, errors) =
                (stop.clone(), ok.clone(), failed.clone(), errors.clone());
            s.spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    let result: Result<(), String> = if i % 2 == 0 {
                        worker()
                            .handle_http_blocking(HttpRequest::new(
                                "GET",
                                "/php/hello/Load",
                                vec![],
                                vec![],
                            ))
                            .map_err(|e| e.to_string())
                            .and_then(|r| {
                                if r.status == 200 {
                                    Ok(())
                                } else {
                                    Err(format!("HTTP {}", r.status))
                                }
                            })
                    } else {
                        match worker().open_scope(ScopeRequest {
                            http: HttpRequest::new("GET", "/scope/load", vec![], vec![]),
                            ..Default::default()
                        }) {
                            Ok(ScopeOpen::Granted(scope)) => {
                                let a = scope
                                    .call(PROBE, "increment", vec![])
                                    .map_err(|e| e.to_string());
                                let b = scope
                                    .call(PROBE, "increment", vec![])
                                    .map_err(|e| e.to_string());
                                match (a, b, scope.finish()) {
                                    (Ok(a), Ok(b), Ok(_)) if a == json!(1) && b == json!(2) => {
                                        Ok(())
                                    }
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
        for op in [
            PhpControl::ResetServices,
            PhpControl::RebootKernel,
            PhpControl::ClearCache,
            PhpControl::OpcacheReset,
            PhpControl::RestartEngine,
        ] {
            worker().control(op).unwrap_or_else(|e| panic!("{op}: {e}"));
        }
        std::thread::sleep(Duration::from_millis(300));
        stop.store(true, Ordering::Relaxed);
    });
    let (ok, failed) = (ok.load(Ordering::Relaxed), failed.load(Ordering::Relaxed));
    eprintln!("under load: {ok} requests/scopes ok, {failed} failed");
    assert!(ok > 50, "too little load: {ok}");
    assert_eq!(
        failed,
        0,
        "{:?}",
        errors.lock().unwrap().iter().take(5).collect::<Vec<_>>()
    );
}
