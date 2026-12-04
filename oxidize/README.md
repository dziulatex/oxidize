# Oxidize

**Write parts of your existing Symfony app in Rust, one route or service at a time.**

Laravel Rust asks you to rewrite your app. Oxidize doesn't: your Symfony 7.4 LTS
app keeps running, and selected controllers, services, Messenger handlers and
kernel listeners move to Rust. They are compiled into a PHP extension
([ext-php-rs](https://github.com/extphprs/ext-php-rs)) and wired in by a bundle.
Routing, the firewall, the profiler and the container keep working.

> **Status: experimental.** It works and is tested end to end (php-fpm, CLI,
> FrankenPHP, Swoole, RoadRunner, embedded PHP), but nobody runs it in
> production yet. Not on Packagist or crates.io yet; crate packages are
> `oxidize-core`, `oxidize-php`, ...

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

## Getting started

**[Getting started](../docs/oxidize/getting-started.md)** adds Oxidize to an
existing Symfony 7.4 app in six steps (about ten commands), checked end to end by
`make oxidize-onboarding`. The short version:

1. copy the starter crate: `cp -r oxidize/templates/app-crate rust`;
2. build the extension with the builder image (`ghcr.io/dziulatex/oxidize-builder:php8.4`);
3. load it with `extension=.../libapp_rust.so` in php.ini;
4. add the Git repository to Composer and `composer require oxidize/oxidize-bundle:dev-main`;
5. import the routes (`type: oxidize`) and expose PHP services with `#[AsRustService]`;
6. `debug:router | grep rust_` and `curl` the Rust routes.

## Two modes

- **Mode A**: the extension runs inside PHP; Symfony stays the front.
- **Mode B**: a native Rust server (`oxidize-server`) is the front and serves the
  Rust routes itself; everything else falls back to PHP (php-fpm or embedded).

The same handler code runs in both. See [Concepts](../docs/oxidize/concepts.md).

## Documentation

| Page | What is in it |
|---|---|
| [Getting started](../docs/oxidize/getting-started.md) | the crate, the build, the bundle and a first Rust route |
| [Concepts](../docs/oxidize/concepts.md) | mode A vs mode B, what runs where, state and consistency |
| [Routes and handlers](../docs/oxidize/routes-and-handlers.md) | `#[route]`, `#[is_granted]`, `#[rust_service]`, `#[rust_fn]`, listeners, fast routes |
| [Calling PHP from Rust](../docs/oxidize/calling-php-from-rust.md) | PHP services, session/user, state operations; Validator, Serializer, Cache, events, DBAL, Twig |
| [Messenger and commands](../docs/oxidize/messenger-and-commands.md) | `#[message_handler]`, `#[command]` |
| [Mode B](../docs/oxidize/mode-b.md) | the server, php-fpm vs embedded PHP, request scopes, scope policy, ending a scope early, PHP control |
| [Security](../docs/oxidize/security.md) | the mode B security model, `access_control` for native routes, secrets, resource limits |
| [Observability](../docs/oxidize/observability.md) | health, metrics, logs and request ids, graceful shutdown, the profiler panel |
| [Deployment](../docs/oxidize/deployment.md) | builder image, Dockerfile stage, GitHub Action, php-fpm settings, protocol versions, runtimes (Swoole, RoadRunner, FrankenPHP, workers) |
| [Shared store](../docs/oxidize/shared-store.md) | `oxidize::shared` / `Oxidize\Shared`: name, permissions, locks, Docker |
| [Platforms](../docs/oxidize/platforms.md) | PHP 8.2-8.4, Linux and macOS, native builds, what is tested where |
| [Limits and edge cases](../docs/oxidize/limits-and-edge-cases.md) | known limits, errors, fatal errors, panics |
| [Benchmarks](../docs/oxidize/benchmarks.md) | PHP vs Rust numbers and how they were measured |
| [Testing](../docs/oxidize/testing.md) | `make` targets, fuzzing, layout |

A real app ported endpoint by endpoint, in both modes:
[the Symfony Demo case study](../docs/case-study-symfony-demo.md).

## Layout

`crates/` (Rust crates), `bundle/` (Symfony bundle), `examples/demo-app` (Symfony
7.4 + `rust/` extension crate), `templates/` (starter crate, Dockerfile stage, CI
workflow), `bench/`, `fuzz/`, `tests/`. Details: [Testing](../docs/oxidize/testing.md#repository-layout-oxidize).
