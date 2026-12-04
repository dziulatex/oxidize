//! Demo routes for the Symfony bridges reachable from `Ctx` (Twig, Validator,
//! Serializer, Cache, events, DBAL). Compiled into both modes like `handlers.rs`.

use oxidize::prelude::*;
use serde::Serialize;

#[derive(Serialize)]
struct Page {
    title: String,
    items: Vec<&'static str>,
}

/// Twig from Rust: the template, the Twig globals and the `slugify` #[rust_fn] filter.
#[route("/rust/page/{title}", methods = ["GET"], name = "rust_page")]
fn page(title: String, ctx: &Ctx) -> Result<Response, HttpError> {
    let html = ctx.render(
        "rust/page.html.twig",
        &Page {
            title,
            items: vec!["Hello World", "Rust & Twig"],
        },
    )?;
    Ok(Response::new(200, html).with_header("content-type", "text/html; charset=UTF-8"))
}

/// Validator from Rust: the body is checked against the constraints of the PHP DTO.
#[route("/rust/signup", methods = ["POST"], name = "rust_signup")]
fn signup(body: Json<serde_json::Value>, ctx: &Ctx) -> Result<Response, HttpError> {
    let violations = ctx.validate(&body.0, "App\\Dto\\Signup")?;
    if violations.is_empty() {
        return Ok(Response::new(201, r#"{"created":true}"#)
            .with_header("content-type", "application/json"));
    }
    let body = serde_json::json!({ "violations": violations }).to_string();
    Ok(Response::new(422, body).with_header("content-type", "application/json"))
}

/// Serializer from Rust: the PHP class decides names and groups.
#[route("/rust/product/{group}", methods = ["GET"], name = "rust_product")]
fn product(group: String, ctx: &Ctx) -> Result<Response, HttpError> {
    let data = serde_json::json!({ "id": 7, "product_name": "Lamp", "cost": 3.5 });
    let json = ctx.serialize_as(&data, "App\\Dto\\Product", "json", &[group.as_str()])?;
    Ok(Response::new(200, json).with_header("content-type", "application/json"))
}

#[derive(serde::Deserialize, Serialize)]
struct ProductView {
    id: u32,
    product_name: String,
}

/// Deserializer from Rust: XML in, through the PHP class, into a Rust struct.
#[route("/rust/product-from-xml", methods = ["POST"], name = "rust_product_from_xml")]
fn product_from_xml(req: Request, ctx: &Ctx) -> Result<Json<ProductView>, HttpError> {
    Ok(Json(ctx.deserialize(
        &req.body.text(),
        "App\\Dto\\Product",
        "xml",
        &["public"],
    )?))
}

/// Cache from Rust: computed once, then served from Symfony's `cache.app` (PHP sees it too).
#[route("/rust/cached/{key}", methods = ["GET"], name = "rust_cached")]
fn cached(key: String, ctx: &Ctx) -> Result<Json<serde_json::Value>, HttpError> {
    let mut computed = false;
    let value: String = ctx.cache("cache.app").get_or_compute(
        &key,
        Some(std::time::Duration::from_secs(300)),
        || {
            computed = true;
            format!("computed for {key}")
        },
    )?;
    Ok(Json(
        serde_json::json!({ "value": value, "computed": computed }),
    ))
}

/// Tagged items: set, read, invalidate by tag, read again.
#[route("/rust/cache-tags/{key}", methods = ["POST"], name = "rust_cache_tags")]
fn cache_tags(key: String, ctx: &Ctx) -> Result<Json<Vec<bool>>, HttpError> {
    let pool = ctx.cache("cache.app.taggable");
    pool.set_tagged(&key, &42, None, &["demo"])?;
    let before = pool.get::<u32>(&key)?.is_some();
    pool.invalidate_tags(&["demo"])?;
    let after = pool.get::<u32>(&key)?.is_some();
    Ok(Json(vec![before, after]))
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct OrderPlaced {
    order_id: String,
    total: f64,
    notes: Vec<String>,
}

/// A Rust listener of a PHP event class: big orders go to review. The returned
/// changes are written back to the PHP event object.
#[listener(event = "App\\Event\\OrderPlaced", priority = 10)]
fn review_big_orders(ev: OrderPlaced) -> Option<serde_json::Value> {
    (ev.total > 100.0).then(|| {
        let mut notes = ev.notes;
        notes.push(format!("{} flagged by Rust", ev.order_id));
        serde_json::json!({ "status": "review", "notes": notes })
    })
}

/// Rust dispatches the PHP event: the Rust and PHP listeners both run.
#[route("/rust/order/{total}", methods = ["POST"], name = "rust_order")]
fn order(total: f64, ctx: &Ctx) -> Result<Json<serde_json::Value>, HttpError> {
    let ev = ctx.dispatch_event(
        "App\\Event\\OrderPlaced",
        &serde_json::json!({ "orderId": "R-1", "total": total }),
    )?;
    Ok(Json(
        serde_json::json!({ "status": ev["status"], "notes": ev["notes"] }),
    ))
}

/// A Symfony console command written in Rust: `bin/console app:rust-report 3 --shout`.
#[command(
    name = "app:rust-report",
    description = "Prints a monthly report (implemented in Rust)",
    args = ["month: The month (1-12)", "year?=2026: The year"],
    options = ["format=text: text or json", "shout|s: Upper-case output"]
)]
fn rust_report(args: CommandArgs, ctx: &Ctx) -> Result<i32, CommandError> {
    let month: u32 = args.argument("month")?;
    if !(1..=12).contains(&month) {
        return Err(format!("There is no month {month}.").into());
    }
    let year: u32 = args.argument("year")?;
    // Services work as in routes (no request state: there is no HTTP request).
    let greeter: crate::handlers::GreeterService = ctx.get()?;
    let greeting = greeter.greet("console")?;
    let line = match args.option::<String>("format")?.as_str() {
        "json" => {
            serde_json::json!({ "month": month, "year": year, "greeting": greeting }).to_string()
        }
        _ => format!("Report {year}-{month:02}: {greeting}"),
    };
    args.writeln(if args.flag("shout") {
        line.to_uppercase()
    } else {
        line
    });
    Ok(0)
}

#[derive(serde::Deserialize, Serialize)]
struct Note {
    id: i64,
    text: String,
}

const NOTES_TABLE: &str =
    "CREATE TABLE IF NOT EXISTS notes (id INTEGER PRIMARY KEY AUTOINCREMENT, text TEXT NOT NULL)";

/// Callable from PHP (`$rust->call('ensure_notes_table')`).
#[rust_fn]
#[fallible]
fn ensure_notes_table(ctx: &Ctx) -> Result<(), ServiceError> {
    ctx.dbal().execute(NOTES_TABLE, &()).map(|_| ())
}

/// Inserts through Doctrine's connection: inside PHP's transaction if one is open.
#[rust_fn]
#[fallible]
fn add_note(text: String, ctx: &Ctx) -> Result<u64, ServiceError> {
    ctx.dbal()
        .execute("INSERT INTO notes (text) VALUES (?)", &(text,))
}

/// DBAL from Rust: insert, then list.
#[route("/rust/notes/{text}", methods = ["POST"], name = "rust_notes_add")]
fn notes_add(text: String, ctx: &Ctx) -> Result<Json<Vec<Note>>, HttpError> {
    let db = ctx.dbal();
    db.execute(NOTES_TABLE, &())?;
    db.execute(
        "INSERT INTO notes (text) VALUES (:text)",
        &serde_json::json!({ "text": text }),
    )?;
    Ok(Json(db.fetch_all(
        "SELECT id, text FROM notes WHERE text = ? ORDER BY id",
        &(text,),
    )?))
}

/// A Rust transaction: the insert is rolled back when the closure fails.
#[route("/rust/notes-tx/{text}", methods = ["POST"], name = "rust_notes_tx")]
fn notes_tx(text: String, req: Request, ctx: &Ctx) -> Result<Json<serde_json::Value>, HttpError> {
    let db = ctx.dbal();
    db.execute(NOTES_TABLE, &())?;
    let fail = req.query("fail").is_some();
    let result: Result<u64, HttpError> = db.transaction(|tx| {
        tx.execute("INSERT INTO notes (text) VALUES (?)", &(text.as_str(),))?;
        if fail {
            return Err(HttpError::new(409, "rolled back on purpose"));
        }
        Ok(1)
    });
    let count: Vec<serde_json::Value> = db.fetch_all(
        "SELECT COUNT(*) AS n FROM notes WHERE text = ?",
        &(text.as_str(),),
    )?;
    Ok(Json(
        serde_json::json!({ "result": result.map_err(|e| e.to_string()), "rows": count[0]["n"] }),
    ))
}
