//! Autowiring by type (Symfony's `AutowirePass`).

use super::CompilerPass;
use crate::definition::{generics, ArgKind, ContainerDefinition, TypeRef};
use crate::error::BuildError;

pub struct AutowirePass;

impl CompilerPass for AutowirePass {
    fn name(&self) -> &str {
        "autowire"
    }

    fn process(&mut self, c: &mut ContainerDefinition) -> Result<(), Vec<BuildError>> {
        let mut errors = Vec::new();
        for (alias, target) in &c.aliases {
            if resolve_alias(c, target).is_none() {
                errors.push(BuildError::Config(format!(
                    "The service alias \"{alias}\" points to a non-existent service \"{target}\"."
                )));
            }
        }
        let mut resolved = Vec::new();
        for def in c.definitions.values() {
            for (i, (method, arg)) in def.all_args().into_iter().enumerate() {
                let found = match &arg.kind {
                    ArgKind::Autowire { ty, target } => resolve(c, ty, target.as_deref()).map(ArgKind::Service),
                    ArgKind::OptionalAutowire { ty, target } => match resolve(c, ty, target.as_deref()) {
                        Ok(id) => Ok(ArgKind::OptionalService(Some(id))),
                        // Ambiguity stays an error: `None` would silently hide a wiring mistake.
                        Err(why) if target.is_none() && implementors(c, ty.path()).len() > 1 => Err(why),
                        Err(_) => Ok(ArgKind::OptionalService(None)),
                    },
                    ArgKind::Lazy { elem, target, id: None } => resolve(c, &elem.ty, target.as_deref())
                        .map(|id| ArgKind::Lazy { elem: elem.clone(), target: target.clone(), id: Some(id) }),
                    ArgKind::ServiceClosure { wrapper, elem, id: None } => resolve(c, &elem.ty, None)
                        .map(|id| ArgKind::ServiceClosure { wrapper: *wrapper, elem: elem.clone(), id: Some(id) }),
                    ArgKind::Callable { service, id: None, .. } => resolve(c, service, None).map(|found| {
                        let mut kind = arg.kind.clone();
                        if let ArgKind::Callable { id, .. } = &mut kind {
                            *id = Some(found);
                        }
                        kind
                    }),
                    ArgKind::Invalid(m) => Err(format!("is misconfigured: {m}")),
                    ArgKind::Unsupported => Err(format!(
                        "is type-hinted \"{}\", you should configure its value explicitly \
                         (inject services as Arc<T>, values with #[param(\"name\")] or #[env(\"VAR\")])",
                        arg.type_text
                    )),
                    _ => continue,
                };
                match found {
                    Ok(kind) => resolved.push((def.id.clone(), i, kind)),
                    Err(why) => errors.push(BuildError::Autowire(format!(
                        "Cannot autowire service \"{}\": argument \"{}\" of method \"{method}\" {why}",
                        def.id, arg.name
                    ))),
                }
            }
        }
        for (id, i, kind) in resolved {
            let def = c.definitions.get_mut(&id).expect("definition exists");
            def.all_args_mut()[i].kind = kind;
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors)
        }
    }
}

/// Follows alias chains to a service id; `None` for a dangling alias or an alias loop.
pub fn resolve_alias(c: &ContainerDefinition, id: &str) -> Option<String> {
    let mut cur = id.to_owned();
    for _ in 0..=c.aliases.len() {
        if c.definitions.contains_key(&cur) {
            return Some(cur);
        }
        cur = c.aliases.get(&cur)?.clone();
    }
    None
}

/// Services implementing the trait `path` (generic arguments included; a generic impl
/// counts for every instantiation), sorted.
pub fn implementors(c: &ContainerDefinition, path: &str) -> Vec<String> {
    let mut ids: Vec<String> = c
        .trait_impls
        .iter()
        .filter(|i| generics::matches(&i.trait_path, path))
        .filter_map(|i| c.id_for_class(&i.type_path).map(str::to_owned))
        .collect();
    ids.sort();
    ids.dedup();
    ids
}

pub fn resolve(
    c: &ContainerDefinition,
    ty: &TypeRef,
    target: Option<&str>,
) -> Result<String, String> {
    let type_id = c.public_id(ty.path());
    let (kind, hint) = match ty {
        TypeRef::Concrete(_) => (
            "class",
            "Did you forget to add #[service] to it?".to_owned(),
        ),
        TypeRef::Dyn(_) => (
            "trait",
            "Did you create a service that implements this trait?".to_owned(),
        ),
    };
    if let Some(name) = target {
        let alias = c.named_alias_id(ty.path(), name);
        return resolve_alias(c, &alias).ok_or_else(|| {
            let prefix = format!("{type_id} ");
            let available: Vec<_> = c.aliases.keys().filter_map(|a| a.strip_prefix(&prefix)).collect();
            let list = if available.is_empty() {
                "none".to_owned()
            } else {
                format!("\"{}\"", available.join("\", \""))
            };
            format!(
                "has #[target(\"{name}\")] but no such target exists for {kind} \"{type_id}\". Available targets: {list}."
            )
        });
    }
    if let TypeRef::Concrete(path) = ty {
        if let Some(id) = c.id_for_class(path) {
            return Ok(id.to_owned());
        }
    }
    if let Some(id) = resolve_alias(c, &type_id) {
        return Ok(id);
    }
    let implementors = implementors(c, ty.path());
    // An instantiation implemented only through a generic impl has no alias of its own
    // (the alias pass does not know which instantiations exist); its only candidate wins.
    if let TypeRef::Dyn(path) = ty {
        if generics::is_generic(path) && generics::base(path).starts_with("crate::") {
            let candidates: Vec<&String> = implementors
                .iter()
                .filter(|id| {
                    let d = &c.definitions[id.as_str()];
                    d.decorates.is_none() && !d.is_abstract
                })
                .collect();
            if let [one] = candidates.as_slice() {
                return Ok((*one).clone());
            }
        }
    }
    let suggestion = if matches!(ty, TypeRef::Dyn(_)) && implementors.len() > 1 {
        format!(
            "You should maybe alias this trait to one of these existing services: \"{}\" \
             (add #[as_alias] to one of the impl blocks).",
            implementors.join("\", \"")
        )
    } else {
        hint
    };
    Err(format!(
        "references {kind} \"{type_id}\" but no such service exists. {suggestion}"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::definition::{Argument, Constructor, Definition, TraitImpl};

    fn with_arg(c: &mut ContainerDefinition, kind: ArgKind) {
        let mut d = Definition::new("app::Mailer", "crate::Mailer");
        d.constructor = Constructor::Method {
            name: "new".into(),
            args: vec![Argument {
                name: "transport".into(),
                type_text: "Arc<dyn Transport>".into(),
                kind,
            }],
        };
        c.add(d);
    }

    fn service(c: &mut ContainerDefinition, name: &str, implements: bool) {
        c.add(Definition::new(
            format!("app::{name}"),
            format!("crate::{name}"),
        ));
        if implements {
            c.trait_impls.push(TraitImpl {
                trait_path: "crate::Transport".into(),
                type_path: format!("crate::{name}"),
                alias: None,
            });
        }
    }

    fn dyn_t(target: Option<&str>) -> ArgKind {
        ArgKind::Autowire {
            ty: TypeRef::Dyn("crate::Transport".into()),
            target: target.map(str::to_owned),
        }
    }

    fn err(c: &mut ContainerDefinition) -> String {
        AutowirePass.process(c).unwrap_err()[0].to_string()
    }

    #[test]
    fn missing_trait_service() {
        let mut c = ContainerDefinition::new("app");
        with_arg(&mut c, dyn_t(None));
        assert_eq!(
            err(&mut c),
            "Cannot autowire service \"app::Mailer\": argument \"transport\" of method \"new()\" references trait \
             \"app::Transport\" but no such service exists. Did you create a service that implements this trait?"
        );
    }

    #[test]
    fn ambiguous_trait_lists_candidates() {
        let mut c = ContainerDefinition::new("app");
        with_arg(&mut c, dyn_t(None));
        service(&mut c, "Smtp", true);
        service(&mut c, "Null", true);
        let e = err(&mut c);
        assert!(
            e.contains("one of these existing services: \"app::Null\", \"app::Smtp\""),
            "{e}"
        );
    }

    #[test]
    fn alias_and_concrete_resolution() {
        let mut c = ContainerDefinition::new("app");
        with_arg(&mut c, dyn_t(None));
        service(&mut c, "Smtp", true);
        c.aliases
            .insert("app::Transport".into(), "app::Smtp".into());
        AutowirePass.process(&mut c).unwrap();
        assert_eq!(
            c.definitions["app::Mailer"].args()[0].kind,
            ArgKind::Service("app::Smtp".into())
        );

        let mut c = ContainerDefinition::new("app");
        with_arg(
            &mut c,
            ArgKind::Autowire {
                ty: TypeRef::Concrete("crate::Smtp".into()),
                target: None,
            },
        );
        let e = err(&mut c);
        assert!(
            e.contains("references class \"app::Smtp\"") && e.contains("#[service]"),
            "{e}"
        );
        service(&mut c, "Smtp", false);
        AutowirePass.process(&mut c).unwrap();
    }

    #[test]
    fn target_selects_named_alias() {
        let mut c = ContainerDefinition::new("app");
        with_arg(&mut c, dyn_t(Some("slow")));
        service(&mut c, "Smtp", true);
        c.aliases
            .insert("app::Transport fast".into(), "app::Smtp".into());
        let e = err(&mut c);
        assert!(
            e.contains("#[target(\"slow\")]") && e.contains("Available targets: \"fast\"."),
            "{e}"
        );
        c.aliases
            .insert("app::Transport slow".into(), "app::Smtp".into());
        AutowirePass.process(&mut c).unwrap();
    }

    fn generic(c: &mut ContainerDefinition, name: &str, trait_path: &str) {
        c.add(Definition::new(
            format!("app::{name}"),
            format!("crate::{name}"),
        ));
        c.trait_impls.push(TraitImpl {
            trait_path: trait_path.into(),
            type_path: format!("crate::{name}"),
            alias: None,
        });
    }

    fn dyn_h(event: &str) -> ArgKind {
        ArgKind::Autowire {
            ty: TypeRef::Dyn(format!("crate::H<crate::{event}>")),
            target: None,
        }
    }

    #[test]
    fn generic_arguments_separate_traits_in_errors_and_resolution() {
        let mut c = ContainerDefinition::new("app");
        with_arg(&mut c, dyn_h("Order"));
        generic(&mut c, "OnUser", "crate::H<crate::User>");
        let e = err(&mut c);
        assert!(
            e.contains("references trait \"app::H<app::Order>\" but no such service exists."),
            "{e}"
        );
        generic(&mut c, "OnOrder", "crate::H<crate::Order>");
        generic(&mut c, "OnOrder2", "crate::H<crate::Order>");
        let e = err(&mut c);
        assert!(
            e.contains("trait \"app::H<app::Order>\"")
                && e.contains("existing services: \"app::OnOrder\", \"app::OnOrder2\""),
            "{e}"
        );
    }

    #[test]
    fn instantiation_reached_only_by_a_generic_impl_resolves_to_it() {
        let mut c = ContainerDefinition::new("app");
        with_arg(&mut c, dyn_h("Order"));
        generic(&mut c, "Audit", "crate::H<_>");
        AutowirePass.process(&mut c).unwrap();
        assert_eq!(
            c.definitions["app::Mailer"].args()[0].kind,
            ArgKind::Service("app::Audit".into())
        );
        // A second candidate (concrete impl) makes it ambiguous again.
        let mut c = ContainerDefinition::new("app");
        with_arg(&mut c, dyn_h("Order"));
        generic(&mut c, "Audit", "crate::H<_>");
        generic(&mut c, "OnOrder", "crate::H<crate::Order>");
        assert!(err(&mut c).contains("\"app::Audit\", \"app::OnOrder\""));
    }

    #[test]
    fn unsupported_and_dangling_alias() {
        let mut c = ContainerDefinition::new("app");
        with_arg(&mut c, ArgKind::Unsupported);
        assert!(err(&mut c).contains(
            "is type-hinted \"Arc<dyn Transport>\", you should configure its value explicitly"
        ));
        let mut c = ContainerDefinition::new("app");
        c.aliases.insert("a".into(), "b".into());
        c.aliases.insert("b".into(), "a".into());
        assert!(err(&mut c).contains("points to a non-existent service"));
    }
}
