# Messenger handlers and console commands

## Messenger

```rust
#[message_handler(message = "App\\Message\\ResizeImage")]
fn resize(msg: ResizeImage) -> Result<Resized, HandlerError> { /* ... */ }
```

- The message is a `Deserialize` struct with the PHP class's fields.
- Results land in `HandledStamp`; errors fail the message, so Messenger's retries
  work.
- Keep the extension loaded for `messenger:consume`: handlers are discovered when
  the container is compiled.
- Rust statics live as long as the consumer process (until `--limit`,
  `--time-limit` or `--memory-limit` restarts it).

Tested with a Redis transport, retries, the failure transport and Symfony
Scheduler: see [Deployment: runtimes](deployment.md#messenger-worker).

For a Rust process that consumes the same queues without PHP, see
[weld-messenger](../../weld/crates/weld-messenger/README.md).

## Console commands

```rust
#[command(name = "app:rust-report", description = .., args = ["month", "year?=2026"], options = ["format=text", "shout|s"])]
fn report(args: CommandArgs, ctx: &Ctx) -> Result<i32, CommandError> { /* ... */ }
```

- Registered as lazy Symfony commands (listed in `bin/console list`).
- Output is written when the command ends.
- Rust console commands run in PHP's CLI (`bin/console` with the extension), not
  in the mode B server.

Cron-style runs and Symfony Scheduler are tested in
[Deployment: runtimes](deployment.md#cron-and-scheduler).
