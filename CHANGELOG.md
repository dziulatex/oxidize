# Changelog

All notable changes to Oxidize and Weld. Versions follow
[Semantic Versioning](https://semver.org/); before 1.0, a minor version may
break the API (listed under **Breaking** in each release).

## 0.1.1 — 2026-12-09

### Security
- serde_json 1.0.157 in every lockfile: 1.0.154 could overflow the stack
  parsing a JSON value from untrusted input (RUSTSEC-2026-0650; the mode B
  server parses JSON from requests and from PHP) and skipped JSON validation
  deserializing a `RawValue` from a map (RUSTSEC-2026-0649).

### Fixed
- Weekly fuzzing in CI: fuzzers are built for the host target (a prebuilt
  musl `cargo-fuzz` built them for musl, where sanitizers can't link); the
  `router` target compiles against the current `Config`; its oracle accepts
  the server's own `x-oxidize-protocol` header (and only the server's value).
  CI now checks on every push that the fuzz targets compile.
- Release workflow: frees runner disk before testing the twelve builder
  images, one failed image push no longer cancels the others, and a manual
  dry run (`workflow_dispatch`) tests without publishing. The builder image
  retries package installation when a mirror fails.

### Documentation
- Every benchmark re-measured at 0.1.0 on a quiet machine
  ([docs/oxidize/benchmarks.md](docs/oxidize/benchmarks.md)); the mode B
  headline is ~27k vs ~1.3k req/s.
- The Symfony Demo case study re-measured after the five bugs it found were
  fixed: parity 85/0/0, its G2 workaround removed.

## 0.1.0 — 2026-12-04

First public release. **Experimental:** tested end to end in CI and locally,
not yet used in production.

### Oxidize

**Mode A — Rust inside the Symfony app** (ext-php-rs extension + bundle)
- `#[route]` handlers served by Symfony's router, with typed placeholders,
  `#[is_granted]`, a fast path that answers before Symfony boots, and
  `oxidize.replace` to swap a PHP route for a Rust one.
- Rust services and functions for PHP (`#[rust_service]`, `#[rust_fn]`),
  Messenger handlers, kernel listeners and console commands written in Rust.
- PHP services from Rust (`#[php_service]` proxies) and request state: session,
  user, flash, `is_granted`, cache, Twig; opt-in Validator, Serializer, events
  and DBAL (`oxidize.state_ops`).
- Shared store (`oxidize::shared` / `Oxidize\Shared`) across php-fpm workers,
  CLI and the mode B server, with robust locks on Linux.
- PHP fatal errors and `exit()` under Rust frames unwind the Rust frames
  (destructors run) and then reach PHP unchanged.
- Symfony web profiler panel for every PHP <-> Rust crossing.

**Mode B — a native Rust server in front** (PHP as fallback)
- php-fpm (FastCGI) or embedded PHP (thread pool, ZTS).
- Request scopes: one Symfony request per native request, so PHP calls share
  the request, session, user and Doctrine transaction; scope policy
  (`scope = "required"`), early end (`ctx.end_php_scope()`), session migration
  and `php://input` inside scopes; Symfony's caching headers relayed.
- Security: authenticated scope frames (nonce, sequence numbers), Symfony's
  `access_control` exported to and enforced by the server, route-bound
  authorization replay with an HMAC grant, method-override refusal, internal
  secrets stripped from PHP's view, real client address, resource limits
  (requests, connections, bodies, timeouts, uploads). Two independent security
  reviews; every finding fixed with a test that tries the attack.
- Operations: admin listener (`OXIDIZE_ADMIN_LISTEN`) with health checks,
  Prometheus metrics and the PHP control endpoint; structured logs (`tracing`,
  text or JSON) with request ids passed to Symfony; graceful shutdown;
  bundle/server protocol handshake that refuses mismatched deployments.

**Building and deploying**
- Builder image for PHP 8.2–8.4 (NTS, ZTS, Debian, Alpine/musl), a Dockerfile
  stage for production php-fpm images, and a reusable GitHub Action.
- Tested on PHP 8.2, 8.3 and 8.4; Linux and macOS; php-fpm, CLI, FrankenPHP
  (classic and worker), Swoole, RoadRunner, embedded PHP. PHP 8.1 and older are
  refused at build time; Windows is not supported.
- Case study: four endpoints of the official Symfony Demo ported, with parity
  tests and measurements ([docs/case-study-symfony-demo.md](docs/case-study-symfony-demo.md)).

### Weld

- Symfony-7.4-style dependency injection compiled at build time: autowiring,
  aliases, tags, tagged iterators and locators (lazy), decorators, bindings,
  expressions, bundles, autowiring by generic arguments (`dyn Handler<A>` vs
  `dyn Handler<B>`), `debug:container` / `debug:autowiring`.
- weld-orm: a Doctrine-compatible data mapper (unit of work, identity map,
  repositories); weld-messenger: Symfony Messenger for Rust, wire-compatible
  with PHP (same queues, same envelope format).

### Known limits

See [docs/oxidize/limits-and-edge-cases.md](docs/oxidize/limits-and-edge-cases.md)
and [docs/weld/limitations.md](docs/weld/limitations.md). Deploy the bundle and
the mode B server from the same release: they check each other's protocol
version and refuse to run mismatched.
