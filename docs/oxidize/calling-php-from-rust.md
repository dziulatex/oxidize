# Calling PHP from Rust

Rust code can call the app's PHP services and read the state of the running
Symfony request: session, user, Validator, Serializer, Cache, events, DBAL, Twig.
In mode A these calls reach the same request in-process; in mode B they go
through the [request scope](mode-b.md#request-scopes) (or per-call internal
requests).

## PHP services

```rust
#[php_service("App\\Repository\\SaleRepository")]
pub trait SaleRepository {
    fn find_for_report(&self, id: u32) -> Result<Vec<Sale>, ServiceError>; // -> findForReport()
}

#[route("/api/report/{id}", methods = ["GET"], name = "report")]
fn report(id: u32, ctx: &Ctx) -> Result<Json<Report>, HttpError> {
    let repo: SaleRepositoryProxy = ctx.get()?;          // a PHP service, typed
    Ok(Json(aggregate(&repo.find_for_report(id)?)))
}
```

- `#[php_service]` generates typed proxies (`ctx.get()`, or `#[inject]` a
  `<Trait>Service` argument); untyped: `ctx.service(id).call(..)`.
- Only ids exposed with `#[AsRustService]` or under `oxidize.services` are
  reachable.
- PHP exceptions reach Rust as `ServiceError::Call`; see
  [Limits and edge cases](limits-and-edge-cases.md#edge-cases-worth-knowing).

## Request state

`ctx.session().get/set/remove`, `ctx.attributes()`, `ctx.current_user()`,
`ctx.is_granted("ROLE_X")`, `ctx.flash(..)`: the same session and request PHP
sees. In mode B on the per-call path `ctx.attributes()` is refused (in a scope it
reaches the attributes of the scope's Symfony request).

## State operations: which families are enabled

Everything in this page except PHP services is a *state operation*. The families
with the widest reach are opt-in, in mode A too:

- `oxidize.state_ops` defaults to `[session, attributes, user, is_granted,
  flash, cache, twig]`;
- `validate`, `serializer`, `event` (denormalize into any class) and `dbal`
  (any SQL) must be listed to use `ctx.validate()`,
  `ctx.serialize*()`/`ctx.deserialize()`, `ctx.dispatch_event()` and
  `ctx.dbal()` (the demo app enables all of them);
- a disabled family fails the call with `State operation "dbal.execute" is
  disabled: add "dbal" to oxidize.state_ops.`

Why: in mode B the internal service secret lets its holder run the exposed
services and the enabled state operations ([Security](security.md#secrets)).

## Bridges

| Bridge | API |
|---|---|
| Validator (opt-in: `validate`) | `ctx.validate(&value, "App\\Dto\\Signup")` (or `validate_groups`): denormalized into the PHP class, validated against its constraints -> `Vec<Violation { path, message, code }>`; wrong types become violations |
| Serializer (opt-in: `serializer`) | `ctx.serialize(&value, "json", &[])`, `ctx.serialize_as(&value, "App\\Dto\\Product", "json", &["public"])` (through the class: `#[Groups]`, `#[SerializedName]`, encoders), `ctx.deserialize::<T>(data, class, format, groups)` |
| Cache | `ctx.cache("cache.app")`: `get`, `set(key, &v, ttl)`, `set_tagged` / `invalidate_tags` (tag-aware pools), `delete`, `clear`, `get_or_compute(key, ttl, \|\| ..)` (not stampede-protected); any Symfony pool, shared with PHP |
| Events (opt-in: `event`) | `ctx.dispatch_event("App\\Event\\X", &payload)` / `dispatch_event_as::<T>`: denormalized into the class, dispatched (PHP and Rust listeners run), returned after dispatch |
| DBAL (opt-in: `dbal`) | `ctx.dbal()`: `execute(sql, &params)`, `fetch_all::<T>`, `fetch_one`, `transaction(\|tx\| ..)` (commit on `Ok`, rollback on `Err`/panic) on Doctrine's `Connection` (`oxidize.dbal_connection`, default `doctrine.dbal.default_connection`) |
| Twig | `ctx.render("page.html.twig", &context)` with the app's environment (globals, extensions, `#[rust_fn]` filters) |

### DBAL and transactions

In mode A `ctx.dbal()` uses the same connection and transaction as PHP. In mode B
it does the same in a request scope, while `transaction()` returns an error on
per-call requests (use `scope = "required"` to rule those out). Rust code that
opens its own DB connection runs outside Doctrine's transaction.

### Twig context

The context is plain data (arrays): a template that calls entity methods
(`post.tags.empty`) needs an array-friendly form (`post.tags is not empty`).
