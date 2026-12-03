//! Service definitions: how a service is built, tagged and decorated.

use super::{ArgKind, Argument, ParamValue};
use std::collections::BTreeMap;

/// A tag on a service (`#[tag("app.handler", priority = 10, channel = "mail")]`).
#[derive(Debug, Clone, PartialEq)]
pub struct Tag {
    pub name: String,
    /// `None`: falls back to `#[as_tagged_item(priority)]`, then 0.
    pub priority: Option<i64>,
    pub attributes: BTreeMap<String, ParamValue>,
}

impl Tag {
    pub fn new(name: impl Into<String>) -> Self {
        Tag {
            name: name.into(),
            priority: None,
            attributes: BTreeMap::new(),
        }
    }
}

/// `#[as_tagged_item(index = "...", priority = n)]`: defaults for all tags of a service.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TaggedItem {
    pub index: Option<String>,
    pub priority: Option<i64>,
}

/// What to do when the decorated service does not exist (Symfony's `on_invalid`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OnInvalid {
    /// Build error (default).
    #[default]
    Exception,
    /// The decorator is removed.
    Ignore,
    /// The decorator is kept and its `#[inner]` argument is `None`.
    Null,
}

/// `#[as_decorator(Target, priority = n, on_invalid = "...")]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Decoration {
    /// Canonical path of the decorated service type or trait.
    pub target: String,
    /// Higher priority is applied first (closest to the decorated service).
    pub priority: i64,
    pub on_invalid: OnInvalid,
}

/// How the service instance is created.
#[derive(Debug, Clone, PartialEq)]
pub enum Constructor {
    /// `Type` (unit struct).
    Unit,
    /// `<Type as Default>::default()`.
    Default,
    /// `Type::method(args...)`.
    Method { name: String, args: Vec<Argument> },
    /// Static factory: `path::to::function(args...)` (Symfony `factory: [Class, 'm']`).
    Function { path: String, args: Vec<Argument> },
    /// Service factory: `factory_service.method(args...)`; `args[0]` is the factory
    /// service itself (Symfony `factory: ['@service', 'm']`).
    ServiceMethod { method: String, args: Vec<Argument> },
}

/// A setter call made after construction (`#[required] fn set_x(&mut self, ..)`).
#[derive(Debug, Clone, PartialEq)]
pub struct Call {
    pub method: String,
    pub args: Vec<Argument>,
}

/// Called with `&mut service` after construction and setter calls.
#[derive(Debug, Clone, PartialEq)]
pub enum Configurator {
    /// `path::to::configure(&mut service)`.
    Function(String),
    /// `configurator_service.method(&mut service)`; `receiver` is the configurator service.
    Service {
        receiver: Box<Argument>,
        method: String,
    },
}

/// A service definition.
#[derive(Debug, Clone, PartialEq)]
pub struct Definition {
    /// Public id, e.g. `blog::mailer::Mailer` (Symfony: the FQCN).
    pub id: String,
    /// Canonical path used in generated code, e.g. `crate::mailer::Mailer`.
    pub class: String,
    /// Shared (one instance per container) or a new instance per call.
    pub shared: bool,
    pub constructor: Constructor,
    pub calls: Vec<Call>,
    pub configurator: Option<Configurator>,
    pub tags: Vec<Tag>,
    pub tagged_item: TaggedItem,
    pub decorates: Option<Decoration>,
    /// `None` until defaults are applied; see [`Definition::is_public`].
    pub public: Option<bool>,
    /// Set at runtime with `container.set_<getter>(..)`, never constructed.
    pub synthetic: bool,
    /// A template for children, never instantiated.
    pub is_abstract: bool,
    /// Canonical path of the parent definition's class.
    pub parent: Option<String>,
}

impl Definition {
    pub fn new(id: impl Into<String>, class: impl Into<String>) -> Self {
        Definition {
            id: id.into(),
            class: class.into(),
            shared: true,
            constructor: Constructor::Unit,
            calls: Vec::new(),
            configurator: None,
            tags: Vec::new(),
            tagged_item: TaggedItem::default(),
            decorates: None,
            public: None,
            synthetic: false,
            is_abstract: false,
            parent: None,
        }
    }

    /// Name of the constructor/factory, for messages: `new()`, `create()`.
    pub fn constructor_name(&self) -> String {
        match &self.constructor {
            Constructor::Method { name, .. } | Constructor::ServiceMethod { method: name, .. } => {
                format!("{name}()")
            }
            Constructor::Function { path, .. } => {
                format!("{}()", path.rsplit("::").next().unwrap_or(path))
            }
            Constructor::Unit | Constructor::Default => "new()".into(),
        }
    }

    /// Constructor (or factory) arguments.
    pub fn args(&self) -> &[Argument] {
        match &self.constructor {
            Constructor::Method { args, .. }
            | Constructor::Function { args, .. }
            | Constructor::ServiceMethod { args, .. } => args,
            _ => &[],
        }
    }

    /// The argument list, turning a `Unit`/`Default` constructor into `new()` first.
    pub fn args_mut_vec(&mut self) -> &mut Vec<Argument> {
        if matches!(self.constructor, Constructor::Unit | Constructor::Default) {
            self.constructor = Constructor::Method {
                name: "new".into(),
                args: Vec::new(),
            };
        }
        match &mut self.constructor {
            Constructor::Method { args, .. }
            | Constructor::Function { args, .. }
            | Constructor::ServiceMethod { args, .. } => args,
            Constructor::Unit | Constructor::Default => unreachable!("converted above"),
        }
    }

    pub fn args_mut(&mut self) -> &mut [Argument] {
        match &mut self.constructor {
            Constructor::Method { args, .. }
            | Constructor::Function { args, .. }
            | Constructor::ServiceMethod { args, .. } => args,
            _ => &mut [],
        }
    }

    /// Every argument (constructor, setter calls, configurator receiver) with the
    /// name of the method it belongs to; same order as [`all_args_mut`](Self::all_args_mut).
    pub fn all_args(&self) -> Vec<(String, &Argument)> {
        let ctor = self.constructor_name();
        let mut out: Vec<(String, &Argument)> =
            self.args().iter().map(|a| (ctor.clone(), a)).collect();
        for call in &self.calls {
            out.extend(call.args.iter().map(|a| (format!("{}()", call.method), a)));
        }
        if let Some(Configurator::Service { receiver, method }) = &self.configurator {
            out.push((format!("{method}()"), receiver));
        }
        out
    }

    pub fn all_args_mut(&mut self) -> Vec<&mut Argument> {
        let mut out: Vec<&mut Argument> = Vec::new();
        match &mut self.constructor {
            Constructor::Method { args, .. }
            | Constructor::Function { args, .. }
            | Constructor::ServiceMethod { args, .. } => out.extend(args.iter_mut()),
            _ => {}
        }
        for call in &mut self.calls {
            out.extend(call.args.iter_mut());
        }
        if let Some(Configurator::Service { receiver, .. }) = &mut self.configurator {
            out.push(receiver);
        }
        out
    }

    /// Ids of the services needed to build this one (after autowiring). Locator and
    /// lazy iterator entries are not included (they cannot form a cycle).
    pub fn service_refs(&self) -> Vec<&str> {
        self.all_args()
            .into_iter()
            .flat_map(|(_, a)| match &a.kind {
                ArgKind::Service(id) | ArgKind::OptionalService(Some(id)) => vec![id.as_str()],
                ArgKind::Callable {
                    lazy: false,
                    id: Some(id),
                    ..
                } => vec![id.as_str()],
                ArgKind::ServiceList {
                    ids, lazy: false, ..
                } => ids.iter().map(String::as_str).collect(),
                ArgKind::Expression { ast: Some(ast), .. } => {
                    let mut ids = Vec::new();
                    ast.walk(&mut |node| {
                        if let crate::expression::Expr::Service(id) = node {
                            ids.push(id.as_str());
                        }
                    });
                    ids
                }
                _ => vec![],
            })
            .collect()
    }

    /// Ids referenced lazily (locator and lazy iterator entries, `Lazy<T>`, closures).
    pub fn lazy_refs(&self) -> Vec<&str> {
        self.all_args()
            .into_iter()
            .flat_map(|(_, a)| match &a.kind {
                ArgKind::Lazy { id: Some(id), .. }
                | ArgKind::ServiceClosure { id: Some(id), .. }
                | ArgKind::Callable {
                    lazy: true,
                    id: Some(id),
                    ..
                } => vec![id.as_str()],
                ArgKind::ServiceMap { entries, .. } => {
                    entries.iter().map(|(_, id)| id.as_str()).collect()
                }
                ArgKind::ServiceList {
                    ids, lazy: true, ..
                } => ids.iter().map(String::as_str).collect(),
                _ => vec![],
            })
            .collect()
    }
    /// Whether the service can be fetched from the container (getter, `get::<T>()`).
    pub fn is_public(&self) -> bool {
        self.synthetic || self.public.unwrap_or(false)
    }

    /// The tags named `name`.
    pub fn tags_named<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Tag> {
        self.tags.iter().filter(move |t| t.name == name)
    }

    /// Effective priority of a tag of this service.
    pub fn tag_priority(&self, tag: &Tag) -> i64 {
        tag.priority.or(self.tagged_item.priority).unwrap_or(0)
    }
}
