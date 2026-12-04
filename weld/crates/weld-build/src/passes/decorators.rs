//! Service decoration (Symfony's `DecoratorServicePass`, `#[AsDecorator]`,
//! `#[AutowireDecorated]`).
//!
//! For each decorated target, decorators are applied by descending priority (ties in
//! id order): the first one wraps the original service, each next one wraps the
//! previous decorator. Afterwards everything that pointed to the target through an
//! alias (`dyn Trait`) points to the outermost decorator, and the target's tags move
//! to the outermost decorator.
//!
//! Rust-specific: a consumer asking for the concrete type (`Arc<SmtpTransport>`)
//! still gets the undecorated service, because a decorator is a different type.

use super::autowire::resolve_alias;
use super::CompilerPass;
use crate::definition::{generics, ArgKind, ContainerDefinition, OnInvalid};
use crate::error::BuildError;
use std::collections::BTreeMap;

pub struct DecoratorPass;

/// What a decoration targets.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Target {
    /// A service id (decorating a concrete service).
    Service(String),
    /// An alias id (decorating a trait); `None` when no service backs it yet.
    Alias(String, Option<String>),
    Missing(String),
}

impl CompilerPass for DecoratorPass {
    fn name(&self) -> &str {
        "decorators"
    }

    fn process(&mut self, c: &mut ContainerDefinition) -> Result<(), Vec<BuildError>> {
        let mut errors = Vec::new();
        for def in c.definitions.values() {
            if def.decorates.is_none()
                && def
                    .args()
                    .iter()
                    .any(|a| matches!(a.kind, ArgKind::Inner { .. }))
            {
                errors.push(BuildError::Config(format!(
                    "service \"{}\" has an #[inner] argument but no #[as_decorator]",
                    def.id
                )));
            }
        }
        // target key → decorator ids sorted by (priority desc, id).
        let mut groups: BTreeMap<String, Vec<(i64, String)>> = BTreeMap::new();
        for def in c.definitions.values() {
            if let Some(d) = &def.decorates {
                groups
                    .entry(d.target.clone())
                    .or_default()
                    .push((d.priority, def.id.clone()));
            }
        }
        for (target_path, mut decorators) in groups {
            decorators.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
            let target = classify(c, &target_path);
            let mut inner: Option<String> = match &target {
                Target::Service(id) => Some(id.clone()),
                Target::Alias(_, resolved) => resolved.clone(),
                Target::Missing(_) => None,
            };
            let mut applied = Vec::new();
            for (_, id) in decorators {
                let on_invalid = c.definitions[&id]
                    .decorates
                    .as_ref()
                    .expect("decorator")
                    .on_invalid;
                if inner.is_none() {
                    match on_invalid {
                        OnInvalid::Exception => {
                            errors.push(BuildError::Config(format!(
                                "The service \"{id}\" has a dependency on a non-existent service \"{}\".",
                                c.public_id(&target_path)
                            )));
                            continue;
                        }
                        OnInvalid::Ignore => {
                            c.definitions.remove(&id);
                            continue;
                        }
                        OnInvalid::Null => {}
                    }
                }
                let def = c.definitions.get_mut(&id).expect("decorator exists");
                for arg in def.all_args_mut() {
                    if let ArgKind::Inner { optional } = arg.kind {
                        arg.kind = match (&inner, optional) {
                            (Some(i), false) => ArgKind::Service(i.clone()),
                            (i, true) => ArgKind::OptionalService(i.clone()),
                            (None, false) => ArgKind::Invalid(
                                "on_invalid = \"null\" needs the #[inner] argument to be Option<Arc<..>>".into(),
                            ),
                        };
                    }
                }
                inner = Some(id.clone());
                applied.push(id);
            }
            let Some(outer) = applied.last().cloned() else {
                continue;
            };
            redirect(c, &target, &outer);
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors)
        }
    }
}

fn classify(c: &ContainerDefinition, target_path: &str) -> Target {
    if let Some(id) = c.id_for_class(target_path) {
        return Target::Service(id.to_owned());
    }
    let alias = c.trait_alias_id(target_path);
    match c.aliases.get(&alias) {
        Some(t) => Target::Alias(alias, resolve_alias(c, t)),
        None if c
            .trait_impls
            .iter()
            .any(|i| generics::matches(&i.trait_path, target_path)) =>
        {
            Target::Alias(alias, None)
        }
        None => Target::Missing(alias),
    }
}

/// Points the target's aliases to `outer` and moves the decorated service's tags to it.
fn redirect(c: &mut ContainerDefinition, target: &Target, outer: &str) {
    let original = match target {
        Target::Service(id) => Some(id.clone()),
        Target::Alias(_, resolved) => resolved.clone(),
        Target::Missing(_) => None,
    };
    match target {
        Target::Alias(alias, _) | Target::Missing(alias) => {
            c.aliases.insert(alias.clone(), outer.to_owned());
        }
        Target::Service(id) => {
            let pointing: Vec<String> = c
                .aliases
                .iter()
                .filter(|(_, t)| resolve_alias(c, t).as_deref() == Some(id.as_str()))
                .map(|(a, _)| a.clone())
                .collect();
            for a in pointing {
                c.aliases.insert(a, outer.to_owned());
            }
        }
    }
    if let Some(orig) = original.filter(|o| o != outer) {
        let tags = std::mem::take(&mut c.definitions.get_mut(&orig).expect("exists").tags);
        let outer_def = c.definitions.get_mut(outer).expect("exists");
        // The decorator's own tags win; every moved tag is kept (a generic trait's
        // autoconfigured tag appears once per instantiation).
        let own: Vec<String> = outer_def.tags.iter().map(|t| t.name.clone()).collect();
        for tag in tags {
            if !own.contains(&tag.name) {
                outer_def.tags.push(tag);
            }
        }
    }
}

#[cfg(test)]
mod tests;
