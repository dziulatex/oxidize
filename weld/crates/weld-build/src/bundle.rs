//! Bundles (Symfony's `Bundle` + `Extension`): reusable crates that contribute
//! services, parameters, aliases, tags and compiler passes to an application's
//! container.
//!
//! ```ignore
//! // in the bundle crate (a build-dependency of the application)
//! #[derive(Default)]
//! pub struct OrmBundle { url: Option<String> }
//!
//! impl Bundle for OrmBundle {
//!     type Config = OrmConfig;
//!     fn name(&self) -> &str { "orm" }
//!     fn configure(&mut self, config: OrmConfig) { self.url = config.database_url; }
//!     fn register(&self, b: &mut ContainerBuilder) {
//!         b.parameter_default("orm.url", "%env(DATABASE_URL)%");
//!         b.register("my_orm::Database").factory("my_orm::connect").param("url", "orm.url").public(true);
//!     }
//! }
//!
//! // the application's build.rs
//! ContainerBuilder::new().scan("src").bundle(OrmBundle::default()).build();
//! ```
//!
//! Classes and factories of a bundle are paths in *its* crate (`my_orm::Database`); the
//! application depends on that crate, and the generated code names them with a
//! leading `::`. Bundle services follow the same rules as scanned ones: autowired,
//! private by default (unless `_defaults.public`), removed when private and unused.

use crate::definition::{
    generics, ArgKind, Argument, Constructor, Definition, ElemType, ParamValue, Tag, TypeRef,
};
use crate::{BuildError, CompilerPass, ContainerBuilder};

/// A reusable set of container configuration (Symfony: a bundle and its extension).
pub trait Bundle {
    /// Typed configuration (Symfony: the bundle's `Configuration` tree). Use `()` when
    /// there is none.
    type Config: Default;

    /// A unique name (Symfony: the bundle alias, e.g. `framework`).
    fn name(&self) -> &str;

    /// Receives the configuration before [`register`](Self::register) (Symfony:
    /// `Extension::load()` with the processed config). The default ignores it.
    fn configure(&mut self, _config: Self::Config) {}

    /// Adds definitions, parameters, aliases, tags and compiler passes.
    fn register(&self, builder: &mut ContainerBuilder);
}

/// `my_crate::Type` / `::my_crate::Type` → `my_crate::Type` (the form scanned code
/// resolves to, so autowiring matches). Generic arguments get the canonical spacing and
/// lose their leading `::` too (`::x::H< ::x::A >` → `x::H<x::A>`).
fn normalize(path: &str) -> String {
    let path = path.trim_start_matches("::");
    if !path.contains('<') {
        return path.to_owned();
    }
    crate::scanner::canonical_type(path).unwrap_or_else(|| path.to_owned())
}

impl ContainerBuilder {
    /// Registers a bundle with its default configuration.
    pub fn bundle<B: Bundle>(self, bundle: B) -> Self {
        self.bundle_with(bundle, B::Config::default())
    }

    /// Registers a bundle with a configuration.
    pub fn bundle_with<B: Bundle>(mut self, mut bundle: B, config: B::Config) -> Self {
        bundle.configure(config);
        self.add_bundle(bundle);
        self
    }

    /// [`bundle`](Self::bundle) through `&mut` (a bundle registering another bundle).
    pub fn add_bundle<B: Bundle>(&mut self, bundle: B) {
        let name = bundle.name().to_owned();
        if self.container.bundles.contains(&name) {
            self.report(BuildError::Config(format!(
                "bundle \"{name}\" is registered twice"
            )));
            return;
        }
        self.container.bundles.push(name);
        bundle.register(self);
    }

    /// Sets a parameter, replacing any previous value (Symfony: `setParameter`).
    pub fn set_parameter(&mut self, name: &str, value: impl Into<ParamValue>) {
        self.container
            .parameters
            .insert(name.to_owned(), value.into());
    }

    /// Sets a parameter unless the application already set it.
    pub fn parameter_default(&mut self, name: &str, value: impl Into<ParamValue>) {
        self.container
            .parameters
            .entry(name.to_owned())
            .or_insert_with(|| value.into());
    }

    /// Defines a service whose id is its class path (Symfony: `register(Foo::class)`).
    /// The application may redefine it with its own `#[service]`.
    pub fn register(&mut self, class: &str) -> ServiceBuilder<'_> {
        let class = normalize(class);
        self.register_id(&class.clone(), &class)
    }

    /// Defines a service with an explicit id.
    pub fn register_id(&mut self, id: &str, class: &str) -> ServiceBuilder<'_> {
        let mut def = Definition::new(id, normalize(class));
        def.constructor = Constructor::Default;
        self.container.bundle_definitions.insert(id.to_owned());
        self.container.definitions.insert(id.to_owned(), def);
        ServiceBuilder {
            def: self
                .container
                .definitions
                .get_mut(id)
                .expect("just inserted"),
        }
    }

    /// Points `alias` (a trait path for `Arc<dyn Trait>`, or any id) to a service id.
    pub fn set_alias(&mut self, alias: &str, target: &str) {
        self.container
            .aliases
            .insert(normalize(alias), normalize(target));
    }

    /// Tags every service implementing `trait_path` (Symfony: `registerForAutoconfiguration()`).
    pub fn autoconfigure_trait(&mut self, trait_path: &str, tag: Tag) {
        self.container
            .instanceof
            .entry(normalize(trait_path))
            .or_default()
            .push(tag);
    }

    /// Tags every service whose struct or inherent `impl` block carries `#[attribute]`
    /// (Symfony: `registerAttributeForAutoconfiguration()`). With `require_service`,
    /// the attribute on a type that is not a service is a build error (the string is
    /// added to the message as a hint).
    pub fn autoconfigure_attribute(
        &mut self,
        attribute: &str,
        tag: Tag,
        require_service: Option<&str>,
    ) {
        let rule = self
            .container
            .attribute_tags
            .entry(attribute.to_owned())
            .or_default();
        rule.tags.push(tag);
        if let Some(hint) = require_service {
            rule.require_service = Some(hint.to_owned());
        }
    }

    /// Adds a compiler pass; higher priority runs first (before the built-in passes).
    pub fn add_pass(&mut self, pass: impl CompilerPass + 'static, priority: i32) {
        self.passes.push((priority, Box::new(pass)));
    }

    /// Records a configuration error; the build fails with it.
    pub fn report(&mut self, error: BuildError) {
        self.errors.push(error);
    }
}

/// Fluent access to a definition added by a bundle.
pub struct ServiceBuilder<'a> {
    def: &'a mut Definition,
}

impl ServiceBuilder<'_> {
    /// Built by a function (`my_crate::make(args..) -> Class`), Symfony's static factory.
    pub fn factory(self, path: &str) -> Self {
        let args = std::mem::take(self.def.args_mut_vec());
        self.def.constructor = Constructor::Function {
            path: normalize(path),
            args,
        };
        self
    }

    /// Built by `Class::method(args..)` (`new` by default when arguments are added).
    pub fn constructor(self, method: &str) -> Self {
        let args = std::mem::take(self.def.args_mut_vec());
        self.def.constructor = Constructor::Method {
            name: method.to_owned(),
            args,
        };
        self
    }

    /// Built as the unit struct `Class`.
    pub fn unit(self) -> Self {
        self.def.constructor = Constructor::Unit;
        self
    }

    /// Adds a constructor/factory argument.
    pub fn arg(self, name: &str, kind: ArgKind) -> Self {
        if matches!(
            self.def.constructor,
            Constructor::Default | Constructor::Unit
        ) {
            self.def.constructor = Constructor::Method {
                name: "new".into(),
                args: Vec::new(),
            };
        }
        self.def.args_mut_vec().push(Argument {
            name: name.to_owned(),
            type_text: String::new(),
            kind,
        });
        self
    }

    /// `Arc<Class>` of another service, autowired by type.
    pub fn autowire(self, name: &str, class: &str) -> Self {
        self.arg(
            name,
            ArgKind::Autowire {
                ty: TypeRef::Concrete(normalize(class)),
                target: None,
            },
        )
    }

    /// `Arc<dyn Trait>`, autowired through the trait's alias.
    pub fn autowire_dyn(self, name: &str, trait_path: &str) -> Self {
        self.arg(
            name,
            ArgKind::Autowire {
                ty: TypeRef::Dyn(normalize(trait_path)),
                target: None,
            },
        )
    }

    /// A parameter value (`%name%`).
    pub fn param(self, name: &str, parameter: &str) -> Self {
        self.arg(name, ArgKind::Param(parameter.to_owned()))
    }

    /// An env lookup (`int:default:p:VAR`).
    pub fn env(self, name: &str, expr: &str) -> Self {
        self.arg(name, ArgKind::EnvExpr(expr.to_owned()))
    }

    /// An expression (`service('x').name()`).
    pub fn expression(self, name: &str, source: &str) -> Self {
        self.arg(
            name,
            ArgKind::Expression {
                source: source.to_owned(),
                ast: None,
            },
        )
    }

    /// `Vec<Arc<dyn Trait>>` of every service tagged `tag`, by priority.
    pub fn tagged_iterator(self, name: &str, tag: &str, trait_path: &str) -> Self {
        self.iterator(name, tag, trait_path, false)
    }

    /// `weld::ServiceIterator<dyn Trait>` of every service tagged `tag`, by priority,
    /// each built when iteration reaches it.
    pub fn lazy_tagged_iterator(self, name: &str, tag: &str, trait_path: &str) -> Self {
        self.iterator(name, tag, trait_path, true)
    }

    fn iterator(self, name: &str, tag: &str, trait_path: &str, lazy: bool) -> Self {
        let path = normalize(trait_path);
        let text = if generics::is_generic(&path) {
            format!("dyn {}", crate::dumper::rust_path(&path))
        } else {
            format!("dyn ::{path}")
        };
        let elem = ElemType {
            text,
            ty: TypeRef::Dyn(path),
        };
        self.arg(
            name,
            ArgKind::TaggedIterator {
                tag: Some(tag.to_owned()),
                elem,
                lazy,
            },
        )
    }

    pub fn tag(self, tag: Tag) -> Self {
        self.def.tags.push(tag);
        self
    }

    pub fn public(self, public: bool) -> Self {
        self.def.public = Some(public);
        self
    }

    pub fn shared(self, shared: bool) -> Self {
        self.def.shared = shared;
        self
    }

    /// The definition itself, for anything the helpers do not cover.
    pub fn definition(&mut self) -> &mut Definition {
        self.def
    }
}

#[cfg(test)]
mod tests;
