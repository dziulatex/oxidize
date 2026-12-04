# Routes and handlers

Everything Rust exposes to Symfony: routes, services PHP calls, functions,
listeners. Calls in the other direction (Rust -> PHP) are in
[Calling PHP from Rust](calling-php-from-rust.md); Messenger handlers and console
commands in [Messenger and commands](messenger-and-commands.md).

```rust
use oxidize::prelude::*;

// A Symfony route, handled by Rust. Security runs in Symfony first.
#[route("/api/report/{id}", methods = ["GET"], name = "report")]
#[is_granted("ROLE_USER")]
fn report(id: u32, ctx: &Ctx) -> Result<Json<Report>, HttpError> { /* ... */ }

// PHP calls Rust: every class autowiring the interface now runs this.
#[derive(Default)]
pub struct PriceCalculator;

#[rust_service(implements = "App\\Pricing\\PriceCalculatorInterface")]
impl PriceCalculator {
    pub fn quote(&self, lines: Vec<Line>, country: String) -> Quote { /* ... */ }
}

#[listener(event = "kernel.response", priority = -10)]
fn powered_by(ev: &mut ResponseEvent) {
    ev.response.headers.insert("x-powered-by".into(), "oxidize".into());
}

oxidize_php::extension!();
```

```yaml
# config/routes/oxidize.yaml
oxidize:
    resource: .
    type: oxidize
```

## Routes

`#[route]` takes typed placeholders (`id: u32` -> 404 on bad input), `Request`,
a `Json<T>` body, and returns any `IntoResponse`.

- Placeholders starting with `_` that the Rust route declares (`{_locale}`) reach
  the handler in both modes. (See also
  [What Symfony's request in a scope sees](mode-b.md#what-symfonys-request-in-a-scope-sees).)
- Options on the route import (`prefix`, `requirements`) apply in Symfony only:
  the mode B server routes the paths as written in Rust.
- `#[route(.., scope = "required" | "fallback")]` sets the
  [scope policy](mode-b.md#scope-policy-fallback-or-required) of a native route
  in mode B; it is ignored in mode A.
- A route whose methods include one the mode B server's router cannot filter is
  covered in [Security](security.md#smaller-hardening).

## Security

`#[is_granted("ROLE_X")]` is checked by Symfony's authorization checker; the user
is passed to Rust. In mode A the firewall runs before every Rust route (except
`fast` routes without `#[is_granted]`, below). How mode B enforces the same rules
for native routes is in [Security](security.md).

## PHP -> Rust services

`#[rust_service(implements = ..)]` on an `impl` generates an adapter and an
interface alias: every PHP class that autowires the interface now gets the Rust
implementation. Incomplete implementations fail the container build.

*Native first:* a `<Trait>Service` resolves a Rust implementation (e.g. from a
Weld container through `Natives`) before the PHP proxy; `#[rust_service]`s answer
for their PHP interface id without a PHP round trip.

## Rust functions

`#[rust_fn]` functions are callable from any PHP code (`$rust->slugify(..)` via
the `RustFunctions` service) and from Twig (`twig = "filter" | "function"`).

## Listeners

- `kernel.request` (may short-circuit);
- `kernel.response` (applied as a header diff, cookies kept);
- any PHP event class: `#[listener(event = "App\\Event\\OrderPlaced")] fn(ev: T) -> Option<changes>`.
  The event is normalized; returned property changes are written back with the
  property accessor, best effort: unwritable ones are skipped and logged.

In mode B the server runs the Rust listeners around native routes.

## Threads and safety

- Handlers may use `std::thread`/rayon freely (see `/rust/stats-parallel` in the
  demo); the PHP engine is only entered from the PHP thread, enforced at runtime.
- Panics are caught at every entry point and become PHP exceptions; no PHP
  exception is left pending in native code. More in
  [Limits and edge cases](limits-and-edge-cases.md).

## Fast routes (mode A)

`#[route("/api/x", fast)]` routes are answered inside php-fpm **before Symfony
boots** (one call in the Symfony Runtime closure of `public/index.php`, see
`Oxidize\Bundle\FastPath\FastPath`):

- no PHP call: Symfony never boots; Rust listeners still run;
- the handler calls PHP (`#[inject]`, `ctx.service()`, `ctx.session()`): the
  kernel boots lazily, once, and every PHP call of that request shares one
  container, one Request and one session;
- `#[is_granted]`: the request goes through Symfony's router and firewall up to
  `AuthorizeListener`, which answers with the user, or Symfony answers 401 / 403 /
  login redirect, sent as is; `ctx.current_user()` on an unguarded fast route
  runs the firewall on demand;
- wrong method or no match: the normal Symfony path, unchanged.

Which routes are fast is a per-endpoint mapping, in code or in config:

```yaml
oxidize:
    fast_routes: ['rust_stats*']      # Rust routes by name or glob (or #[route(.., fast)])
    replace:                          # a Symfony route served by a Rust handler instead
        legacy_greet: rust_greet      # of its PHP controller; remove the line to switch back
```

A cache warmer compiles the selection into a table of Symfony's compiled route
regexes (`oxidize_fast_routes.php`), so requirements, defaults and URL decoding
match Symfony's router; routes with host/scheme/condition stay on Symfony.
`replace` also applies on the normal path (a listener right after the router).
Fast responses carry `x-oxidize-fast: 1`.

Symfony's own request/response listeners (CORS, locale, profiler, exception
handling) do not run for fast routes, which is why it is opt-in per route. Fast
routes skip Symfony entirely unless they have `#[is_granted]`, so do not put them
under `access_control` paths: protect them with `#[is_granted]`.

The fast path applies where every request starts a script (php-fpm, FrankenPHP
classic). Long-running workers boot the kernel once, so fast routes go through
the normal Symfony path there (same answers, checked under RoadRunner).
Throughput numbers: [Benchmarks](benchmarks.md#fast-routes-mode-a).
