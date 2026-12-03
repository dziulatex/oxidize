//! Merges declarations into definitions: one per service class, filtered by
//! environment (`#[when]` / `#[when_not]`), with configurators resolved.

use super::attrs::ServiceOptions;
use super::extract::{config, ImplDecl, StructDecl};
use super::ScanResult;
use crate::definition::{
    ArgKind, Argument, Configurator, Constructor, ContainerDefinition, Definition, Tag, TypeRef,
};
use crate::error::BuildError;
use std::collections::BTreeMap;

pub(super) fn register(
    result: ScanResult,
    container: &mut ContainerDefinition,
) -> Result<(), Vec<BuildError>> {
    let mut errors = Vec::new();
    let mut pending_configurators = Vec::new();
    let mut by_path: BTreeMap<String, (Option<&StructDecl>, Option<&ImplDecl>)> = BTreeMap::new();
    for s in &result.structs {
        by_path.entry(s.path.clone()).or_default().0 = Some(s);
    }
    for i in &result.impls {
        let slot = by_path.entry(i.path.clone()).or_default();
        if slot.1.is_some() {
            errors.push(BuildError::Config(format!(
                "service \"{}\" has more than one #[service] impl block",
                container.public_id(&i.path)
            )));
        }
        slot.1 = Some(i);
    }
    let mut add = |container: &mut ContainerDefinition,
                   def: Definition,
                   opts: &ServiceOptions,
                   errors: &mut Vec<BuildError>| {
        if !active(opts, &container.environment) {
            return;
        }
        // A bundle's definition may be replaced by the application's.
        if container.definitions.contains_key(&def.id)
            && !container.bundle_definitions.remove(&def.id)
        {
            errors.push(BuildError::Config(format!(
                "service \"{}\" is defined twice",
                def.id
            )));
        }
        if let Some(path) = &opts.configurator {
            pending_configurators.push((def.id.clone(), path.clone()));
        }
        container.add(def);
    };
    for (path, (st, im)) in by_path {
        let id = container.public_id(&path);
        let mut opts = ServiceOptions::default();
        for o in [st.map(|s| &s.opts), im.map(|i| &i.opts)]
            .into_iter()
            .flatten()
        {
            if let Err(m) = opts.merge(o) {
                errors.push(config(&id, m));
            }
        }
        if !opts.is_service {
            errors.push(config(
                &id,
                "Weld attributes found, but the type has no #[service]".into(),
            ));
            continue;
        }
        let constructor = match (st, im.map(|i| &i.args)) {
            (_, Some(Some(args))) => Constructor::Method {
                name: "new".into(),
                args: args.clone(),
            },
            (_, Some(None)) => {
                errors.push(BuildError::Config(format!(
                    "service \"{id}\" has a #[service] impl block without a `new` constructor"
                )));
                continue;
            }
            (Some(s), None) if s.unit => Constructor::Unit,
            _ => Constructor::Default,
        };
        let mut def = definition(container, &path, &opts, constructor);
        def.calls = im.map(|i| i.calls.clone()).unwrap_or_default();
        add(container, def, &opts, &mut errors);
    }
    for f in &result.factories {
        let constructor = match &f.receiver {
            None => Constructor::Function {
                path: f.function.clone(),
                args: f.args.clone(),
            },
            Some(owner) => {
                let mut args = vec![service_arg("factory", container, owner)];
                args.extend(f.args.iter().cloned());
                let method = f
                    .function
                    .rsplit("::")
                    .next()
                    .unwrap_or(&f.function)
                    .to_owned();
                Constructor::ServiceMethod { method, args }
            }
        };
        let def = definition(container, &f.class, &f.opts, constructor);
        add(container, def, &f.opts, &mut errors);
    }
    for (id, path) in pending_configurators {
        let configurator = match path.rsplit_once("::") {
            Some((owner, method)) if container.id_for_class(owner).is_some() => {
                Configurator::Service {
                    receiver: Box::new(service_arg("configurator", container, owner)),
                    method: method.to_owned(),
                }
            }
            _ => Configurator::Function(path),
        };
        container
            .definitions
            .get_mut(&id)
            .expect("just added")
            .configurator = Some(configurator);
    }
    apply_attribute_rules(&result.markers, container, &mut errors);
    for a in result.autoconfigure {
        let tag = a
            .tag
            .unwrap_or_else(|| Tag::new(container.public_id(&a.trait_path)));
        container
            .instanceof
            .entry(a.trait_path)
            .or_default()
            .push(tag);
    }
    container.trait_impls.extend(result.trait_impls);
    container.trait_impls.sort();
    container.trait_impls.dedup();
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors)
    }
}

fn definition(
    c: &ContainerDefinition,
    class: &str,
    opts: &ServiceOptions,
    constructor: Constructor,
) -> Definition {
    let mut def = Definition::new(c.public_id(class), class);
    def.shared = opts.shared.unwrap_or(true);
    def.tags = opts.tags.clone();
    def.tagged_item = opts.tagged_item.clone();
    def.decorates = opts.decorates.clone();
    def.public = opts.public;
    def.synthetic = opts.synthetic;
    def.is_abstract = opts.is_abstract;
    def.parent = opts.parent.clone();
    def.constructor = constructor;
    def
}

/// An implicit argument referencing the service of type `class`.
fn service_arg(name: &str, c: &ContainerDefinition, class: &str) -> Argument {
    Argument {
        name: name.into(),
        type_text: format!("Arc<{}>", c.public_id(class)),
        kind: ArgKind::Autowire {
            ty: TypeRef::Concrete(class.to_owned()),
            target: None,
        },
    }
}

/// `#[when(env)]` lists environments where the service exists (any of them);
/// `#[when_not(env)]` lists environments where it does not.
pub fn active(opts: &ServiceOptions, env: &str) -> bool {
    (opts.when.is_empty() || opts.when.iter().any(|e| e == env))
        && !opts.when_not.iter().any(|e| e == env)
}

/// Tags services whose type carries an autoconfigured attribute.
fn apply_attribute_rules(
    markers: &[(String, String)],
    c: &mut ContainerDefinition,
    errors: &mut Vec<BuildError>,
) {
    for (path, attr) in markers {
        let Some(rule) = c.attribute_tags.get(attr).cloned() else {
            continue;
        };
        let Some(id) = c.id_for_class(path).map(str::to_owned) else {
            if let Some(hint) = &rule.require_service {
                let mut m = format!(
                    "\"{}\" has #[{attr}] but is not a service; add #[service]",
                    c.public_id(path)
                );
                if !hint.is_empty() {
                    m.push_str(&format!(" ({hint})"));
                }
                errors.push(BuildError::Config(format!("{m}.")));
            }
            continue;
        };
        let def = c.definitions.get_mut(&id).expect("id exists");
        for tag in rule.tags {
            if def.tags_named(&tag.name).next().is_none() {
                def.tags.push(tag);
            }
        }
    }
}
