use super::*;
use crate::definition::{ArgKind, Constructor, TypeRef};

fn scan(tree: MemTree) -> ContainerDefinition {
    let mut c = ContainerDefinition::new("app");
    register(scan_tree(&tree).expect("scan"), &mut c).expect("register");
    c
}

#[test]
fn follows_mod_declarations_and_resolves_uses() {
    let tree = MemTree::default()
        .with("lib.rs", "mod transport; pub mod mail; #[cfg(test)] mod tests;")
        .with(
            "transport.rs",
            "pub trait Transport {} #[weld::service] pub struct Smtp; #[as_alias] impl Transport for Smtp {}",
        )
        .with("mail/mod.rs", "mod inner;")
        .with(
            "mail/inner.rs",
            r#"
            use std::sync::Arc;
            use crate::transport::Transport as T;
            pub struct Mailer;
            #[service(shared = false)]
            impl Mailer {
                pub fn new(t: Arc<dyn T + Send + Sync>, #[param("app.name")] name: String,
                           #[env("int:PORT")] port: u16, other: String) -> Self { Mailer }
                pub fn helper(&self) {}
            }
            "#,
        );
    let c = scan(tree);
    assert_eq!(
        c.definitions.keys().collect::<Vec<_>>(),
        ["app::mail::inner::Mailer", "app::transport::Smtp"]
    );
    let mailer = &c.definitions["app::mail::inner::Mailer"];
    assert!(!mailer.shared);
    assert_eq!(mailer.class, "crate::mail::inner::Mailer");
    let kinds: Vec<_> = mailer.args().iter().map(|a| a.kind.clone()).collect();
    assert_eq!(
        kinds,
        [
            ArgKind::Autowire {
                ty: TypeRef::Dyn("crate::transport::Transport".into()),
                target: None
            },
            ArgKind::Param("app.name".into()),
            ArgKind::EnvExpr("int:PORT".into()),
            ArgKind::Unsupported,
        ]
    );
    assert_eq!(mailer.args()[0].type_text, "Arc<dyn T + Send + Sync>");
    assert_eq!(
        c.definitions["app::transport::Smtp"].constructor,
        Constructor::Unit
    );
    assert_eq!(c.trait_impls.len(), 1);
    assert_eq!(c.trait_impls[0].alias, Some(None));
}

#[test]
fn struct_without_ctor_uses_default_and_target_is_kept() {
    let tree = MemTree::default().with(
        "main.rs",
        r#"
        mod a { #[service] #[derive(Default)] pub struct Repo { x: u8 } }
        #[service] pub struct Blog;
        #[service] impl Blog { fn new(#[target("db")] r: std::sync::Arc<a::Repo>) -> Self { Blog } }
        "#,
    );
    let c = scan(tree);
    assert_eq!(
        c.definitions["app::a::Repo"].constructor,
        Constructor::Default
    );
    assert_eq!(
        c.definitions["app::Blog"].args()[0].kind,
        ArgKind::Autowire {
            ty: TypeRef::Concrete("crate::a::Repo".into()),
            target: Some("db".into())
        }
    );
}

#[test]
fn named_alias_is_recorded() {
    let tree = MemTree::default().with(
        "lib.rs",
        r#"trait T {} #[service] struct A; #[as_alias("fast")] impl T for A {}"#,
    );
    let c = scan(tree);
    assert_eq!(c.trait_impls[0].alias, Some(Some("fast".into())));
}

#[test]
fn reports_parse_and_missing_file_errors() {
    let err = scan_tree(&MemTree::default().with("lib.rs", "mod gone; fn (")).unwrap_err();
    assert!(matches!(err[0], BuildError::Source { .. }), "{err:?}");
    let err = scan_tree(&MemTree::default().with("lib.rs", "mod gone;")).unwrap_err();
    assert_eq!(
        err[0].to_string(),
        "Cannot load \"gone/mod.rs\": file not found"
    );
    assert!(scan_tree(&MemTree::default()).is_err());
}

#[test]
fn impl_without_new_and_bad_arguments_are_errors() {
    let r = scan_tree(&MemTree::default().with(
        "lib.rs",
        "struct A; #[service] impl A { fn make() -> Self { A } }",
    ))
    .unwrap();
    let errs = register(r, &mut ContainerDefinition::new("app")).unwrap_err();
    assert!(
        errs[0].to_string().contains("without a `new` constructor"),
        "{errs:?}"
    );
    let errs = scan_tree(&MemTree::default().with("lib.rs", "#[service(lazy = true)] struct A;"))
        .unwrap_err();
    assert!(
        errs[0].to_string().contains("unknown #[service] argument"),
        "{errs:?}"
    );
}

#[test]
fn shared_false_on_struct_wins() {
    let c = scan(MemTree::default().with("lib.rs", "#[service(shared = false)] struct A;"));
    assert!(!c.definitions["app::A"].shared);
}

#[test]
fn tags_iterators_and_locators_are_scanned() {
    use crate::definition::{ElemType, LocatorSource, Tag};
    let tree = MemTree::default().with(
        "lib.rs",
        r#"
        use std::sync::Arc;
        use std::any::Any;
        use weld::{ServiceIterator, ServiceLocator};
        #[autoconfigure_tag] pub trait H: Send {}
        #[autoconfigure_tag("custom", priority = 3)] pub trait K {}
        #[service] #[tag("t", priority = 2, key = "a")] #[as_tagged_item(index = "ia")] pub struct A;
        pub struct C;
        #[service]
        impl C {
            fn new(
                #[autowire_iterator] all: Vec<Arc<dyn H + Send>>,
                #[autowire_iterator("t")] tagged: Vec<Arc<A>>,
                #[autowire_locator("t", index_by = "key")] by_key: ServiceLocator<dyn H>,
                #[autowire_locator(A, self::C)] sub: ServiceLocator<dyn Any + Send + Sync>,
                #[autowire_iterator] wrong: Arc<A>,
                #[autowire_iterator] lazy: ServiceIterator<dyn H>,
            ) -> Self { C }
        }
        "#,
    );
    let c = scan(tree);
    let mut t = Tag::new("t");
    t.priority = Some(2);
    t.attributes.insert(
        "key".into(),
        crate::definition::ParamValue::String("a".into()),
    );
    assert_eq!(c.definitions["app::A"].tags, vec![t]);
    assert_eq!(
        c.definitions["app::A"].tagged_item.index.as_deref(),
        Some("ia")
    );
    assert_eq!(c.instanceof["crate::H"], vec![Tag::new("app::H")]);
    assert_eq!(c.instanceof["crate::K"][0].priority, Some(3));
    let kinds: Vec<_> = c.definitions["app::C"]
        .args()
        .iter()
        .map(|a| a.kind.clone())
        .collect();
    let dyn_h = ElemType {
        text: "dyn crate::H + Send".into(),
        ty: TypeRef::Dyn("crate::H".into()),
    };
    assert_eq!(
        kinds[0],
        ArgKind::TaggedIterator {
            tag: None,
            elem: dyn_h,
            lazy: false
        }
    );
    assert_eq!(
        kinds[1],
        ArgKind::TaggedIterator {
            tag: Some("t".into()),
            elem: ElemType {
                text: "crate::A".into(),
                ty: TypeRef::Concrete("crate::A".into())
            },
            lazy: false
        }
    );
    assert!(
        matches!(&kinds[2], ArgKind::Locator { source: LocatorSource::Tag { name: Some(n), index_by: Some(i) }, elem }
        if n == "t" && i == "key" && elem.text == "dyn crate::H")
    );
    assert!(
        matches!(&kinds[3], ArgKind::Locator { source: LocatorSource::Services(list), elem }
        if list == &[TypeRef::Concrete("crate::A".into()), TypeRef::Concrete("crate::C".into())]
            && elem.text == "dyn std::any::Any + Send + Sync")
    );
    assert!(matches!(&kinds[4], ArgKind::Invalid(m) if m.contains("Vec<Arc<dyn Trait>>")));
    assert!(
        matches!(&kinds[5], ArgKind::TaggedIterator { tag: None, elem, lazy: true } if elem.text == "dyn crate::H")
    );
}

#[test]
fn tag_without_service_is_an_error() {
    let r = scan_tree(&MemTree::default().with("lib.rs", "#[tag(\"x\")] struct A;")).unwrap();
    let e = register(r, &mut ContainerDefinition::new("app")).unwrap_err();
    assert!(
        e[0].to_string().contains("the type has no #[service]"),
        "{e:?}"
    );
}

#[test]
fn decorators_are_scanned() {
    use crate::definition::{Decoration, OnInvalid};
    let tree = MemTree::default().with(
        "lib.rs",
        r#"
        mod t { pub trait Transport {} }
        use t::Transport;
        use std::sync::Arc;
        pub struct Log;
        #[service]
        #[as_decorator(Transport, priority = -2, on_invalid = "null")]
        impl Log {
            fn new(#[inner] inner: Option<Arc<dyn Transport>>, #[inner] bad: String) -> Self { Log }
        }
        "#,
    );
    let c = scan(tree);
    let d = &c.definitions["app::Log"];
    assert_eq!(
        d.decorates,
        Some(Decoration {
            target: "crate::t::Transport".into(),
            priority: -2,
            on_invalid: OnInvalid::Null
        })
    );
    assert_eq!(d.args()[0].kind, ArgKind::Inner { optional: true });
    assert!(
        matches!(&d.args()[1].kind, ArgKind::Invalid(m) if m.contains("Arc<..> or Option<Arc<..>>"))
    );
    let err = scan_tree(&MemTree::default().with(
        "lib.rs",
        "#[service] #[as_decorator(T, on_invalid = \"x\")] struct A;",
    ))
    .unwrap_err();
    assert!(
        err[0].to_string().contains("`on_invalid` expects"),
        "{err:?}"
    );
}

#[test]
fn factories_calls_configurators_and_environments() {
    use crate::definition::{Configurator, Constructor};
    let tree = MemTree::default().with(
        "lib.rs",
        r#"
        use std::sync::Arc;
        pub struct Client;
        #[service(shared = false)] #[tag("t")] pub fn make_client(#[param("p")] p: String) -> Client { Client }
        pub struct Pool;
        #[service] pub struct PoolFactory;
        impl PoolFactory {
            #[factory] pub fn create(&self, c: Arc<Client>) -> Pool { Pool }
            pub fn helper(&self) {}
        }
        pub struct Url;
        impl Url { #[factory] pub fn parse() -> Self { Url } }
        pub fn tune(n: &mut Notifier) {}
        pub struct Notifier;
        #[service] #[configurator(tune)]
        impl Notifier {
            fn new() -> Self { Notifier }
            #[required] fn set_pool(&mut self, p: Arc<Pool>) {}
        }
        #[service] #[configurator(PoolFactory::configure)] pub struct Configured;
        #[service] #[when(env = "prod")] pub struct ProdOnly;
        #[service] #[when_not(env = "dev")] pub struct NotDev;
        #[service] #[when(env = "dev")] #[when(env = "test")] pub struct DevOrTest;
        #[service] #[exclude] pub struct Skipped;
        #[exclude] mod legacy { #[service] pub struct Old; }
        "#,
    );
    let c = scan(tree);
    let ids: Vec<_> = c.definitions.keys().map(String::as_str).collect();
    assert_eq!(
        ids,
        [
            "app::Client",
            "app::Configured",
            "app::DevOrTest",
            "app::Notifier",
            "app::Pool",
            "app::PoolFactory",
            "app::Url"
        ]
    );
    let client = &c.definitions["app::Client"];
    assert!(!client.shared);
    assert_eq!(client.tags.len(), 1);
    assert!(
        matches!(&client.constructor, Constructor::Function { path, args } if path == "crate::make_client" && args.len() == 1)
    );
    let pool = &c.definitions["app::Pool"];
    assert!(
        matches!(&pool.constructor, Constructor::ServiceMethod { method, args }
        if method == "create" && args[0].name == "factory" && args[1].name == "c")
    );
    assert_eq!(pool.constructor_name(), "create()");
    assert!(
        matches!(&c.definitions["app::Url"].constructor, Constructor::Function { path, .. } if path == "crate::Url::parse")
    );
    let notifier = &c.definitions["app::Notifier"];
    assert_eq!(notifier.calls[0].method, "set_pool");
    assert_eq!(
        notifier.configurator,
        Some(Configurator::Function("crate::tune".into()))
    );
    assert_eq!(
        notifier
            .all_args()
            .iter()
            .map(|(m, a)| format!("{m}:{}", a.name))
            .collect::<Vec<_>>(),
        ["set_pool():p"]
    );
    assert!(
        matches!(&c.definitions["app::Configured"].configurator, Some(Configurator::Service { method, .. }) if method == "configure")
    );
}

#[test]
fn bad_factories_and_setters_are_errors() {
    for (src, msg) in [
        (
            "pub struct A; #[service] fn make() {}",
            "must return the service type",
        ),
        (
            "pub trait T {} #[service] fn make() -> Box<dyn T> { todo!() }",
            "named type",
        ),
        (
            "pub struct A; impl A { #[factory] fn f(self) -> A { A } }",
            "must take &self",
        ),
        (
            "pub struct A; #[service] impl A { fn new() -> Self { A } #[required] fn s(&self) {} }",
            "must take &mut self",
        ),
        (
            "#[service] #[when(stage = \"x\")] struct A;",
            "unknown #[when] argument",
        ),
        (
            "#[service] #[configurator(\"x\")] struct A;",
            "#[configurator] expects",
        ),
    ] {
        let err = scan_tree(&MemTree::default().with("lib.rs", src)).unwrap_err();
        assert!(err[0].to_string().contains(msg), "{src}: {err:?}");
    }
}

#[test]
fn lazy_optional_closures_callables_and_visibility_options() {
    use crate::definition::Wrapper;
    let tree = MemTree::default().with(
        "lib.rs",
        r#"
        use std::sync::Arc;
        use weld::Lazy;
        pub trait T {}
        pub struct S;
        pub struct Base;
        #[service(public = false, synthetic = true)] pub struct Req;
        #[service(is_abstract = true)] pub struct Tpl;
        #[service(parent = Tpl, public = true)] pub struct Child;
        pub struct C;
        #[service]
        impl C {
            fn new(
                a: Lazy<S>,
                #[target("x")] b: Lazy<dyn T + Send>,
                c: Option<Arc<S>>,
                #[autowire_service_closure] d: Arc<dyn Fn() -> Arc<S> + Send + Sync>,
                #[autowire_service_closure(Base)] e: Box<dyn Fn() -> Arc<dyn T>>,
                #[autowire_callable(service = S, method = "go", lazy = true)] f: Box<dyn Fn(&str, S) -> Vec<u8> + Send>,
                #[autowire_callable(service = S, method = "ping")] g: Arc<dyn Fn()>,
                #[autowire_callable(service = S)] h: Arc<dyn Fn()>,
            ) -> Self { C }
        }
        "#,
    );
    let c = scan(tree);
    let k: Vec<_> = c.definitions["app::C"]
        .args()
        .iter()
        .map(|a| a.kind.clone())
        .collect();
    assert!(
        matches!(&k[0], ArgKind::Lazy { elem, target: None, id: None } if elem.text == "crate::S")
    );
    assert!(
        matches!(&k[1], ArgKind::Lazy { elem, target: Some(t), .. } if t == "x" && elem.ty == TypeRef::Dyn("crate::T".into()))
    );
    assert_eq!(
        k[2],
        ArgKind::OptionalAutowire {
            ty: TypeRef::Concrete("crate::S".into()),
            target: None
        }
    );
    assert!(
        matches!(&k[3], ArgKind::ServiceClosure { wrapper: Wrapper::Arc, elem, .. } if elem.text == "crate::S")
    );
    assert!(
        matches!(&k[4], ArgKind::ServiceClosure { wrapper: Wrapper::Box, elem, .. }
        if elem.text == "dyn crate::T" && elem.ty == TypeRef::Concrete("crate::Base".into()))
    );
    assert!(
        matches!(&k[5], ArgKind::Callable { wrapper: Wrapper::Box, method, params, ret, lazy: true, .. }
        if method == "go" && params == &["&str".to_owned(), "crate::S".to_owned()] && ret == "Vec<u8>")
    );
    assert!(
        matches!(&k[6], ArgKind::Callable { ret, lazy: false, params, .. } if ret == "()" && params.is_empty())
    );
    assert!(matches!(&k[7], ArgKind::Invalid(m) if m.contains("needs method")));
    let req = &c.definitions["app::Req"];
    assert_eq!((req.public, req.synthetic), (Some(false), true));
    assert!(c.definitions["app::Tpl"].is_abstract);
    assert_eq!(
        c.definitions["app::Child"].parent.as_deref(),
        Some("crate::Tpl")
    );
}

#[test]
fn env_enum_paths_are_resolved_through_imports() {
    let tree = MemTree::default().with(
        "lib.rs",
        r#"
        mod levels { pub enum Level { A } }
        use levels::Level;
        pub struct C;
        #[service] impl C { fn new(#[env("enum:Level:default:p:LVL")] l: Level, #[env("int:N")] n: u8) -> Self { C } }
        "#,
    );
    let c = scan(tree);
    let k: Vec<_> = c.definitions["app::C"]
        .args()
        .iter()
        .map(|a| a.kind.clone())
        .collect();
    assert_eq!(
        k[0],
        ArgKind::EnvExpr("enum:crate::levels::Level:default:p:LVL".into())
    );
    assert_eq!(k[1], ArgKind::EnvExpr("int:N".into()));
}

#[test]
fn autowire_attribute_variants() {
    let tree = MemTree::default().with(
        "lib.rs",
        r#"
        pub struct Log;
        pub struct C;
        #[service] impl C { fn new(
            #[autowire(expression = "1 + 1")] a: u8,
            #[autowire(service = "app::Log")] b: std::sync::Arc<Log>,
            #[autowire(service = Log)] c: std::sync::Arc<Log>,
            #[autowire(param = "p")] d: u8,
            #[autowire(env = "int:N")] e: u8,
            #[autowire(param = "p", env = "N")] f: u8,
        ) -> Self { C } }
        "#,
    );
    let c = scan(tree);
    let k: Vec<_> = c.definitions["app::C"]
        .args()
        .iter()
        .map(|a| a.kind.clone())
        .collect();
    assert_eq!(
        k[0],
        ArgKind::Expression {
            source: "1 + 1".into(),
            ast: None
        }
    );
    assert_eq!(
        k[1],
        ArgKind::Expression {
            source: "service('app::Log')".into(),
            ast: None
        }
    );
    assert_eq!(
        k[2],
        ArgKind::Autowire {
            ty: TypeRef::Concrete("crate::Log".into()),
            target: None
        }
    );
    assert_eq!(k[3], ArgKind::Param("p".into()));
    assert_eq!(k[4], ArgKind::EnvExpr("int:N".into()));
    assert!(matches!(&k[5], ArgKind::Invalid(m) if m.contains("exactly one of")));
}
