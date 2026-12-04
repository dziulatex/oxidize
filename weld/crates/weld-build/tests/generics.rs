//! Autowiring by generic arguments, through the whole pipeline: `Handler<A>` and
//! `Handler<B>` are two traits for implementations, aliases, autoconfiguration,
//! decorators, iterators, locators and the generated code.

use proptest::prelude::*;
use weld_build::definition::{ArgKind, ParamValue};
use weld_build::{Bundle, ContainerBuilder, Defaults, MemTree};

fn builder(tree: MemTree) -> ContainerBuilder {
    ContainerBuilder::new()
        .crate_name("app")
        .defaults(Defaults {
            public: true,
            ..Defaults::default()
        })
        .scan_tree(tree)
}

fn compile(tree: MemTree) -> weld_build::Compiled {
    builder(tree).compile().expect("compiles")
}

fn error(tree: MemTree) -> String {
    builder(tree).compile().expect_err("fails").to_string()
}

/// Events in `events`, the trait in `bus`, handlers in `handlers` (importing both).
fn shop(handlers: &str) -> MemTree {
    MemTree::default()
        .with("lib.rs", "pub mod bus; pub mod events; pub mod handlers;")
        .with("bus.rs", "pub trait Handler<E>: Send + Sync {}")
        .with("events.rs", "pub struct Order; pub struct User;")
        .with(
            "handlers.rs",
            &format!(
                "use std::sync::Arc; use weld::{{service, ServiceIterator, ServiceLocator}};\n\
                 use crate::bus::Handler; use crate::events::{{Order, User as U}};\n{handlers}"
            ),
        )
}

fn args(c: &weld_build::Compiled, id: &str) -> Vec<ArgKind> {
    c.container.definitions[id]
        .args()
        .iter()
        .map(|a| a.kind.clone())
        .collect()
}

#[test]
fn each_instantiation_has_its_own_implicit_alias() {
    let c = compile(shop(
        "#[service] pub struct OnOrder; impl Handler<Order> for OnOrder {}
         #[service] pub struct OnUser; impl Handler<U> for OnUser {}
         pub struct App;
         #[service] impl App { pub fn new(o: Arc<dyn Handler<Order>>, u: Arc<dyn Handler<crate::events::User>>) -> Self { App } }",
    ));
    let aliases = &c.container.aliases;
    assert_eq!(
        aliases["app::bus::Handler<app::events::Order>"],
        "app::handlers::OnOrder"
    );
    assert_eq!(
        aliases["app::bus::Handler<app::events::User>"],
        "app::handlers::OnUser"
    );
    assert_eq!(
        args(&c, "app::handlers::App"),
        [
            ArgKind::Service("app::handlers::OnOrder".into()),
            ArgKind::Service("app::handlers::OnUser".into())
        ]
    );
    // The generated code provides each instantiation with its full generic type.
    assert!(c.code.contains(
        "impl ::weld::Provide<dyn crate::bus::Handler<crate::events::Order>> for ContainerServices"
    ));
    assert!(c.code.contains(
        "impl ::weld::Provide<dyn crate::bus::Handler<crate::events::User>> for ContainerServices"
    ));
    assert!(syn::parse_file(&c.code).is_ok());
}

#[test]
fn ambiguity_names_the_instantiation_and_ignores_other_arguments() {
    let e = error(shop(
        "#[service] pub struct A; impl Handler<Order> for A {}
         #[service] pub struct B; impl Handler<Order> for B {}
         #[service] pub struct C; impl Handler<U> for C {}
         pub struct App;
         #[service] impl App { pub fn new(o: Arc<dyn Handler<Order>>) -> Self { App } }",
    ));
    assert!(
        e.contains(
            "references trait \"app::bus::Handler<app::events::Order>\" but no such service exists"
        ) && e.contains("\"app::handlers::A\", \"app::handlers::B\"")
            && !e.contains("app::handlers::C"),
        "{e}"
    );
}

#[test]
fn as_alias_and_named_aliases_are_per_instantiation() {
    let c = compile(shop(
        "#[service] pub struct A; #[as_alias] impl Handler<Order> for A {}
         #[service] pub struct B; #[as_alias] impl Handler<U> for B {} impl Handler<Order> for B {}
         #[service] pub struct C; #[as_alias(\"fast\")] impl Handler<Order> for C {}
         pub struct App;
         #[service] impl App { pub fn new(o: Arc<dyn Handler<Order>>, u: Arc<dyn Handler<U>>,
             #[target(\"fast\")] f: Arc<dyn Handler<Order>>, n: Option<Arc<dyn Handler<String>>>) -> Self { App } }",
    ));
    assert_eq!(
        args(&c, "app::handlers::App"),
        [
            ArgKind::Service("app::handlers::A".into()),
            ArgKind::Service("app::handlers::B".into()),
            ArgKind::Service("app::handlers::C".into()),
            ArgKind::OptionalService(None),
        ]
    );
    assert_eq!(
        c.container.aliases["app::bus::Handler<app::events::Order> fast"],
        "app::handlers::C"
    );
    // A target of another instantiation is not offered.
    let e = error(shop(
        "#[service] pub struct C; #[as_alias(\"fast\")] impl Handler<Order> for C {}
         pub struct App;
         #[service] impl App { pub fn new(#[target(\"fast\")] f: Arc<dyn Handler<U>>) -> Self { App } }",
    ));
    assert!(
        e.contains("no such target exists for trait \"app::bus::Handler<app::events::User>\". Available targets: none."),
        "{e}"
    );
}

#[test]
fn option_of_an_ambiguous_instantiation_is_still_an_error() {
    let e = error(shop(
        "#[service] pub struct A; impl Handler<Order> for A {}
         #[service] pub struct B; impl Handler<Order> for B {}
         #[service] pub struct C; impl Handler<U> for C {}
         pub struct App;
         #[service] impl App { pub fn new(o: Option<Arc<dyn Handler<Order>>>, u: Option<Arc<dyn Handler<U>>>) -> Self { App } }",
    ));
    assert!(e.contains("Handler<app::events::Order>"), "{e}");
    assert!(!e.contains("Handler<app::events::User>"), "{e}");
}

#[test]
fn autoconfigured_generic_trait_tags_each_instantiation_and_iterators_filter() {
    let tree = MemTree::default()
        .with("lib.rs", "pub mod bus; pub mod events; pub mod handlers;")
        .with("bus.rs", "#[weld::autoconfigure_tag] pub trait Handler<E> {}")
        .with("events.rs", "pub struct Order; pub struct User;")
        .with(
            "handlers.rs",
            "use std::sync::Arc; use weld::{ServiceIterator, ServiceLocator};
             use crate::bus::Handler; use crate::events::{Order, User};
             #[service] #[as_tagged_item(priority = 5)] pub struct A; impl Handler<Order> for A {}
             #[service] pub struct B; impl Handler<User> for B {}
             #[service] pub struct Both; impl Handler<Order> for Both {} impl Handler<User> for Both {}
             #[service] #[tag(\"app::bus::Handler\", priority = 1)] pub struct Explicit; impl Handler<User> for Explicit {}
             pub struct Bus;
             #[service] impl Bus { pub fn new(
                 #[autowire_iterator] orders: ServiceIterator<dyn Handler<Order>>,
                 #[autowire_iterator] users: Vec<Arc<dyn Handler<User>>>,
                 #[autowire_locator] by_id: ServiceLocator<dyn Handler<Order>>,
                 #[autowire_iterator(\"app::bus::Handler\")] explicit: ServiceIterator<dyn Handler<User>>,
             ) -> Self { Bus } }",
        );
    let c = compile(tree);
    let defs = &c.container.definitions;
    let type_args = |id: &str| -> Vec<Option<ParamValue>> {
        defs[id]
            .tags
            .iter()
            .map(|t| t.attributes.get("type_args").cloned())
            .collect()
    };
    let s = |v: &str| Some(ParamValue::String(v.into()));
    // One tag name for the trait, one tag per instantiation, `type_args` per tag.
    assert!(defs["app::handlers::Both"]
        .tags
        .iter()
        .all(|t| t.name == "app::bus::Handler"));
    assert_eq!(
        type_args("app::handlers::Both"),
        [s("app::events::Order"), s("app::events::User")]
    );
    assert_eq!(type_args("app::handlers::A"), [s("app::events::Order")]);
    // An explicit tag of the same name wins (no autoconfigured tag is added).
    assert_eq!(type_args("app::handlers::Explicit"), [None]);
    let a = args(&c, "app::handlers::Bus");
    let ids = |k: &ArgKind| match k {
        ArgKind::ServiceList { ids, .. } => ids.clone(),
        ArgKind::ServiceMap { entries, .. } => entries.iter().map(|(_, id)| id.clone()).collect(),
        other => panic!("{other:?}"),
    };
    assert_eq!(ids(&a[0]), ["app::handlers::A", "app::handlers::Both"]);
    assert_eq!(
        ids(&a[1]),
        [
            "app::handlers::Explicit",
            "app::handlers::B",
            "app::handlers::Both"
        ]
    );
    assert_eq!(ids(&a[2]), ["app::handlers::A", "app::handlers::Both"]);
    assert_eq!(ids(&a[3]), ids(&a[1]));
    assert!(c.code.contains(
        "::weld::ServiceIterator::<dyn crate::bus::Handler<crate::events::Order>>::new("
    ));
    assert!(syn::parse_file(&c.code).is_ok());
}

#[test]
fn explicit_tag_keeps_services_with_no_known_impl() {
    // `Other` carries the tag but no scanned impl of `Handler` at all: kept, as for a
    // non-generic trait (rustc checks it in the generated container).
    let c = compile(shop(
        "#[service] #[tag(\"h\")] pub struct A; impl Handler<Order> for A {}
         #[service] #[tag(\"h\")] pub struct B; impl Handler<U> for B {}
         #[service] #[tag(\"h\")] pub struct Other;
         pub struct Bus;
         #[service] impl Bus { pub fn new(#[autowire_iterator(\"h\")] v: ServiceIterator<dyn Handler<Order>>) -> Self { Bus } }",
    ));
    match &args(&c, "app::handlers::Bus")[0] {
        ArgKind::ServiceList { ids, .. } => {
            assert_eq!(ids, &["app::handlers::A", "app::handlers::Other"])
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn generic_impls_implement_every_instantiation() {
    let tree = MemTree::default()
        .with("lib.rs", "pub mod bus; pub mod events; pub mod handlers;")
        .with(
            "bus.rs",
            "#[weld::autoconfigure_tag] pub trait Handler<E> {}",
        )
        .with("events.rs", "pub struct Order; pub struct User;")
        .with(
            "handlers.rs",
            "use std::sync::Arc; use weld::ServiceIterator;
             use crate::bus::Handler; use crate::events::{Order, User};
             #[service] pub struct Audit; impl<E> Handler<E> for Audit {}
             #[service] pub struct A; impl Handler<Order> for A {}
             pub struct App;
             #[service] impl App { pub fn new(
                 #[autowire_iterator] orders: ServiceIterator<dyn Handler<Order>>,
                 u: Arc<dyn Handler<User>>,
             ) -> Self { App } }",
        );
    let c = compile(tree);
    let a = args(&c, "app::handlers::App");
    assert!(
        matches!(&a[0], ArgKind::ServiceList { ids, .. } if ids == &["app::handlers::A", "app::handlers::Audit"]),
        "{a:?}"
    );
    // `Handler<User>` is implemented only by the generic impl: it is the candidate.
    assert_eq!(a[1], ArgKind::Service("app::handlers::Audit".into()));
    // Its tag has no `type_args` (it covers every instantiation).
    assert_eq!(
        c.container.definitions["app::handlers::Audit"].tags[0]
            .attributes
            .get("type_args"),
        None
    );
    // `#[as_alias]` on such an impl is rejected.
    let e = error(shop(
        "#[service] pub struct Audit; #[as_alias] impl<E> Handler<E> for Audit {}",
    ));
    assert!(
        e.contains("#[as_alias] cannot be put on an impl that is generic"),
        "{e}"
    );
}

#[test]
fn decorators_target_one_instantiation() {
    let c = compile(shop(
        "#[service] pub struct OnOrder; impl Handler<Order> for OnOrder {}
         #[service] pub struct OnUser; impl Handler<U> for OnUser {}
         pub struct Logged;
         #[service] #[as_decorator(Handler<Order>, priority = 2)]
         impl Logged { pub fn new(#[inner] inner: Arc<dyn Handler<Order>>) -> Self { Logged } }
         impl Handler<Order> for Logged {}
         pub struct App;
         #[service] impl App { pub fn new(o: Arc<dyn Handler<Order>>, u: Arc<dyn Handler<U>>) -> Self { App } }",
    ));
    assert_eq!(
        args(&c, "app::handlers::App"),
        [
            ArgKind::Service("app::handlers::Logged".into()),
            ArgKind::Service("app::handlers::OnUser".into())
        ]
    );
    assert_eq!(
        args(&c, "app::handlers::Logged"),
        [ArgKind::Service("app::handlers::OnOrder".into())]
    );
    // Decorating an instantiation nobody implements is an error naming it.
    let e = error(shop(
        "#[service] pub struct OnUser; impl Handler<U> for OnUser {}
         pub struct Logged;
         #[service] #[as_decorator(Handler<Order>)]
         impl Logged { pub fn new(#[inner] inner: Arc<dyn Handler<Order>>) -> Self { Logged } }",
    ));
    assert!(
        e.contains("non-existent service \"app::bus::Handler<app::events::Order>\""),
        "{e}"
    );
}

#[test]
fn non_generic_traits_behave_as_before() {
    let tree = MemTree::default().with(
        "lib.rs",
        "use std::sync::Arc; use weld::ServiceIterator;
         #[autoconfigure_tag] pub trait T {}
         #[service] pub struct A; impl T for A {}
         pub struct App;
         #[service] impl App { pub fn new(t: Arc<dyn T>, #[autowire_iterator] all: ServiceIterator<dyn T>) -> Self { App } }",
    );
    let c = compile(tree);
    assert_eq!(c.container.aliases["app::T"], "app::A");
    let tags = &c.container.definitions["app::A"].tags;
    assert_eq!(tags.len(), 1);
    assert!(tags[0].attributes.is_empty());
    assert!(c
        .code
        .contains("impl ::weld::Provide<dyn crate::T> for ContainerServices"));
}

struct GenericBundle;

impl Bundle for GenericBundle {
    type Config = ();
    fn name(&self) -> &str {
        "generic"
    }
    fn register(&self, b: &mut ContainerBuilder) {
        // One tag for one instantiation only.
        b.autoconfigure_trait(
            "::app_bus::Handler< ::app_bus::Order >",
            weld_build::definition::Tag::new("orders"),
        );
        b.register("app_bus::Consumer")
            .autowire_dyn("h", "::app_bus::Handler<::app_bus::Order>")
            .lazy_tagged_iterator("all", "orders", "app_bus::Handler<app_bus::Order>");
    }
}

#[test]
fn bundles_name_instantiations_with_absolute_paths() {
    let tree = MemTree::default().with(
        "lib.rs",
        "use app_bus::{Handler, Order};
         // An external trait gets no implicit alias, so the impl says #[as_alias].
         #[service] pub struct OnOrder; #[as_alias] impl Handler<Order> for OnOrder {}
         #[service] pub struct OnAny; impl Handler<String> for OnAny {}",
    );
    let c = builder(tree)
        .bundle(GenericBundle)
        .compile()
        .expect("compiles");
    let defs = &c.container.definitions;
    assert_eq!(defs["app::OnOrder"].tags[0].name, "orders");
    assert!(defs["app::OnAny"].tags.is_empty());
    let a = args(&c, "app_bus::Consumer");
    assert_eq!(a[0], ArgKind::Service("app::OnOrder".into()));
    assert!(c
        .code
        .contains("::weld::ServiceIterator::<dyn ::app_bus::Handler<::app_bus::Order>>::new("));
}

/// Module names the property test can place the event, the trait and the impl in.
const MODULES: &[&str] = &["a", "b", "c"];

proptest! {
    /// The trait id of an impl does not depend on the module it is written in or on how
    /// the arguments are imported (`use` with or without rename, full `crate::` path,
    /// `super::`), and keeps the order of the arguments.
    #[test]
    fn impl_trait_ids_are_module_independent_and_order_preserving(
        impl_module in 0..MODULES.len(),
        events in prop::collection::vec((0..MODULES.len(), 0..3usize), 1..4),
    ) {
        let im = MODULES[impl_module];
        let mut files: Vec<Vec<String>> = vec![Vec::new(); MODULES.len()];
        let mut written = Vec::new();
        let mut expected = Vec::new();
        for (i, (module, style)) in events.iter().enumerate() {
            let m = MODULES[*module];
            files[*module].push(format!("pub struct E{i};"));
            expected.push(format!("crate::{m}::E{i}"));
            written.push(match (style, *module == impl_module) {
                (_, true) => format!("E{i}"),
                (0, false) => {
                    files[impl_module].push(format!("use crate::{m}::E{i};"));
                    format!("E{i}")
                }
                (1, false) => {
                    files[impl_module].push(format!("use crate::{m}::E{i} as R{i};"));
                    format!("R{i}")
                }
                _ => format!("super::{m}::E{i}"),
            });
        }
        let params: Vec<String> = (0..events.len()).map(|i| format!("P{i}")).collect();
        files[0].push(format!("pub trait H<{}> {{}}", params.join(", ")));
        files[impl_module].push("#[service] pub struct S;".into());
        files[impl_module].push(format!("impl crate::a::H<{}> for S {{}}", written.join(", ")));
        let mut tree = MemTree::default().with("lib.rs", "pub mod a; pub mod b; pub mod c;");
        for (m, items) in MODULES.iter().zip(&files) {
            tree = tree.with(&format!("{m}.rs"), &items.join("\n"));
        }
        let c = compile(tree);
        let imp = c.container.trait_impls.iter().find(|i| i.type_path == format!("crate::{im}::S")).unwrap();
        prop_assert_eq!(&imp.trait_path, &format!("crate::a::H<{}>", expected.join(", ")));
        // The implicit alias is the public form of the same id.
        let public = format!("app::a::H<{}>", expected.join(", ").replace("crate::", "app::"));
        prop_assert_eq!(&c.container.aliases[&public], &format!("app::{im}::S"));
    }

    /// Matching is exact on every argument: an impl of `H<.., X, ..>` never provides
    /// `H<.., Y, ..>`, and a reordering of distinct arguments is another trait.
    #[test]
    fn instantiations_differing_in_any_argument_are_different_traits(
        args in prop::collection::vec(0..4usize, 1..4),
        flip in any::<prop::sample::Index>(),
    ) {
        use weld_build::definition::generics::matches;
        let render = |a: &[usize]| format!(
            "crate::H<{}>",
            a.iter().map(|n| format!("crate::E{n}")).collect::<Vec<_>>().join(", ")
        );
        let id = render(&args);
        prop_assert!(matches(&id, &id));
        let i = flip.index(args.len());
        let mut other = args.clone();
        other[i] = (other[i] + 1) % 4;
        prop_assert!(!matches(&id, &render(&other)));
        let mut reversed = args.clone();
        reversed.reverse();
        prop_assert_eq!(matches(&id, &render(&reversed)), reversed == args);
        // A wildcard in position i matches both.
        let mut pattern: Vec<String> = args.iter().map(|n| format!("crate::E{n}")).collect();
        pattern[i] = "_".into();
        let pattern = format!("crate::H<{}>", pattern.join(", "));
        prop_assert!(matches(&pattern, &id));
        prop_assert!(matches(&pattern, &render(&other)));
    }
}
