# weld-messenger

Symfony Messenger for Rust, **wire-compatible with PHP**. A Rust worker and a Symfony app read
and write the same queues — same table, same Redis streams, same envelope bytes — so handlers
can move from PHP to Rust one at a time ("mode B": a Rust app progressively replacing a Symfony
app).

```rust
use std::sync::Arc;
use weld_messenger::prelude::*;

#[message(php = "App\\Message\\OrderPlaced")]
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]          // PHP properties are camelCase
pub struct OrderPlaced { pub order_id: String, pub amount_cents: i64 }

#[as_message_handler(from_transport = "orders")]
async fn charge(msg: OrderPlaced) -> Result<(), HandlerError> {
    println!("charging {}", msg.order_id);
    Ok(())
}

let messenger = Arc::new(
    Messenger::builder()
        .doctrine_connection("default", &std::env::var("DATABASE_URL")?)   // DBAL URL works
        .transport_dsn("orders", "doctrine://default?queue_name=orders")
        .transport_dsn("failed", "doctrine://default?queue_name=failed")
        .retry_strategy("orders", MultiplierRetryStrategy::new(3, 1000, 2.0, 0))
        .failure_transport("failed")
        .route_type::<OrderPlaced, _, _>(["orders"])
        .build()?,
);
messenger.dispatch(OrderPlaced { order_id: "o-1".into(), amount_cents: 4250 },
                   vec![DelayStamp::new(5_000).into()]).await?;
Worker::new(messenger, ["orders"], WorkerOptions::default()).run_until_signal().await?;
```

## The PHP side: use the JSON serializer

Symfony's default transport serializer is `PhpSerializer`: it stores PHP `serialize()` output,
which only PHP can read. Switch the app (or the shared transports) to the Symfony serializer
with the JSON format:

```yaml
# config/packages/messenger.yaml
framework:
    messenger:
        serializer:
            default_serializer: messenger.transport.symfony_serializer
            symfony_serializer:
                format: json          # the default; xml/csv/yaml are not supported in Rust
        transports:
            orders: '%env(ORDERS_DSN)%'
            # or per transport:
            # orders: { dsn: '%env(ORDERS_DSN)%', serializer: messenger.transport.symfony_serializer }
```

Messages already queued with `PhpSerializer` cannot be read by Rust: drain them, or switch the
serializer on a new queue. Message classes must be (de)normalizable by `ObjectNormalizer`
(public properties or getters + constructor), and the Rust struct mirrors their normalized
form: same property names (`#[serde(rename_all = "camelCase")]`), `?string` →
`Option<String>`, `array` → `Vec<_>`/`BTreeMap<_, _>`, `DateTimeImmutable` → an RFC 3339 string
(e.g. `chrono::DateTime<FixedOffset>` with serde), backed enums → serde enums with the backing
values as `rename`s.

Other things to keep aligned:

- **Routing / queues**: a worker only receives what is routed to its transport. Give Rust and
  PHP their own queues (Doctrine `queue_name`, Redis stream) and route each message class to
  the side that handles it; a class only one side knows makes the other side reject it
  (Symfony does the same with classes it cannot decode).
- **Redis consumers**: give each worker its own consumer name
  (`redis://host:6379/stream/group/rust-worker-1`); two workers with the same name share one
  pending list.
- **Redis `serializer`**: Symfony's default is `1` (phpredis `SERIALIZER_PHP`: stream values are
  `s:<len>:"<json>";`). weld-messenger reads both forms and writes what `serializer` says, so
  keep the option identical on both sides (default on both: `1`).
- **PostgreSQL + delayed messages**: PHP's `PostgreSqlConnection` waits on LISTEN/NOTIFY and
  re-checks for delayed messages only every `check_delayed_interval` (default 60 s). Rust sends
  the same `pg_notify` on insert, but a *delayed* message becomes available later; lower
  `check_delayed_interval` if PHP must pick delayed messages up quickly (true of PHP-to-PHP too).
- **Bus names**: received messages are dispatched on the bus named in their `BusNameStamp`;
  unknown bus names fall back to the default bus.

## Symfony → weld-messenger

| Symfony | weld-messenger |
|---|---|
| message class `App\Message\X` | `#[message(php = "App\\Message\\X")]` on a serde struct/enum (`Message::PHP_CLASS`) |
| `#[AsMessageHandler]` on a class (`__invoke`) | `#[as_message_handler]` on the `impl` block (method `__invoke` or `handle`) |
| `#[AsMessageHandler]` on methods | `#[as_message_handler(..)]` on methods inside an `#[as_message_handler] impl` |
| `#[AsMessageHandler]` on a function-like handler | `#[as_message_handler]` on a free `fn`/`async fn` (registered via `inventory`) |
| `fromTransport: 'x'`, `bus: 'b'`, `priority: 10`, `handles: X::class`, `method: 'm'` | `from_transport = "x"`, `bus = "b"`, `priority = 10`, `handles = X`, `method = "m"` |
| handler throws | handler returns `Err(HandlerError)` (any `std::error::Error` converts with `?`) |
| `UnrecoverableMessageHandlingException` | `HandlerError::unrecoverable(..)` |
| `RecoverableMessageHandlingException(retryDelay: ms)` | `HandlerError::recoverable(..).with_retry_delay(ms)` |
| `HandledStamp::getResult()` | handler `Ok(value)` → `envelope.last::<HandledStamp>().result` (serde_json) |
| `MessageBusInterface::dispatch($m, [$stamps])` | `bus.dispatch(m, vec![stamp.into()]).await -> Result<Envelope>` |
| `Envelope::with/last/all/withoutAll` | `Envelope::with/last::<S>/all::<S>/without_all::<S>` |
| stamps `DelayStamp`, `TransportNamesStamp`, `HandledStamp`, `SentStamp`, `ReceivedStamp`, `RedeliveryStamp`, `ErrorDetailsStamp`, `BusNameStamp`, `SentToFailureTransportStamp`, `TransportMessageIdStamp` | same names, same JSON; any other stamp is kept as `RawStamp` and written back verbatim |
| custom stamp `App\Stamp\X` | `impl Stamp for X { const CLASS = "App\\Stamp\\X"; }` (the PHP class must exist) |
| `MiddlewareInterface` / `StackInterface` | `Middleware` / `Stack` (`stack.next(envelope).await`) |
| `framework.messenger.buses.<name>.middleware` | `.bus("name", vec![Arc::new(MyMiddleware)])` |
| `default_bus` | `.default_bus("name")` (default `messenger.bus.default`) |
| `buses.<b>.default_middleware.allow_no_handlers` | `.allow_no_handlers("b")` |
| `transports.<name>: dsn` | `.transport_dsn("name", dsn)` / `.transport("name", impl Transport)` |
| `transports.<name>.options` | `.transport_dsn_with("name", dsn, options)` |
| `transports.<name>.retry_strategy: {max_retries, delay, multiplier, max_delay, jitter}` | `.retry_strategy("name", MultiplierRetryStrategy::new(..).with_jitter(j))`; default 3 / 1000 / 2 / 0 / 0.1 like Symfony; `.no_retry("name")` |
| `failure_transport` (global / per transport) | `.failure_transport("f")` / `.failure_transport_for("t", "f")` |
| `routing: 'App\Message\X': [a, b]` (also `App\Message\*`, `*`) | `.route("App\\Message\\X", ["a", "b"])` / `.route_type::<X, _, _>([..])` |
| `doctrine.dbal.connections.default.url` | `.doctrine_connection("default", url)` |
| `serializer.default_serializer` | `.serializer(Arc<dyn Serializer>)` (default `SymfonySerializer`, JSON) |
| `messenger:consume a b --limit --time-limit --memory-limit --failure-limit --sleep` | `Worker::new(m, ["a", "b"], WorkerOptions { limit, time_limit, memory_limit, failure_limit, sleep, .. }).run_until_signal()` |
| `messenger:stop-workers`, SIGTERM/SIGINT | `worker.stop_handle().stop()`, `run_until_signal()` (finishes the current message) |
| `messenger:setup-transports` | `messenger.setup_transports().await` (also automatic with `auto_setup`) |
| `messenger:failed:show/retry/remove` | not built in; read the failure transport with `transport("failed").get()` (see the example's `failed:show`) |
| `in-memory://`, `sync://` | `InMemoryTransport` (`?serialize=true` round-trips through the serializer), `SyncTransport` |
| services autoconfigured by `#[AsMessageHandler]` | Weld services tagged `messenger.message_handler` by `weld-messenger-bundle` |

## Weld integration

`weld-messenger-bundle` is the build-time half (Symfony's `MessengerPass`):

```rust
// build.rs
weld_build::ContainerBuilder::new()
    .scan("src")
    .bundle(weld_messenger_bundle::MessengerBundle)
    .build();
```

```rust
pub struct OrderPlacedHandler { log: Arc<InteropLog> }

#[service]
impl OrderPlacedHandler {
    pub fn new(log: Arc<InteropLog>) -> Self { OrderPlacedHandler { log } }
}

#[as_message_handler(from_transport = "interop_rust")]
impl OrderPlacedHandler {
    async fn __invoke(&self, msg: OrderPlaced, envelope: &Envelope) -> Result<String, HandlerError> { .. }
}

// the messenger itself can be a service
#[service(public = true)]
pub fn messenger(config: Arc<InteropConfig>, handlers: Arc<MessengerHandlers>) -> Messenger {
    Messenger::builder().handlers(handlers.locator()) /* transports, routing, ... */ .build().unwrap()
}
```

The bundle's compiler pass reads the sources, tags every `#[service]` whose `impl` carries
`#[as_message_handler]` with `messenger.message_handler` (an `#[as_message_handler]` impl that is
not a service is a build error), and adds the public service
`weld_messenger::weld::MessengerHandlers` built from that tagged iterator
(`container.messenger_handlers()`). `MessengerHandlers::locator()` merges those service
handlers with the free-function handlers.

**Why tags for services and `inventory` for functions.** A handler with dependencies must be
built by the container, and Weld resolves services at build time from the source: tags and a
tagged iterator are Weld's native way to collect them, the dependencies are type-checked by
rustc, and nothing is looked up at run time. A free function has no dependencies, so it needs
no container at all; `inventory` registers it at link time, which keeps small workers and tests
container-free. `#[message]` types are registered through `inventory` too (PHP class → decoder),
because a receiver must decode every class it may meet, independently of the container.

## Compatibility matrix

Checked by `tests/interop/e2e.sh` against the Symfony 7.4 demo app (PHP 8.4 in Docker):

| | Doctrine / SQLite | Doctrine / PostgreSQL | Redis streams |
|---|---|---|---|
| PHP dispatches → Rust worker handles | ✓ | ✓ | ✓ |
| Rust dispatches → PHP `messenger:consume` handles | ✓ | ✓ | ✓ |
| `DelayStamp` PHP → Rust / Rust → PHP | ✓ / ✓ | ✓ / ✓ | ✓ / ✓ (`__queue` sorted set) |
| Rust worker: retries (2, 200 ms ×2), then failure transport | ✓ | ✓ | ✓ |
| PHP reads Rust's failure envelope (`ErrorDetailsStamp`, `RedeliveryStamp`s) | ✓ (`messenger:failed:show` too) | ✓ (`messenger:failed:show` too) | ✓ (not listable in Symfony) |
| PHP worker: retries, then failure transport; Rust reads it (with `FlattenException`) | ✓ | ✓ | ✓ |
| Schema identical to DBAL's (columns, types, index name) | ✓ | ✓ (`pg_dump` compared) | — |
| `FOR UPDATE SKIP LOCKED` / concurrent consumers | `BEGIN IMMEDIATE` | ✓ (test with 4 consumers) | consumer groups |
| `pg_notify` for PHP's LISTEN workers | — | ✓ | — |
| graceful SIGTERM | ✓ | | |

Envelope encoding is also checked offline: `tests/fixtures/php/*.json` are produced by PHP
(`tests/fixtures/generate.php` boots the demo app and uses its `messenger.default_serializer`)
and Rust decodes them and re-encodes them **byte for byte**, including PHP's `json_encode`
escaping (`\/`, `\uXXXX`), header order, `HandledStamp` results nulled, non-sendable stamps
dropped, unknown stamps and unknown message properties preserved.

| Transport | Status |
|---|---|
| `doctrine://` SQLite, PostgreSQL | yes |
| `doctrine://` MySQL/MariaDB, Oracle, SQL Server | no (sqlx MySQL would be a small addition) |
| `redis://` single node | yes (`serializer` 0/1, `stream_max_entries`, `delete_after_*`, `redeliver_timeout`, `claim_interval`, `dbindex`, auth) |
| `rediss://` (TLS), Redis Cluster, Sentinel | no |
| `amqp://` | no |
| `sync://`, `in-memory://` | yes |

## Tests

```sh
make messenger-test                    # unit, property and integration tests + clippy
make messenger-e2e                     # PHP <-> Rust on SQLite, PostgreSQL and Redis
# live transport tests against your own servers:
WELD_MESSENGER_PG_URL=postgresql://app:app@127.0.0.1:56432/app \
WELD_MESSENGER_REDIS_DSN=redis://127.0.0.1:56391 cargo test -p weld-messenger
php tests/fixtures/generate.php ../../../oxidize/examples/demo-app   # refresh PHP fixtures
```

Property tests: envelope encode → decode → encode is stable for arbitrary messages and stamps;
PHP-style JSON parses back to the same value; retry delays stay within jitter bounds and the
cap, and grow monotonically; PHP string (un)serialization round-trips.

## Known gaps

- AMQP, Beanstalkd, SQS and the Doctrine MySQL/Oracle/SQL Server platforms are not
  implemented; Redis Cluster and Sentinel neither.
- Only the JSON format of the Symfony serializer; `PhpSerializer`, XML and custom PHP
  serializers cannot be read.
- No `messenger:failed:*` commands, `messenger:stats`, `ListableReceiverInterface`,
  `keepalive()` or batch handlers (`BatchHandlerInterface`), no
  `DispatchAfterCurrentBusMiddleware` / `HandleTrait`, no `validation` or `doctrine_transaction`
  middleware (write them as `Middleware`).
- Undecodable messages (unknown class, bad JSON) are rejected and logged, like Symfony's
  receivers do; Symfony's worker would stop on the exception, the Rust worker continues.
- The Doctrine transport polls (the worker's `sleep`); it does not LISTEN on PostgreSQL.
- `--memory-limit` uses the process RSS (PHP uses `memory_get_usage()`).
- Rust errors appear in `ErrorDetailsStamp` with a Rust type name as `exceptionClass` and no
  `flattenException` (PHP tooling handles both).
- Message fields must be `Clone`: handlers receive the message by value.
