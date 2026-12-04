# Contributing

Thanks for looking. The project is experimental, so issues that report what
broke when you tried it in a real Symfony app are as valuable as code.

## Setup

Everything that touches PHP builds and runs in Docker, so the only host
requirements are Docker, GNU make and a Rust toolchain (stable; `rustup`).

```bash
make image   # dev image: PHP 8.4 headers, Rust, composer (PHP=8.2|8.3 for other versions)
make dev     # demo app on :8000, Rust changes live in a few seconds
make check   # Rust tests, bundle PHPUnit, demo E2E, mode B, Weld, ORM interop
```

Narrower targets, by area:

| Area | Command |
|---|---|
| Rust crates of Oxidize, PHP glue | `make oxidize-test` |
| Symfony bundle | `make oxidize-bundle-test` |
| Demo app, mode A | `make oxidize-e2e` |
| Mode B (php-fpm), request scopes | `make oxidize-mode-b`, `make oxidize-scope`, `make oxidize-mode-b-embed` |
| PHP fatal errors under Rust frames | `make oxidize-fatal` |
| Runtimes (Swoole, RoadRunner, workers) | `make oxidize-runtimes`, `make oxidize-frankenphp` |
| PHP 8.2 / 8.3 / 8.4 | `make php-matrix` |
| Adding Oxidize to a fresh Symfony app | `make oxidize-onboarding` |
| Weld, weld-orm, weld-messenger | `make weld-test`, `make weld-orm-e2e`, `make messenger-e2e` |
| Documentation (links, anchors; no Docker) | `make docs-check` |

Every target, by area: [docs/oxidize/testing.md](docs/oxidize/testing.md).

## Pull requests

- **Every fix comes with a test that fails without it**, in the same commit.
  For behaviour visible over HTTP, add an E2E check (`oxidize/tests/*.sh` or
  the demo app's PHPUnit tests), not only a unit test.
- Rules that hold for a whole input domain (parsers, conversions, ordering)
  deserve a property test (`proptest` in Rust).
- `cargo fmt` and `cargo clippy -- -D warnings` must be clean; CI checks both,
  plus licenses and advisories (`deny.toml`).
- Keep files under ~500 lines; split modules rather than growing them.
- English everywhere: code, comments, docs, commit messages.
- Security-relevant changes (see [SECURITY.md](SECURITY.md)) need a test that
  tries the attack and shows it fails.
- Update the docs your change affects: the pages under
  [`docs/oxidize/`](docs/oxidize/) and [`docs/weld/`](docs/weld/), and the
  READMEs (the overviews stay short), including
  [Limits and edge cases](docs/oxidize/limits-and-edge-cases.md) or Weld's
  [Known limitations](docs/weld/limitations.md) when you add or remove one.
  `make docs-check` verifies links and anchors.

## Where to start

[`docs/ROADMAP.md`](docs/ROADMAP.md) lists what is deliberately deferred and why. Reports of
things that differ from Symfony's behaviour (Weld) or from plain PHP
(Oxidize) are always useful: say what Symfony/PHP does and what happened.

## License

By contributing, you agree that your contributions are licensed under the
same terms as the project: MIT OR Apache-2.0, at the user's option.
