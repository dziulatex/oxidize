//! Handlers used by the runtime compatibility tests (`oxidize/tests/`):
//! Swoole, RoadRunner, Messenger workers, the scheduler and long php-fpm runs.
//! Mode A only (compiled into the extension, not into the mode B server).

use oxidize::prelude::*;
use std::sync::atomic::{AtomicU64, Ordering};

/// A plain Rust static: one copy per PHP process (php-fpm worker, RoadRunner
/// worker, Swoole worker), lost when the process is recycled. Shown on purpose;
/// state that must be consistent belongs in `oxidize::shared` or a database.
static REQUESTS_IN_THIS_PROCESS: AtomicU64 = AtomicU64::new(0);

#[route("/rust/worker-static", methods = ["GET"], name = "rust_worker_static")]
fn worker_static() -> Json<serde_json::Value> {
    let n = REQUESTS_IN_THIS_PROCESS.fetch_add(1, Ordering::Relaxed) + 1;
    Json(serde_json::json!({ "pid": std::process::id(), "count": n }))
}

/// Blocks the calling OS thread. Under Swoole this blocks the whole worker's
/// event loop: Rust code is invisible to Swoole's coroutine scheduler.
#[route("/rust/sleep/{ms}", methods = ["GET"], name = "rust_sleep")]
fn sleep(ms: u64) -> Json<serde_json::Value> {
    std::thread::sleep(std::time::Duration::from_millis(ms.min(10_000)));
    Json(serde_json::json!({ "slept_ms": ms, "pid": std::process::id() }))
}

/// `App\Service\SlowGreeter`: PHP that sleeps (a hooked call under Swoole, so the
/// coroutine may yield while Rust frames are on its stack).
#[php_service("App\\Service\\SlowGreeter")]
pub trait SlowGreeter: Send + Sync {
    fn greet(&self, name: &str, ms: u32) -> Result<String, ServiceError>;
}

#[route("/rust/greet-slow/{name}/{ms}", methods = ["GET"], name = "rust_greet_slow")]
fn greet_slow(
    name: String,
    ms: u32,
    #[inject] greeter: SlowGreeterService,
) -> Result<Json<serde_json::Value>, HttpError> {
    let text = greeter.greet(&name, ms.min(5_000))?;
    Ok(Json(serde_json::json!({ "text": text, "name": name })))
}

/// Calling PHP from a thread Rust spawned must be refused (not crash), whatever the runtime.
#[route("/rust/php-from-thread", methods = ["GET"], name = "rust_php_from_thread")]
fn php_from_thread(#[inject] greeter: crate::handlers::GreeterService) -> Json<serde_json::Value> {
    let from_thread =
        std::thread::scope(|s| s.spawn(|| greeter.greet("thread")).join().expect("thread"));
    let from_php_thread = greeter.greet("main");
    Json(serde_json::json!({
        "from_thread": from_thread.map_err(|e| e.to_string()),
        "from_php_thread": from_php_thread.map_err(|e| e.to_string()),
    }))
}

/// `App\Service\JobStore`: where the worker tests record what the handlers did (SQLite via PDO).
#[php_service("App\\Service\\JobStore")]
pub trait JobStore: Send + Sync {
    fn attempt(&self, id: u64) -> Result<u32, ServiceError>;
    fn save(&self, id: u64, result: serde_json::Value, pid: u32) -> Result<bool, ServiceError>;
    fn tick(&self, pid: u32) -> Result<u32, ServiceError>;
}

#[derive(serde::Deserialize)]
struct RuntimeJob {
    id: u64,
    mode: String,
    payload: String,
}

/// FNV-1a; deterministic, so the test can check every stored result.
#[rust_fn]
fn job_digest(text: String) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in text.bytes() {
        h = (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3);
    }
    format!("{h:016x}")
}

/// Messenger handler for `App\Message\RuntimeJob`, run by `messenger:consume`.
/// mode: "ok" | "fail-twice" (fails on attempts 1 and 2, then succeeds) | "fail" | "panic".
#[message_handler(message = "App\\Message\\RuntimeJob")]
fn runtime_job(job: RuntimeJob, ctx: &Ctx) -> Result<serde_json::Value, HandlerError> {
    let store: JobStoreService = ctx.get()?;
    let attempt = store.attempt(job.id)?;
    match job.mode.as_str() {
        "panic" => panic!("deliberate panic in job {}", job.id),
        "fail" => return Err(HandlerError::new(format!("job {} always fails", job.id))),
        "fail-twice" if attempt < 3 => {
            return Err(HandlerError::new(format!(
                "job {} attempt {attempt} fails",
                job.id
            )))
        }
        _ => {}
    }
    let result = serde_json::json!({ "digest": job_digest(job.payload), "attempt": attempt });
    store.save(job.id, result.clone(), std::process::id())?;
    // Read back by the web process (GET /php/jobs): one named shared segment for
    // both containers when they share an IPC namespace (tests/messenger_e2e.sh).
    oxidize::shared::increment("runtimes:jobs-handled", 1)
        .map_err(|e| HandlerError::new(e.to_string()))?;
    Ok(result)
}

#[derive(serde::Deserialize)]
struct RuntimeTick {}

/// Recurring message from Symfony Scheduler (`App\Schedule`).
#[message_handler(message = "App\\Message\\RuntimeTick")]
fn runtime_tick(_tick: RuntimeTick, ctx: &Ctx) -> Result<u32, HandlerError> {
    let store: JobStoreService = ctx.get()?;
    Ok(store.tick(std::process::id())?)
}

/// The user as passed in the request (a value, per call) and as read back from
/// Symfony's token storage after a slow PHP call (per-worker service state).
/// Under Swoole with coroutine hooks, another request can run during the PHP
/// call and the second read may see *its* user (tests/swoole_e2e.sh).
#[route("/rust/whoami-slow/{ms}", methods = ["GET"], name = "rust_whoami_slow")]
#[is_granted("ROLE_USER")]
fn whoami_slow(
    ms: u32,
    req: Request,
    ctx: &Ctx,
    #[inject] greeter: SlowGreeterService,
) -> Result<Json<serde_json::Value>, HttpError> {
    let before = ctx.current_user()?.map(|u| u.identifier);
    greeter.greet("x", ms.min(5_000))?;
    let after = ctx.current_user()?.map(|u| u.identifier);
    Ok(Json(
        serde_json::json!({ "request_user": req.user.map(|u| u.identifier), "before": before, "after": after }),
    ))
}
