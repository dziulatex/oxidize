# Oxidize

**Write parts of your existing Symfony app in Rust, one route or service at a time.**

Laravel Rust asks you to rewrite your app. Oxidize doesn't: your Symfony 7.4 LTS
app keeps running, and selected controllers, services, Messenger handlers and
kernel listeners move to Rust. They are compiled into a PHP extension
([ext-php-rs](https://github.com/extphprs/ext-php-rs)) and wired in by a bundle.
Routing, the firewall, the profiler and the container keep working.

> **Status: experimental.** It works and is tested end to end (php-fpm, CLI,
> FrankenPHP, Swoole, RoadRunner, embedded PHP), but nobody runs it in
> production yet. One known soundness gap: a PHP fatal error while Rust frames
> are on the stack longjmps over them (no destructors run). Not on Packagist or
> crates.io yet; crate packages are `oxidize-core`, `oxidize-php`, ...

## What it looks like

```rust
use oxidize::prelude::*;

// A Symfony route, handled by Rust. Security runs in Symfony first.
#[route("/api/report/{id}", methods = ["GET"], name = "report")]
#[is_granted("ROLE_USER")]
fn report(id: u32, ctx: &Ctx) -> Result<Json<Report>, HttpError> {
    let repo: SaleRepositoryProxy = ctx.get()?;          // a PHP service, typed
    Ok(Json(aggregate(&repo.find_for_report(id)?)))
}

// Rust calls an existing PHP service through a trait.
#[php_service("App\\Repository\\SaleRepository")]
pub trait SaleRepository {
    fn find_for_report(&self, id: u32) -> Result<Vec<Sale>, ServiceError>; // -> findForReport()
}

// PHP calls Rust: every class autowiring the interface now runs this.
#[derive(Default)]
pub struct PriceCalculator;

#[rust_service(implements = "App\\Pricing\\PriceCalculatorInterface")]
impl PriceCalculator {
    pub fn quote(&self, lines: Vec<Line>, country: String) -> Quote { /* ... */ }
}

// Messenger and kernel events.
#[message_handler(message = "App\\Message\\ResizeImage")]
fn resize(msg: ResizeImage) -> Result<Resized, HandlerError> { /* ... */ }

#[listener(event = "kernel.response", priority = -10)]
fn powered_by(ev: &mut ResponseEvent) {
    ev.response.headers.insert("x-powered-by".into(), "oxidize".into());
}

oxidize_php::extension!();
```

```yaml
# config/routes/oxidize.yaml
oxidize:
    resource: .
    type: oxidize
```

## Features

| Feature | How |
|---|---|
| Routes | `#[route]`, typed placeholders (`id: u32` -> 404 on bad input), `Request`, `Json<T>` body, any `IntoResponse` |
| Security | `#[is_granted("ROLE_X")]` checked by Symfony's authorization checker; the user is passed to Rust |
| Rust -> PHP services | `#[php_service]` typed proxies, or `ctx.service(id).call(..)`; only `#[AsRustService]` / `oxidize.services` ids are reachable |
| PHP -> Rust services | `#[rust_service(implements = ..)]`; generated adapter + interface alias; incomplete implementations fail the container build |
| Rust functions | `#[rust_fn]` callable from any PHP code (`$rust->slugify(..)` via the `RustFunctions` service) and from Twig (`twig = "filter" \| "function"`) |
| Messenger | `#[message_handler]`; results land in `HandledStamp`, errors fail the message (retries work) |
| Listeners | `kernel.request` (may short-circuit), `kernel.response` (applied as a header diff, cookies kept), and any PHP event class: `#[listener(event = "App\\Event\\OrderPlaced")] fn(ev: T) -> Option<changes>` (the event is normalized; returned property changes are written back with the property accessor, best effort: unwritable ones are skipped and logged) |
| PHP request state from Rust | `ctx.session().get/set/remove`, `ctx.attributes()`, `ctx.current_user()`, `ctx.is_granted("ROLE_X")`, `ctx.flash(..)`: the same session and request PHP sees |
| Validator | `ctx.validate(&value, "App\\Dto\\Signup")` (or `validate_groups`): denormalized into the PHP class, validated against its constraints -> `Vec<Violation { path, message, code }>`; wrong types become violations |
| Serializer | `ctx.serialize(&value, "json", &[])`, `ctx.serialize_as(&value, "App\\Dto\\Product", "json", &["public"])` (through the class: `#[Groups]`, `#[SerializedName]`, encoders), `ctx.deserialize::<T>(data, class, format, groups)` |
| Cache | `ctx.cache("cache.app")`: `get`, `set(key, &v, ttl)`, `set_tagged` / `invalidate_tags` (tag-aware pools), `delete`, `clear`, `get_or_compute(key, ttl, \|\| ..)` (not stampede-protected); any Symfony pool, shared with PHP |
| Events from Rust | `ctx.dispatch_event("App\\Event\\X", &payload)` / `dispatch_event_as::<T>`: denormalized into the class, dispatched (PHP and Rust listeners run), returned after dispatch |
| Console commands | `#[command(name = "app:rust-report", description = .., args = ["month", "year?=2026"], options = ["format=text", "shout\|s"])] fn(args: CommandArgs, ctx: &Ctx) -> Result<i32, CommandError>`; registered as lazy Symfony commands (in `bin/console list`); output is written when the command ends |
| DBAL | `ctx.dbal()`: `execute(sql, &params)`, `fetch_all::<T>`, `fetch_one`, `transaction(\|tx\| ..)` (commit on `Ok`, rollback on `Err`/panic) on Doctrine's `Connection` (`oxidize.dbal_connection`, default `doctrine.dbal.default_connection`): in mode A the same connection and transaction as PHP; in mode B `transaction()` returns an error |
| Twig | `ctx.render("page.html.twig", &context)` with the app's environment (globals, extensions, `#[rust_fn]` filters) |
| Native first | `<Trait>Service` resolves a Rust implementation (e.g. from a Weld container through `Natives`) before the PHP proxy; `#[rust_service]`s answer for their PHP interface id without a PHP round trip |
| Shared state | `oxidize::shared` get/set/update/increment with TTL, and `Oxidize\Shared` from PHP: one store in a named POSIX shared memory segment (`OXIDIZE_SHARED_NAME`, default `/oxidize`; `OXIDIZE_SHARED_MODE` for permissions) for every process of the app — php-fpm workers, CLI crons, Messenger consumers, RoadRunner/Swoole workers, the mode B server — and for both languages. Locks survive killed processes; a segment with another layout is refused. In Docker each container has its own IPC namespace and `/dev/shm`: processes share the store within a container; across containers (e.g. web and a Messenger consumer) put them in one namespace (`--ipc=shareable` on one, `--ipc=container:<name>` on the others; Compose `ipc: "service:web"`, Kubernetes: containers of one pod), otherwise each container silently gets its own store. All processes need access to the segment: same uid, or `OXIDIZE_SHARED_MODE=0660` with a common group. Default /dev/shm is 64 MB; the default store takes ~34 MB. Rust statics are per process in mode A: use this for state that must be consistent |
| Threads | handlers may use `std::thread`/rayon freely (see `/rust/stats-parallel`); the PHP engine is only entered from the PHP thread, enforced at runtime |
| Safety | panics are caught at every entry point and become PHP exceptions; no PHP exception is left pending in native code |

## Gradual migration: mode A, then mode B

PHP app -> **PHP + Rust (mode A)** -> **Rust + PHP (mode B)** -> pure Rust.

- **Mode A**: the extension runs inside php-fpm; Symfony stays the front.
- **Mode B**: `oxidize-server` (axum) is the front and serves every Rust route
  natively, with the Rust listeners around it; unknown paths go to php-fpm
  over FastCGI. A native route runs in a **request scope** (below): one real
  Symfony request held open for the whole Rust request, so the firewall,
  `#[is_granted]` and every `ctx.service(..)` / `ctx.session()` call share one
  container, user, session and transaction; Set-Cookie from PHP is added to the
  native response. Without a scope (per-call path, see below) a guarded route
  is authorized by a replay of the request (no body, same cookies/credentials)
  with an internal secret, and each PHP call is its own internal request with
  the same credentials. Either way Symfony's 401/403/redirect is relayed as
  is. External `x-oxidize-*` headers and `/_oxidize/*` are refused.

PHP behind the mode B server is either **php-fpm** over FastCGI, or **embedded**
in the server process (`oxidize-embed`, libphp8.4-embed, server feature `embed`,
`OXIDIZE_PHP=embed`): one PHP thread boots the Symfony kernel once and serves
fallback requests, authorization replays and service calls in-process, with
the Oxidize module registered statically (no `.so`). Fatal errors fail only
their request (the engine restarts); session state is reset between requests.
With a ZTS libphp (`docker/embed-zts.Dockerfile`) it is a **pool of PHP threads**,
one booted kernel each (`OXIDIZE_PHP_THREADS`, default one per CPU); with an NTS
libphp it is one thread, so PHP work is serialized (~230 µs per hello request).

**Request scopes.** A native route keeps one real Symfony request open for the
whole Rust request: the firewall, session and `access_control` run once for the
real path, `#[is_granted]` is checked once, and every PHP call of the handler
(services, session, user, DBAL) hits the same container, request, session and
transaction. At the end `kernel.response` and `kernel.terminate` run and
Set-Cookie is relayed. The scope opens lazily, on the handler's first PHP call
(or the authorization of a guarded route): a handler that never calls PHP never
takes a PHP worker. Multipart uploads, form posts and raw bodies reach PHP as
in the original request.

- *Embedded PHP*: the scope holds one thread of the pool; services are reset
  and the thread goes back to the pool at the end. `make oxidize-scope` runs
  the E2E.
- *php-fpm*: the scope holds one FastCGI request, used as a duplex channel
  (`crates/oxidize-server/src/fpm_scope.rs`; the bundle's `FpmScopeListener`
  turns it into the real request before the router and the firewall run). It
  needs `OXIDIZE_SERVICE_SECRET` and holds **one php-fpm worker for the whole
  native request**, so it is bounded: `OXIDIZE_FPM_SCOPES` scopes at once
  (default 16, `0` turns scopes off; keep it below `pm.max_children` so
  fallback, proxied and per-call requests always find a worker),
  `OXIDIZE_SCOPE_OPEN_TIMEOUT_MS` to get a slot, a worker and through the
  firewall (default 5000), and `OXIDIZE_SCOPE_MAX_MS` for a whole scope (default
  30000): then the connection is cut, PHP ends the request (an open
  transaction is rolled back with the connection) and later calls of the
  handler fail. Set php-fpm's `request_terminate_timeout` above
  `OXIDIZE_SCOPE_MAX_MS` as the last line of defence (`max_execution_time`
  does not count the time PHP waits for Rust). Inside a scope the response
  headers are already sent, so PHP's native session runs with
  `session.use_cookies=0` (Symfony's session listener sets the cookie on the
  Response, which is relayed) and a session id cannot be regenerated mid-scope.
  A demo handler with 7 PHP calls takes 12.6 ms per request in a scope and
  34 ms on per-call requests (sequential curl, same container).
  `make oxidize-mode-b` runs the same scope checks over php-fpm.
- *Per-call fallback*: when a scope cannot be opened (all slots busy past the
  open timeout, php-fpm unreachable, an older bundle without
  `FpmScopeListener`, output sent before the scope opened) the request runs as
  before: the authorization replay, then one internal request per PHP call.
  It never waits on a held worker, so a busy pool degrades instead of
  deadlocking; the server logs it (`request scope unavailable`). DBAL
  transactions are refused there.

**PHP control.** `reset_services`, `reboot_kernel`, `clear_cache`, `opcache_reset`
and `restart_engine` roll across the pool without failing requests:
`POST /_oxidize/admin/php/{op}` with `OXIDIZE_ADMIN_SECRET` (over php-fpm:
`OXIDIZE_FPM_PID_FILE`, reload with USR2).

The handlers are the same code in both modes. The demo compiles one
`handlers.rs` into the extension (`src/lib.rs`) and into the server binary
(`src/bin/oxidize-demo-server.rs`). `tests/mode_b_e2e.sh` runs both together
(native routes, PHP fallback, security, services in both directions).

Moving a service: implement the PHP interface in Rust with `#[rust_service]`;
callers on both sides stay unchanged.

## Benchmark

`bench/run.sh`: nginx + php-fpm + opcache, `APP_ENV=prod`, the same app, 4 CPUs,
wrk with 8 connections, 3 interleaved rounds (median). Twin routes produce
identical output (tested).

| endpoint | req/s | p50 ms |
|---|---:|---:|
| PHP hello JSON | 1378 | 3.91 |
| Rust hello JSON | 1418 | 3.64 |
| PHP stats over 200k rows | 68 | 107.9 |
| Rust stats over 200k rows | 351 | 13.9 |

Rust helps when a request does real CPU work (5.2x throughput, 7.8x lower
median here). For trivial or database-bound routes it doesn't matter either
way: the bridge itself costs about 5 µs per call (`Kernel::handle` in a CLI
loop), and a full Symfony request takes about 120 µs in-process for both
twins. The first single-round run suggested 0.8 ms of overhead; that was noise
on a shared machine, hence the interleaved rounds. p99 is still noisy.

## Big files: CSV and XLSX

Where Rust pays off most in an existing Symfony app. `bench/files.sh` runs the
same jobs through the demo app (nginx + php-fpm + opcache, prod, 4 CPUs), one
request at a time, after checking that both sides produce the same result
(identical CSV reports, XLSX with the same rows):

| job | PHP | Rust | |
|---|---:|---:|---:|
| CSV report, 1M rows / 46 MB upload | 2.1 s (fgetcsv) | 0.25–0.8 s (PHP controller passes the upload's path) | ~3–8x |
| CSV report, same file as raw body | — | 0.35–0.46 s (fast route, no PHP) | |
| XLSX export, 100k rows | 7.3–7.9 s, **351 MB** (PhpSpreadsheet) | 0.35 s (rust_xlsxwriter) | ~21x |
| XLSX export, 1M rows | (not run: minutes, GBs) | 3.9–4.1 s, 24 MB file | |

Ranges are over runs on a shared machine (load average 8–30). PHP peak memory
is `memory_get_peak_usage()`; Rust memory is not counted by PHP.
The rule that makes this work: **pass paths or raw bytes, not data**. A PHP
controller hands Rust the upload's temp path (`$rust->csvReport($file->getPathname(), ...)`),
Rust reads and writes files itself and returns a small result or the file
bytes; converting a large array between PHP and Rust would cost ~0.3 ms per
1000 rows.

## Mode A fast path

`#[route("/api/x", fast)]` routes are answered inside php-fpm **before Symfony
boots** (one call in the Symfony Runtime closure of `public/index.php`, see
`Oxidize\Bundle\FastPath\FastPath`):

- no PHP call: Symfony never boots; Rust listeners still run;
- the handler calls PHP (`#[inject]`, `ctx.service()`, `ctx.session()`):
  the kernel boots lazily, once, and every PHP call of that request shares one
  container, one Request and one session;
- `#[is_granted]`: the request goes through Symfony's router and firewall up to
  `AuthorizeListener`, which answers with the user, or Symfony answers 401 /
  403 / login redirect, sent as is; `ctx.current_user()` on an unguarded fast
  route runs the firewall on demand;
- wrong method or no match: the normal Symfony path, unchanged.

Which routes are fast is a per-endpoint mapping, in code or in config:

```yaml
oxidize:
    fast_routes: ['rust_stats*']      # Rust routes by name or glob (or #[route(.., fast)])
    replace:                          # a Symfony route served by a Rust handler instead
        legacy_greet: rust_greet      # of its PHP controller; remove the line to switch back
```

A cache warmer compiles the selection into a table of Symfony's compiled route
regexes (`oxidize_fast_routes.php`), so requirements, defaults and URL decoding
match Symfony's router; routes with host/scheme/condition stay on Symfony.
`replace` also applies on the normal path (a listener right after the router).
Fast responses carry `x-oxidize-fast: 1`.

Symfony's own request/response listeners (CORS, locale, profiler, exception
handling) do not run for fast routes, which is why it is opt-in per route.
Measured (nginx + php-fpm, 4 CPUs, `BENCH=1 tests/fastpath_e2e.sh`):

| route | req/s | p50 |
|---|---:|---:|
| PHP controller | ~2800 | 2.8 ms |
| Rust route, normal path | ~2900 | 2.7 ms |
| Rust route, fast path, no PHP | ~8200 | 0.9 ms |
| Rust route, fast path, one PHP service | ~4000 | 2.0 ms |

## State and consistency: what sees what

| State | Mode A (php-fpm) | Mode B (Rust front) | Embedded / FrankenPHP |
|---|---|---|---|
| Session, user, request attributes (`ctx.session()`...) | live, same request object: each side sees the other's writes immediately | request scope (php-fpm worker held for the native request): live, the same Symfony request. Per-call fallback: through internal requests with the same cookies; ordered within a handler | live |
| In-memory state of a PHP service during a request | same instance, visible | request scope: same instance. Per-call fallback: **lost between calls** (each call is a fresh PHP request) | same instance within a request |
| Rust statics / `OnceLock` caches | **one copy per php-fpm worker**, lost on worker recycling | one process: truly shared | one process: truly shared |
| `oxidize::shared` / `Oxidize\Shared` | one store for all workers and both languages | process memory, same API | process memory, same API |
| Database | via PHP services (Doctrine) or Rust (sqlx); separate connections | same; a Doctrine transaction spans `ctx.dbal()` calls in a request scope only | same |

Rules of thumb: anything that must be consistent goes to `oxidize::shared`, the
database or Redis, not to Rust statics, so the code behaves the same before and
after you flip from mode A to mode B. In mode B without request scopes, keep
chatty or transactional PHP calls out of native routes (or move that use case to
Rust as a whole).

### Edge cases worth knowing

- PHP `[]` is both an empty list and an empty map: accepted as either.
- JSON-encoding a float like `35.0` in PHP yields `35`; types survive the
  PHP <-> Rust boundary itself (no JSON there), but not a `json_encode` round trip.
- PHP exceptions reach Rust as `ServiceError::Call` with `Class: message` text,
  not as typed errors.
- A PHP fatal error while Rust frames are on the stack longjmps over them:
  their destructors don't run (leak; formally UB). Avoid fatals in PHP code
  called from Rust (e.g. memory_limit in a loop).
- Panics are caught at every entry point; a panic inside `Drop` during
  unwinding still aborts the process.
- Never start threads or a tokio runtime in MINIT (before php-fpm forks);
  start them lazily per worker. Never call PHP from a thread you spawned
  (refused at runtime) or from inside `shared::update` (refused).
- Rust memory is not counted in PHP's `memory_limit`.
- Deploy the `.so` and the Symfony cache together; in debug mode the cache
  rebuilds itself when the Rust registry changes (`RustRegistryResource`).
- Native PHP sessions lock per user: parallel requests of one user serialize,
  and a mode B handler with many session calls takes the lock many times.

## Runtimes

The same NTS `.so` runs under every long-running PHP runtime we tried; each has
a reproducible E2E (`make oxidize-runtimes` runs them all, about 2 minutes;
image `docker/runtimes.Dockerfile`). The HTTP runtimes pass the same 12 checks as
FrankenPHP (Rust routes and listeners, `#[is_granted]`, services both ways, Twig
+ `#[rust_fn]`, threads, session both ways and not leaked, binary bodies).
Numbers below are from one dev machine (Docker Desktop, WSL2), PHP 8.4.28.

| Runtime | Status | Test |
|---|---|---|
| php-fpm (mode A), CLI, embed, FrankenPHP classic + worker | works | `make check`, `make oxidize-frankenphp` |
| Swoole 6.1.4 via `runtime/swoole` 1.0 | works, with caveats | `make oxidize-swoole` |
| RoadRunner 2025.1.5 via `runtime/roadrunner-symfony-nyholm` 1.0 | works | `make oxidize-roadrunner` |
| Messenger worker (`messenger:consume`, Redis transport) | works | `make oxidize-messenger` |
| Cron-style console runs, Symfony Scheduler | works | `make oxidize-scheduler` |
| php-fpm long run, `pm.max_requests=500` | works | `make oxidize-fpm-longrun` |

**Swoole** (`public/swoole.php`; `SWOOLE_WORKERS`, `SWOOLE_HOOKS=all`).
12/12 checks; the shared store counts 200/200 increments over 4 workers.
- Rust code is invisible to Swoole's scheduler: a blocking Rust call blocks its
  worker (a 1 s `thread::sleep` delayed another request by ~0.9 s, with or
  without hooks). Keep long Rust work off the request path or use more workers.
- `runtime/swoole` enables no coroutine hooks, so a worker runs one request at
  a time. With `SWOOLE_HOOK_ALL`, PHP called from Rust may yield its coroutine
  (e.g. `usleep`, sockets) while Rust frames sit on that coroutine's stack; this
  works (10 parallel Rust -> PHP calls of 300 ms: 3.0 s without hooks, 0.33 s
  with, all answers correct). But Symfony's per-worker services are then shared
  by interleaved requests: `ctx.current_user()` read after such a yield returned
  *another request's user* (reproduced in the test), and the same holds for
  `ctx.session()` and `ctx.attributes()`. Values passed in the call
  (`Request.user`, parameters, body) stay correct. Symfony itself is not
  coroutine-safe; run Symfony on Swoole without hooks.
- The PHP-thread check passes for coroutines (they run on the PHP thread) and
  still refuses PHP calls from threads Rust spawned. That refusal currently
  reads "service ... is not exposed to Rust" rather than naming the thread.
- `runtime/swoole` 1.0 drops `PHP_AUTH_USER`, so HTTP basic auth never
  authenticates; the demo fills it in from `Authorization`
  (`App\EventListener\BasicAuthHeaderListener`). Not an Oxidize issue.

**RoadRunner** (`tests/roadrunner.rr.yaml`). 12/12 checks; 8000 requests over 4
workers, 0 errors, worker RSS ~44 MB each after warm-up and flat (178 -> 180 MB
total; a separate 20k-request run stayed at 44-45 MB per worker). rr starts
workers with exec, not fork, so the shared store needs the named segment: 200/200
across workers now, 50/200 (one worker's share) with the earlier anonymous
mapping. `max_jobs=50` recycles workers after 53-57 jobs (rr's limit is soft);
Rust statics restart with each worker.

**Messenger worker.** A PHP controller dispatches `RuntimeJob`s to Redis; a
separate `messenger:consume` process handles them in a Rust `#[message_handler]`
that records results through a PHP service (SQLite). 1000 messages, every result
checked; consumer RSS 38 MB after 100 messages and after 1000 (no growth). A
handler returning `Err` is retried by Messenger's retry strategy (succeeded on
attempt 3); always-failing and panicking messages are retried 3 times and land
in the failure transport, and the same process keeps handling messages. Rust
statics live as long as the consumer process (until `--limit`, `--time-limit`
or `--memory-limit` restarts it). The web and consumer containers share one IPC
namespace (`--ipc=shareable` / `--ipc=container:`), and the web process reads the
count the Rust handler keeps in `oxidize::shared` (1002 of 1002 handled
messages). Without the shared namespace the same check reads 0 and fails
(`SHARED_IPC=0 tests/messenger_e2e.sh`).

**Cron and Scheduler.** 24 runs of a console command calling a `#[rust_fn]` and a
`#[rust_service]` (20 in a loop, 4 overlapping), all results correct; with the
named segment they also share one `Oxidize\Shared` counter (1..24). A
`RecurringMessage::every('1 second')` handled in Rust ran 9 times in a 10 s
`messenger:consume scheduler_default` run (median gap 1.01 s).

**php-fpm long run** (8 workers, opcache, prod). 50,000 requests (Rust routes,
PHP routes using Rust services, Twig, Rust -> PHP calls, shared-store writes) in
~22 s: 0 failed, 0 non-2xx; worker RSS median 23 MB, peak 29 MB; master 8-9 MB.
All 6250 shared-store increments survived constant worker recycling, while a
Rust static never exceeded 500 (one worker's lifetime); without recycling the
same static reached ~1100. Without recycling, 16,000 more requests left every
worker's RSS unchanged (within 70 kB), so no per-request leak shows.

Across runtimes:
- Rust statics are per process everywhere except FrankenPHP and mode B (one
  process); use `oxidize::shared`, a database or Redis for consistent state.
- The named shared segment lives in `/dev/shm`, one per IPC namespace: processes
  share it within one container; separate containers need one namespace
  (`--ipc=shareable` + `--ipc=container:<name>`), or each gets its own store
  with no error.
- The mode A fast path applies where every request starts a script (php-fpm,
  FrankenPHP classic). Long-running workers boot the kernel once, so fast routes
  go through the normal Symfony path there (same answers, checked under RR).

## Limits

- Data crosses the boundary as values (arrays/JSON-like), not live objects:
  no Doctrine entities with lazy loading on the Rust side.
- Every call pays for conversion; move coarse-grained work, not getters called
  thousands of times in a loop. Values are read from and written to zvals
  directly (no JSON); in a CLI loop a 1000-row argument costs about 50 µs and
  a 1000-row result about 90 µs (PHP's own `json_decode` of the same rows: 240 µs).
- Rust code that opens its own DB connection runs outside Doctrine's transaction;
  `ctx.dbal()` runs on Doctrine's connection instead (shared transaction in mode A
  and in mode B request scopes).
- The extension must be loaded when the container is compiled (Messenger
  handlers, listeners and Rust services are discovered at compile time).
- Tested on NTS PHP 8.4 (php-fpm, CLI, embed, Swoole, RoadRunner, Messenger and
  Scheduler workers) and ZTS PHP 8.4 on FrankenPHP, in classic and worker mode;
  see "Runtimes". The .so must be built for the same flavour (NTS vs ZTS).
- Mode B: Symfony's own kernel listeners run once per request scope (around the
  scope, not the Rust handler) and not at all on the per-call path, where
  `#[is_granted]` costs one extra PHP round trip (the authorization replay)
  and `ctx.attributes()` is refused (in a scope it reaches the attributes of
  the scope's Symfony request). Over php-fpm a request scope holds a php-fpm
  worker while the Rust handler runs, including its non-PHP work: size
  `pm.max_children` for that, keep `OXIDIZE_FPM_SCOPES` below it, and do not
  make a native handler wait on a request to the same php-fpm pool (it can
  only wait until `OXIDIZE_SCOPE_MAX_MS`). Code that reads `php://input`
  directly inside a php-fpm scope blocks (use `$request->getContent()`). Rust
  console commands run in PHP's CLI (`bin/console` with the extension), not in
  the server.

## Layout and tests

`crates/oxidize` (transport-agnostic API), `crates/oxidize-macros`,
`crates/oxidize-php` (extension glue), `bundle/` (Symfony bundle),
`examples/demo-app` (Symfony 7.4 + `rust/` extension crate), `bench/`.

```bash
make dev            # demo app on :8000; Rust changes are rebuilt and live in ~3-4 s
make image          # dev image: PHP 8.4 headers + Rust (from the repo root)
make check          # Rust tests, bundle PHPUnit, demo E2E with the extension, Weld tests
make oxidize-runtimes  # Swoole, RoadRunner, Messenger, cron/Scheduler, long php-fpm run
oxidize/bench/run.sh
```
