//! Rust twins of `App\Controller\BenchController` for `oxidize/bench/realistic.sh`.
//!
//! - S1 `/rust/queue/{name}`: LPUSH to Redis, no PHP call.
//! - S2 `/rust/orders/..`: Doctrine through the PHP `App\Service\OrderService`.
//! - S2b `/rust/orders-native/..`: the same SQL with sqlx, no PHP call.
//! - S3 `/rust/dispatch/..`: a Messenger message through `App\Service\OrderDispatcher`.
//!
//! Redis and Postgres are reached through `OXIDIZE_BENCH_REDIS` and
//! `OXIDIZE_BENCH_PG`; without them the native routes answer 503, so the
//! regular E2E tests need neither service.

use oxidize::prelude::*;
use serde::Serialize;
use std::cell::RefCell;
use std::sync::OnceLock;

/// The Redis list both S1 twins push to (`App\Service\QueueClient::KEY`).
const QUEUE_KEY: &str = "oxidize:bench:queue";

fn env(name: &str) -> Result<String, HttpError> {
    std::env::var(name)
        .map_err(|_| HttpError::new(503, format!("{name} is not set (benchmark routes only)")))
}

fn unavailable(e: impl std::fmt::Display) -> HttpError {
    HttpError::new(503, e.to_string())
}

thread_local! {
    // One connection per thread: one per php-fpm worker in mode A, one per
    // blocking thread in mode B (a process-wide Mutex would serialize mode B).
    static REDIS: RefCell<Option<redis::Connection>> = const { RefCell::new(None) };
}

#[derive(Serialize)]
struct QueuedEvent<'a> {
    event: &'static str,
    name: &'a str,
}

/// S1: same payload and key as the PHP twin (`json_encode` gives the same bytes).
#[route("/rust/queue/{name}", methods = ["POST"], name = "rust_queue")]
fn queue(name: String) -> Result<Json<serde_json::Value>, HttpError> {
    let payload = serde_json::to_string(&QueuedEvent {
        event: "signup",
        name: &name,
    })
    .map_err(unavailable)?;
    let length: i64 = REDIS.with(|cell| -> Result<i64, HttpError> {
        let mut slot = cell.borrow_mut();
        if slot.is_none() {
            let client = redis::Client::open(env("OXIDIZE_BENCH_REDIS")?).map_err(unavailable)?;
            *slot = Some(client.get_connection().map_err(unavailable)?);
        }
        let conn = slot.as_mut().expect("connection just set");
        let pushed = redis::cmd("LPUSH").arg(QUEUE_KEY).arg(&payload).query(conn);
        if pushed.is_err() {
            *slot = None; // reconnect next time
        }
        pushed.map_err(unavailable)
    })?;
    Ok(Json(serde_json::json!({ "queued": length })))
}

/// S2: the Doctrine work stays in PHP; Rust only calls the service.
#[route("/rust/orders/{customer}/{item}/{amount}", methods = ["POST"], name = "rust_orders")]
fn orders(
    customer: String,
    item: String,
    amount: i32,
    ctx: &Ctx,
) -> Result<Json<serde_json::Value>, HttpError> {
    let rows = ctx
        .service("App\\Service\\OrderService")?
        .call("placeAndList", (customer, item, amount))?;
    Ok(Json(rows))
}

#[derive(Serialize, sqlx::FromRow)]
struct OrderRow {
    id: i32,
    customer: String,
    item: String,
    amount: i32,
}

/// sqlx is async: a small runtime of its own (per php-fpm worker in mode A,
/// per server process in mode B), with the pool created on it.
fn pg() -> Result<&'static (tokio::runtime::Runtime, sqlx::PgPool), HttpError> {
    static PG: OnceLock<(tokio::runtime::Runtime, sqlx::PgPool)> = OnceLock::new();
    if let Some(pg) = PG.get() {
        return Ok(pg);
    }
    let url = env("OXIDIZE_BENCH_PG")?;
    let max = std::env::var("OXIDIZE_BENCH_PG_POOL")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(2);
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .map_err(unavailable)?;
    let pool = runtime
        .block_on(
            sqlx::postgres::PgPoolOptions::new()
                .max_connections(max)
                .connect(&url),
        )
        .map_err(unavailable)?;
    Ok(PG.get_or_init(|| (runtime, pool)))
}

/// S2b: the same insert + select as `OrderService::placeAndList`, natively.
#[route("/rust/orders-native/{customer}/{item}/{amount}", methods = ["POST"], name = "rust_orders_native")]
fn orders_native(
    customer: String,
    item: String,
    amount: i32,
) -> Result<Json<Vec<OrderRow>>, HttpError> {
    let (runtime, pool) = pg()?;
    let rows = runtime
        .block_on(async {
            sqlx::query("INSERT INTO bench_orders (customer, item, amount) VALUES ($1, $2, $3)")
                .bind(&customer)
                .bind(&item)
                .bind(amount)
                .execute(pool)
                .await?;
            sqlx::query_as::<_, OrderRow>(
                "SELECT id, customer, item, amount FROM bench_orders WHERE customer = $1 ORDER BY id DESC LIMIT 10",
            )
            .bind(&customer)
            .fetch_all(pool)
            .await
        })
        .map_err(unavailable)?;
    Ok(Json(rows))
}

/// S3: Messenger stays in PHP; the message is built there from an array.
#[route("/rust/dispatch/{customer}/{item}/{amount}", methods = ["POST"], name = "rust_dispatch")]
fn dispatch(
    customer: String,
    item: String,
    amount: i32,
    ctx: &Ctx,
) -> Result<Json<serde_json::Value>, HttpError> {
    let data = serde_json::json!({ "customer": customer, "item": item, "amount": amount });
    let out = ctx
        .service("App\\Service\\OrderDispatcher")?
        .call("dispatch", (data,))?;
    Ok(Json(out))
}
