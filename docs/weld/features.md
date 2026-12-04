# Weld features

Everything the container supports, next to its Symfony equivalent, then the two
areas with the most detail: generic traits and expressions. Back to the
[Weld README](../../weld/README.md).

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
| Autowiring by generic arguments: `Handler<Order>` and `Handler<User>` are two traits for impls, `#[as_alias]` / named aliases, `#[target]`, `Option<Arc<..>>`, `#[as_decorator(Handler<Order>)]`, iterators and locators; see [Generic traits](#generic-traits) | yes | (PHP has no generics; closest: Messenger's `handles` tag attribute) |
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
| Bundles: `impl Bundle` + `.bundle(..)` / `.bundle_with(.., config)` (services, parameters, aliases, tags, attribute autoconfiguration, passes) | yes, see [Bundles](bundles.md) | `AbstractBundle`, `Extension` |
| User compiler passes, with priority | yes (before autowiring) | `CompilerPassInterface` |
| Errors: missing / ambiguous service, unsupported argument, missing parameter, bad env prefix, cycles | build-script errors | exceptions at container compile |

Example error (from `weld/crates/weld-build/tests/fixtures/missing_service`):

```
weld: the container could not be compiled (1 error(s)):

  Cannot autowire service "fixture_missing_service::Mailer": argument "transport" of method "new()"
  references trait "fixture_missing_service::Transport" but no such service exists.
  Did you create a service that implements this trait?
```

## Generic traits

A trait's identity includes its generic arguments, resolved to canonical paths through
the `use` declarations of the module where they are written: `impl Handler<Order> for
Email` in one module and `Arc<dyn Handler<crate::shop::Order>>` in another name the same
trait, while `Handler<User>` is a different one.

```rust
#[autoconfigure_tag("app.handler")]
pub trait Handler<E>: Send + Sync { fn handle(&self, event: &E); }

#[service] pub struct Email;   impl Handler<Order> for Email { /* .. */ }
#[service] pub struct Welcome; impl Handler<User> for Welcome { /* .. */ }
#[service] pub struct Audit;   impl<E> Handler<E> for Audit { /* .. */ }   // every E

#[service]
impl Checkout {
    pub fn new(
        #[autowire_iterator] handlers: ServiceIterator<dyn Handler<Order>>, // Email, Audit
        welcome: Arc<dyn Handler<User>>, // ambiguous: Welcome and Audit
    ) -> Self { /* .. */ }
}
```

- Aliases are per instantiation: the only implementor of `Handler<Order>` (or the impl
  marked `#[as_alias]` / `#[as_alias("name")]`) is what `Arc<dyn Handler<Order>>`
  receives; `Container::ALIASES`, `get::<dyn Handler<Order>>()` and the generated `Provide`
  impls name the full type (`blog::events::Listener<blog::events::CommentPosted>`).
- Ambiguity and missing-service errors name the instantiation and list only its
  implementors; `Option<Arc<dyn Handler<X>>>` is `None` only when nothing implements `X`'s
  instantiation.
- `#[autoconfigure_tag]` on a generic trait: **one tag name for the whole trait, one tag
  per implemented instantiation**, each with a `type_args` attribute naming the arguments
  (`type_args: blog::events::CommentPosted`), as Symfony Messenger tags every handler
  `messenger.message_handler` with a `handles` attribute. An iterator or locator of
  `dyn Handler<X>` (with the trait's tag implied or named explicitly) receives only the
  tagged services that implement `Handler<X>`; a tagged service with no known impl of the
  trait at all is kept and checked by rustc, as for non-generic traits. A bundle can
  instead register a rule for one instantiation:
  `b.autoconfigure_trait("x::Handler<x::Order>", Tag::new("orders"))`.
- A generic impl (`impl<E> Handler<E> for Audit`) implements every instantiation: it is in
  every `Handler<X>` iterator (rustc checks the bounds), counts as a candidate for
  ambiguity, and is used when it is the only candidate; it has no alias of its own, so
  `#[as_alias]` on it is a build error.
- `#[as_decorator(Handler<Order>)]` decorates that instantiation only.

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
