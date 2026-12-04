# Getting started: add Oxidize to your Symfony app

You need a Symfony 7.4 app on PHP 8.4 and Docker (or Rust, clang and the PHP
headers, see step 2). Nothing is on crates.io or Packagist yet, so both halves
come from the Git repository. Run the commands in your app's root directory.
[`oxidize/tests/onboarding_e2e.sh`](../../oxidize/tests/onboarding_e2e.sh)
(`make oxidize-onboarding`) runs this guide on a fresh `symfony/skeleton` and
checks every step.

## 1. The Rust crate

Copy the starter crate into `rust/`:

```bash
git clone --depth 1 https://github.com/dziulatex/oxidize /tmp/oxidize
cp -r /tmp/oxidize/oxidize/templates/app-crate rust
```

It is a `cdylib` with two git dependencies (the dependency stays named
`oxidize`; its package is `oxidize-core`):

```toml
[lib]
crate-type = ["cdylib"]

[dependencies]
oxidize = { package = "oxidize-core", git = "https://github.com/dziulatex/oxidize" }
oxidize-php = { git = "https://github.com/dziulatex/oxidize" }
ext-php-rs = "0.16"
serde = { version = "1", features = ["derive"] }
```

`src/lib.rs` holds one Rust route and one PHP service seen from Rust:

```rust
use oxidize::prelude::*;

#[route("/rust/hello/{name}", methods = ["GET"], name = "rust_hello")]
fn hello(name: String) -> Json<Hello> {
    Json(Hello { from: "rust", hello: name })
}

#[php_service("App\\Service\\Greeter")]
pub trait Greeter: Send + Sync {
    fn greet(&self, name: &str) -> Result<String, ServiceError>;
}

#[route("/rust/greet/{name}", methods = ["GET"], name = "rust_greet")]
fn greet(name: String, #[inject] greeter: GreeterService) -> Result<String, HttpError> {
    Ok(greeter.greet(&name)?)
}

oxidize_php::extension!();   // once per crate: the PHP module entry point
```

## 2. Build the extension

Build it for the PHP your app runs on: the same minor version and the same
flavour (`php -i | grep 'Thread Safety'`: disabled = NTS, the php-fpm and CLI
default; enabled = ZTS, FrankenPHP). One command, with the builder image (PHP
headers + Rust + libclang, [`docker/builder.Dockerfile`](../../docker/builder.Dockerfile)):

```bash
docker run --rm -u "$(id -u):$(id -g)" -v "$PWD/rust:/src" ghcr.io/dziulatex/oxidize-builder:php8.4
```

It builds `rust/target/release/libapp_rust.so` (named after the package) and
checks that PHP loads it. Tags: `php8.2`, `php8.3`, `php8.4` (NTS: php-fpm, CLI,
Apache), `php8.4-zts` (FrankenPHP), `php8.4-alpine` (musl), each also as
`<release>-php8.4` to pin. Until the images are on ghcr.io, build one from the
clone of step 1:
`docker build -t ghcr.io/dziulatex/oxidize-builder:php8.4 -f /tmp/oxidize/docker/builder.Dockerfile /tmp/oxidize/docker`
(`--build-arg PHP_VERSION=8.3`, `PHP_FLAVOUR=zts`, `PHP_OS=-alpine` or `-bookworm`).

For production images, build it in a stage of your app's Dockerfile and copy it
into the php image in one line
([`oxidize/templates/php-fpm.Dockerfile`](../../oxidize/templates/php-fpm.Dockerfile);
add `rust/target` and `rust/.cargo` to `.dockerignore`):

```dockerfile
# syntax=docker/dockerfile:1
# Production image: a stage builds the extension from rust/ against the same PHP as
# the final image, and one COPY installs and enables it. Paste the oxidize-ext stage
# and the COPY into your app's Dockerfile; keep rust/target and rust/.cargo out of the
# build context (.dockerignore). Pin a release tag of the builder (e.g. 0.1.0-php8.4)
# for reproducible images. ZTS (FrankenPHP): builder tag php8.4-zts; Alpine: php8.4-alpine
# with php:8.4-fpm-alpine.
ARG PHP_VERSION=8.4
ARG OXIDIZE_BUILDER=ghcr.io/dziulatex/oxidize-builder

FROM ${OXIDIZE_BUILDER}:php${PHP_VERSION} AS oxidize-ext
COPY rust/ /src/
# Caches: crates in /cargo-home, compiled code in /src/target (oxidize-build rebuilds the
# PHP bindings itself when one cache serves several PHP versions).
RUN --mount=type=cache,target=/cargo-home --mount=type=cache,target=/src/target,sharing=locked \
    CARGO_HOME=/cargo-home oxidize-build --rootfs /out

FROM php:${PHP_VERSION}-fpm
# The .so into the extension dir, docker-php-ext-<module>.ini into conf.d.
COPY --from=oxidize-ext /out/ /
# ... the rest of your image: extensions, composer install, COPY . /var/www/html, ...
```

In CI, the composite action
[`.github/actions/build-extension`](../../.github/actions/build-extension/action.yml)
builds the crate for a list of PHP versions and uploads the `.so` files (example:
[`oxidize/templates/build-extension.yml`](../../oxidize/templates/build-extension.yml)).
More in [Deployment](deployment.md).

Without Docker: install Rust, clang and the PHP headers (Debian/Ubuntu:
`apt install clang libclang-dev php8.4-dev`, so `php-config` is on the PATH),
then `cd rust && cargo build --release`. Build where the glibc is not newer than
in production: the builder's Debian (trixie, glibc 2.41) produced a `.so` needing
glibc 2.34 for the starter crate; `PHP_OS=-bookworm` builds on glibc 2.36. A `.so`
from the builder also loads in distribution PHP of the same minor version and
libc (checked: Debian 13 `php8.4`, Ubuntu 24.04 `php8.3`, Alpine 3.22 `php84` +
`libgcc`); see [Platforms](platforms.md) and
[Deployment: the builder image](deployment.md#the-builder-image).

## 3. Load it

Add it to the php.ini of every SAPI that runs the app (CLI and php-fpm; or a
file in `conf.d/`), and restart php-fpm after each new build:

```ini
extension=/path/to/your-app/rust/target/release/libapp_rust.so
```

`php -m | grep app-rust` shows it. For a quick try without editing php.ini,
pass `-d extension=...` to `php`.

## 4. Install the bundle

With Composer, from the Git repository (or from a local checkout with a `path`
repository):

```bash
composer config repositories.oxidize vcs https://github.com/dziulatex/oxidize
composer require oxidize/oxidize-bundle:dev-main
# local checkout instead:
#   composer config repositories.oxidize path /path/to/oxidize/oxidize/bundle
#   composer require oxidize/oxidize-bundle:@dev
```

Symfony Flex adds it to `config/bundles.php`; without Flex add
`Oxidize\Bundle\OxidizeBundle::class => ['all' => true],` yourself.

## 5. Routes, config and the PHP service

The route loader imports every `#[route]` of the loaded extension:

```yaml
# config/routes/oxidize.yaml
oxidize:
    resource: .
    type: oxidize
```

```yaml
# config/packages/oxidize.yaml
oxidize:
    # Mode B: lets the native Rust server call PHP services (empty = disabled).
    service_endpoint_secret: '%env(OXIDIZE_SERVICE_SECRET)%'
```

```bash
echo 'OXIDIZE_SERVICE_SECRET=' >> .env   # set a long random value in .env.local / the real env for mode B
```

Rust reaches only the PHP services you expose, with `#[AsRustService]` or
under `oxidize.services`:

```php
<?php
// src/Service/Greeter.php
namespace App\Service;

use Oxidize\Bundle\Attribute\AsRustService;

#[AsRustService]
final class Greeter
{
    public function greet(string $name): string
    {
        return "Hello, $name! (greeted by PHP)";
    }
}
```

## 6. Check it

```bash
php bin/console cache:clear
php bin/console debug:router | grep rust_
#   rust_greet   GET   /rust/greet/{name}
#   rust_hello   GET   /rust/hello/{name}
php -S 127.0.0.1:8000 -t public &
curl http://127.0.0.1:8000/rust/hello/Ann   # {"from":"rust","hello":"Ann"}
curl http://127.0.0.1:8000/rust/greet/Ann   # Hello, Ann! (greeted by PHP)
```

No `rust_` routes means the PHP that compiled the container had no extension
(check `php -m` for that SAPI). In debug mode the container rebuilds itself when
the `.so` changes; in prod, deploy the `.so` and run `cache:clear` together.

## Next steps

Each is a few lines in `src/lib.rs`. The demo app shows all of them in
[`oxidize/examples/demo-app/rust/src/handlers.rs`](../../oxidize/examples/demo-app/rust/src/handlers.rs).

- *PHP calls Rust:* `#[rust_service(implements = "App\\Pricing\\PriceCalculatorInterface")]`
  on an `impl` replaces a PHP service for every class that autowires the
  interface; `#[rust_fn]` functions are callable from PHP and Twig
  ([Routes and handlers](routes-and-handlers.md)).
- *Messenger:* `#[message_handler(message = "App\\Message\\ResizeImage")] fn resize(msg: ResizeImage) -> Result<T, HandlerError>`
  handles the message class (a `Deserialize` struct with its fields); keep the
  extension loaded for `messenger:consume`
  ([Messenger and commands](messenger-and-commands.md)).
- *Security and hot paths:* `#[is_granted("ROLE_USER")]` on a route; `fast`
  routes need one call in `public/index.php`
  ([Fast routes](routes-and-handlers.md#fast-routes-mode-a)).
- *Mode B:* move the handlers into a module (say `src/handlers.rs`), add
  `oxidize-server` (same git source) and `tokio` to the crate, and a binary
  that includes the same module and calls
  `oxidize_server::serve(oxidize_server::Config::from_env()?)` (as
  [`oxidize/examples/demo-app/rust/src/bin/oxidize-demo-server.rs`](../../oxidize/examples/demo-app/rust/src/bin/oxidize-demo-server.rs)).
  Run it with `OXIDIZE_FRONT_CONTROLLER=/path/to/app/public/index.php`,
  `OXIDIZE_FPM` (php-fpm address), `OXIDIZE_LISTEN` and the same
  `OXIDIZE_SERVICE_SECRET` as PHP; see [Mode B](mode-b.md).
