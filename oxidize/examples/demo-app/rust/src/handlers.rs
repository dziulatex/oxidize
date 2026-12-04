//! Demo handlers. Compiled into the PHP extension (mode A, `lib.rs`) and into
//! the native server (mode B, `bin/oxidize-demo-server.rs`), unchanged.

use oxidize::prelude::*;
use serde::Serialize;

#[route("/rust/hello/{name}", methods = ["GET"], name = "rust_hello")]
fn hello(name: String) -> Json<serde_json::Value> {
    Json(serde_json::json!({ "from": "rust", "hello": name }))
}

#[route("/rust/admin", methods = ["GET"], name = "rust_admin")]
#[is_granted("ROLE_ADMIN")]
fn admin(req: Request) -> String {
    format!(
        "Welcome, {}",
        req.user.map(|u| u.identifier).unwrap_or_default()
    )
}

#[route("/rust/panic", name = "rust_panic")]
fn panics() -> &'static str {
    panic!("deliberate panic from the demo")
}

#[derive(Serialize)]
struct Greeting {
    text: String,
}

/// The PHP service `App\\Service\\Greeter`, seen from Rust as a trait.
/// Moving it to Rust later = a native `impl Greeter`; callers don't change.
#[php_service("App\\Service\\Greeter")]
pub trait Greeter: Send + Sync {
    fn greet(&self, name: &str) -> Result<String, ServiceError>;
}

/// Calls the Greeter service through its trait; the handler does not know where it lives.
#[route("/rust/greet/{name}", methods = ["GET"], name = "rust_greet")]
fn greet(name: String, #[inject] greeter: GreeterService) -> Result<Json<Greeting>, HttpError> {
    // Native implementation if one is provided (mode B with Weld), PHP otherwise.
    Ok(Json(Greeting {
        text: greeter.greet(&name)?,
    }))
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct ResizeImage {
    name: String,
    width: u32,
    height: u32,
    max_side: u32,
}

#[derive(Serialize)]
struct Resized {
    name: String,
    width: u32,
    height: u32,
}

/// Messenger handler: computes the thumbnail size, keeping the aspect ratio.
#[message_handler(message = "App\\Message\\ResizeImage")]
fn resize_image(msg: ResizeImage) -> Result<Resized, HandlerError> {
    if msg.width == 0 || msg.height == 0 {
        return Err(HandlerError::new(format!("{}: empty image", msg.name)));
    }
    let scale = f64::from(msg.max_side) / f64::from(msg.width.max(msg.height));
    let scale = scale.min(1.0);
    Ok(Resized {
        name: format!("thumb_{}", msg.name),
        width: (f64::from(msg.width) * scale).round() as u32,
        height: (f64::from(msg.height) * scale).round() as u32,
    })
}

/// Runs for every main request (PHP and Rust routes alike).
#[listener(event = "kernel.request", priority = 64)]
fn maintenance(req: &Request) -> Option<Response> {
    req.header("x-demo-maintenance").map(|_| {
        Response::new(503, "Down for maintenance (answered by Rust)")
            .with_header("retry-after", "120")
    })
}

#[listener(event = "kernel.response", priority = -10)]
fn powered_by(ev: &mut ResponseEvent) {
    ev.response
        .headers
        .insert("x-powered-by".into(), "oxidize".into());
}

#[derive(serde::Deserialize, Serialize)]
pub struct Line {
    pub price: f64,
    pub qty: u32,
}

#[derive(Serialize)]
pub struct Quote {
    pub net: f64,
    pub vat: f64,
    pub gross: f64,
    pub engine: &'static str,
}

/// Replaces `App\\Pricing\\PhpPriceCalculator`: every PHP class that autowires
/// `PriceCalculatorInterface` now runs this code.
#[derive(Default)]
pub struct PriceCalculator;

#[rust_service(implements = "App\\Pricing\\PriceCalculatorInterface")]
impl PriceCalculator {
    pub fn quote(&self, lines: Vec<Line>, country: String) -> Quote {
        let round = |v: f64| (v * 100.0).round() / 100.0;
        let net: f64 = lines.iter().map(|l| l.price * f64::from(l.qty)).sum();
        let rate = match country.as_str() {
            "PL" => 0.23,
            "DE" => 0.19,
            _ => 0.0,
        };
        Quote {
            net: round(net),
            vat: round(net * rate),
            gross: round(net * (1.0 + rate)),
            engine: "rust",
        }
    }
}

/// `n` deterministic order lines, built straight into a PHP array
/// (`Kernel::callFunction('sample_lines', [n])`; also the result benchmark).
#[rust_fn]
fn sample_lines(n: u32) -> Vec<Line> {
    (0..n)
        .map(|i| Line {
            price: 1.5 + f64::from(i),
            qty: i % 7 + 1,
        })
        .collect()
}

/// Writes to the PHP session from Rust; PHP's `/php/cart` reads the same cart.
#[route("/rust/cart/add/{item}", methods = ["POST"], name = "rust_cart_add")]
fn cart_add(item: String, ctx: &Ctx) -> Result<Json<Vec<String>>, HttpError> {
    let mut cart: Vec<String> = ctx.session().get("cart")?.unwrap_or_default();
    cart.push(item);
    ctx.session().set("cart", &cart)?;
    Ok(Json(cart))
}

/// The user Symfony authenticated, and a security check, from Rust.
#[route("/rust/whoami", methods = ["GET"], name = "rust_whoami")]
#[is_granted("ROLE_USER")]
fn whoami(req: Request, ctx: &Ctx) -> Result<Json<serde_json::Value>, HttpError> {
    let user = ctx.current_user()?.map(|u| u.identifier);
    Ok(Json(serde_json::json!({
        "user": user,
        "request_user": req.user.map(|u| u.identifier),
        "is_admin": ctx.is_granted("ROLE_ADMIN")?,
    })))
}

/// Same result as `rust_stats`, computed on every CPU core with plain threads.
#[route("/rust/stats-parallel/{n}", methods = ["GET"], name = "rust_stats_parallel")]
fn stats_parallel(n: usize) -> Json<serde_json::Value> {
    Json(compute_stats_parallel(n))
}

const MINSTD_A: u64 = 48_271;
const MINSTD_M: u64 = 2_147_483_647;

fn mod_pow(mut base: u64, mut exp: u64) -> u64 {
    let mut acc = 1;
    while exp > 0 {
        if exp & 1 == 1 {
            acc = acc * base % MINSTD_M;
        }
        base = base * base % MINSTD_M;
        exp >>= 1;
    }
    acc
}

fn compute_stats_parallel(n: usize) -> serde_json::Value {
    let threads = std::thread::available_parallelism()
        .map_or(1, |t| t.get())
        .min(n.max(1));
    let chunk = n.div_ceil(threads.max(1)).max(1);
    // Each thread jumps ahead in the minstd sequence to the start of its chunk.
    let parts: Vec<(Vec<u64>, [u64; 8])> = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..threads)
            .map(|t| {
                scope.spawn(move || {
                    let start = (t * chunk).min(n);
                    let end = ((t + 1) * chunk).min(n);
                    let mut seed = 42 * mod_pow(MINSTD_A, start as u64) % MINSTD_M;
                    let mut cents = Vec::with_capacity(end - start);
                    let mut by_region = [0u64; 8];
                    for _ in start..end {
                        seed = seed * MINSTD_A % MINSTD_M;
                        let c = seed % 100_000;
                        by_region[(seed % 8) as usize] += c;
                        cents.push(c);
                    }
                    (cents, by_region)
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|h| h.join().expect("stats thread panicked"))
            .collect()
    });
    let mut by_region = [0u64; 8];
    let mut all = Vec::with_capacity(n);
    for (cents, regions) in parts {
        for (acc, r) in by_region.iter_mut().zip(regions) {
            *acc += r;
        }
        all.extend(cents);
    }
    let total: u64 = all.iter().sum();
    let median = if n == 0 {
        0.0
    } else {
        *all.select_nth_unstable(n / 2).1 as f64 / 100.0
    };
    serde_json::json!({ "n": n, "total": total as f64 / 100.0, "median": median,
        "by_region": by_region.iter().map(|c| *c as f64 / 100.0).collect::<Vec<_>>() })
}

/// Callable from PHP (`$rust->slugify(..)`) and as a Twig filter.
#[rust_fn(twig = "filter")]
fn slugify(text: String) -> String {
    text.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("-")
}

/// A Twig function: `{{ money(1999, 'EUR') }}`.
#[rust_fn(twig = "function")]
fn money(cents: i64, currency: Option<String>) -> String {
    format!(
        "{}.{:02} {}",
        cents / 100,
        cents % 100,
        currency.unwrap_or_else(|| "PLN".into())
    )
}

/// Counts visits in the cross-process shared store (`oxidize::shared`): every
/// php-fpm worker sees the same counter, and PHP reads it via Oxidize\\Shared.
#[route("/rust/shared/incr", methods = ["POST"], name = "rust_shared_incr")]
fn shared_incr() -> Result<Json<i64>, HttpError> {
    oxidize::shared::increment("demo:visits", 1)
        .map(Json)
        .map_err(|e| HttpError::new(500, e.to_string()))
}

/// Echoes the raw request body: binary payloads cross PHP <-> Rust unchanged.
#[route("/rust/echo", methods = ["POST"], name = "rust_echo")]
fn echo(req: Request) -> Response {
    let len = req.body.len();
    Response::new(200, req.body.into_bytes())
        .with_header("content-type", "application/octet-stream")
        .with_header("x-length", len.to_string())
}

// --- Mode A fast path: served before Symfony boots (public/index.php) ---

/// Never touches PHP: Symfony does not boot at all.
#[route("/fast/hello/{name}", methods = ["GET"], name = "fast_hello", fast)]
fn fast_hello(name: String) -> Json<serde_json::Value> {
    Json(serde_json::json!({ "from": "rust (fast)", "hello": name }))
}

/// Calls a PHP service: Symfony boots lazily, once, for this request.
#[route("/fast/greet/{name}", methods = ["GET"], name = "fast_greet", fast)]
fn fast_greet(
    name: String,
    #[inject] greeter: GreeterService,
) -> Result<Json<Greeting>, HttpError> {
    Ok(Json(Greeting {
        text: greeter.greet(&name)?,
    }))
}

/// Guarded: Symfony's firewall decides (401/403 are Symfony's own responses).
#[route("/fast/admin", methods = ["GET"], name = "fast_admin", fast)]
#[is_granted("ROLE_ADMIN")]
fn fast_admin(req: Request) -> String {
    format!(
        "Fast welcome, {}",
        req.user.map(|u| u.identifier).unwrap_or_default()
    )
}

/// Not guarded, but asks who the user is: the firewall runs on demand.
#[route("/fast/whoami", methods = ["GET"], name = "fast_whoami", fast)]
fn fast_whoami(ctx: &Ctx) -> Result<Json<serde_json::Value>, HttpError> {
    Ok(Json(
        serde_json::json!({ "user": ctx.current_user()?.map(|u| u.identifier) }),
    ))
}

/// Writes the PHP session from the fast path; /php/cart reads it.
#[route("/fast/cart/add/{item}", methods = ["POST"], name = "fast_cart_add", fast)]
fn fast_cart_add(item: String, ctx: &Ctx) -> Result<Json<Vec<String>>, HttpError> {
    let mut cart: Vec<String> = ctx.session().get("cart")?.unwrap_or_default();
    cart.push(item);
    ctx.session().set("cart", &cart)?;
    Ok(Json(cart))
}

/// CPU-bound workload: statistics over `n` deterministic pseudo-random sales rows.
#[route("/rust/stats/{n}", methods = ["GET"], name = "rust_stats")]
fn stats(n: usize) -> Json<serde_json::Value> {
    Json(compute_stats(n))
}

fn compute_stats(n: usize) -> serde_json::Value {
    let mut seed: u64 = 42; // minstd (Park–Miller), identical in the PHP twin
    let mut by_region = [0f64; 8];
    let mut amounts = Vec::with_capacity(n);
    for _ in 0..n {
        seed = seed * 48_271 % 2_147_483_647;
        let region = (seed % 8) as usize;
        let amount = (seed % 100_000) as f64 / 100.0;
        by_region[region] += amount;
        amounts.push(amount);
    }
    amounts.sort_by(|a, b| a.total_cmp(b));
    let median = if n == 0 { 0.0 } else { amounts[n / 2] };
    let total: f64 = amounts.iter().sum();
    serde_json::json!({ "n": n, "total": (total * 100.0).round() / 100.0, "median": median,
        "by_region": by_region.iter().map(|v| (v * 100.0).round() / 100.0).collect::<Vec<_>>() })
}
