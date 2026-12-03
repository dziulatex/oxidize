//! Removal of unused private services (Symfony's `RemoveUnusedDefinitionsPass`).
//!
//! Public services are the roots; everything they reference, eagerly or lazily, is
//! kept. Private services nobody references are dropped, together with aliases that
//! point to them.

use super::autowire::resolve_alias;
use super::CompilerPass;
use crate::definition::ContainerDefinition;
use crate::error::BuildError;
use std::collections::BTreeSet;

pub struct RemoveUnusedDefinitionsPass;

impl CompilerPass for RemoveUnusedDefinitionsPass {
    fn name(&self) -> &str {
        "remove_unused_definitions"
    }

    fn process(&mut self, c: &mut ContainerDefinition) -> Result<(), Vec<BuildError>> {
        let keep = reachable(c);
        c.definitions.retain(|id, _| keep.contains(id));
        let live: Vec<String> = c
            .aliases
            .keys()
            .filter(|a| resolve_alias(c, a).is_some())
            .cloned()
            .collect();
        c.aliases.retain(|alias, _| live.contains(alias));
        Ok(())
    }
}

/// Ids reachable from the public services.
pub fn reachable(c: &ContainerDefinition) -> BTreeSet<String> {
    let mut seen = BTreeSet::new();
    let mut stack: Vec<String> = c
        .definitions
        .values()
        .filter(|d| d.is_public())
        .map(|d| d.id.clone())
        .collect();
    while let Some(id) = stack.pop() {
        let id = resolve_alias(c, &id).unwrap_or(id);
        if !seen.insert(id.clone()) {
            continue;
        }
        if let Some(def) = c.definitions.get(&id) {
            stack.extend(def.service_refs().into_iter().map(str::to_owned));
            stack.extend(def.lazy_refs().into_iter().map(str::to_owned));
        }
    }
    seen
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::definition::{ArgKind, Argument, Constructor, Definition, ElemType, TypeRef};
    use proptest::prelude::*;

    fn svc(c: &mut ContainerDefinition, name: &str, public: bool, refs: &[&str], lazy: &[&str]) {
        let mut d = Definition::new(format!("app::{name}"), format!("crate::{name}"));
        d.public = Some(public);
        let mut args: Vec<Argument> = refs
            .iter()
            .map(|r| Argument {
                name: r.to_lowercase(),
                type_text: String::new(),
                kind: ArgKind::Service(format!("app::{r}")),
            })
            .collect();
        for l in lazy {
            let elem = ElemType {
                text: format!("crate::{l}"),
                ty: TypeRef::Concrete(format!("crate::{l}")),
            };
            args.push(Argument {
                name: l.to_lowercase(),
                type_text: String::new(),
                kind: ArgKind::Lazy {
                    elem,
                    target: None,
                    id: Some(format!("app::{l}")),
                },
            });
        }
        d.constructor = Constructor::Method {
            name: "new".into(),
            args,
        };
        c.add(d);
    }

    #[test]
    fn keeps_what_public_services_use() {
        let mut c = ContainerDefinition::new("app");
        svc(&mut c, "Root", true, &["Used"], &["LazyUsed"]);
        svc(&mut c, "Used", false, &["Deep"], &[]);
        svc(&mut c, "Deep", false, &[], &[]);
        svc(&mut c, "LazyUsed", false, &[], &[]);
        svc(&mut c, "Unused", false, &["Deep"], &[]);
        c.aliases.insert("app::T".into(), "app::Unused".into());
        c.aliases.insert("app::U".into(), "app::Used".into());
        RemoveUnusedDefinitionsPass.process(&mut c).unwrap();
        assert_eq!(
            c.definitions.keys().collect::<Vec<_>>(),
            ["app::Deep", "app::LazyUsed", "app::Root", "app::Used"]
        );
        assert_eq!(c.aliases.keys().collect::<Vec<_>>(), ["app::U"]);
    }

    proptest! {
        /// After removal: every public service survives, and every kept service's
        /// references are kept (the result is closed under references).
        #[test]
        fn removal_is_closed_and_keeps_public(
            public in prop::collection::vec(any::<bool>(), 1..10),
            edges in prop::collection::vec((0usize..10, 0usize..10, any::<bool>()), 0..25),
        ) {
            let n = public.len();
            let mut c = ContainerDefinition::new("app");
            let name = |i: usize| format!("S{i}");
            for (i, p) in public.iter().enumerate() {
                let refs: Vec<String> = edges.iter().filter(|(a, b, l)| *a == i && *b < n && !l).map(|(_, b, _)| name(*b)).collect();
                let lazy: Vec<String> = edges.iter().filter(|(a, b, l)| *a == i && *b < n && *l).map(|(_, b, _)| name(*b)).collect();
                let refs: Vec<&str> = refs.iter().map(String::as_str).collect();
                let lazy: Vec<&str> = lazy.iter().map(String::as_str).collect();
                svc(&mut c, &name(i), *p, &refs, &lazy);
            }
            RemoveUnusedDefinitionsPass.process(&mut c).unwrap();
            for (i, p) in public.iter().enumerate() {
                if *p {
                    let id = format!("app::S{i}");
                    prop_assert!(c.definitions.contains_key(&id), "public {} removed", id);
                }
            }
            for d in c.definitions.values() {
                for r in d.service_refs().into_iter().chain(d.lazy_refs()) {
                    prop_assert!(c.definitions.contains_key(r), "{} kept but its reference {} removed", d.id, r);
                }
            }
        }
    }
}
