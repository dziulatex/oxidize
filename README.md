<p align="center">
  <img src="docs/assets/oxidize-logo.svg" alt="Oxidize: a PHP elephant with Rust crab claws" width="200">
</p>

<h1 align="center">Oxidize + Weld</h1>

<p align="center">
  <b>Move a Symfony app to Rust gradually: one route, service or message handler at a time.</b><br>
  No rewrite. No second codebase. Your app keeps running the whole way.
</p>

<p align="center">
  <a href="https://github.com/dziulatex/oxidize/actions/workflows/ci.yml"><img alt="CI" src="https://github.com/dziulatex/oxidize/actions/workflows/ci.yml/badge.svg"></a>
  <img alt="status: experimental" src="https://img.shields.io/badge/status-experimental-CE422B">
  <img alt="Symfony 7.4 LTS" src="https://img.shields.io/badge/Symfony-7.4%20LTS-777BB4">
  <img alt="PHP 8.2 | 8.3 | 8.4" src="https://img.shields.io/badge/PHP-8.2%20%7C%208.3%20%7C%208.4-777BB4">
  <img alt="Linux | macOS" src="https://img.shields.io/badge/platform-Linux%20%7C%20macOS-555">
  <img alt="Rust stable" src="https://img.shields.io/badge/Rust-stable-CE422B">
  <img alt="license: MIT OR Apache-2.0" src="https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-555">
</p>

| | What it is | For whom | Start here |
|---|---|---|---|
| **[Oxidize](oxidize/README.md)** | Rust routes, services and handlers inside your Symfony 7.4 app (a PHP extension + a bundle), and later a Rust server in front with PHP as the fallback. | Teams with a Symfony app that want Rust for hot or heavy paths without a rewrite. | **[Getting started](docs/oxidize/getting-started.md)** |
| **[Weld](weld/README.md)** | A Symfony-style dependency-injection container for Rust, compiled at build time, plus a Doctrine-compatible ORM and a Messenger that shares queues with PHP. | Rust developers who know Symfony, and the Rust side of an Oxidize migration. | **[Quick start](weld/README.md#quick-start)** |

**Status: experimental.** Symfony 7.4; PHP 8.2–8.4 on Linux (Docker and native)
and macOS (native build and extension tests); [what is tested where](docs/oxidize/platforms.md).
Nobody runs it in production yet; not on Packagist or crates.io yet.

---

## Oxidize: Rust inside your Symfony app

Rewriting a PHP app in Rust is a big-bang project that rarely ships. Oxidize lets
your app **rust from the inside**, the way a strangler fig replaces a tree:

```
PHP app ──▶ PHP + Rust (mode A) ──▶ Rust + PHP (mode B) ──▶ Rust
```

A Rust route that Symfony routes, secures and profiles like any controller:

```rust
use oxidize::prelude::*;

#[route("/api/report/{id}", methods = ["GET"], name = "report")]
#[is_granted("ROLE_USER")]
fn report(id: u32, ctx: &Ctx) -> Result<Json<Report>, HttpError> {
    let repo: SaleRepositoryProxy = ctx.get()?;          // an existing PHP service, typed
    Ok(Json(aggregate(&repo.find_for_report(id)?)))
}

#[php_service("App\\Repository\\SaleRepository")]
pub trait SaleRepository {
    fn find_for_report(&self, id: u32) -> Result<Vec<Sale>, ServiceError>;
}
```

In a running app (real output, demo app in this repository):

<p align="center"><img src="docs/assets/oxidize-mode-a.gif" width="720" alt="Terminal: a Rust route listed by Symfony's debug:router next to a PHP route, both answering curl, and the Rust admin route returning 401 until HTTP basic auth passes Symfony's firewall"></p>

The other direction works too: `#[rust_service(implements = "App\\Pricing\\PriceCalculatorInterface")]`
replaces a PHP service with Rust without touching its callers. kernel listeners, Twig functions and console commands work the same way, and Rust code can read the session, the current user, Validator,
Serializer, Cache and DBAL of the running Symfony request.

### Two modes, one codebase

<table>
<tr>
<td width="50%" align="center"><img src="docs/assets/oxidize-logo.svg" width="170" alt=""><br><b>Mode A: Rust inside PHP</b></td>
<td width="50%" align="center"><img src="docs/assets/oxidize-mode-b.svg" width="170" alt=""><br><b>Mode B: PHP inside Rust</b></td>
</tr>
<tr>
<td valign="top">Your app runs on php-fpm, FrankenPHP, Swoole or RoadRunner as today.
The extension adds Rust routes, services and handlers. Hot paths can skip the
Symfony stack entirely (<code>fast</code> routes) while auth stays in Symfony.</td>
<td valign="top">Once most of the code is Rust, flip it: a native Rust server
(axum) is the front and serves migrated routes directly. Everything it doesn't
know falls back to PHP: php-fpm over FastCGI, or PHP embedded in the same process.</td>
</tr>
</table>

The same handler code runs in both modes unchanged. When nothing falls back to
PHP any more, delete PHP.

### Where it pays off

Measured in this repository ([method, dates and more numbers](docs/oxidize/benchmarks.md)):

| | PHP | Rust |
|---|---:|---:|
| CSV report, 1M rows | 2.2 s | 0.25–0.39 s |
| XLSX export, 100k rows | 7.9–8.1 s, 351 MB | 0.37 s |
| Native route in mode B vs a Symfony request (hello JSON) | ~1.3k req/s | ~27k req/s |

And where it doesn't: a request that mostly waits for the database gains little,
and a trivial endpoint inside Symfony (mode A) costs about the same as PHP. Move
CPU-heavy and memory-heavy work first.

## Weld: Symfony's container, compiled for Rust

Weld wires services at build time with Symfony's attributes (autowiring,
aliases, tags, decorators, env processors, bundles), so a dependency nobody
registered stops `cargo build` with a Symfony-style message instead of failing in
production:

<p align="center"><img src="docs/assets/weld-build-error.gif" width="720" alt="Terminal: adding an unregistered Clock dependency to a Weld service makes cargo build fail with 'Did you forget to add #[service] to it?'; adding #[service] fixes it"></p>

```rust
#[service]
impl Mailer {
    pub fn new(transport: Arc<dyn Transport>, config: Arc<AppConfig>) -> Self { /* ... */ }
}

let mailer: Arc<Mailer> = Container::new().mailer();   // a generated, typed getter
```

With [weld-orm](weld/crates/weld-orm/README.md) (a data mapper on your Doctrine
tables) and [weld-messenger](weld/crates/weld-messenger/README.md) (same queues
and envelopes as Symfony Messenger). See the [Weld README](weld/README.md).

## Try it

- **In your own Symfony app:** [Getting started](docs/oxidize/getting-started.md)
  (a starter crate, the build, the bundle and a first Rust route, about ten
  commands).
- **On a real app:** [the Symfony Demo case study](docs/case-study-symfony-demo.md)
  ports four endpoints of the official Symfony Demo (search, RSS, the paginated
  list, an admin page), checks them against the PHP versions in both modes and
  measures them, including where Rust does not help (`make case-study`,
  `make case-study-bench`).
- **The demo app in this repository:** everything that touches PHP builds and
  runs in Docker:

```bash
make image      # PHP 8.4 headers + Rust toolchain
make dev        # demo app on :8000; Rust changes are live in a few seconds
make check      # Rust tests, bundle PHPUnit, demo E2E, mode B, Weld, ORM interop
make php-matrix # the extension on PHP 8.2, 8.3 and 8.4
```

More targets: [Testing](docs/oxidize/testing.md).

## Status

**Experimental.** Tested end to end on php-fpm, CLI, FrankenPHP (classic and
worker mode), Swoole, RoadRunner and embedded PHP, with Messenger and Doctrine
interop on SQLite, PostgreSQL and Redis. PHP 8.1 and older are refused at build
time; Windows is not supported. Known limits:
[docs/oxidize/limits-and-edge-cases.md](docs/oxidize/limits-and-edge-cases.md).

## Repository layout

| Path | What |
|---|---|
| `oxidize/` | Rust crates, the Symfony bundle (`oxidize/bundle`), a demo app, benchmarks, E2E tests |
| `weld/` | The DI container, `weld-orm`, `weld-messenger`, examples |
| `docker/` | Build and test images, and `builder.Dockerfile`: the extension builder for apps (`make` builds the PHP extension in Docker; native builds: [Platforms](docs/oxidize/platforms.md)) |
| `docs/` | [Oxidize docs](oxidize/README.md#documentation), [Weld docs](weld/README.md#documentation), the [case study](docs/case-study-symfony-demo.md), [ROADMAP](docs/ROADMAP.md) (what's deferred and why) |

## Contributing

Changes: [CHANGELOG.md](CHANGELOG.md). See [CONTRIBUTING.md](CONTRIBUTING.md) and, for vulnerabilities,
[SECURITY.md](SECURITY.md).

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or
[MIT license](LICENSE-MIT) at your option.

"Symfony" is a trademark of Symfony SAS; "PHP" and "Rust" are trademarks of their
respective owners. This project is not affiliated with or endorsed by any of them.
The mascots are original drawings.
