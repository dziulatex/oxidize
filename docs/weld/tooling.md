# Weld tooling: the `weld` command and tests

Back to the [Weld README](../../weld/README.md). Run the commands below from `weld/`.

## The `weld` command

`weld-build` writes `weld-metadata.json` next to `container.rs`; the CLI runs
`cargo check` on a crate and reads it (or takes `--metadata FILE`).

```
cargo run -p weld-cli -- debug:container --manifest-path examples/blog/Cargo.toml
cargo run -p weld-cli -- debug:container mailer::Mailer --manifest-path examples/blog/Cargo.toml
cargo run -p weld-cli -- debug:container --tag blog.command --manifest-path examples/blog/Cargo.toml
cargo run -p weld-cli -- debug:container --parameters --manifest-path examples/blog/Cargo.toml
cargo run -p weld-cli -- debug:autowiring Transport --manifest-path examples/blog/Cargo.toml
cargo run -p weld-cli -- lint --manifest-path examples/blog/Cargo.toml
```

```
Information for Service "blog::mailer::Mailer"
 -------------- --------------------------------------------------------------------
  Option         Value
 -------------- --------------------------------------------------------------------
  Service ID     blog::mailer::Mailer
  Getter         mailer()
  Constructor    crate::mailer::Mailer::new()
  Arguments      transport: Arc<dyn Transport> = @blog::transport::MetricsTransport
                 config: Arc<AppConfig> = @blog::config::AppConfig
  ...
```

`lint` reports the build script's wiring errors and rustc errors located in the generated
`container.rs` (Symfony's `lint:container` type checks are done by rustc here).

## Tests

```
cargo test --workspace
```

Unit tests per module; property tests (env processors, env-chain parsing, cycle detection,
and on generated crates: scan roundtrip, scan idempotence, byte-identical and
item-order-independent dumps, back edges reported as cycles; generic trait ids independent
of the module and import style, argument order preserved, exact per-argument matching);
compile-fail tests that run `cargo build` on fixture crates and assert the error text.
