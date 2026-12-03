//! Parent/abstract definitions and `_defaults` (Symfony's `ResolveChildDefinitionsPass`
//! and `_defaults: { public: .. }`).
//!
//! A child (`#[service(parent = Base)]`) inherits from its parent what it does not set
//! itself: tags (by name), setter calls (by method name, parent calls first), the
//! configurator, `public`, and `shared = false`. Abstract definitions
//! (`#[service(is_abstract = true)]`) are templates and are removed afterwards.

use super::CompilerPass;
use crate::definition::{ContainerDefinition, Definition};
use crate::error::BuildError;

pub struct ResolveChildDefinitionsPass;

impl CompilerPass for ResolveChildDefinitionsPass {
    fn name(&self) -> &str {
        "resolve_child_definitions"
    }

    fn process(&mut self, c: &mut ContainerDefinition) -> Result<(), Vec<BuildError>> {
        let mut errors = Vec::new();
        let ids: Vec<String> = c.definitions.keys().cloned().collect();
        let mut merged = Vec::new();
        for id in &ids {
            if c.definitions[id].parent.is_none() {
                continue;
            }
            match flatten(c, id, &mut Vec::new()) {
                Ok(def) => merged.push(def),
                Err(e) => errors.push(e),
            }
        }
        if !errors.is_empty() {
            return Err(errors);
        }
        for def in merged {
            c.definitions.insert(def.id.clone(), def);
        }
        c.definitions.retain(|_, d| !d.is_abstract);
        for def in c.definitions.values().filter(|d| d.synthetic && !d.shared) {
            errors.push(BuildError::Config(format!(
                "A synthetic service (\"{}\") cannot be non-shared.",
                def.id
            )));
        }
        if !errors.is_empty() {
            return Err(errors);
        }
        let public = c.defaults.public;
        for def in c.definitions.values_mut() {
            def.public.get_or_insert(public);
        }
        Ok(())
    }
}

/// The definition `id` with everything inherited from its parent chain applied.
fn flatten(
    c: &ContainerDefinition,
    id: &str,
    chain: &mut Vec<String>,
) -> Result<Definition, BuildError> {
    let def = c.definitions[id].clone();
    let Some(parent_path) = def.parent.clone() else {
        return Ok(def);
    };
    if chain.iter().any(|x| x == id) {
        chain.push(id.to_owned());
        return Err(BuildError::Config(format!(
            "Circular reference detected in parent definitions: \"{}\".",
            chain.join(" -> ")
        )));
    }
    chain.push(id.to_owned());
    let parent_id = c.id_for_class(&parent_path).map(str::to_owned).ok_or_else(|| {
        BuildError::Config(format!(
            "Service \"{id}\" has a parent \"{}\" that is not a service (add #[service(is_abstract = true)] to it).",
            c.public_id(&parent_path)
        ))
    })?;
    let parent = flatten(c, &parent_id, chain)?;
    Ok(inherit(def, &parent))
}

/// Applies the inheritance rules of the module docs.
pub fn inherit(mut child: Definition, parent: &Definition) -> Definition {
    for tag in &parent.tags {
        if child.tags_named(&tag.name).next().is_none() {
            child.tags.push(tag.clone());
        }
    }
    let mut calls: Vec<_> = parent
        .calls
        .iter()
        .filter(|p| !child.calls.iter().any(|c| c.method == p.method))
        .cloned()
        .collect();
    calls.append(&mut child.calls);
    child.calls = calls;
    if child.configurator.is_none() {
        child.configurator = parent.configurator.clone();
    }
    if child.public.is_none() {
        child.public = parent.public;
    }
    if !parent.shared {
        child.shared = false;
    }
    child
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::definition::{Call, Tag};

    fn def(name: &str, parent: Option<&str>) -> Definition {
        let mut d = Definition::new(format!("app::{name}"), format!("crate::{name}"));
        d.parent = parent.map(|p| format!("crate::{p}"));
        d
    }

    #[test]
    fn child_inherits_and_abstract_is_removed() {
        let mut c = ContainerDefinition::new("app");
        let mut base = def("Base", None);
        base.is_abstract = true;
        base.shared = false;
        base.public = Some(true);
        base.tags = vec![Tag::new("t"), Tag::new("u")];
        base.calls = vec![
            Call {
                method: "set_a".into(),
                args: vec![],
            },
            Call {
                method: "set_b".into(),
                args: vec![],
            },
        ];
        c.add(base);
        let mut child = def("Child", Some("Base"));
        let mut own = Tag::new("u");
        own.priority = Some(5);
        child.tags = vec![own];
        child.calls = vec![Call {
            method: "set_b".into(),
            args: vec![],
        }];
        c.add(child);
        c.add(def("Other", None));
        ResolveChildDefinitionsPass.process(&mut c).unwrap();
        assert!(!c.definitions.contains_key("app::Base"));
        let child = &c.definitions["app::Child"];
        assert_eq!(
            child
                .tags
                .iter()
                .map(|t| (t.name.as_str(), t.priority))
                .collect::<Vec<_>>(),
            [("u", Some(5)), ("t", None)]
        );
        assert_eq!(
            child
                .calls
                .iter()
                .map(|c| c.method.as_str())
                .collect::<Vec<_>>(),
            ["set_a", "set_b"]
        );
        assert!(!child.shared);
        assert_eq!(child.public, Some(true));
        assert_eq!(
            c.definitions["app::Other"].public,
            Some(false),
            "_defaults: private"
        );
    }

    #[test]
    fn grandchildren_and_errors() {
        let mut c = ContainerDefinition::new("app");
        let mut a = def("A", None);
        a.tags = vec![Tag::new("from_a")];
        c.add(a);
        c.add(def("B", Some("A")));
        c.add(def("C", Some("B")));
        ResolveChildDefinitionsPass.process(&mut c).unwrap();
        assert_eq!(c.definitions["app::C"].tags, vec![Tag::new("from_a")]);

        let mut c = ContainerDefinition::new("app");
        c.add(def("X", Some("Gone")));
        let e = ResolveChildDefinitionsPass.process(&mut c).unwrap_err();
        assert!(
            e[0].to_string()
                .contains("has a parent \"app::Gone\" that is not a service"),
            "{e:?}"
        );

        let mut c = ContainerDefinition::new("app");
        c.add(def("P", Some("Q")));
        c.add(def("Q", Some("P")));
        let e = ResolveChildDefinitionsPass.process(&mut c).unwrap_err();
        assert!(
            e[0].to_string()
                .contains("Circular reference detected in parent definitions"),
            "{e:?}"
        );
    }
}
