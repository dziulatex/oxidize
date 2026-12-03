//! Request scopes in mode B (embedded PHP pool, `tests/scope_e2e.sh`): every
//! PHP call of one of these handlers hits the same PHP request. In mode A they
//! run inside the PHP request anyway, so they behave the same.

use oxidize::prelude::*;
use serde_json::{json, Value};

const PROBE: &str = "App\\Scope\\ScopeProbe";
const TX: &str = "App\\Scope\\ScopeTransaction";

fn probe(ctx: &Ctx, method: &str) -> Result<Value, HttpError> {
    Ok(ctx.service(PROBE)?.call(method, ())?)
}

/// Five calls to an in-memory counter: 1..5 in one request, 1 again in the next.
#[route("/rust/scope/count", methods = ["GET"], name = "rust_scope_count")]
fn count(ctx: &Ctx) -> Result<Json<Value>, HttpError> {
    let first = probe(ctx, "context")?;
    let counts: Vec<Value> = (0..5).map(|_| probe(ctx, "increment")).collect::<Result<_, _>>()?;
    let last = probe(ctx, "context")?;
    Ok(Json(json!({
        "counts": counts,
        "same_request": first["request"] == last["request"] && first["container"] == last["container"],
        "main_requests": last["main_requests"].as_i64().unwrap_or(0) - first["main_requests"].as_i64().unwrap_or(0),
    })))
}

/// A DBAL transaction over three calls: begin, insert, rollback.
#[route("/rust/scope/tx/{marker}", methods = ["POST"], name = "rust_scope_tx")]
fn tx(marker: String, ctx: &Ctx) -> Result<Json<Value>, HttpError> {
    let db = ctx.service(TX)?;
    db.call::<_, bool>("begin", ())?;
    db.call::<_, Value>("insert", (&marker,))?;
    let inside: i64 = db.call("count", (&marker,))?;
    let open: bool = db.call("inTransaction", ())?;
    db.call::<_, bool>("rollback", ())?;
    let after: i64 = db.call("count", (&marker,))?;
    Ok(Json(json!({ "inside": inside, "open_between_calls": open, "after_rollback": after })))
}

/// Guarded: the firewall and the check run once, then the user and further
/// checks come from the same request.
#[route("/rust/scope/whoami", methods = ["GET"], name = "rust_scope_whoami")]
#[is_granted("ROLE_USER")]
fn whoami(req: Request, ctx: &Ctx) -> Result<Json<Value>, HttpError> {
    let first = probe(ctx, "context")?;
    let mut checks = Vec::new();
    for _ in 0..3 {
        checks.push(ctx.is_granted("ROLE_USER")?);
    }
    let user = ctx.current_user()?.map(|u| u.identifier);
    let last = probe(ctx, "context")?;
    Ok(Json(json!({
        "user": user,
        "request_user": req.user.map(|u| u.identifier),
        "checks": checks,
        "main_requests": last["main_requests"].as_i64().unwrap_or(0) - first["main_requests"].as_i64().unwrap_or(0),
    })))
}

/// Holds its PHP thread for `ms` milliseconds (concurrency checks).
#[route("/rust/scope/slow/{ms}", methods = ["GET"], name = "rust_scope_slow")]
fn slow(ms: u64, ctx: &Ctx) -> Result<Json<Value>, HttpError> {
    let a = probe(ctx, "increment")?;
    std::thread::sleep(std::time::Duration::from_millis(ms.min(10_000)));
    let b = probe(ctx, "increment")?;
    Ok(Json(json!({ "counts": [a, b] })))
}

/// The request as PHP sees it (method, path, query, body, form fields, uploads).
#[route("/rust/scope/request", methods = ["POST", "PUT"], name = "rust_scope_request")]
fn request_seen(ctx: &Ctx) -> Result<Json<Value>, HttpError> {
    Ok(Json(probe(ctx, "request")?))
}

/// A PHP fatal error in the middle of a scope.
#[route("/rust/scope/fatal", methods = ["GET"], name = "rust_scope_fatal")]
fn fatal(ctx: &Ctx) -> Result<Json<Value>, HttpError> {
    probe(ctx, "increment")?;
    probe(ctx, "fatal")?;
    Ok(Json(json!({ "unreachable": true })))
}
