//! Default autowiring aliases for traits (Symfony: an interface alias is registered
//! for `#[AsAlias]`, or when exactly one service implements the interface).
//! Implicit aliases are limited to traits declared in the scanned crate.

use crate::definition::ContainerDefinition;
use crate::error::BuildError;
use std::collections::BTreeMap;

/// Registers `trait → service` aliases from the scanned trait impls.
/// Aliases already present are kept (explicit configuration wins).
pub fn register_aliases(c: &mut ContainerDefinition) -> Result<(), Vec<BuildError>> {
    let mut errors = Vec::new();
    // trait path → (implementing service ids, ids marked #[as_alias] without name)
    let mut by_trait: BTreeMap<String, (Vec<String>, Vec<String>)> = BTreeMap::new();
    let mut named = Vec::new();
    for imp in &c.trait_impls {
        let Some(id) = c.id_for_class(&imp.type_path).map(str::to_owned) else {
            continue;
        };
        // Decorators implement the trait they decorate (wired by the decorator pass);
        // abstract definitions are templates.
        if c.definitions[&id].decorates.is_some() || c.definitions[&id].is_abstract {
            continue;
        }
        let entry = by_trait.entry(imp.trait_path.clone()).or_default();
        entry.0.push(id.clone());
        match &imp.alias {
            Some(None) => entry.1.push(id),
            Some(Some(name)) => named.push((c.named_alias_id(&imp.trait_path, name), id)),
            None => {}
        }
    }
    for (alias, id) in named {
        if let Some(prev) = c.aliases.get(&alias) {
            if *prev != id {
                errors.push(BuildError::Config(format!(
                    "alias \"{alias}\" is declared by both \"{prev}\" and \"{id}\""
                )));
            }
            continue;
        }
        c.aliases.insert(alias, id);
    }
    for (trait_path, (impls, defaults)) in by_trait {
        let alias = c.trait_alias_id(&trait_path);
        if c.aliases.contains_key(&alias) {
            continue;
        }
        match (defaults.as_slice(), impls.as_slice()) {
            ([one], _) => {
                c.aliases.insert(alias, one.clone());
            }
            // Only traits declared in the crate get an implicit alias: impls of
            // external traits (`Default`, `Display`...) are not autowiring candidates.
            ([], [one]) if trait_path.starts_with("crate::") => {
                c.aliases.insert(alias, one.clone());
            }
            ([], _) => {}
            (many, _) => errors.push(BuildError::Config(format!(
                "trait \"{alias}\" has more than one #[as_alias] implementation: \"{}\"",
                many.join("\", \"")
            ))),
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::definition::{Definition, TraitImpl};

    fn container(impls: &[(&str, Option<Option<&str>>)]) -> ContainerDefinition {
        let mut c = ContainerDefinition::new("app");
        for (ty, alias) in impls {
            c.add(Definition::new(
                format!("app::{ty}"),
                format!("crate::{ty}"),
            ));
            c.trait_impls.push(TraitImpl {
                trait_path: "crate::T".into(),
                type_path: format!("crate::{ty}"),
                alias: alias.map(|a| a.map(str::to_owned)),
            });
        }
        c
    }

    #[test]
    fn only_implementor_becomes_alias() {
        let mut c = container(&[("A", None)]);
        register_aliases(&mut c).unwrap();
        assert_eq!(c.aliases["app::T"], "app::A");
    }

    #[test]
    fn as_alias_wins_and_ambiguity_leaves_no_alias() {
        let mut c = container(&[("A", None), ("B", Some(None)), ("C", Some(Some("fast")))]);
        register_aliases(&mut c).unwrap();
        assert_eq!(c.aliases["app::T"], "app::B");
        assert_eq!(c.aliases["app::T fast"], "app::C");
        let mut c = container(&[("A", None), ("B", None)]);
        register_aliases(&mut c).unwrap();
        assert!(c.aliases.is_empty());
    }

    #[test]
    fn external_trait_gets_no_implicit_alias() {
        let mut c = container(&[("A", None)]);
        c.trait_impls[0].trait_path = "Default".into();
        register_aliases(&mut c).unwrap();
        assert!(c.aliases.is_empty());
        c.trait_impls[0].alias = Some(None);
        register_aliases(&mut c).unwrap();
        assert_eq!(c.aliases["Default"], "app::A");
    }

    #[test]
    fn two_default_aliases_are_an_error() {
        let mut c = container(&[("A", Some(None)), ("B", Some(None))]);
        let e = register_aliases(&mut c).unwrap_err();
        assert!(e[0].to_string().contains("more than one #[as_alias]"));
    }

    #[test]
    fn impls_of_non_services_are_ignored_and_explicit_alias_kept() {
        let mut c = container(&[("A", None)]);
        c.trait_impls.push(TraitImpl {
            trait_path: "crate::T".into(),
            type_path: "crate::NotService".into(),
            alias: None,
        });
        c.aliases.insert("app::T".into(), "app::Other".into());
        register_aliases(&mut c).unwrap();
        assert_eq!(c.aliases["app::T"], "app::Other");
    }
}
