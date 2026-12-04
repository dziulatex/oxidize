//! Request scopes in mode B (`tests/lib/scope_checks.sh`, over php-fpm and the
//! embedded PHP pool): every PHP call of one of these handlers hits the same
//! PHP request. In mode A they run inside the PHP request anyway, so they
//! behave the same (`ctx.end_php_scope()` is a no-op there).

use oxidize::prelude::*;
use serde_json::{json, Value};

const PROBE: &str = "App\\Scope\\ScopeProbe";
const TX: &str = "App\\Scope\\ScopeTransaction";

fn probe(ctx: &Ctx, method: &str) -> Result<Value, HttpError> {
    Ok(probe_raw(ctx, method)?)
}

/// The same call with the service error itself: `?` into `HttpError` hides the
/// detail from clients (generic 500), and the tests below want to show it.
fn probe_raw(ctx: &Ctx, method: &str) -> Result<Value, ServiceError> {
    ctx.service(PROBE)?.call(method, ())
}

/// Five calls to an in-memory counter: 1..5 in one request, 1 again in the next.
#[route("/rust/scope/count", methods = ["GET"], name = "rust_scope_count")]
fn count(ctx: &Ctx) -> Result<Json<Value>, HttpError> {
    let first = probe(ctx, "context")?;
    let counts: Vec<Value> = (0..5)
        .map(|_| probe(ctx, "increment"))
        .collect::<Result<_, _>>()?;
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
    Ok(Json(
        json!({ "inside": inside, "open_between_calls": open, "after_rollback": after }),
    ))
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
    // Demo only: the reason (scope cut at OXIDIZE_SCOPE_MAX_MS) is sent to the
    // client on purpose, so the E2E test can see it.
    let b = probe_raw(ctx, "increment").map_err(|e| HttpError::new(500, e.to_string()))?;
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

/// `slow`, but never without a request scope: 503 + `Retry-After` when none
/// can be opened in time (instead of per-call requests).
#[route("/rust/scope/required/{ms}", methods = ["GET"], name = "rust_scope_required", scope = "required")]
fn required(ms: u64, ctx: &Ctx) -> Result<Json<Value>, HttpError> {
    slow(ms, ctx)
}

/// Two PHP calls and a session write, then the scope is ended (its PHP worker
/// or thread is free again) and the handler goes on with `ms` of non-PHP work.
#[route("/rust/scope/early-end/{ms}", methods = ["GET"], name = "rust_scope_early_end")]
fn early_end(ms: u64, ctx: &Ctx) -> Result<Json<Value>, HttpError> {
    let counts = [probe(ctx, "increment")?, probe(ctx, "increment")?];
    ctx.session().set("early_end", "saved")?;
    ctx.end_php_scope()?;
    std::thread::sleep(std::time::Duration::from_millis(ms.min(10_000)));
    let after = probe_raw(ctx, "increment").err().map(|e| e.to_string());
    Ok(Json(json!({ "counts": counts, "after_end": after })))
}

/// A login inside the scope: a session write, `$session->migrate(true)` in
/// PHP, then the session read again.
#[route("/rust/scope/login", methods = ["POST"], name = "rust_scope_login")]
fn login(ctx: &Ctx) -> Result<Json<Value>, HttpError> {
    ctx.session().set("scope_user", "ann")?;
    let migrated = probe(ctx, "migrate")?;
    let kept: Option<String> = ctx.session().get("scope_user")?;
    Ok(Json(json!({ "migrated": migrated, "kept": kept })))
}

/// PHP code that reads `php://input` directly.
#[route("/rust/scope/input", methods = ["POST"], name = "rust_scope_input")]
fn input(ctx: &Ctx) -> Result<Json<Value>, HttpError> {
    Ok(Json(json!({ "input": probe(ctx, "rawInput")? })))
}

/// Asks for public caching but uses the session: Symfony's session listener
/// makes the response private in `kernel.response`, and that decision wins
/// (a shared cache must not store it). `tests/lib/observability_checks.sh`.
#[route("/rust/scope/cached", methods = ["GET"], name = "rust_scope_cached")]
fn cached(ctx: &Ctx) -> Result<Response, HttpError> {
    ctx.session().set("cached_visit", "yes")?;
    let mut res = Response::new(200, "cached?");
    res.headers
        .insert("cache-control".into(), "public, s-maxage=10".into());
    Ok(res)
}

/// The route's `{_locale}` reaches the handler and the Symfony request
/// (`_route_params`, the attribute the LocaleListener reads) as if Symfony's
/// router had matched it.
#[route("/rust/scope/{_locale}/locale", methods = ["GET"], name = "rust_scope_locale")]
fn locale(req: Request, ctx: &Ctx) -> Result<Json<Value>, HttpError> {
    let attribute: Option<String> = ctx.attributes().get("_locale")?;
    let params: Option<Value> = ctx.attributes().get("_route_params")?;
    Ok(Json(json!({
        "param": req.params.get("_locale"),
        "attribute": attribute,
        "route_params": params,
    })))
}
