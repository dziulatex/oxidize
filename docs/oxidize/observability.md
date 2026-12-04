# Observability: health, metrics, logs, shutdown, profiler

Health, metrics, logs and graceful shutdown are about the mode B server. The
profiler panel covers mode A requests (and PHP requests in general).

## Admin listener

`OXIDIZE_ADMIN_LISTEN` (e.g. `127.0.0.1:9100`; unset = off) serves, on its own
address:

- `GET /health/live`: 200 while the process serves;
- `GET /health/ready`: 200, or 503 with the failing checks as JSON: draining,
  php-fpm refusing connections or the embedded engine stopped, and, when the
  bundle can be asked (a service secret over php-fpm, or embedded PHP), the
  `access_control` rules not loaded, which is also the
  [protocol handshake](deployment.md#deploy-the-bundle-and-the-server-together);
- `GET /metrics`: Prometheus text format;
- with `OXIDIZE_ADMIN_SECRET`, `POST /admin/php/{op}`
  ([PHP control](mode-b.md#php-control)).

Nothing of it is on the public port, where `/_oxidize/*` stays refused; keep the
admin address off the internet.

## Metrics

Hand-rolled on atomics (`oxidize/crates/oxidize-server/src/metrics.rs`): one
relaxed increment per counter, no dependency.

| Metric | Notes |
|---|---|
| `oxidize_http_requests_total{route,kind,class}` | kind `native`, `proxied`, `internal`, `other`; route = the Rust route name, empty for the others |
| `oxidize_http_request_duration_seconds{route,kind}` | histogram |
| `oxidize_http_requests_in_flight` | |
| `oxidize_http_rejections_total{reason}` | `body_too_large` 413, `body_timeout` 408, `too_many_requests` 503, `too_many_connections` |
| `oxidize_php_calls_per_request` | histogram of service/state calls per native request |
| `oxidize_scope_opens_total{transport}`, `oxidize_scope_open_wait_seconds{transport}` | |
| `oxidize_scope_fallbacks_total` | |
| `oxidize_scope_refusals_total` | required scopes answered 503 |
| `oxidize_scope_busy_total`, `oxidize_scope_time_limit_total`, `oxidize_scope_shutdown_cuts_total`, `oxidize_scope_protocol_violations_total` | |
| `oxidize_fpm_scope_slots_in_use` / `_max` | |
| `oxidize_embed_threads`, `oxidize_embed_threads_busy`, `oxidize_embed_queue_depth`, `oxidize_embed_engine_restarts_total` | |
| `oxidize_authorize_replays_total{outcome}` | `granted`, `refused`, `error` |
| `oxidize_handler_panics_total`, `oxidize_protocol_mismatches_total` | |
| `oxidize_access_map_loaded`, `oxidize_access_map_failures_total` | |
| `oxidize_ready`, `oxidize_draining`, `oxidize_build_info{version,protocol}` | |

## Logs and request ids

`tracing` to stderr:

- `OXIDIZE_LOG` sets the filter in `RUST_LOG` syntax (default `info`; `RUST_LOG`
  is read when it is unset);
- `OXIDIZE_LOG_FORMAT=text` (default) or `json` (one object per line, with the
  request span's `request_id`, `method`, `path`);
- `debug` logs one line per request (status, microseconds).

Every request has an id: the client's `x-request-id` when it is 1..=128
characters of `[A-Za-z0-9._:-]` (UUIDs, hex and W3C trace ids fit; before, any
visible ASCII but quotes and backslashes, so `<>&;%{}$` reached logs and log
viewers), a fresh one otherwise. It is in every log line of the request, on the
response, and reaches PHP as the `X-Request-Id` header on every path (proxied
requests, request scopes, replays, per-call service requests): add it to
Symfony's logs with a Monolog processor reading
`$request->headers->get('X-Request-Id')`.

## Graceful shutdown

On SIGTERM or SIGINT the server turns not-ready, closes its public listener (new
connections are refused), and lets open connections finish their in-flight
requests for up to `OXIDIZE_SHUTDOWN_TIMEOUT_MS` (default 30000); their request
scopes end as usual (`kernel.response`, `kernel.terminate`).

Past the timeout every open scope is cut: PHP sees the end of its input and ends
the Symfony request, `kernel.terminate` included, without saving the session;
the handler's later PHP calls fail with `the request scope was ended because the
server is shutting down`. The handlers get 5 s more. Then the embedded engine
finishes its queued jobs and shuts down (php-fpm runs on), and the process exits
0. Give the orchestrator's kill grace period a few seconds more than
`OXIDIZE_SHUTDOWN_TIMEOUT_MS`.

## Profiler: what crossed the boundary

Wherever Symfony's profiler is enabled (dev, or test with `framework.profiler`),
the bundle adds a **Rust** collector; nothing to configure. With
`symfony/web-profiler-bundle` installed it shows in the toolbar and the profiler:

- toolbar: PHP -> Rust and Rust -> PHP call counts, time in Rust, time in PHP
  callbacks, the matched Rust route; yellow on a failed call, red on a panic or a
  PHP fatal error / `exit()` under Rust frames;
- panel "Rust": every crossing of the request in order, indented by nesting
  (PHP -> Rust handler -> PHP service -> `#[rust_service]` -> ...): kind
  (`route`, `fast_route`, `listener.*`, `function`, `service`, `message`,
  `command`; `php.service`, `php.state`, `php.has`; `shared` for
  `Oxidize\Shared` calls from PHP), name (route, `service::method`, state op),
  start, duration and self time, argument/result sizes in bytes, the HTTP status
  of a route, errors and panic messages; the matched route's Rust handler,
  Symfony route, `#[is_granted]` list and fast/normal path;
- Performance panel: each call is a Stopwatch event of category `oxidize`
  (`rust: route rust_greet`, `php: App\Service\Greeter::greet`), nested in
  Symfony's timeline.

Sizes are approximate payload bytes; contents are not recorded unless asked
(they may hold personal data):

```yaml
oxidize:
    profiler: { contents: true, max_content_bytes: 512 }   # truncated JSON previews
```

The extension records nothing unless the bundle starts its trace
(`Oxidize\Kernel::traceStart()`), which a `kernel.request` listener does only for
main requests the profiler collects; it is registered only where the `profiler`
service exists, and the trace stops at `kernel.terminate`. While off, each
crossing costs one thread-local flag check
([overhead measurements](benchmarks.md#profiler-overhead)).

Not covered:

- fast-path requests (answered before Symfony boots, so never profiled);
- the Rust side of mode B (the server process records nothing; its request
  scopes are internal requests, kept out of the profiler);
- `ctx.shared()` calls made from Rust (only PHP's `Oxidize\Shared` calls are
  recorded);
- requests that end in a PHP fatal error (Symfony saves no profile).

A trace keeps at most 10,000 events (the panel reports how many more were
dropped). Sub-requests' calls appear in the main request's profile.
