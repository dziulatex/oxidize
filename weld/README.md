# Weld

> **Status: experimental.** Not on crates.io yet; the core package is `weld-core`
> (the name `weld` is taken), imported as `weld`.

A dependency-injection container for Rust modelled on Symfony 7.4's DependencyInjection
component, and **compiled** the same way: a build script reads your crate's source,
runs compiler passes and dumps a plain Rust `Container` struct with typed getters. No
reflection, no runtime registry, no `dyn Any`.

```
build.rs ─ ContainerBuilder::new()
           .parameter(..)             parameters (typed) / %env()% parameters
           .add_compiler_pass(..)     user passes (Symfony CompilerPassInterface)
           .scan("src")               syn: #[service] items, ctor signatures, `use` resolution
           .build()                   autowire → params/env → cycle check → RustDumper
                                      → $OUT_DIR/container.rs
src/lib.rs ─ weld::include_container!();
```

Wiring errors stop `cargo build` in the build script with Symfony-style messages; type
mismatches end up in the generated code and are reported by rustc.

<p align="center"><img src="../docs/assets/weld-build-error.gif" width="720" alt="Terminal: an unregistered dependency makes cargo build fail with a Symfony-style autowiring error"></p>

## Quick start

Nothing is on crates.io yet, so the crates come from the Git repository. The
application crate depends on the runtime and runs the container compiler in its
build script:

```toml
[dependencies]
weld = { package = "weld-core", git = "https://github.com/dziulatex/oxidize" }

[build-dependencies]
weld-build = { git = "https://github.com/dziulatex/oxidize" }
```

Then mark services with `#[service]`, compile the container in `build.rs` and
include it. The same app in Symfony and in Weld:

**Symfony**

```yaml
# config/services.yaml
parameters:
    app.name: 'Weld Blog'
    app.default_port: 8080
services:
    _defaults: { autowire: true }
    App\:
        resource: '../src/'
```

```php
final class AppConfig {
    public function __construct(
        #[Autowire('%app.name%')] public string $name,
        #[Autowire('%env(int:default:app.default_port:BLOG_PORT)%')] public int $port,
    ) {}
}

#[AsAlias]
final class SmtpTransport implements Transport { /* ... */ }
final class NullTransport implements Transport { /* ... */ }

final class Mailer {
    public function __construct(private Transport $transport, private AppConfig $config) {}
}

#[Autoconfigure(shared: false)]
final class RequestId { /* ... */ }
```

**Weld**

```rust
// build.rs
weld_build::ContainerBuilder::new()
    .parameter("app.name", "Weld Blog")
    .parameter("app.default_port", 8080)
    .scan("src")
    .build();
```

```rust
pub struct AppConfig { pub name: String, pub port: u16 }

#[service]
impl AppConfig {
    pub fn new(
        #[param("app.name")] name: String,
        #[env("int:default:app.default_port:BLOG_PORT")] port: u16,
    ) -> Self { AppConfig { name, port } }
}

pub trait Transport: Send + Sync { fn send(&self, to: &str, body: &str) -> String; }

#[service] #[derive(Default)] pub struct SmtpTransport { /* ... */ }
#[as_alias] impl Transport for SmtpTransport { /* ... */ }
#[service] pub struct NullTransport;
impl Transport for NullTransport { /* ... */ }

pub struct Mailer { transport: Arc<dyn Transport>, config: Arc<AppConfig> }

#[service]
impl Mailer {
    pub fn new(transport: Arc<dyn Transport>, config: Arc<AppConfig>) -> Self { /* ... */ }
}

#[service(shared = false)] pub struct RequestId { /* Default impl */ }

// src/lib.rs
weld::include_container!();

// anywhere
let c = Container::new();
let mailer: Arc<Mailer> = c.mailer();             // typed getter
let t: Arc<dyn Transport> = c.get::<dyn Transport>(); // by type or trait
```

The generated getter is ordinary code:

```rust
pub fn mailer(&self) -> ::std::sync::Arc<crate::mailer::Mailer> {
    ::std::sync::Arc::clone(self.s_mailer.get_or_init(|| ::std::sync::Arc::new(self.build_mailer())))
}
fn build_mailer(&self) -> crate::mailer::Mailer {
    crate::mailer::Mailer::new(self.smtp_transport(), self.app_config())
}
```

## Documentation

| Page | What is in it |
|---|---|
| [Features](../docs/weld/features.md) | everything supported, next to its Symfony equivalent; generic traits; expressions |
| [Bundles](../docs/weld/bundles.md) | writing and using bundles (Symfony's `AbstractBundle` and extensions) |
| [Tooling](../docs/weld/tooling.md) | the `weld` command (`debug:container`, `debug:autowiring`, `lint`) and the test suite |
| [Known limitations](../docs/weld/limitations.md) | where Weld differs from Symfony |
| [weld-orm](crates/weld-orm/README.md) | a Doctrine-compatible data mapper |
| [weld-messenger](crates/weld-messenger/README.md) | Symfony Messenger for Rust, wire-compatible with PHP |

Every feature is used, with tests, in [`examples/blog`](examples/blog/).

## Layout

- `crates/weld` – runtime: `include_container!`, `Provide<T>`, `Parameter`, `env` processors.
- `crates/weld-macros` – `#[service]`, `#[as_alias]` (strip `#[param]`/`#[env]`/`#[target]` so the code compiles; no wiring logic).
- `crates/weld-build` – scanner (`syn`), model, compiler passes, `RustDumper`.
- `crates/weld-cli` – the `weld` command (`debug:container`, `debug:autowiring`, `lint`).
- `examples/blog` – every feature, each with tests; `cargo run -p blog`, `BLOG_PORT=9000 BLOG_DRY_RUN=1 cargo run -p blog`.
- `crates/weld-messenger` (+ `-macros`, `-bundle`) – Symfony Messenger for Rust, wire-compatible with PHP
  queues; `examples/messenger-interop` is its Weld worker for the PHP interop E2E. See
  [its README](crates/weld-messenger/README.md).
