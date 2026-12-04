# Deployment

Building the extension for production, the php-fpm settings that matter, keeping
the bundle and the server in step, and the PHP runtimes Oxidize is tested on.

## The builder image

[`docker/builder.Dockerfile`](../../docker/builder.Dockerfile)
(`make builder-image PHP=8.3`) is the official `php:<v>-cli` / `-zts` image
(Debian, or Alpine with `PHP_OS=-alpine`) plus Rust, libclang and
`oxidize-build`.

`oxidize-build [--out DIR] [--rootfs DIR] [cargo args]` runs
`cargo build --release` in `/src`, loads the result into the image's PHP (a
module that fails to load fails the build) and optionally copies it to
`DIR/<lib>-php8.4-nts-x86_64-linux-glibc.so` or lays it out under `DIR` as the
official image expects (`extension_dir` + `conf.d/docker-php-ext-<module>.ini`).
It remembers which PHP a target directory was built for and rebuilds the PHP
bindings when that changes: ext-php-rs alone would link the previous version's
bindings.

What must match between build and production: PHP minor version, NTS/ZTS and
libc (glibc not older than the build's needs; musl for Alpine). The extension API
is per minor version, so php-fpm, CLI and Apache images, and distribution
packages (Debian, Ubuntu, ondrej PPA, Alpine) of that minor all load the same
`.so`. On plain Alpine add `libgcc` (Rust's unwinder needs `libgcc_s`; the
official Alpine images have it).

Releases push the images to `ghcr.io/<owner>/oxidize-builder` for linux/amd64
and linux/arm64 (`.github/workflows/release.yml`). arm64 was checked once by hand
under QEMU (the 8.4 image built, the starter crate built and loaded in about 10
minutes); no test runs it.

Tags and the one-line build: [Getting started, step 2](getting-started.md#2-build-the-extension).

## Dockerfile stage

For production images, build the extension in a stage of your app's Dockerfile
and copy it into the php image in one line. The stage is shown in
[Getting started, step 2](getting-started.md#2-build-the-extension) and kept in
[`oxidize/templates/php-fpm.Dockerfile`](../../oxidize/templates/php-fpm.Dockerfile);
`make oxidize-onboarding` builds it and sends requests through nginx +
php-fpm.

## GitHub Actions

[`.github/actions/build-extension`](../../.github/actions/build-extension/action.yml)
(composite; its build step is `build.sh`, runnable locally) builds a crate for
`targets: 8.3 8.4 8.4-zts 8.4-alpine` on the runner's architecture and uploads
the `.so` files with `SHA256SUMS`.
[`oxidize/templates/build-extension.yml`](../../oxidize/templates/build-extension.yml)
is a workflow to copy (x86_64 + arm64 runners, `.so` files attached to the app's
release on `v*` tags). Using it from another repository needs this one to be
public, or shared through the private repository's Actions access settings.

## PIE

PIE (PHP Installer for Extensions) is not a fit for an app's extension. PIE
installs a Composer package of type `php-ext` from Packagist or an added
repository (`pie repository:add vcs <url>`), either by building from source,
which is fixed to `phpize`, `./configure`, `make` (no Cargo build), or from
release assets named `php_<ext>-<version>_php8.4-x86_64-linux-glibc-nts.zip`
when `download-url-method` lists `pre-packaged-binary`. An app could publish its
crate that way (a separate `php-ext` package, an extension name without dashes,
one asset per PHP version / arch / libc / NTS-ZTS, no source fallback), but its
extension changes with every deploy of the app and is built from the app's own
repository, so the Dockerfile stage or the action above does the same with less
machinery. Not tried with PIE itself.

## Deploying a new build

- The extension must be loaded when the container is compiled (Messenger
  handlers, listeners and Rust services are discovered at compile time).
- Deploy the `.so` and the Symfony cache together (`cache:clear`); in debug mode
  the cache rebuilds itself when the Rust registry changes
  (`RustRegistryResource`).
- Restart php-fpm after each new build.
- The `.so` must be built for the same PHP version and flavour (NTS vs ZTS) it
  is loaded into ([the builder image](#the-builder-image)).

## php-fpm settings for mode B

- Keep `OXIDIZE_FPM_SCOPES` below `pm.max_children`, and size
  `pm.max_children` for workers held by request scopes
  ([Mode B: over php-fpm](mode-b.md#over-php-fpm)).
- Set `request_terminate_timeout` above `OXIDIZE_SCOPE_MAX_MS` as the last line
  of defence (`max_execution_time` does not count the time PHP waits for Rust).
- Give the orchestrator's kill grace period a few seconds more than
  `OXIDIZE_SHUTDOWN_TIMEOUT_MS` ([graceful shutdown](observability.md#graceful-shutdown)).
- Containers that must share the [shared store](shared-store.md) need one IPC
  namespace.

## Deploy the bundle and the server together

The scope frames, the replay headers and the service endpoint change between
releases, so both sides carry a protocol version (`oxidize::PROTOCOL_VERSION`,
`Oxidize\Bundle\Protocol::VERSION`). The server names it in every internal
request (`x-oxidize-protocol`, the scope meta frame) and the bundle refuses
another (or a missing) version with 409 and its own; the server refuses replies
of another version, and replies only the bundle's code produces (the access map,
a granted replay, a service envelope, the scope's `opened` frame) without a
version.

At startup the access map is fetched first: a mismatch stops the server
(`Oxidize protocol mismatch in the access map: oxidize-server speaks protocol 1,
the Symfony bundle protocol 2; deploy the bundle and the server together`);
embedded PHP compares the bundle's constant once the engine has booted. A
mismatch seen later (a bundle redeployed under a running server) answers that
request 502 and logs the same line.

In mode A the bundle compares the extension's
`Oxidize\Kernel::protocolVersion()` when the kernel boots: an exception with
`kernel.debug`, one `error_log` line per process otherwise.

## Runtimes

The same NTS `.so` runs under every long-running PHP runtime we tried; each has a
reproducible E2E (`make oxidize-runtimes` runs them all, about 2 minutes; image
[`docker/runtimes.Dockerfile`](../../docker/runtimes.Dockerfile)). The HTTP
runtimes pass the same 12 checks as FrankenPHP (Rust routes and listeners,
`#[is_granted]`, services both ways, Twig + `#[rust_fn]`, threads, session both
ways and not leaked, binary bodies). Numbers below are from one dev machine
(Docker Desktop, WSL2), PHP 8.4.28.

| Runtime | Status | Test |
|---|---|---|
| php-fpm (mode A), CLI, embed, FrankenPHP classic + worker | works | `make check`, `make oxidize-frankenphp` |
| Swoole 6.1.4 via `runtime/swoole` 1.0 | works, with caveats | `make oxidize-swoole` |
| RoadRunner 2025.1.5 via `runtime/roadrunner-symfony-nyholm` 1.0 | works | `make oxidize-roadrunner` |
| Messenger worker (`messenger:consume`, Redis transport) | works | `make oxidize-messenger` |
| Cron-style console runs, Symfony Scheduler | works | `make oxidize-scheduler` |
| php-fpm long run, `pm.max_requests=500` | works | `make oxidize-fpm-longrun` |

Across runtimes:

- Rust statics are per process everywhere except FrankenPHP and mode B (one
  process); use `oxidize::shared`, a database or Redis for consistent state.
- The named shared segment lives in `/dev/shm`, one per IPC namespace: processes
  share it within one container; separate containers need one namespace
  (`--ipc=shareable` + `--ipc=container:<name>`), or each gets its own store with
  no error ([Shared store](shared-store.md)).
- The mode A fast path applies where every request starts a script (php-fpm,
  FrankenPHP classic); see [Fast routes](routes-and-handlers.md#fast-routes-mode-a).

### Swoole

`public/swoole.php`; `SWOOLE_WORKERS`, `SWOOLE_HOOKS=all`. 12/12 checks; the
shared store counts 200/200 increments over 4 workers.

- Rust code is invisible to Swoole's scheduler: a blocking Rust call blocks its
  worker (a 1 s `thread::sleep` delayed another request by ~0.9 s, with or
  without hooks). Keep long Rust work off the request path or use more workers.
- `runtime/swoole` enables no coroutine hooks, so a worker runs one request at a
  time. With `SWOOLE_HOOK_ALL`, PHP called from Rust may yield its coroutine
  (e.g. `usleep`, sockets) while Rust frames sit on that coroutine's stack; this
  works (10 parallel Rust -> PHP calls of 300 ms: 3.0 s without hooks, 0.33 s
  with, all answers correct). But Symfony's per-worker services are then shared
  by interleaved requests: `ctx.current_user()` read after such a yield returned
  *another request's user* (reproduced in the test), and the same holds for
  `ctx.session()` and `ctx.attributes()`. Values passed in the call
  (`Request.user`, parameters, body) stay correct. Symfony itself is not
  coroutine-safe; run Symfony on Swoole without hooks.
- The PHP-thread check passes for coroutines (they run on the PHP thread) and
  still refuses PHP calls from threads Rust spawned. That refusal currently reads
  "service ... is not exposed to Rust" rather than naming the thread.
- `runtime/swoole` 1.0 drops `PHP_AUTH_USER`, so HTTP basic auth never
  authenticates; the demo fills it in from `Authorization`
  (`App\EventListener\BasicAuthHeaderListener`). Not an Oxidize issue.

### RoadRunner

[`oxidize/tests/roadrunner.rr.yaml`](../../oxidize/tests/roadrunner.rr.yaml).
12/12 checks; 8000 requests over 4 workers, 0 errors, worker RSS ~44 MB each
after warm-up and flat (178 -> 180 MB total; a separate 20k-request run stayed at
44-45 MB per worker). rr starts workers with exec, not fork, so the shared store
needs the named segment: 200/200 across workers now, 50/200 (one worker's share)
with the earlier anonymous mapping. `max_jobs=50` recycles workers after 53-57
jobs (rr's limit is soft); Rust statics restart with each worker.

### Messenger worker

A PHP controller dispatches `RuntimeJob`s to Redis; a separate
`messenger:consume` process handles them in a Rust `#[message_handler]` that
records results through a PHP service (SQLite). 1000 messages, every result
checked; consumer RSS 38 MB after 100 messages and after 1000 (no growth). A
handler returning `Err` is retried by Messenger's retry strategy (succeeded on
attempt 3); always-failing and panicking messages are retried 3 times and land in
the failure transport, and the same process keeps handling messages. Rust statics
live as long as the consumer process (until `--limit`, `--time-limit` or
`--memory-limit` restarts it). The web and consumer containers share one IPC
namespace (`--ipc=shareable` / `--ipc=container:`), and the web process reads the
count the Rust handler keeps in `oxidize::shared` (1002 of 1002 handled
messages). Without the shared namespace the same check reads 0 and fails
(`SHARED_IPC=0 tests/messenger_e2e.sh`).

### Cron and Scheduler

24 runs of a console command calling a `#[rust_fn]` and a `#[rust_service]` (20
in a loop, 4 overlapping), all results correct; with the named segment they also
share one `Oxidize\Shared` counter (1..24). A `RecurringMessage::every('1
second')` handled in Rust ran 9 times in a 10 s `messenger:consume
scheduler_default` run (median gap 1.01 s).

### php-fpm long run

8 workers, opcache, prod. 50,000 requests (Rust routes, PHP routes using Rust
services, Twig, Rust -> PHP calls, shared-store writes) in ~22 s: 0 failed, 0
non-2xx; worker RSS median 23 MB, peak 29 MB; master 8-9 MB. All 6250
shared-store increments survived constant worker recycling, while a Rust static
never exceeded 500 (one worker's lifetime); without recycling the same static
reached ~1100. Without recycling, 16,000 more requests left every worker's RSS
unchanged (within 70 kB), so no per-request leak shows.
