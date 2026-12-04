# Concepts: mode A, mode B, and what runs where

## Gradual migration

PHP app -> **PHP + Rust (mode A)** -> **Rust + PHP (mode B)** -> pure Rust.

- **Mode A**: the extension runs inside PHP (php-fpm, CLI, FrankenPHP, Swoole,
  RoadRunner); Symfony stays the front. Rust routes, services, listeners and
  Messenger handlers are compiled into a PHP extension
  ([ext-php-rs](https://github.com/extphprs/ext-php-rs)) and wired in by a bundle.
  Routing, the firewall, the profiler and the container keep working. Hot paths
  can skip the Symfony stack entirely ([fast routes](routes-and-handlers.md#fast-routes-mode-a)).
- **Mode B**: `oxidize-server` (axum) is the front and serves every Rust route
  natively (a **native route**), with the Rust listeners around it. Unknown paths
  fall back to PHP: php-fpm over FastCGI, or PHP embedded in the server process.
  A native route that calls PHP runs in a **request scope**: one real Symfony
  request held open for the whole Rust request. See [Mode B](mode-b.md).

The handlers are the same code in both modes. The demo compiles one
`handlers.rs` into the extension (`src/lib.rs`) and into the server binary
(`src/bin/oxidize-demo-server.rs`);
[`oxidize/tests/mode_b_e2e.sh`](../../oxidize/tests/mode_b_e2e.sh) runs both
together (native routes, PHP fallback, security, services in both directions).

Moving a service: implement the PHP interface in Rust with `#[rust_service]`;
callers on both sides stay unchanged. When nothing falls back to PHP any more,
delete PHP.

## What runs where

| | Mode A | Mode B |
|---|---|---|
| Front | Symfony (php-fpm, FrankenPHP, Swoole, RoadRunner) | `oxidize-server` (axum) |
| Rust routes | inside the PHP request, after Symfony's router and firewall; `fast` routes before Symfony boots | natively in the server; PHP only when the handler calls it (request scope) or a rule requires authorization |
| PHP routes | Symfony as usual | fallback: php-fpm over FastCGI, or embedded PHP |
| Rust -> PHP calls | in-process, same request | in the request scope (or per-call internal requests) |
| Rust console commands | `bin/console` with the extension | `bin/console` with the extension (not in the server) |
| Rust Messenger handlers | `messenger:consume` with the extension loaded | same |

## State and consistency: what sees what

| State | Mode A (php-fpm) | Mode B (Rust front) | Embedded / FrankenPHP |
|---|---|---|---|
| Session, user, request attributes (`ctx.session()`...) | live, same request object: each side sees the other's writes immediately | request scope (php-fpm worker held for the native request): live, the same Symfony request. Per-call fallback: through internal requests with the same cookies; ordered within a handler | live |
| In-memory state of a PHP service during a request | same instance, visible | request scope: same instance. Per-call fallback: **lost between calls** (each call is a fresh PHP request) | same instance within a request |
| Rust statics / `OnceLock` caches | **one copy per php-fpm worker**, lost on worker recycling | one process: truly shared | one process: truly shared |
| `oxidize::shared` / `Oxidize\Shared` | one store for all workers and both languages | process memory, same API | process memory, same API |
| Database | via PHP services (Doctrine) or Rust (sqlx); separate connections | same; a Doctrine transaction spans `ctx.dbal()` calls in a request scope only | same |

Rust statics are per process everywhere except FrankenPHP and mode B (one
process); this also holds for Swoole, RoadRunner and Messenger workers
([Runtimes](deployment.md#runtimes)).

Rules of thumb: anything that must be consistent goes to
[`oxidize::shared`](shared-store.md), the database or Redis, not to Rust statics,
so the code behaves the same before and after you flip from mode A to mode B. In
mode B without request scopes, keep chatty or transactional PHP calls out of
native routes (or move that use case to Rust as a whole).
