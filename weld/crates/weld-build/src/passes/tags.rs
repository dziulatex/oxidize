//! Tags: autoconfiguration (`#[autoconfigure_tag]` = Symfony's `_instanceof` /
//! `#[AutoconfigureTag]`) and resolution of `#[autowire_iterator]` /
//! `#[autowire_locator]` arguments (Symfony's `PriorityTaggedServiceTrait`,
//! `ServiceLocatorTagPass`).

use super::autowire::resolve_alias;
use super::CompilerPass;
use crate::definition::generics::{self, TYPE_ARGS_ATTR};
use crate::definition::{
    ArgKind, ContainerDefinition, Definition, ElemType, LocatorSource, ParamValue, Tag, TypeRef,
};
use crate::error::BuildError;
use std::collections::BTreeSet;

/// Adds the tags of `#[autoconfigure_tag]` traits to every service implementing them.
/// A tag the service already carries explicitly (same name) is kept as is.
///
/// Generic traits: a rule registered for the trait path (`#[autoconfigure_tag]` on
/// `trait Handler<E>`) tags every instantiation a service implements under that one
/// tag name, one tag per instantiation, each with a `type_args` attribute naming the
/// arguments (Symfony's single `messenger.message_handler` tag with a `handles`
/// attribute). A rule registered for one instantiation (`Handler<crate::A>`, from a
/// bundle) applies to that instantiation only and adds its tags as they are.
pub struct AutoconfigurePass;

impl CompilerPass for AutoconfigurePass {
    fn name(&self) -> &str {
        "autoconfigure"
    }

    fn process(&mut self, c: &mut ContainerDefinition) -> Result<(), Vec<BuildError>> {
        if !c.defaults.autoconfigure {
            return Ok(());
        }
        let explicit: BTreeSet<(String, String)> = c
            .definitions
            .values()
            .flat_map(|d| d.tags.iter().map(|t| (d.id.clone(), t.name.clone())))
            .collect();
        let mut additions: Vec<(String, Tag)> = Vec::new();
        for imp in &c.trait_impls {
            let Some(id) = c.id_for_class(&imp.type_path) else {
                continue;
            };
            // Decorators receive the decorated service's tags instead (decorator pass).
            if c.definitions[id].decorates.is_some() {
                continue;
            }
            for tag in autoconfigured_tags(c, &imp.trait_path) {
                additions.push((id.to_owned(), tag));
            }
        }
        for (id, tag) in additions {
            if explicit.contains(&(id.clone(), tag.name.clone())) {
                continue;
            }
            let def = c.definitions.get_mut(&id).expect("service exists");
            let args = tag.attributes.get(TYPE_ARGS_ATTR);
            if def
                .tags_named(&tag.name)
                .all(|t| t.attributes.get(TYPE_ARGS_ATTR) != args)
            {
                def.tags.push(tag);
            }
        }
        Ok(())
    }
}

/// The autoconfigured tags an impl of `trait_path` brings.
fn autoconfigured_tags(c: &ContainerDefinition, trait_path: &str) -> Vec<Tag> {
    let generic = generics::is_generic(trait_path);
    let mut out = Vec::new();
    for (key, tags) in &c.instanceof {
        if key == trait_path || (generics::is_generic(key) && generics::matches(trait_path, key)) {
            out.extend(tags.iter().cloned());
        } else if generic && key == generics::base(trait_path) {
            for tag in tags {
                let mut tag = tag.clone();
                if !generics::is_pattern(trait_path) {
                    let args: Vec<String> = generics::split(trait_path)
                        .1
                        .iter()
                        .map(|a| c.public_id(a))
                        .collect();
                    tag.attributes
                        .insert(TYPE_ARGS_ATTR.into(), ParamValue::String(args.join(", ")));
                }
                out.push(tag);
            }
        }
    }
    out
}

/// Whether a tagged service belongs in a collection of `elem`. For a generic element
/// trait (`dyn Handler<A>`), a service known to implement only other instantiations
/// (`Handler<B>`) is left out; a service with no known impl of the trait at all is kept
/// (rustc checks it in the generated container, as for non-generic traits).
fn fits(c: &ContainerDefinition, def: &Definition, elem: &ElemType) -> bool {
    let TypeRef::Dyn(path) = &elem.ty else {
        return true;
    };
    if !generics::is_generic(path) {
        return true;
    }
    let base = generics::base(path);
    let mut other_instantiation = false;
    for imp in c.trait_impls.iter().filter(|i| i.type_path == def.class) {
        if generics::matches(&imp.trait_path, path) {
            return true;
        }
        other_instantiation |= generics::base(&imp.trait_path) == base;
    }
    !other_instantiation
}

/// Services tagged `name`, highest priority first; equal priorities keep id order.
/// A service tagged several times with the same name counts once (its first tag).
pub fn tagged_services<'a>(
    c: &'a ContainerDefinition,
    name: &str,
) -> Vec<(&'a Definition, &'a Tag)> {
    let mut found: Vec<(&Definition, &Tag)> = c
        .definitions
        .values()
        .filter_map(|d| d.tags.iter().find(|t| t.name == name).map(|t| (d, t)))
        .collect();
    // `sort_by_key` is stable, so ties stay in id order.
    found.sort_by_key(|(d, t)| std::cmp::Reverse(d.tag_priority(t)));
    found
}

/// Resolves iterator and locator arguments to service lists and maps.
pub struct ResolveTaggedArgumentsPass;

impl CompilerPass for ResolveTaggedArgumentsPass {
    fn name(&self) -> &str {
        "resolve_tagged_arguments"
    }

    fn process(&mut self, c: &mut ContainerDefinition) -> Result<(), Vec<BuildError>> {
        let mut errors = Vec::new();
        let mut resolved = Vec::new();
        for def in c.definitions.values() {
            for (i, (method, arg)) in def.all_args().into_iter().enumerate() {
                let result = match &arg.kind {
                    ArgKind::TaggedIterator { tag, elem, lazy } => {
                        tag_name(c, tag.as_deref(), elem, "autowire_iterator").map(|name| {
                            ArgKind::ServiceList {
                                elem: elem.clone(),
                                ids: tagged_services(c, &name)
                                    .into_iter()
                                    .filter(|(d, _)| fits(c, d, elem))
                                    .map(|(d, _)| d.id.clone())
                                    .collect(),
                                lazy: *lazy,
                            }
                        })
                    }
                    ArgKind::Locator { source, elem } => locator(c, source, elem),
                    _ => continue,
                };
                match result {
                    Ok(kind) => resolved.push((def.id.clone(), i, kind)),
                    Err(why) => errors.push(BuildError::Autowire(format!(
                        "Cannot autowire service \"{}\": argument \"{}\" of method \"{method}\" {why}",
                        def.id, arg.name
                    ))),
                }
            }
        }
        for (id, i, kind) in resolved {
            c.definitions.get_mut(&id).expect("exists").all_args_mut()[i].kind = kind;
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors)
        }
    }
}

/// The explicit tag name, or the single autoconfigured tag of the element trait.
fn tag_name(
    c: &ContainerDefinition,
    explicit: Option<&str>,
    elem: &ElemType,
    attr: &str,
) -> Result<String, String> {
    if let Some(name) = explicit {
        return Ok(name.to_owned());
    }
    let path = elem.ty.path();
    let trait_id = c.public_id(path);
    // An instantiation's own rule, else the generic trait's rule.
    let rules = c
        .instanceof
        .get(path)
        .or_else(|| c.instanceof.get(generics::base(path)));
    match (&elem.ty, rules.map(Vec::as_slice)) {
        (TypeRef::Dyn(_), Some([only])) => Ok(only.name.clone()),
        (TypeRef::Dyn(_), Some(many)) if many.len() > 1 => Err(format!(
            "has #[{attr}] without a tag name, but trait \"{trait_id}\" has several #[autoconfigure_tag]; name the tag explicitly."
        )),
        _ => Err(format!(
            "has #[{attr}] without a tag name, and \"{trait_id}\" is not a trait with #[autoconfigure_tag]."
        )),
    }
}

fn locator(
    c: &ContainerDefinition,
    source: &LocatorSource,
    elem: &ElemType,
) -> Result<ArgKind, String> {
    let mut entries: Vec<(String, String)> = Vec::new();
    match source {
        LocatorSource::Tag { name, index_by } => {
            let name = tag_name(c, name.as_deref(), elem, "autowire_locator")?;
            let attr = index_by.as_deref().unwrap_or("key");
            let mut seen = BTreeSet::new();
            for (def, tag) in tagged_services(c, &name)
                .into_iter()
                .filter(|(d, _)| fits(c, d, elem))
            {
                let key = match tag.attributes.get(attr) {
                    Some(ParamValue::String(s)) => s.clone(),
                    Some(ParamValue::Int(n)) => n.to_string(),
                    Some(ParamValue::Bool(b)) => b.to_string(),
                    Some(ParamValue::Float(f)) => f.to_string(),
                    Some(ParamValue::Env(_) | ParamValue::Expression(_)) | None => def
                        .tagged_item
                        .index
                        .clone()
                        .unwrap_or_else(|| def.id.clone()),
                };
                if !seen.insert(key.clone()) {
                    return Err(format!(
                        "has #[autowire_locator(\"{name}\")] but the key \"{key}\" is used by more than one service; set a distinct `{attr}` tag attribute."
                    ));
                }
                entries.push((key, def.id.clone()));
            }
        }
        LocatorSource::Services(types) => {
            for ty in types {
                let id = c
                    .id_for_class(ty.path())
                    .map(str::to_owned)
                    .or_else(|| resolve_alias(c, &c.public_id(ty.path())))
                    .ok_or_else(|| {
                        format!(
                            "has #[autowire_locator] listing \"{}\" but no such service exists.",
                            c.public_id(ty.path())
                        )
                    })?;
                entries.push((c.public_id(ty.path()), id));
            }
        }
    }
    Ok(ArgKind::ServiceMap {
        elem: elem.clone(),
        entries,
    })
}

#[cfg(test)]
mod tests;
