# Limits and edge cases

## Limits

- Data crosses the boundary as values (arrays/JSON-like), not live objects: no
  Doctrine entities with lazy loading on the Rust side.
- Every call pays for conversion; move coarse-grained work, not getters called
  thousands of times in a loop. Values are read from and written to zvals
  directly (no JSON); in a CLI loop a 1000-row argument costs about 50 µs and a
  1000-row result about 90 µs (PHP's own `json_decode` of the same rows: 240 µs).
- Rust code that opens its own DB connection runs outside Doctrine's
  transaction; `ctx.dbal()` runs on Doctrine's connection instead (shared
  transaction in mode A and in mode B request scopes).
- The extension must be loaded when the container is compiled (Messenger
  handlers, listeners and Rust services are discovered at compile time).
- PHP 8.2+ on Linux and macOS; the `.so` must be built for the same PHP version
  and flavour (NTS vs ZTS) it is loaded into. What is tested where:
  [Platforms](platforms.md).
- Mode B: Symfony's own kernel listeners run once per request scope (around the
  scope, not the Rust handler) and not at all on the per-call path, where
  `#[is_granted]` costs one extra PHP round trip (the authorization replay) and
  `ctx.attributes()` is refused. Over php-fpm a request scope holds a php-fpm
  worker while the Rust handler runs, unless the handler calls
  `ctx.end_php_scope()`. Without `scope = "required"` a route may run on the
  per-call fallback under load. Details and sizing:
  [Mode B](mode-b.md#ending-a-scope-early).
- Rust console commands run in PHP's CLI (`bin/console` with the extension), not
  in the mode B server.

## Edge cases worth knowing

- PHP `[]` is both an empty list and an empty map: accepted as either.
- JSON-encoding a float like `35.0` in PHP yields `35`; types survive the PHP <->
  Rust boundary itself (no JSON there), but not a `json_encode` round trip.
- PHP exceptions reach Rust as `ServiceError::Call` with `Class: message` text,
  not as typed errors. A handler that propagates one with `?` answers a generic
  `500 {"error":"Internal Server Error"}`; the detail (SQL, file paths, internal
  endpoint replies) goes to stderr, i.e. the PHP or server log. The mode B server
  does the same for its own 502/500 answers (php-fpm unreachable, failed
  authorization replay, crashed handler task): the body is the reason phrase
  only. `OXIDIZE_DEBUG_ERRORS=1` in the process environment (not `.env`:
  Symfony's Dotenv does not `putenv`) puts the detail into the body, for local
  debugging only. An `HttpError` you build yourself keeps its message.
- A PHP fatal error (`E_ERROR`, `memory_limit`, `max_execution_time`) or `exit()`
  in PHP code called from Rust does not jump over the Rust frames. Every Rust ->
  PHP call runs inside `zend_try`; the call returns `ServiceError::Fatal`, the
  Rust frames unwind normally (destructors run, locks are released), and once the
  handler returns the extension hands the fatal error (or the exit) back to PHP.
  PHP's own handling is unchanged: the error log, shutdown functions, Symfony's
  500 page, the exit status, and the php-fpm worker serves the next request. The
  handler's own response is discarded, and after the failure every further PHP
  call from Rust fails at once with `ServiceError::Fatal` (the engine is only
  good for shutdown), so ignoring the error does not let Rust carry on. Nested
  calls (PHP -> Rust -> PHP -> Rust -> PHP) unwind level by level. Calling PHP
  yourself through ext-php-rs? Wrap it in `oxidize_php::fatal::guarded` (or use
  `fatal::call_method`); each guard costs about 30 ns. Not covered: a bailout
  raised by Rust's own code rather than by the PHP it calls (an immediate
  `memory_limit` error while Rust builds a PHP value; PHP 8.4.28+ delays it to
  the next PHP call, which is guarded): the error still reaches PHP, but the
  frames in between are not dropped. `make oxidize-fatal` tests it on nginx +
  php-fpm.
- Panics are caught at every entry point; a panic inside `Drop` during unwinding
  still aborts the process.
- Never start threads or a tokio runtime in MINIT (before php-fpm forks); start
  them lazily per worker. Never call PHP from a thread you spawned (refused at
  runtime) or from inside `shared::update` (refused).
- Rust memory is not counted in PHP's `memory_limit`.
- Deploy the `.so` and the Symfony cache together; in debug mode the cache
  rebuilds itself when the Rust registry changes (`RustRegistryResource`).
- Native PHP sessions lock per user: parallel requests of one user serialize, and
  a mode B handler with many session calls takes the lock many times.
- On Swoole with coroutine hooks, Symfony's per-worker services are shared by
  interleaved requests ([Swoole](deployment.md#swoole)).
