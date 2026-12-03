use super::*;
use crate::definition::{Argument, Constructor, TaggedItem, TraitImpl};
use proptest::prelude::*;

fn svc(c: &mut ContainerDefinition, name: &str, tags: Vec<Tag>) {
    let mut d = Definition::new(format!("app::{name}"), format!("crate::{name}"));
    d.tags = tags;
    c.add(d);
}

fn tag(name: &str, priority: Option<i64>, key: Option<&str>) -> Tag {
    let mut t = Tag::new(name);
    t.priority = priority;
    if let Some(k) = key {
        t.attributes
            .insert("key".into(), ParamValue::String(k.into()));
    }
    t
}

fn elem(trait_name: &str) -> ElemType {
    ElemType {
        text: format!("dyn crate::{trait_name}"),
        ty: TypeRef::Dyn(format!("crate::{trait_name}")),
    }
}

fn consumer(c: &mut ContainerDefinition, kind: ArgKind) {
    let mut d = Definition::new("app::Consumer", "crate::Consumer");
    d.constructor = Constructor::Method {
        name: "new".into(),
        args: vec![Argument {
            name: "handlers".into(),
            type_text: String::new(),
            kind,
        }],
    };
    c.add(d);
}

fn resolved(c: &mut ContainerDefinition) -> ArgKind {
    ResolveTaggedArgumentsPass.process(c).unwrap();
    c.definitions["app::Consumer"].args()[0].kind.clone()
}

#[test]
fn autoconfigure_adds_trait_tags_but_keeps_explicit_ones() {
    let mut c = ContainerDefinition::new("app");
    svc(&mut c, "A", vec![]);
    svc(&mut c, "B", vec![tag("app::Handler", Some(9), None)]);
    svc(&mut c, "C", vec![]);
    for ty in ["A", "B"] {
        c.trait_impls.push(TraitImpl {
            trait_path: "crate::Handler".into(),
            type_path: format!("crate::{ty}"),
            alias: None,
        });
    }
    c.instanceof
        .insert("crate::Handler".into(), vec![Tag::new("app::Handler")]);
    AutoconfigurePass.process(&mut c).unwrap();
    assert_eq!(c.definitions["app::A"].tags, vec![Tag::new("app::Handler")]);
    assert_eq!(c.definitions["app::B"].tags[0].priority, Some(9));
    assert_eq!(c.definitions["app::B"].tags.len(), 1);
    assert!(c.definitions["app::C"].tags.is_empty());
}

#[test]
fn iterator_orders_by_priority_then_id_and_uses_tagged_item_default() {
    let mut c = ContainerDefinition::new("app");
    svc(&mut c, "A", vec![tag("h", None, None)]);
    svc(&mut c, "B", vec![tag("h", Some(10), None)]);
    svc(&mut c, "C", vec![tag("h", None, None)]);
    c.definitions.get_mut("app::C").unwrap().tagged_item = TaggedItem {
        index: None,
        priority: Some(5),
    };
    svc(&mut c, "D", vec![tag("other", Some(99), None)]);
    consumer(
        &mut c,
        ArgKind::TaggedIterator {
            tag: Some("h".into()),
            elem: elem("H"),
            lazy: false,
        },
    );
    let ArgKind::ServiceList { ids, .. } = resolved(&mut c) else {
        panic!()
    };
    assert_eq!(ids, ["app::B", "app::C", "app::A"]);
}

#[test]
fn iterator_without_name_uses_autoconfigured_tag() {
    let mut c = ContainerDefinition::new("app");
    svc(&mut c, "A", vec![tag("app::H", None, None)]);
    consumer(
        &mut c,
        ArgKind::TaggedIterator {
            tag: None,
            elem: elem("H"),
            lazy: true,
        },
    );
    let err = ResolveTaggedArgumentsPass
        .process(&mut c.clone())
        .unwrap_err();
    assert!(
        err[0]
            .to_string()
            .contains("is not a trait with #[autoconfigure_tag]"),
        "{err:?}"
    );
    c.instanceof
        .insert("crate::H".into(), vec![Tag::new("app::H")]);
    assert!(
        matches!(resolved(&mut c), ArgKind::ServiceList { ids, lazy: true, .. } if ids == ["app::A"])
    );
}

#[test]
fn locator_keys_come_from_attribute_then_index_then_id() {
    let mut c = ContainerDefinition::new("app");
    svc(&mut c, "A", vec![tag("h", None, Some("a-key"))]);
    svc(&mut c, "B", vec![tag("h", Some(1), None)]);
    c.definitions.get_mut("app::B").unwrap().tagged_item.index = Some("b-index".into());
    svc(&mut c, "C", vec![tag("h", None, None)]);
    consumer(
        &mut c,
        ArgKind::Locator {
            source: LocatorSource::Tag {
                name: Some("h".into()),
                index_by: None,
            },
            elem: elem("H"),
        },
    );
    let ArgKind::ServiceMap { entries, .. } = resolved(&mut c) else {
        panic!()
    };
    let keys: Vec<_> = entries
        .iter()
        .map(|(k, id)| (k.as_str(), id.as_str()))
        .collect();
    assert_eq!(
        keys,
        [
            ("b-index", "app::B"),
            ("a-key", "app::A"),
            ("app::C", "app::C")
        ]
    );
}

#[test]
fn locator_duplicate_key_and_unknown_service_are_errors() {
    let mut c = ContainerDefinition::new("app");
    svc(&mut c, "A", vec![tag("h", None, Some("k"))]);
    svc(&mut c, "B", vec![tag("h", None, Some("k"))]);
    consumer(
        &mut c,
        ArgKind::Locator {
            source: LocatorSource::Tag {
                name: Some("h".into()),
                index_by: None,
            },
            elem: elem("H"),
        },
    );
    let e = ResolveTaggedArgumentsPass.process(&mut c).unwrap_err();
    assert!(
        e[0].to_string()
            .contains("the key \"k\" is used by more than one service"),
        "{e:?}"
    );

    let mut c = ContainerDefinition::new("app");
    svc(&mut c, "A", vec![]);
    let list = vec![
        TypeRef::Concrete("crate::A".into()),
        TypeRef::Concrete("crate::Gone".into()),
    ];
    consumer(
        &mut c,
        ArgKind::Locator {
            source: LocatorSource::Services(list),
            elem: elem("Any"),
        },
    );
    let e = ResolveTaggedArgumentsPass.process(&mut c).unwrap_err();
    assert!(
        e[0].to_string()
            .contains("listing \"app::Gone\" but no such service exists"),
        "{e:?}"
    );
}

#[test]
fn service_list_is_an_eager_edge_and_locator_is_lazy() {
    let mut d = Definition::new("app::X", "crate::X");
    d.constructor = Constructor::Method {
        name: "new".into(),
        args: vec![
            Argument {
                name: "a".into(),
                type_text: String::new(),
                kind: ArgKind::ServiceList {
                    elem: elem("H"),
                    ids: vec!["app::A".into()],
                    lazy: false,
                },
            },
            Argument {
                name: "b".into(),
                type_text: String::new(),
                kind: ArgKind::ServiceMap {
                    elem: elem("H"),
                    entries: vec![("k".into(), "app::B".into())],
                },
            },
            Argument {
                name: "c".into(),
                type_text: String::new(),
                kind: ArgKind::ServiceList {
                    elem: elem("H"),
                    ids: vec!["app::C".into()],
                    lazy: true,
                },
            },
        ],
    };
    assert_eq!(d.service_refs(), ["app::A"]);
    // A lazy iterator (`ServiceIterator`) builds its services on iteration, so it is
    // not a construction-time edge and cannot form a cycle.
    assert_eq!(d.lazy_refs(), ["app::B", "app::C"]);
}

proptest! {
    /// For any priorities: every tagged service appears exactly once, priorities are
    /// non-increasing, and equal priorities keep id order (Symfony: registration order).
    #[test]
    fn tagged_order(prios in prop::collection::vec(prop::option::of(-3i64..4), 0..12), default in prop::option::of(-3i64..4)) {
        let mut c = ContainerDefinition::new("app");
        for (i, p) in prios.iter().enumerate() {
            svc(&mut c, &format!("S{i:02}"), vec![tag("t", *p, None)]);
            if i % 3 == 0 {
                c.definitions.get_mut(&format!("app::S{i:02}")).unwrap().tagged_item.priority = default;
            }
        }
        let out = tagged_services(&c, "t");
        prop_assert_eq!(out.len(), prios.len());
        for w in out.windows(2) {
            let (p0, p1) = (w[0].0.tag_priority(w[0].1), w[1].0.tag_priority(w[1].1));
            prop_assert!(p0 > p1 || (p0 == p1 && w[0].0.id < w[1].0.id));
        }
    }
}
