//! The container model compiler passes work on (Symfony's `ContainerBuilder` state:
//! definitions, aliases, parameters), plus what the scanner learned about trait impls.

pub mod generics;
mod service;

pub use service::*;

use std::collections::BTreeMap;

/// A type a constructor argument asks for through `Arc<...>`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum TypeRef {
    /// A concrete type, as a canonical path (`crate::mailer::Mailer`) or an external path.
    Concrete(String),
    /// `dyn Trait` (auto-trait bounds such as `Send + Sync` dropped): the canonical trait
    /// path with its canonical generic arguments (`crate::Handler<crate::shop::Order>`),
    /// see [`generics`].
    Dyn(String),
}

impl TypeRef {
    pub fn path(&self) -> &str {
        match self {
            TypeRef::Concrete(p) | TypeRef::Dyn(p) => p,
        }
    }
}

/// How an argument gets its value.
#[derive(Debug, Clone, PartialEq)]
pub enum ArgKind {
    /// Autowire by type; resolved to [`ArgKind::Service`] by the autowire pass.
    Autowire { ty: TypeRef, target: Option<String> },
    /// Reference to a service id.
    Service(String),
    /// `#[param("name")]`; resolved to [`ArgKind::Value`] or [`ArgKind::Env`].
    Param(String),
    /// `#[env("processors:NAME")]` before validation.
    EnvExpr(String),
    /// A literal value inlined into the generated code.
    Value(ParamValue),
    /// An expression; `ast` is filled (resolved and folded) by the expression pass.
    Expression {
        source: String,
        ast: Option<Box<crate::expression::Expr>>,
    },
    /// A validated env lookup.
    Env(EnvLookup),
    /// `#[autowire_iterator]` before resolution (`tag: None` = the element trait's
    /// `#[autoconfigure_tag]`). `lazy` for `ServiceIterator<T>`, eager for `Vec<Arc<T>>`.
    TaggedIterator {
        tag: Option<String>,
        elem: ElemType,
        lazy: bool,
    },
    /// `#[autowire_locator]` before resolution.
    Locator {
        source: LocatorSource,
        elem: ElemType,
    },
    /// Resolved iterator, in priority order: a `Vec` built with the service
    /// (`lazy: false`) or a `weld::ServiceIterator` building each service as
    /// iteration reaches it (`lazy: true`).
    ServiceList {
        elem: ElemType,
        ids: Vec<String>,
        lazy: bool,
    },
    /// Resolved locator: key → service id, instantiated lazily on `get`.
    ServiceMap {
        elem: ElemType,
        entries: Vec<(String, String)>,
    },
    /// The scanner could not map the argument to anything injectable.
    Unsupported,
    /// A malformed injection hint (reported by the autowire pass).
    Invalid(String),
    /// `#[inner]`: the service being decorated; resolved by the decorator pass.
    /// `optional` when declared as `Option<Arc<..>>`.
    Inner { optional: bool },
    /// `Some(service)` or `None`, for an `Option<Arc<..>>` argument.
    OptionalService(Option<String>),
    /// `Option<Arc<T>>` without hints: autowired, or `None` when no service exists
    /// (Symfony's `IGNORE_ON_INVALID_REFERENCE` / nullable arguments).
    OptionalAutowire { ty: TypeRef, target: Option<String> },
    /// `weld::Lazy<T>`: resolved when first used; `id` is filled by autowiring.
    Lazy {
        elem: ElemType,
        target: Option<String>,
        id: Option<String>,
    },
    /// `#[autowire_service_closure]`: `Arc/Box<dyn Fn() -> Arc<T>>` returning the service.
    ServiceClosure {
        wrapper: Wrapper,
        elem: ElemType,
        id: Option<String>,
    },
    /// `#[autowire_callable(service = S, method = "m")]`: `Arc/Box<dyn Fn(A..) -> R>`
    /// calling `S::m`. `params`/`ret` are canonical type texts.
    Callable {
        wrapper: Wrapper,
        service: TypeRef,
        method: String,
        params: Vec<String>,
        ret: String,
        lazy: bool,
        id: Option<String>,
    },
}

/// The smart pointer holding a generated closure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wrapper {
    Arc,
    Box,
}

/// A value bound to arguments by name and/or type (Symfony's `bind`).
#[derive(Debug, Clone, PartialEq)]
pub enum BindValue {
    /// `%param%`.
    Param(String),
    /// `%env(...)%` expression.
    Env(String),
    /// A service id, alias id or canonical type path.
    Service(String),
    /// A literal.
    Value(ParamValue),
    /// An expression (`service('x').name()`).
    Expression(String),
}

/// Container-wide defaults (Symfony's `_defaults`).
#[derive(Debug, Clone, PartialEq)]
pub struct Defaults {
    /// Services are private unless marked `public = true` (Symfony default: private).
    pub public: bool,
    /// Apply `#[autoconfigure_tag]` trait tags.
    pub autoconfigure: bool,
    /// Key → value: `"$name"`, `"Type $name"` or `"Type"` (type as written, e.g.
    /// `"Arc<dyn Logger>"`).
    pub bind: BTreeMap<String, BindValue>,
}

impl Default for Defaults {
    fn default() -> Self {
        Defaults {
            public: false,
            autoconfigure: true,
            bind: BTreeMap::new(),
        }
    }
}

/// The element type of a collection argument (`Arc<dyn Handler + Send + Sync>`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ElemType {
    /// Rust type emitted inside `Arc<...>`, paths canonical (`dyn crate::Handler + Send`).
    pub text: String,
    /// The principal type, used to find the trait's autoconfigured tag.
    pub ty: TypeRef,
}

/// Where a locator's services come from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LocatorSource {
    /// Services carrying a tag; keys from the tag attribute `index_by` (default `key`),
    /// then `#[as_tagged_item(index = ..)]`, then the service id.
    Tag {
        name: Option<String>,
        index_by: Option<String>,
    },
    /// An explicit list (Symfony's `ServiceSubscriberInterface`); keys are service ids.
    Services(Vec<TypeRef>),
}

/// One constructor argument.
#[derive(Debug, Clone, PartialEq)]
pub struct Argument {
    pub name: String,
    /// The type as written in the source, for error messages.
    pub type_text: String,
    pub kind: ArgKind,
}

/// A parameter value (`%name%`), typed as set on the builder.
#[derive(Debug, Clone, PartialEq)]
pub enum ParamValue {
    String(String),
    Int(i64),
    Float(f64),
    Bool(bool),
    /// A string of the exact form `%env(...)%`.
    Env(String),
    /// An expression, compiled where the parameter is used; a string starting with
    /// `@=` (Symfony's YAML convention) is an expression.
    Expression(String),
}

impl ParamValue {
    /// The string form used as an env `default:` fallback.
    pub fn as_fallback(&self) -> Option<String> {
        match self {
            ParamValue::String(s) => Some(s.clone()),
            ParamValue::Int(n) => Some(n.to_string()),
            ParamValue::Float(f) => Some(f.to_string()),
            ParamValue::Bool(b) => Some(if *b { "1" } else { "0" }.to_owned()),
            ParamValue::Env(_) | ParamValue::Expression(_) => None,
        }
    }
}

impl From<&str> for ParamValue {
    fn from(s: &str) -> Self {
        if let Some(expr) = s.strip_prefix("@=") {
            return ParamValue::Expression(expr.to_owned());
        }
        match s.strip_prefix("%env(").and_then(|r| r.strip_suffix(")%")) {
            Some(expr) => ParamValue::Env(expr.to_owned()),
            None => ParamValue::String(s.to_owned()),
        }
    }
}
impl From<String> for ParamValue {
    fn from(s: String) -> Self {
        ParamValue::from(s.as_str())
    }
}
impl From<i64> for ParamValue {
    fn from(n: i64) -> Self {
        ParamValue::Int(n)
    }
}
impl From<i32> for ParamValue {
    fn from(n: i32) -> Self {
        ParamValue::Int(n.into())
    }
}
impl From<u16> for ParamValue {
    fn from(n: u16) -> Self {
        ParamValue::Int(n.into())
    }
}
impl From<f64> for ParamValue {
    fn from(f: f64) -> Self {
        ParamValue::Float(f)
    }
}
impl From<bool> for ParamValue {
    fn from(b: bool) -> Self {
        ParamValue::Bool(b)
    }
}

/// The cast that ends an env processor chain (default: `string`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EnvCast {
    String,
    Int,
    Float,
    Bool,
    Json,
    Csv,
    Url,
    QueryString,
    /// `enum:Path:VAR`, canonical path of a type implementing `FromStr`.
    Enum(String),
}

/// A processor that transforms the value before the cast.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EnvStep {
    /// `default:param:` with the parameter's value inlined.
    Default(String),
    Base64,
    File,
    Trim,
    /// `resolve:`: `%param%` placeholders, replaced at run time.
    Resolve,
}

/// A validated env lookup, e.g. `int:trim:file:default:secret_file:SECRET_FILE`.
#[derive(Debug, Clone, PartialEq)]
pub struct EnvLookup {
    pub name: String,
    pub cast: EnvCast,
    /// In application order (the processor next to the name first).
    pub steps: Vec<EnvStep>,
}

/// `impl Trait for Type` found by the scanner, canonical paths.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct TraitImpl {
    /// Trait id with canonical generic arguments (`crate::Handler<crate::Order>`); impl
    /// type parameters used as arguments are [`generics::WILDCARD`].
    pub trait_path: String,
    pub type_path: String,
    /// `None`: no `#[as_alias]`; `Some(None)`: default alias; `Some(Some(n))`: named alias.
    pub alias: Option<Option<String>>,
}

/// Everything the passes and the dumper operate on.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ContainerDefinition {
    /// Crate name used to turn `crate::` paths into public ids.
    pub crate_name: String,
    pub definitions: BTreeMap<String, Definition>,
    /// Alias id (`blog::transport::Transport`, or `... name` for a named alias) → service id.
    pub aliases: BTreeMap<String, String>,
    pub parameters: BTreeMap<String, ParamValue>,
    pub trait_impls: Vec<TraitImpl>,
    /// Trait path → tags added to every service implementing it (Symfony's
    /// `registerForAutoconfiguration()` / `_instanceof`, `#[AutoconfigureTag]`). A key
    /// without generic arguments covers every instantiation of a generic trait (each
    /// tag gets a [`generics::TYPE_ARGS_ATTR`] attribute); a key with arguments covers
    /// that instantiation only.
    pub instanceof: BTreeMap<String, Vec<Tag>>,
    /// The build environment (`#[when(env = ..)]`), Symfony's `kernel.environment`.
    pub environment: String,
    pub defaults: Defaults,
    /// Names of the bundles registered, in order.
    pub bundles: Vec<String>,
    /// Ids defined by bundles; the application may redefine them (its definition wins,
    /// as app config overrides bundle config in Symfony).
    pub bundle_definitions: std::collections::BTreeSet<String>,
    /// Attribute name → tags for every service whose type carries it on a struct or
    /// inherent impl block (Symfony's `registerAttributeForAutoconfiguration()`).
    pub attribute_tags: BTreeMap<String, AttributeRule>,
}

/// What `ContainerBuilder::autoconfigure_attribute` registers.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct AttributeRule {
    pub tags: Vec<Tag>,
    /// `Some(hint)`: the attribute on a type that is not a service is a build error,
    /// with `hint` appended to the message.
    pub require_service: Option<String>,
}

impl ContainerDefinition {
    pub fn new(crate_name: impl Into<String>) -> Self {
        ContainerDefinition {
            crate_name: crate_name.into(),
            environment: "dev".into(),
            ..Default::default()
        }
    }

    /// `crate::a::B` → `<crate_name>::a::B`; other paths unchanged. Paths inside
    /// generic arguments are converted too (`crate::H<crate::A>` → `app::H<app::A>`).
    pub fn public_id(&self, path: &str) -> String {
        generics::map_paths(path, |p| match p.strip_prefix("crate::") {
            Some(rest) => format!("{}::{rest}", self.crate_name),
            None => p.to_owned(),
        })
    }

    pub fn add(&mut self, def: Definition) {
        self.definitions.insert(def.id.clone(), def);
    }

    /// Id of the service whose class is `path`, if any.
    pub fn id_for_class(&self, path: &str) -> Option<&str> {
        self.definitions
            .values()
            .find(|d| d.class == path)
            .map(|d| d.id.as_str())
    }

    /// Alias id for a trait's default alias.
    pub fn trait_alias_id(&self, trait_path: &str) -> String {
        self.public_id(trait_path)
    }

    /// Alias id for a named alias (Symfony: `"App\Transport $smtp"`).
    pub fn named_alias_id(&self, trait_path: &str, name: &str) -> String {
        format!("{} {name}", self.public_id(trait_path))
    }
}
