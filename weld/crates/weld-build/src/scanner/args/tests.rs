//! Generic arguments are resolved through the module's `use` imports, at any depth,
//! so element types mean the same in the generated container as where they were
//! written.

use super::*;
use proptest::prelude::*;

/// Module `crate::app` declaring `Item`, importing `Order`, `Handler`, `Arc` and
/// `HashMap`.
fn app_scope() -> ModuleScope {
    let mut s = ModuleScope::new(vec!["crate".into(), "app".into()]);
    s.items.insert("Item".into());
    let file: syn::File = syn::parse_str(
        "use crate::shop::Order; use crate::bus::Handler; use std::sync::Arc; \
         use std::collections::HashMap;",
    )
    .unwrap();
    for item in file.items {
        if let syn::Item::Use(u) = item {
            s.add_use_tree(&u.tree);
        }
    }
    s
}

fn text(scope: &ModuleScope, ty: &str) -> String {
    type_text(scope, &syn::parse_str(ty).unwrap())
}

fn elem(scope: &ModuleScope, ty: &str) -> ElemType {
    elem_type(scope, &syn::parse_str(ty).unwrap()).unwrap()
}

#[test]
fn generic_arguments_of_element_types_are_resolved() {
    let s = app_scope();
    let e = elem(&s, "dyn Handler<Order> + Send + Sync");
    assert_eq!(
        e.text,
        "dyn crate::bus::Handler<crate::shop::Order> + Send + Sync"
    );
    assert_eq!(
        e.ty,
        TypeRef::Dyn("crate::bus::Handler<crate::shop::Order>".into())
    );
    assert_eq!(
        elem(&s, "dyn Send + Handler<Order>").ty,
        TypeRef::Dyn("crate::bus::Handler<crate::shop::Order>".into())
    );
    assert_eq!(
        elem(&s, "Item<Vec<Order>, u8>").text,
        "crate::app::Item<Vec<crate::shop::Order>, u8>"
    );
    assert_eq!(
        elem(&s, "dyn Handler<Item, Output = Order>").text,
        "dyn crate::bus::Handler<crate::app::Item, Output = crate::shop::Order>"
    );
    assert_eq!(
        elem(&s, "dyn Fn(Order) -> Item + Send").text,
        "dyn Fn(crate::shop::Order) -> crate::app::Item + Send"
    );
    assert_eq!(elem(&s, "dyn Fn() + 'static").text, "dyn Fn() + 'static");
    assert_eq!(text(&s, "&'a [Order; 2]"), "&'a [crate::shop::Order; 2]");
    assert_eq!(
        text(&s, "HashMap<String, (Order,)>"),
        "std::collections::HashMap<String, (crate::shop::Order,)>"
    );
    assert_eq!(
        text(&s, "Box<(dyn Handler<Order>)>"),
        "Box<(dyn crate::bus::Handler<crate::shop::Order>)>"
    );
    assert_eq!(text(&s, "Cow<'static, str>"), "Cow<'static, str>");
}

#[test]
fn injection_points_resolve_generic_element_types() {
    let s = app_scope();
    let kind = |src: &str| {
        let f: syn::ItemFn = syn::parse_str(&format!("fn f({src}) {{}}")).unwrap();
        let syn::FnArg::Typed(pt) = &f.sig.inputs[0] else {
            panic!()
        };
        argument(&s, pt).kind
    };
    let handler = "dyn crate::bus::Handler<crate::shop::Order>";
    assert!(matches!(
        kind("#[autowire_iterator(\"h\")] v: Vec<Arc<dyn Handler<Order>>>"),
        ArgKind::TaggedIterator { elem, lazy: false, .. } if elem.text == handler
    ));
    assert!(matches!(
        kind("#[autowire_iterator(\"h\")] v: weld::ServiceIterator<dyn Handler<Order>>"),
        ArgKind::TaggedIterator { elem, lazy: true, .. } if elem.text == handler
    ));
    assert!(matches!(
        kind("#[autowire_locator(\"h\")] l: ServiceLocator<dyn Handler<Order>>"),
        ArgKind::Locator { elem, .. } if elem.text == handler
    ));
    assert!(matches!(
        kind("l: weld::Lazy<dyn Handler<Order>>"),
        ArgKind::Lazy { elem, .. } if elem.text == handler
    ));
    assert_eq!(
        kind("o: Option<Arc<dyn Handler<Order>>>"),
        ArgKind::OptionalAutowire {
            ty: TypeRef::Dyn("crate::bus::Handler<crate::shop::Order>".into()),
            target: None
        }
    );
    assert!(matches!(
        kind("#[autowire_service_closure] f: Arc<dyn Fn() -> Arc<dyn Handler<Order>> + Send + Sync>"),
        ArgKind::ServiceClosure { elem, .. } if elem.text == handler
    ));
    assert!(matches!(
        kind("#[autowire_callable(service = Item, method = \"m\")] f: Arc<dyn Fn(Vec<Order>) -> Option<Item> + Send + Sync>"),
        ArgKind::Callable { params, ret, .. }
            if params == ["Vec<crate::shop::Order>"] && ret == "Option<crate::app::Item>"
    ));
}

/// A random type written with the names `app_scope` knows, paired with its
/// canonical text.
fn written_and_canonical() -> impl Strategy<Value = (String, String)> {
    let leaf = prop_oneof![
        Just(("Order".to_owned(), "crate::shop::Order".to_owned())),
        Just(("Item".to_owned(), "crate::app::Item".to_owned())),
        Just(("self::Item".to_owned(), "crate::app::Item".to_owned())),
        Just(("super::Root".to_owned(), "crate::Root".to_owned())),
        Just(("u32".to_owned(), "u32".to_owned())),
        Just(("String".to_owned(), "String".to_owned())),
        Just(("::ext::Thing".to_owned(), "ext::Thing".to_owned())),
    ];
    leaf.prop_recursive(4, 32, 3, |inner| {
        prop_oneof![
            inner
                .clone()
                .prop_map(|(w, c)| (format!("Vec<{w}>"), format!("Vec<{c}>"))),
            inner
                .clone()
                .prop_map(|(w, c)| (format!("Arc<{w}>"), format!("std::sync::Arc<{c}>"))),
            (inner.clone(), inner.clone()).prop_map(|((w1, c1), (w2, c2))| (
                format!("HashMap<{w1}, {w2}>"),
                format!("std::collections::HashMap<{c1}, {c2}>")
            )),
            (inner.clone(), inner.clone()).prop_map(|((w1, c1), (w2, c2))| (
                format!("({w1}, {w2})"),
                format!("({c1}, {c2})")
            )),
            inner
                .clone()
                .prop_map(|(w, c)| (format!("[{w}]"), format!("[{c}]"))),
            inner
                .clone()
                .prop_map(|(w, c)| (format!("&{w}"), format!("&{c}"))),
            inner.clone().prop_map(|(w, c)| (
                format!("Box<dyn Handler<{w}> + Send>"),
                format!("Box<dyn crate::bus::Handler<{c}> + Send>")
            )),
            (inner.clone(), inner).prop_map(|((w1, c1), (w2, c2))| (
                format!("Box<dyn Fn({w1}) -> {w2}>"),
                format!("Box<dyn Fn({c1}) -> {c2}>")
            )),
        ]
    })
}

proptest! {
    /// Every name, at any generic depth, is resolved through the module's imports,
    /// items and relative paths.
    #[test]
    fn nested_generic_arguments_resolve((written, canonical) in written_and_canonical()) {
        prop_assert_eq!(text(&app_scope(), &written), canonical);
    }

    /// The canonical text is a fixed point: resolved again in any module (here the
    /// crate root without imports, where the container is included) it is unchanged.
    #[test]
    fn canonical_text_means_the_same_everywhere((written, _) in written_and_canonical()) {
        let once = text(&app_scope(), &written);
        let root = ModuleScope::new(vec!["crate".into()]);
        prop_assert_eq!(text(&root, &once), once.clone());
        prop_assert_eq!(text(&app_scope(), &once), once);
    }

    /// The element type of `dyn Handler<T>` carries the trait id with the resolved
    /// generic argument as its principal (trait identity includes the arguments), and
    /// the same argument in its text.
    #[test]
    fn element_types_carry_resolved_generics((written, canonical) in written_and_canonical()) {
        let e = elem(&app_scope(), &format!("dyn Handler<{written}> + Send + Sync"));
        prop_assert_eq!(e.ty, TypeRef::Dyn(format!("crate::bus::Handler<{canonical}>")));
        prop_assert_eq!(
            e.text,
            format!("dyn crate::bus::Handler<{canonical}> + Send + Sync")
        );
    }
}
