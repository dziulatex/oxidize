# Testing

Everything that touches PHP builds and runs in Docker; the targets live in the
root [`Makefile`](../../Makefile). Most need the dev image first (`make image`).
How to contribute tests: [CONTRIBUTING.md](../../CONTRIBUTING.md).

## Everyday targets

```bash
make image          # dev image: PHP 8.4 headers + Rust (from the repo root); PHP=8.2|8.3 for others
make dev            # demo app on :8000; Rust changes are rebuilt and live in ~3-4 s
make check          # oxidize-test, oxidize-bundle-test, oxidize-e2e, oxidize-mode-b, weld-test, weld-orm-e2e
make php-matrix     # extension tests + demo E2E on PHP 8.2, 8.3 and 8.4
make docs-check     # relative links and anchors in every *.md (no Docker)
```

## By area

| Area | Command |
|---|---|
| Rust crates of Oxidize (`oxidize-core`, `oxidize-macros`, `oxidize-server`) and the PHP glue | `make oxidize-test` (the glue alone: `make oxidize-php-test`) |
| PHP 8.1 is refused at build time | `make oxidize-php-gate` |
| Symfony bundle (PHPUnit) | `make oxidize-bundle-test` |
| Demo app, mode A (PHPUnit with the extension) | `make oxidize-e2e` |
| Mode B over php-fpm | `make oxidize-mode-b` |
| Mode B with embedded PHP | `make oxidize-mode-b-embed`, `make embed-test` |
| Request scopes on the embedded ZTS pool (+ control API, uploads) | `make oxidize-scope` |
| PHP fatal errors and `exit()` under Rust frames, nginx + php-fpm | `make oxidize-fatal` |
| Runtimes: Swoole, RoadRunner, Messenger, cron/Scheduler, long php-fpm run | `make oxidize-runtimes` (or `oxidize-swoole`, `oxidize-roadrunner`, `oxidize-messenger`, `oxidize-scheduler`, `oxidize-fpm-longrun`) |
| FrankenPHP, classic and worker mode (ZTS) | `make oxidize-frankenphp` |
| PHP 8.2 / 8.3 / 8.4 | `make php-matrix` |
| The extension builder on PHP 8.2-8.4 NTS, 8.4 ZTS, 8.4 Alpine | `make oxidize-builder-test` |
| "Getting started" on a fresh Symfony skeleton | `make oxidize-onboarding` (`SOURCE=git`: git/vcs sources) |
| Fuzzing (nightly, in Docker) | `make oxidize-fuzz` (`FUZZ_SECONDS`, `FUZZ_TARGETS`, `FUZZ_JOBS`) |
| Benchmarks | `oxidize/bench/run.sh`, `make oxidize-files`, `make oxidize-bench-realistic` ([Benchmarks](benchmarks.md)) |
| Symfony Demo case study | `make case-study`, `make case-study-bench` |
| Weld, weld-orm, weld-messenger | `make weld-test`, `make weld-orm-e2e`, `make messenger-test`, `make messenger-e2e` |

The E2E scripts are in [`oxidize/tests/`](../../oxidize/tests/); the platform
matrix (which of these run in CI) is in [Platforms](platforms.md).

## Fuzzing

`oxidize/fuzz/` holds libFuzzer targets for request paths and headers,
`access_control` matching, the scope and FastCGI framing, the shared-store
segment and PHP value conversion. Crashes land in `oxidize/fuzz/artifacts/`, and
each bug found gets a regression test in the normal suites.

## Repository layout (Oxidize)

- `crates/oxidize` (transport-agnostic API, package `oxidize-core`),
  `crates/oxidize-macros`, `crates/oxidize-php` (extension glue),
  `crates/oxidize-server` (mode B server), `crates/oxidize-embed` (embedded PHP);
- `bundle/` (Symfony bundle);
- `examples/demo-app` (Symfony 7.4 + `rust/` extension crate);
- `templates/app-crate` (starter crate of [Getting started](getting-started.md);
  `templates/php-fpm.Dockerfile` and `templates/build-extension.yml`: its
  Dockerfile stage and CI workflow);
- `bench/`, `fuzz/`, `tests/`.
