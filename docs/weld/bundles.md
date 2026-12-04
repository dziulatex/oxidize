# Weld bundles

Back to the [Weld README](../../weld/README.md); every feature: [Features](features.md).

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
`Arc<Database>`) and emitted as `::weld_orm::Database`. [`weld-messenger-bundle`](../../weld/crates/weld-messenger-bundle/src/lib.rs) and
[`weld-orm-bundle`](../../weld/crates/weld-orm-bundle/src/lib.rs) are complete examples.
