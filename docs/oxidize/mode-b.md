# Mode B: the Rust server in front

In mode B `oxidize-server` (axum) is the front. It serves every Rust route
natively (a **native route**), with the Rust listeners around it; unknown paths go
to PHP. A native route that calls PHP runs in a **request scope** (below): one
real Symfony request held open for the whole Rust request, so the firewall,
`#[is_granted]` and every `ctx.service(..)` / `ctx.session()` call share one
container, user, session and transaction; Set-Cookie from PHP is added to the
native response.

Without a scope (the per-call path, below) a guarded route is authorized by a
replay of the request (no body, same cookies/credentials) with an internal
secret, and each PHP call is its own internal request with the same credentials.
Either way Symfony's 401/403/redirect is relayed as is. External `x-oxidize-*`
headers and `/_oxidize/*` are refused. The full security model is in
[Security](security.md); health, metrics and logs in
[Observability](observability.md).

## Running it

Move the handlers into a module, add `oxidize-server` and `tokio` to the crate,
and a binary that calls
`oxidize_server::serve(oxidize_server::Config::from_env()?)`
([Getting started: next steps](getting-started.md#next-steps); example:
[`oxidize-demo-server.rs`](../../oxidize/examples/demo-app/rust/src/bin/oxidize-demo-server.rs)).
Main settings: `OXIDIZE_FRONT_CONTROLLER` (the app's `public/index.php`),
`OXIDIZE_FPM` (php-fpm address), `OXIDIZE_LISTEN`, and the same
`OXIDIZE_SERVICE_SECRET` as PHP.

## PHP behind the server: php-fpm or embedded

PHP behind the mode B server is either:

- **php-fpm** over FastCGI; or
- **embedded** in the server process (`oxidize-embed`, libphp8.4-embed, server
  feature `embed`, `OXIDIZE_PHP=embed`): one PHP thread boots the Symfony kernel
  once and serves fallback requests, authorization replays and service calls
  in-process, with the Oxidize module registered statically (no `.so`). Fatal
  errors fail only their request (the engine restarts); session state is reset
  between requests. With a ZTS libphp
  ([`docker/embed-zts.Dockerfile`](../../docker/embed-zts.Dockerfile)) it is a
  **pool of PHP threads**, one booted kernel each (`OXIDIZE_PHP_THREADS`, default
  one per CPU); with an NTS libphp it is one thread, so PHP work is serialized
  (~274 µs per hello request).

## Request scopes

A native route keeps one real Symfony request open for the whole Rust request:
the firewall, session and `access_control` run once for the real path,
`#[is_granted]` is checked once, and every PHP call of the handler (services,
session, user, DBAL) hits the same container, request, session and transaction.
At the end `kernel.response` and `kernel.terminate` run and Set-Cookie is
relayed.

The scope opens lazily, on the handler's first PHP call (or the authorization of
a guarded route, or of a request an `access_control` rule covers): a handler
that never calls PHP never takes a PHP worker. Multipart uploads, form posts and
raw bodies reach PHP as in the original request.

What the scope's Symfony request sees (route attributes, `_locale`, which response
headers reach the native response): [What Symfony's request in a scope sees](#what-symfonys-request-in-a-scope-sees).

### On embedded PHP

The scope holds one thread of the pool; services are reset and the thread goes
back to the pool at the end. The kernel and its Doctrine connections stay alive
between requests, so after every request (scoped or not) the glue rolls back any
transaction left open on an initialized `doctrine.dbal.*` connection (a handler
that panicked, hit `OXIDIZE_SCOPE_MAX_MS` or returned without commit; logged as
`the request left N transaction level(s) open`), as php-fpm does by closing the
connection with the request. Connections you create yourself are yours to clean
up (`ResetInterface`). `make oxidize-scope` runs the E2E.

There is no per-call fallback on the embedded pool: every scope waits at most
`OXIDIZE_SCOPE_OPEN_TIMEOUT_MS` (default 5000) for a free PHP thread, and then
the request is answered 503 with `Retry-After` (before the security review a
default scope waited as long as it took). A scope is ended after
`OXIDIZE_SCOPE_MAX_MS` (default 30000; later PHP calls fail with the time limit;
PHP code that is running is not interrupted, its thread goes back to the pool
when the call returns). At most `OXIDIZE_PHP_QUEUE` (default 1024) jobs wait for
a PHP thread (more are answered 503).

On the embedded transport `php://input` is empty, scoped or not: read the body
with `$request->getContent()` there.

### Over php-fpm

The scope holds one FastCGI request, used as a duplex channel
(`oxidize/crates/oxidize-server/src/fpm_scope.rs`; the bundle's
`FpmScopeListener` turns it into the real request before the router and the
firewall run). It needs `OXIDIZE_SERVICE_SECRET` and holds **one php-fpm worker
for the whole native request**, so it is bounded:

| Setting | Default | Meaning |
|---|---|---|
| `OXIDIZE_FPM_SCOPES` | 16 | scopes at once; `0` turns scopes off. Keep it below `pm.max_children` so fallback, proxied and per-call requests always find a worker |
| `OXIDIZE_SCOPE_OPEN_TIMEOUT_MS` | 5000 | time to get a slot, a worker and through the firewall |
| `OXIDIZE_SCOPE_MAX_MS` | 30000 | a whole scope; then the connection is cut, PHP ends the request (an open transaction is rolled back with the connection) and later calls of the handler fail |

These limits (and `OXIDIZE_PHP_QUEUE` for embedded PHP) apply to both
transports.

A cut scope never saves its session: its final response, with the session
cookie, cannot reach the client, so what the handler changed in the session is
discarded (`session_abort()`; the request carries `_oxidize_scope_aborted`;
before, a login in progress could move the session to an id the client never
learned). The same holds for a scope cut by the graceful shutdown and, on
embedded PHP, at `OXIDIZE_SCOPE_MAX_MS`. Set php-fpm's
`request_terminate_timeout` above `OXIDIZE_SCOPE_MAX_MS` as the last line of
defence (`max_execution_time` does not count the time PHP waits for Rust).

Sessions inside a scope:

- The response headers are already sent, so PHP's native session runs with
  `session.use_cookies=0` (Symfony's session listener sets the cookie on the
  Response, which is relayed).
- Session id changes work mid-scope: `$session->migrate()` / `regenerate()`
  (and so a login) go through the bundle's `ScopeSessionStorage`, which moves the
  data to a new id by hand (PHP refuses `session_regenerate_id()` once headers
  are sent), and the new cookie reaches the client.
- A lifetime passed to `migrate()` is not applied there (PHP refuses session ini
  changes after the headers; the cookie keeps `framework.session.cookie_lifetime`).

Request body: the FastCGI input is the scope's channel, so `php://` is replaced
for the request (`ScopeInputStream`): `php://input` reads the original body
(empty for multipart, as in PHP), other `php://` streams pass through to PHP's
own wrapper; only `php://filter/.../resource=php://input` still reads the
channel.

`make oxidize-mode-b` runs the same scope checks over php-fpm. Cost of a scope
versus per-call requests: [Benchmarks](benchmarks.md#mode-b-request-scopes).

### Per-call fallback

When a scope cannot be opened (all slots busy past the open timeout, php-fpm
unreachable, an older bundle without `FpmScopeListener`, output sent before the
scope opened) the request runs as before: the authorization replay, then one
internal request per PHP call. It never waits on a held worker, so a busy pool
degrades instead of deadlocking. The server logs it (`request scope unavailable
for route ..`, first and every 100th time; `FpmScopes::fallbacks()` counts them).

DBAL transactions are refused there, and session/service state is not shared
between calls, so behaviour depends on load. Symfony's own kernel listeners do
not run on the per-call path, where `#[is_granted]` costs one extra PHP round
trip (the authorization replay).

The internal requests' headers reach the native response as a scope's do
(`Set-Cookie`, Symfony's `Cache-Control` decision merged into the handler's,
`Expires`, `Pragma`, `Vary`), and whenever PHP set a cookie the handler's
`Cache-Control` gets `max-age=0, must-revalidate, private` merged in (before,
only `Set-Cookie` was relayed, so a `public, s-maxage=..` page could be cached by
a CDN together with a session cookie, and saturating the scopes forced that
path).

## What Symfony's request in a scope sees

The scope's Symfony request carries the native route's name (`_route`), its path
parameters as attributes and `_route_params` (so `{_locale}` sets the request
locale through Symfony's `LocaleListener`), as if the router had matched it.
`_`-prefixed placeholders of a Rust route (`{_locale}`) reach the handler in
both modes (mode A passes the route's own placeholders, not Symfony's or
Oxidize's `_` defaults).

When the scope ends, these headers of Symfony's final response (after
`kernel.response`) reach the native response:

- every `Set-Cookie`;
- `Cache-Control` whenever a listener changed it from the empty scope response's
  default `no-cache, private` (the session listener's `max-age=0,
  must-revalidate, private` for a response that used the session or the user).
  It is merged into the handler's value as Symfony's listener would change the
  handler's own response in mode A: Symfony's directives win, `public` and
  `private` exclude each other, the handler's other directives stay. So a
  handler's `public, s-maxage=10` becomes `max-age=0, must-revalidate, private,
  s-maxage=10` and no shared cache stores a user's page. A handler cannot opt
  out with `Symfony-Session-NoAutoCacheControl` in mode B;
- `Expires` and `Pragma` (replacing the handler's);
- `Vary` (merged with the handler's).

Every other header of the native response is the handler's. Over php-fpm the
scope's response does not send its headers a second time
(`ScopeStreamResponse`; Symfony 7.4 deprecates that, Symfony 8 warns).

Symfony's own kernel listeners run once per request scope (around the scope, not
the Rust handler).

## Scope policy: fallback or required

Whether a native route may run on the per-call fallback is a choice per route
and globally:

- `#[route("/checkout", scope = "required")]` opens the scope *before* the
  handler runs (so a handler that never calls PHP still takes a worker) and
  never falls back. When no scope can be opened (all slots busy past
  `OXIDIZE_SCOPE_OPEN_TIMEOUT_MS`, php-fpm unreachable, an older bundle, scopes
  off) the client gets **503 with `Retry-After: 1`** and the handler does not
  run. Symfony's own refusal (401, 403, redirect from the firewall or
  `access_control`) is relayed as for a guarded route. Logged as `route ..
  requires a request scope and none could be opened` (first and every 100th
  time); counted by `oxidize_server::scope_refusals()` and
  `FpmScopes::refused()`.
- `scope = "fallback"` keeps today's behaviour for that route whatever the
  global policy.
- `OXIDIZE_SCOPE_POLICY=fallback` (default) or `required` applies to routes
  without `scope = ..`.

Without `scope = "required"` a route may run on the per-call fallback under
load. The attribute is ignored in mode A (a handler always runs inside its PHP
request there).

## Ending a scope early

`ctx.end_php_scope()` finishes the Symfony request in the middle of the handler:
`kernel.response` runs (the session is saved; its cookie is still added to the
native response), then `kernel.terminate`, and the php-fpm worker (or the
embedded PHP thread) and the scope slot are free again while the handler goes on
with non-PHP work.

- An open DBAL transaction is rolled back, as at the end of any PHP request;
  commit it first.
- Every PHP call after it (services, session, user, `is_granted`, DBAL, also in
  Rust response listeners) fails with `the PHP request scope was ended by
  ctx.end_php_scope()`; a new scope is never opened, so a handler sees one PHP
  request at most.
- A second call is a no-op; so is a call on a route that never called PHP (no
  worker is taken afterwards either), and in mode A.
- On the per-call fallback it holds no worker, but later PHP calls fail the same
  way, so the handler behaves the same under load.

Over php-fpm a request scope holds a php-fpm worker while the Rust handler runs,
including its non-PHP work unless the handler calls `ctx.end_php_scope()`: size
`pm.max_children` for that, keep `OXIDIZE_FPM_SCOPES` below it, and do not make a
native handler wait on a request to the same php-fpm pool (it can only wait
until `OXIDIZE_SCOPE_MAX_MS`).

## PHP control

`reset_services`, `reboot_kernel`, `clear_cache`, `opcache_reset` and
`restart_engine` roll across the pool without failing requests:
`POST /admin/php/{op}` on the [admin listener](observability.md#admin-listener)
(`OXIDIZE_ADMIN_LISTEN`) with `OXIDIZE_ADMIN_SECRET` in `x-oxidize-admin` (over
php-fpm: `OXIDIZE_FPM_PID_FILE`, reload with USR2).

**Moved:** it used to be `POST /_oxidize/admin/php/{op}` on the public port,
where behind a reverse proxy every client shares the proxy's address and anyone
could trigger the [lockout](security.md#smaller-hardening) for the operator;
`OXIDIZE_ADMIN_PUBLIC=1` keeps that public endpoint for now (deprecated, logged
at startup). Without `OXIDIZE_ADMIN_LISTEN` the control endpoint is not served
(also logged).
