# PHP versions and platforms

The extension needs PHP 8.2 or newer (NTS, or ZTS for FrankenPHP), like the
bundle. `oxidize-php`'s build script refuses older PHP with `oxidize-php needs
PHP >= 8.2, found PHP 8.1.x` (it reads PHP's array layout as 8.2 changed it;
`make oxidize-php-gate` checks the refusal against real PHP 8.1 headers). The
`.so` must be built for the same PHP version and flavour (NTS vs ZTS) it is
loaded into. Windows is not supported.

## What is tested

Per PHP version and platform (CI unless marked local):

| | PHP 8.2 | PHP 8.3 | PHP 8.4 |
|---|---|---|---|
| Linux, Docker (official `php` images, NTS) | extension tests, demo E2E | extension tests, demo E2E | extension tests, demo E2E, mode B E2E; local: runtimes (Swoole, RoadRunner, workers, php-fpm long run) |
| Linux, Docker, ZTS | | | local: FrankenPHP classic + worker mode |
| Linux, native (Ubuntu packages) | | extension tests, demo build + smoke test | |
| macOS, native (Homebrew, Xcode clang) | | | extension tests, demo build + smoke test |

"Extension tests" is `cargo test -p oxidize-php` (zval conversions checked
against PHP running in-process); "demo E2E" is the demo app's PHPUnit suite with
the extension loaded; the smoke test loads the extension into `php` and calls
Rust ([`oxidize/tests/extension_smoke.php`](../../oxidize/tests/extension_smoke.php)).
The Symfony bundle's PHPUnit suite runs on PHP 8.2 and 8.4.

In detail:

| | Tested with | How |
|---|---|---|
| Linux, Docker, PHP 8.2 / 8.3 / 8.4 NTS | `cargo test -p oxidize-php`, demo extension build, demo app PHPUnit with the extension | `make php-matrix` (CI job `php-matrix`) |
| Linux, Docker, PHP 8.4 NTS | everything in [Runtimes](deployment.md#runtimes), mode B | `make check`, `make oxidize-runtimes` |
| Linux, Docker, PHP 8.4 ZTS | FrankenPHP classic + worker mode | `make oxidize-frankenphp` |
| Linux, native, Ubuntu 24.04 PHP 8.3 | `cargo test -p oxidize-php`, demo extension build, smoke test | CI job `native-linux` |
| macOS, native, Homebrew PHP 8.4 | `cargo test -p oxidize-php` (against PHP built with the embed SAPI), demo extension build, smoke test | CI job `macos` |
| Linux, builder image: PHP 8.2 / 8.3 / 8.4 NTS, 8.4 ZTS, 8.4 Alpine (musl), 8.3 bookworm | starter crate built, loaded by the official `php` images, Debian 13 `php8.4`, Ubuntu 24.04 `php8.3`, Alpine 3.22 `php84`; `--rootfs` in `php:8.4-fpm` | `make oxidize-builder-test` |
| Linux, Docker, php:8.4-fpm production image | Dockerfile stage from [Getting started](getting-started.md), requests through nginx + php-fpm | `make oxidize-onboarding` |

The runtimes (php-fpm, CLI, embed, Swoole, RoadRunner, Messenger and Scheduler
workers) are tested on NTS PHP 8.4, FrankenPHP on ZTS PHP 8.4 in classic and
worker mode; PHP 8.2 and 8.3 run the extension tests and the demo E2E.

## Other PHP versions in Docker

`make image PHP=8.2` (or 8.3) builds `oxidize-dev:8.2` from `php:8.2-cli`; every
PHP target takes the same `PHP=` (`make oxidize-php-test oxidize-e2e PHP=8.2`),
with its own cargo target directory. The demo app's `composer.lock` targets PHP
8.4, so on 8.2/8.3 `make` resolves a copy of its `composer.json` on that PHP
(`composer update`; Doctrine bundle 2.x, PHPUnit 11 on 8.2, PHPUnit 12 on 8.3)
into `target-docker/php<v>/demo`, leaving the committed lock and `vendor/` alone.

For production builds per PHP version, see
[Deployment: the builder image](deployment.md#the-builder-image).

## Linux, native build

No Docker: PHP headers, clang/libclang and Rust.

```bash
sudo apt-get install php8.3-cli php8.3-dev clang libclang-dev build-essential   # Ubuntu 24.04
cd oxidize/examples/demo-app/rust && cargo build --release
php -d extension=$PWD/target/release/liboxidize_demo.so ../../../tests/extension_smoke.php
```

ext-php-rs finds PHP through `php` and `php-config` on `PATH`; with several PHP
versions installed, set `PHP=/usr/bin/php8.3 PHP_CONFIG=/usr/bin/php-config8.3`.
The zval tests run PHP in-process and need the embed SAPI: install
`libphp8.3-embed` and give the linker a `libphp.so` (the package ships only
`libphp8.3.so`):

```bash
mkdir -p /tmp/php-embed && ln -sf /usr/lib/libphp8.3.so /tmp/php-embed/libphp.so
cd oxidize && LIBRARY_PATH=/tmp/php-embed cargo test -p oxidize-php
```

## macOS

Native build with Homebrew PHP and the Xcode command line tools:

```bash
brew install php@8.4
export PHP="$(brew --prefix php@8.4)/bin/php" PHP_CONFIG="$(brew --prefix php@8.4)/bin/php-config"
cd oxidize/examples/demo-app/rust && cargo build --release
"$PHP" -d extension=$PWD/target/release/liboxidize_demo.dylib ../../../tests/extension_smoke.php
```

A PHP extension leaves the Zend symbols to be resolved when PHP loads it; Apple's
linker must be told so. `oxidize/.cargo/config.toml` passes `-undefined
dynamic_lookup` for every crate built under `oxidize/`; an extension crate
elsewhere needs the same lines in its own `.cargo/config.toml`. bindgen needs
libclang: if it is not found, set
`LIBCLANG_PATH="$(xcode-select -p)/Toolchains/XcodeDefault.xctoolchain/usr/lib"`
(Command Line Tools only: `/Library/Developer/CommandLineTools/usr/lib`).

Homebrew's PHP has no embed SAPI, so the zval tests need a PHP built with it,
e.g. the same version from source: `./configure --prefix=$HOME/php-embed
--enable-embed --disable-all --disable-cgi --without-pear && make -j && make
install`, then run `cargo test -p oxidize-php` with `PHP`, `PHP_CONFIG` pointing
into `$HOME/php-embed/bin` and `LIBRARY_PATH` at `$HOME/php-embed/lib`. The macOS
row above is a CI job only; nobody has run it on a Mac by hand.

Not covered on macOS: the [shared store](shared-store.md) (`oxidize::shared`,
POSIX `shm_open`; macOS caps names at 31 characters, so keep
`OXIDIZE_SHARED_NAME` short), mode B and the runtime E2E, which run only in the
Linux images.

## Windows: not supported

ext-php-rs builds Windows extensions only on nightly Rust (PHP's x64 calling
convention needs the unstable `abi_vectorcall` feature, which `oxidize-php`
enables under `cfg(windows)`) and against the PHP SDK for Windows. Beyond that,
`oxidize-core`'s shared store (`shm_open`/`mmap`) and mode B's php-fpm transport
and reloads (`SIGUSR2`) are POSIX-only (php-fpm does not exist on Windows), and
nothing is built or tested there. Use WSL2 or Docker.
