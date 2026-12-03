use super::*;
use crate::definition::{Argument, Constructor, Decoration, Definition, Tag, TraitImpl};
use proptest::prelude::*;

fn base() -> ContainerDefinition {
    let mut c = ContainerDefinition::new("app");
    let mut smtp = Definition::new("app::Smtp", "crate::Smtp");
    smtp.tags.push(Tag::new("mailer.transport"));
    c.add(smtp);
    c.trait_impls.push(TraitImpl {
        trait_path: "crate::Transport".into(),
        type_path: "crate::Smtp".into(),
        alias: None,
    });
    c.aliases
        .insert("app::Transport".into(), "app::Smtp".into());
    c
}

fn decorator(
    c: &mut ContainerDefinition,
    name: &str,
    target: &str,
    priority: i64,
    on_invalid: OnInvalid,
    optional: bool,
) {
    let mut d = Definition::new(format!("app::{name}"), format!("crate::{name}"));
    d.decorates = Some(Decoration {
        target: target.into(),
        priority,
        on_invalid,
    });
    d.constructor = Constructor::Method {
        name: "new".into(),
        args: vec![Argument {
            name: "inner".into(),
            type_text: String::new(),
            kind: ArgKind::Inner { optional },
        }],
    };
    c.add(d);
}

fn inner_of(c: &ContainerDefinition, id: &str) -> ArgKind {
    c.definitions[id].args()[0].kind.clone()
}

#[test]
fn decorating_a_trait_alias_wraps_and_redirects() {
    let mut c = base();
    decorator(
        &mut c,
        "Logging",
        "crate::Transport",
        0,
        OnInvalid::Exception,
        false,
    );
    DecoratorPass.process(&mut c).unwrap();
    assert_eq!(
        inner_of(&c, "app::Logging"),
        ArgKind::Service("app::Smtp".into())
    );
    assert_eq!(c.aliases["app::Transport"], "app::Logging");
    // Tags moved from the decorated service to the decorator.
    assert!(c.definitions["app::Smtp"].tags.is_empty());
    assert_eq!(
        c.definitions["app::Logging"].tags,
        vec![Tag::new("mailer.transport")]
    );
}

#[test]
fn stacked_decorators_apply_higher_priority_first() {
    let mut c = base();
    decorator(
        &mut c,
        "Outer",
        "crate::Transport",
        1,
        OnInvalid::Exception,
        false,
    );
    decorator(
        &mut c,
        "Inner",
        "crate::Transport",
        10,
        OnInvalid::Exception,
        false,
    );
    DecoratorPass.process(&mut c).unwrap();
    assert_eq!(
        inner_of(&c, "app::Inner"),
        ArgKind::Service("app::Smtp".into())
    );
    assert_eq!(
        inner_of(&c, "app::Outer"),
        ArgKind::Service("app::Inner".into())
    );
    assert_eq!(c.aliases["app::Transport"], "app::Outer");
}

#[test]
fn decorating_a_concrete_service_redirects_its_aliases() {
    let mut c = base();
    decorator(
        &mut c,
        "Logging",
        "crate::Smtp",
        0,
        OnInvalid::Exception,
        true,
    );
    DecoratorPass.process(&mut c).unwrap();
    assert_eq!(
        inner_of(&c, "app::Logging"),
        ArgKind::OptionalService(Some("app::Smtp".into()))
    );
    assert_eq!(c.aliases["app::Transport"], "app::Logging");
}

#[test]
fn on_invalid_behaviours() {
    let mut c = base();
    decorator(
        &mut c,
        "Boom",
        "crate::Cache",
        0,
        OnInvalid::Exception,
        false,
    );
    let e = DecoratorPass.process(&mut c).unwrap_err();
    assert_eq!(
        e[0].to_string(),
        "The service \"app::Boom\" has a dependency on a non-existent service \"app::Cache\"."
    );

    let mut c = base();
    decorator(
        &mut c,
        "Warmer",
        "crate::Cache",
        0,
        OnInvalid::Ignore,
        false,
    );
    DecoratorPass.process(&mut c).unwrap();
    assert!(!c.definitions.contains_key("app::Warmer"));

    let mut c = base();
    decorator(&mut c, "Audit", "crate::AuditLog", 0, OnInvalid::Null, true);
    DecoratorPass.process(&mut c).unwrap();
    assert_eq!(inner_of(&c, "app::Audit"), ArgKind::OptionalService(None));
    assert_eq!(c.aliases["app::AuditLog"], "app::Audit");

    let mut c = base();
    decorator(
        &mut c,
        "Audit",
        "crate::AuditLog",
        0,
        OnInvalid::Null,
        false,
    );
    DecoratorPass.process(&mut c).unwrap();
    assert!(
        matches!(inner_of(&c, "app::Audit"), ArgKind::Invalid(m) if m.contains("Option<Arc<..>>"))
    );
}

#[test]
fn inner_without_decorator_is_an_error() {
    let mut c = base();
    decorator(
        &mut c,
        "Lonely",
        "crate::Transport",
        0,
        OnInvalid::Exception,
        false,
    );
    c.definitions.get_mut("app::Lonely").unwrap().decorates = None;
    let e = DecoratorPass.process(&mut c).unwrap_err();
    assert!(e[0]
        .to_string()
        .contains("has an #[inner] argument but no #[as_decorator]"));
}

proptest! {
    /// Any set of decorators on one trait forms a single chain: every decorator appears
    /// once, inner links follow descending priority (ties by id), the innermost wraps
    /// the original and the alias ends at the outermost.
    #[test]
    fn decorators_form_one_ordered_chain(prios in prop::collection::vec(-3i64..4, 1..8)) {
        let mut c = base();
        for (i, p) in prios.iter().enumerate() {
            decorator(&mut c, &format!("D{i}"), "crate::Transport", *p, OnInvalid::Exception, false);
        }
        DecoratorPass.process(&mut c).unwrap();
        let mut expected: Vec<(i64, String)> = prios.iter().enumerate().map(|(i, p)| (*p, format!("app::D{i}"))).collect();
        expected.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        let mut prev = "app::Smtp".to_owned();
        for (_, id) in &expected {
            prop_assert_eq!(inner_of(&c, id), ArgKind::Service(prev.clone()));
            prev = id.clone();
        }
        prop_assert_eq!(&c.aliases["app::Transport"], &prev);
    }
}
