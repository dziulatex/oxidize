# Weld: known limitations

Where Weld differs from Symfony or does not follow Rust code yet. Back to the
[Weld README](../../weld/README.md).

- Glob imports (`use a::*`) and re-exports (`pub use`) are not followed when resolving types.
- `#[path]` on modules and `cfg` other than `cfg(test)` are ignored by the scanner.
- Only `fn new` (or a factory) constructs a service; a unit struct is built as the literal
  `Type` even if it implements `Default`.
- Env failures (missing var, non-numeric `int:`) panic at first access of the service.
- Env processors: one cast, leftmost; `enum:` uses `FromStr` (Rust enums are not backed
  enums); `url:` returns a struct and strips the leading `/` of the path as Symfony does;
  `query_string:` returns flat key/value pairs (no `a[]=` arrays); `base64:` must decode to
  UTF-8; `resolve:` replaces parameters known at build time; `require`, `key`, `shuffle`,
  `not` and custom processors are not implemented.
- `Vec<Arc<dyn T>>` iterators stay eager (all services built with the consumer, and they
  count as construction-time dependencies, so they can form a circular reference); this is
  kept for existing code and for callers that want a slice. `ServiceIterator<dyn T>` is
  Symfony's lazy iterable.
- `ServiceLocator::get` returns `Option` where Symfony's `get()` throws: a lookup by a
  runtime key is a recoverable condition in Rust (the `HashMap::get` idiom), and changing
  it would break existing callers. `try_get` / `try_get_as` return `LocatorError`, whose
  `NotFound` message is Symfony's ("Service "x" not found: the current service locator
  only knows about the "a" and "b" services."); use `?` or `.expect()` for exception-like
  behaviour.
- Generic traits: an impl parameter counts as "any argument" only when it is a whole
  argument (`impl<E> Handler<E>`); `impl<E> Handler<Vec<E>>` matches no instantiation.
  Lifetime and const generic arguments are compared as written. Generic *services*
  (`struct Repo<T>` with `#[service]`) are not supported: a service is one concrete type.
- A service tagged twice with the same name appears once in an iterator/locator (its first tag).
- Duplicate locator keys are a build error.
- `Lazy<T>` is an injection-point proxy (Symfony proxies whole services); dereferencing a
  `Lazy` from inside the constructor of the service it points back to deadlocks the
  `OnceLock` (it is the cycle the lazy reference was meant to defer).
- `bind` is container-wide only (no per-service `bind`); `parent` children cannot inherit
  constructor arguments (Rust constructors are typed functions).
- Paths inside attribute arguments (`#[autowire_callable(service = X)]`) are resolved by the
  scanner; when `X` is only imported for the attribute, write the full path to avoid an
  unused-import warning.
- Setter calls are construction-time edges: unlike PHP, they cannot break a circular reference.
- Factories must return a plain named type (no generics, no `Arc<T>`); `#[exclude]` cannot be
  put on an out-of-line `mod x;` (attribute macros on such modules are unstable in Rust).
- Decoration redirects aliases (`dyn Trait`) and moves the decorated service's tags to the
  outermost decorator; a consumer of the concrete type (`Arc<SmtpTransport>`) still gets the
  undecorated service, since a decorator is a different Rust type.
- Locators and `ServiceIterator`s hold a `Weak` reference to the container: using one after the last `Container`
  handle is dropped panics with "a lazy service reference outlived its container".
