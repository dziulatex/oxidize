# Oxidize + Weld

Move a Symfony application to Rust **gradually**, one route, service or message
handler at a time, instead of rewriting it.

- **[Oxidize](oxidize/README.md)**: Rust inside an existing Symfony 7.4 app, through a
  PHP extension and a bundle. Rust routes, `#[rust_service]`s that PHP code autowires
  by interface, Messenger handlers, listeners, Twig functions, access to the session,
  user, Validator, Serializer, Cache and DBAL from Rust. Later, flip it around (mode B):
  a native Rust server in front, the remaining PHP behind it (php-fpm or embedded),
  until nothing falls back to PHP.
- **[Weld](weld/README.md)**: the Rust side, modelled on Symfony: a compiled DI container
  with Symfony's attributes, bundles, a Doctrine-compatible ORM (`weld-orm`) and a
  Messenger that shares queues with Symfony (`weld-messenger`).

```
PHP app ──> PHP + Rust (mode A) ──> Rust + PHP (mode B) ──> Rust
```

Where it pays off, measured in this repository (details in the READMEs):

| | PHP | Rust |
|---|---:|---:|
| CSV report, 1M rows | 2.1 s | 0.25–0.8 s |
| XLSX export, 100k rows | 7.3–7.9 s, 351 MB | 0.35 s |
| Native route in mode B vs a Symfony request | ~1.4k req/s | ~18.5k req/s |

And where it doesn't: a request that mostly waits for the database gains little,
and a trivial endpoint inside Symfony (mode A) costs the same as PHP.

> **Status: experimental.** Tested end to end on php-fpm, CLI, FrankenPHP (classic and
> worker), Swoole, RoadRunner and embedded PHP, but not used in production yet.

## Layout

- `oxidize/`: Rust crates, the Symfony bundle (`oxidize/bundle`), a demo app, benchmarks, E2E tests.
- `weld/`: the DI container, `weld-orm`, `weld-messenger`, examples.
- `docker/`: build and test images (PHP extensions build in Docker).
- `docs/ROADMAP.md`: what's deferred and why.

## Running the tests

Everything that touches PHP builds and runs in Docker:

```bash
make image          # PHP 8.4 headers + Rust
make check          # Rust tests, bundle PHPUnit, demo E2E, mode B, Weld, ORM interop
make dev            # demo app on :8000, Rust changes live in a few seconds
```

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or
[MIT license](LICENSE-MIT) at your option. "Symfony" is a trademark of Symfony SAS;
this project is not affiliated with or endorsed by it.
