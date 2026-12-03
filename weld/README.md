# Weld

> **Status: experimental.** Not on crates.io yet; the core package is `weld-core`
> (the name `weld` is taken), imported as `weld`.

A dependency-injection container for Rust modelled on Symfony 7.4's DependencyInjection
component, and **compiled** the same way: a build script reads your crate's source,
runs compiler passes and dumps a plain Rust `Container` struct with typed getters. No
reflection, no runtime registry, no `dyn Any`.

```
build.rs ─ ContainerBuilder::new()
           .parameter(..)             parameters (typed) / %env()% parameters
           .add_compiler_pass(..)     user passes (Symfony CompilerPassInterface)
           .scan("src")               syn: #[service] items, ctor signatures, `use` resolution
           .build()                   autowire → params/env → cycle check → RustDumper
                                      → $OUT_DIR/container.rs
src/lib.rs ─ weld::include_container!();
```

Wiring errors stop `cargo build` in the build script with Symfony-style messages; type
mismatches end up in the generated code and are reported by rustc.

<p align="center"><img src="../docs/assets/weld-build-error.gif" width="720" alt="Terminal: an unregistered dependency makes cargo build fail with a Symfony-style autowiring error"></p>

## Before / after

**Symfony**

```yaml
# config/services.yaml
parameters:
    app.name: 'Weld Blog'
    app.default_port: 8080
services:
    _defaults: { autowire: true }
    App\:
        resource: '../src/'
```

```php
final class AppConfig {
    public function __construct(
        #[Autowire('%app.name%')] public string $name,
        #[Autowire('%env(int:default:app.default_port:BLOG_PORT)%')] public int $port,
    ) {}
}

#[AsAlias]
final class SmtpTransport implements Transport { /* ... */ }
final class NullTransport implements Transport { /* ... */ }

final class Mailer {
    public function __construct(private Transport $transport, private AppConfig $config) {}
}

#[Autoconfigure(shared: false)]
final class RequestId { /* ... */ }
```

**Weld**

```rust
// build.rs
weld_build::ContainerBuilder::new()
    .parameter("app.name", "Weld Blog")
    .parameter("app.default_port", 8080)
    .scan("src")
    .build();
```

```rust
pub struct AppConfig { pub name: String, pub port: u16 }

#[service]
impl AppConfig {
    pub fn new(
        #[param("app.name")] name: String,
        #[env("int:default:app.default_port:BLOG_PORT")] port: u16,
    ) -> Self { AppConfig { name, port } }
}

pub trait Transport: Send + Sync { fn send(&self, to: &str, body: &str) -> String; }

#[service] #[derive(Default)] pub struct SmtpTransport { /* ... */ }
#[as_alias] impl Transport for SmtpTransport { /* ... */ }
#[service] pub struct NullTransport;
impl Transport for NullTransport { /* ... */ }

pub struct Mailer { transport: Arc<dyn Transport>, config: Arc<AppConfig> }

#[service]
impl Mailer {
    pub fn new(transport: Arc<dyn Transport>, config: Arc<AppConfig>) -> Self { /* ... */ }
}

#[service(shared = false)] pub struct RequestId { /* Default impl */ }

// src/lib.rs
weld::include_container!();

// anywhere
let c = Container::new();
let mailer: Arc<Mailer> = c.mailer();             // typed getter
let t: Arc<dyn Transport> = c.get::<dyn Transport>(); // by type or trait
```

The generated getter is ordinary code:

```rust
pub fn mailer(&self) -> ::std::sync::Arc<crate::mailer::Mailer> {
    ::std::sync::Arc::clone(self.s_mailer.get_or_init(|| ::std::sync::Arc::new(self.build_mailer())))
}
fn build_mailer(&self) -> crate::mailer::Mailer {
    crate::mailer::Mailer::new(self.smtp_transport(), self.app_config())
}
```

## What is supported

| Feature | Weld | Symfony equivalent |
|---|---|---|
| Service from `#[service] impl T { fn new(..) }`, unit struct, or `Default` struct | yes | class service, constructor injection |
| Shared (default) / `#[service(shared = false)]` | yes | `shared: false` |
| Autowiring `Arc<T>` by type | yes | autowiring by class |
| `Arc<dyn Trait>`: `#[as_alias]`, or the only implementor (traits of the crate) | yes | interface alias, `#[AsAlias]` |
| Named alias `#[as_alias("x")]` + `#[target("x")]` | yes | named autowiring alias, `#[Target]` |
| `#[param("name")]` with typed builder values (string/int/float/bool) | yes, inlined | `%name%` |
| `#[env("cast:processor:...:VAR")]`, env parameters `"%env(...)%"` | casts `string`, `int`, `float`, `bool`, `json` (serde), `csv`, `url` (`weld::env::Url`), `query_string`, `enum:Type` (`FromStr`); processors `default`, `base64`, `file`, `trim`, `resolve`; read at first access | `%env()%` processors |
| Tags with priority and attributes: `#[tag("name", priority = 10, key = "x")]` | yes | `tags: [{ name, priority, ... }]` |
| `#[autoconfigure_tag]` / `#[autoconfigure_tag("name")]` on a trait | yes | `_instanceof`, `#[AutoconfigureTag]` |
| `#[as_tagged_item(index = "x", priority = n)]` | yes | `#[AsTaggedItem]` |
| `#[autowire_iterator("tag")] v: weld::ServiceIterator<dyn T>` (tag optional for autoconfigured traits) | yes, lazy: each service built when iteration reaches it, rewindable, `len()` without building; not a construction-time dependency (breaks cycles) | `#[AutowireIterator]` (lazy `RewindableGenerator`) |
| `#[autowire_iterator("tag")] v: Vec<Arc<dyn T>>` | yes, eager `Vec` in priority order | (no eager form in Symfony) |
| `#[autowire_locator("tag", index_by = "key")] l: ServiceLocator<dyn T>` | yes, lazy; `get(key)` → `Option`, `try_get(key)` → `Result<_, LocatorError>` with Symfony's message | `#[AutowireLocator]`, `ServiceNotFoundException` |
| `#[autowire_locator(Mailer, Blog)] l: ServiceLocator<dyn Any + Send + Sync>` + `get_as::<T>(id)` / `try_get_as::<T>(id)` | yes, lazy | `ServiceSubscriberInterface` |
| Generic element types (`ServiceIterator<dyn Handler<Order>>`, `Lazy<..>`, `Option<Arc<..>>`, callable signatures) with arguments imported by `use` | yes, resolved at any depth | (PHP has no generics) |
| `#[as_decorator(Transport, priority = n)]` + `#[inner] inner: Arc<dyn Transport>`, stacked | yes | `#[AsDecorator]`, `#[AutowireDecorated]`, `decoration_priority` |
| `on_invalid = "exception" / "ignore" / "null"` (`null` needs `#[inner] Option<Arc<..>>`) | yes | `decoration_on_invalid` |
| Static factory: `#[service] fn http_client(..) -> HttpClient`, or `#[factory] fn make() -> T` in an impl | yes | `factory: [Class, 'method']` |
| Service factory: `#[factory] fn create(&self, ..) -> T` on a service | yes | `factory: ['@service', 'method']` |
| `#[configurator(function)]` / `#[configurator(Service::method)]` (gets `&mut T`) | yes | `configurator:` |
| Setter injection: `#[required] fn set_x(&mut self, x: Arc<X>)` | yes | `calls:`, `#[Required]` |
| `#[when(env = "dev")]`, `#[when_not(env = "prod")]`; env = `.environment()`, `$WELD_ENV`, or profile | yes | `#[When]`, `#[WhenNot]` |
| `#[exclude]` on an item or an inline module | yes | `#[Exclude]`, `exclude:` |
| `weld::Lazy<T>` arguments (resolved on first use; breaks cycles) | yes | `lazy: true`, `#[Autowire(lazy: true)]` |
| `#[autowire_service_closure] f: Arc<dyn Fn() -> Arc<T> + Send + Sync>` | yes | `#[AutowireServiceClosure]` |
| `#[autowire_callable(service = T, method = "m", lazy = bool)] f: Arc<dyn Fn(A) -> R ..>` | yes | `#[AutowireCallable]` |
| `Option<Arc<T>>`: `None` when no service exists (ambiguity is still an error) | yes | nullable / `IGNORE_ON_INVALID_REFERENCE` |
| `#[service(public = bool)]`, private by default; `Defaults { public }` | yes | `public:`, `_defaults` |
| Unused private services removed; `Container::PRIVATE_IDS` lists the kept ones | yes | `RemoveUnusedDefinitionsPass` |
| `#[service(synthetic = true)]` + `container.set_x(Arc<X>)` | yes | `synthetic: true` |
| `#[service(is_abstract = true)]` templates, `#[service(parent = Base)]` children | yes (tags, calls, configurator, public, shared=false inherit) | `abstract:`, `parent:` |
| `.bind("$name" / "Type $name" / "Type", BindValue::..)`, `Defaults { autoconfigure }` | yes (container-wide) | `_defaults: bind / autoconfigure` |
| `#[autowire(expression = "service('blog::config::AppConfig').port > 1024 ? 'high' : 'low'")]` | yes, compiled to Rust at build time (rustc type-checks it) | `#[Autowire(expression: ..)]`, `@=` |
| `#[autowire(service = "id" \| Type)]`, `#[autowire(param = "..")]`, `#[autowire(env = "..")]` | yes | `#[Autowire(service:/param:/env:)]` |
| Expression parameters (`"@=..."`) and `BindValue::Expression` | yes | `@=` values |
| Bundles: `impl Bundle` + `.bundle(..)` / `.bundle_with(.., config)` (services, parameters, aliases, tags, attribute autoconfiguration, passes) | yes, see [Bundles](#bundles) | `AbstractBundle`, `Extension` |
| User compiler passes, with priority | yes (before autowiring) | `CompilerPassInterface` |
| Errors: missing / ambiguous service, unsupported argument, missing parameter, bad env prefix, cycles | build-script errors | exceptions at container compile |

Example error (from `crates/weld-build/tests/fixtures/missing_service`):

```
weld: the container could not be compiled (1 error(s)):

  Cannot autowire service "fixture_missing_service::Mailer": argument "transport" of method "new()"
  references trait "fixture_missing_service::Transport" but no such service exists.
  Did you create a service that implements this trait?
```

## Layout

- `crates/weld` – runtime: `include_container!`, `Provide<T>`, `Parameter`, `env` processors.
- `crates/weld-macros` – `#[service]`, `#[as_alias]` (strip `#[param]`/`#[env]`/`#[target]` so the code compiles; no wiring logic).
- `crates/weld-build` – scanner (`syn`), model, compiler passes, `RustDumper`.
- `crates/weld-cli` – the `weld` command (`debug:container`, `debug:autowiring`, `lint`).
- `examples/blog` – every feature, each with tests; `cargo run -p blog`, `BLOG_PORT=9000 BLOG_DRY_RUN=1 cargo run -p blog`.
- `crates/weld-messenger` (+ `-macros`, `-bundle`) – Symfony Messenger for Rust, wire-compatible with PHP
  queues; `examples/messenger-interop` is its Weld worker for the PHP interop E2E. See
  [its README](crates/weld-messenger/README.md).

## Expressions

Symfony's DI expression language, compiled by the build script into Rust inside
`container.rs` instead of being evaluated at run time:

- literals (int, float, string, `true`/`false`/`null`, `[..]` arrays, `{..}` hashes);
- arithmetic `+ - * / % **`, comparison `== === != !== < > <= >=`, `and`/`&&`, `or`/`||`,
  `not`/`!`, bitwise `| ^ &`, `~` concatenation, `?:` / `? :` / `??`, `in` / `not in`,
  ranges `a..b`, `matches '/regex/flags'`, `contains`, `starts with`, `ends with`;
- `a.b` (field, cloned), `a.b(..)` (method call), `a?.b` (nullsafe, via `Option::map`), `a[i]`;
- `service('id')` → the container getter, `parameter('name')` → the value inlined,
  `env('PROCESSORS:NAME')` → the env lookup, `constant('path::CONST')`, and the `container`
  variable (`container.mailer()` is the getter).

Constant sub-expressions are folded at build time (`parameter('app.name') ~ '!'` becomes a
string literal). `service(..)` references count for circular-reference detection and keep
private services from being removed. Unknown services, parameters and functions, and syntax
errors (with Symfony's "around position N for expression ..." wording) stop the build; type
mismatches are rustc errors in the generated code.

Differences from Symfony: operands are Rust values, so `~` needs `Display`, `/` on two
runtime integers is integer division, `**` uses `.pow()`, `and`/`or`/`not`/`?:` use
PHP-like truthiness (`weld::expr::Truthy`), and `??` expects an `Option`. `arg(n)` is not
available (there is no service closure context), and there are no custom functions
(`ExpressionFunctionProviderInterface`).

## Bundles

A bundle is a crate that contributes services, parameters, aliases, tags and compiler
passes to the application's container, like a Symfony bundle and its extension. The
application adds it as a build-dependency (and as a normal dependency, since the
generated container names its types):

```rust
// build.rs
weld_build::ContainerBuilder::new()
    .scan("src")
    .bundle(weld_messenger_bundle::MessengerBundle)
    .bundle_with(weld_orm_bundle::OrmBundle::default(), OrmConfig { database_url: Some("%env(APP_DB)%".into()) })
    .build();
```

Writing one:

```rust
#[derive(Default)]
pub struct OrmBundle { config: OrmConfig }

impl weld_build::Bundle for OrmBundle {
    type Config = OrmConfig;                       // typed config; `()` when none
    fn name(&self) -> &str { "weld_orm" }
    fn configure(&mut self, config: OrmConfig) { self.config = config; }
    fn register(&self, b: &mut ContainerBuilder) {
        b.parameter_default("weld_orm.database_url", "%env(DATABASE_URL)%");
        b.register("weld_orm::Database")             // id = class, a path in the bundle crate
            .factory("weld_orm::bundle::database")
            .param("url", "weld_orm.database_url")
            .public(true);
        b.register("weld_orm::EntityManager")
            .factory("weld_orm::bundle::entity_manager")
            .autowire("db", "weld_orm::Database")
            .shared(false);
    }
}
```

| Symfony | Weld |
|---|---|
| `class AcmeBundle extends AbstractBundle` | `impl weld_build::Bundle for AcmeBundle` |
| `getContainerExtension()->getAlias()` (`acme`) | `fn name(&self) -> &str` (a bundle registered twice is an error) |
| `configure(DefinitionConfigurator)` + processed config in `loadExtension()` | `type Config` + `fn configure(&mut self, config)`; `.bundle_with(bundle, config)` |
| `loadExtension()` / `Extension::load()` | `fn register(&self, builder: &mut ContainerBuilder)` |
| `$container->register(Foo::class)->setFactory(..)->addArgument(..)` | `b.register("crate_x::Foo").factory("crate_x::make").param(..)` / `.autowire(..)` / `.env(..)` / `.expression(..)` |
| `->addTag('x', [..])`, `->setPublic()`, `->setShared(false)` | `.tag(Tag)`, `.public(true)`, `.shared(false)` |
| `$container->setParameter()` / app config overriding defaults | `b.set_parameter(..)` / `b.parameter_default(..)` (the app's `.parameter(..)` wins) |
| `$container->setAlias(Interface::class, Foo::class)` | `b.set_alias("crate_x::Trait", "crate_x::Foo")` |
| `registerForAutoconfiguration(Interface::class)->addTag()` | `b.autoconfigure_trait("crate_x::Trait", Tag::new(..))` |
| `registerAttributeForAutoconfiguration(AsX::class, ..)` | `b.autoconfigure_attribute("as_x", Tag::new(..), Some("hint"))` (struct or inherent `impl` attribute) |
| `build(ContainerBuilder)` + `addCompilerPass($pass, $type, $priority)` | `b.add_pass(pass, priority)` |
| tagged iterator argument | `.tagged_iterator("name", "tag", "crate_x::Trait")` |
| app services override bundle services | an app `#[service]` for the same type replaces the bundle definition |
| private, removed when unused | same: bundle services follow `_defaults.public` and are removed when private and unused |

Classes and factories of a bundle are paths in its own crate (`weld_orm::Database`); they
are matched against what application code resolves (`use weld_orm::Database;` then
`Arc<Database>`) and emitted as `::weld_orm::Database`. `weld-messenger-bundle` and
`weld-orm-bundle` are complete examples.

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
item-order-independent dumps, back edges reported as cycles); compile-fail tests that run
`cargo build` on fixture crates and assert the error text.

## Known limitations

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
- Autowiring matches a trait by its path only, not by its generic arguments:
  `dyn Handler<A>` and `dyn Handler<B>` are the same trait to Weld. `Arc<dyn Handler<A>>`
  with implementors of both is ambiguous (use `#[as_alias("..")]` + `#[target]`), and
  `#[autoconfigure_tag]` on a generic trait tags every `Handler<_>` implementor, so an
  iterator of `dyn Handler<A>` that meets a `Handler<B>`-only service is a rustc error in
  the generated container; give each type argument its own explicit tag. Symfony has no
  generics, so there is nothing to mirror.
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
