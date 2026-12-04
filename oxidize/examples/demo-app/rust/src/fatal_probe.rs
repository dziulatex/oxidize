//! PHP fatal errors and `exit()` under Rust frames (`oxidize_php::fatal`).
//! A drop probe lives on the Rust stack while the PHP service it calls dies;
//! the demo's `FatalErrorsTest` (CLI and HTTP), `oxidize/tests/fatal_e2e.sh`
//! (php-fpm) and the oxidize-embed tests check that it is dropped and that
//! PHP answers exactly as it does for the same failure in a PHP controller
//! (`/php/fatal/{how}`).

use oxidize::prelude::*;
use std::sync::atomic::{AtomicU64, Ordering};

/// Probes dropped in this process.
pub static DROPS: AtomicU64 = AtomicU64::new(0);

/// Shared-store key counting the drops of every php-fpm worker.
pub const SHARED_KEY: &str = "demo:fatal-probe-drops";

/// Counts its drop: per process, in the shared store, and on stderr when
/// `OXIDIZE_FATAL_PROBE_ECHO` is set (the CLI test reads it there).
pub struct DropProbe;

impl Drop for DropProbe {
    fn drop(&mut self) {
        DROPS.fetch_add(1, Ordering::SeqCst);
        let _ = oxidize::shared::increment(SHARED_KEY, 1);
        if std::env::var_os("OXIDIZE_FATAL_PROBE_ECHO").is_some() {
            eprintln!("oxidize: fatal probe dropped");
        }
    }
}

/// `App\Service\FatalProbe`: dies the way it is told to.
#[php_service("App\\Service\\FatalProbe")]
pub trait FatalProbe: Send + Sync {
    /// `error` (compile error), `memory` (memory_limit), `timeout`
    /// (max_execution_time), `exit` (exit(3)), `nested` (through
    /// `fatal_probe_inner`, a second Rust level) or anything else (returns).
    fn die(&self, how: &str) -> Result<String, ServiceError>;
}

#[route("/rust/fatal/{how}", methods = ["GET"], name = "rust_fatal")]
fn fatal(how: String, #[inject] probe: FatalProbeService) -> Result<String, HttpError> {
    let _probe = DropProbe;
    Ok(probe.die(&how)?)
}

/// The inner Rust level of `nested`: PHP -> Rust -> PHP -> Rust -> PHP.
#[rust_fn]
#[fallible]
fn fatal_probe_inner(how: String, ctx: &Ctx) -> Result<String, ServiceError> {
    let _probe = DropProbe;
    let probe: FatalProbeService = ctx.get()?;
    probe.die(&how)
}

#[route("/rust/fatal-drops", methods = ["GET"], name = "rust_fatal_drops")]
fn drops() -> Json<serde_json::Value> {
    Json(serde_json::json!({
        "process": DROPS.load(Ordering::SeqCst),
        "shared": oxidize::shared::get::<i64>(SHARED_KEY).ok().flatten(),
        "pid": std::process::id(),
    }))
}

/// The same from the console: `bin/console app:rust-fatal memory`.
#[command(
    name = "app:rust-fatal",
    description = "Calls App\\Service\\FatalProbe from Rust (fatal error tests)",
    args = ["how: error, memory, timeout, exit, nested or ok"]
)]
fn fatal_command(args: CommandArgs, ctx: &Ctx) -> Result<i32, CommandError> {
    let _probe = DropProbe;
    let how: String = args.argument("how")?;
    let probe: FatalProbeService = ctx.get()?;
    args.writeln(probe.die(&how)?);
    Ok(0)
}
