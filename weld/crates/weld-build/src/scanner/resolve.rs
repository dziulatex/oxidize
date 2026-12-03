//! Name resolution: maps paths written in a module to canonical crate paths
//! (`crate::a::B`), using the module's `use` declarations, its own items and
//! child modules. Paths that do not belong to the crate (`String`, `std::...`)
//! are returned as written.

use std::collections::{BTreeMap, BTreeSet};

/// What one module declares, for name resolution.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ModuleScope {
    /// Canonical module path, starting with `crate`.
    pub path: Vec<String>,
    /// Types, traits and child modules declared in this module.
    pub items: BTreeSet<String>,
    /// Local name → path as written in the `use` (not yet canonical).
    pub uses: BTreeMap<String, Vec<String>>,
}

impl ModuleScope {
    pub fn new(path: Vec<String>) -> Self {
        ModuleScope {
            path,
            ..Default::default()
        }
    }

    /// Records the names a `use` tree brings into scope.
    pub fn add_use_tree(&mut self, tree: &syn::UseTree) {
        collect_use(tree, &mut Vec::new(), &mut self.uses);
    }

    /// Canonical form of a path written in this module (generic arguments dropped).
    pub fn resolve(&self, path: &syn::Path) -> Vec<String> {
        let segs: Vec<String> = path.segments.iter().map(|s| s.ident.to_string()).collect();
        if path.leading_colon.is_some() {
            return segs;
        }
        self.resolve_segments(&segs, true)
    }

    /// Same as [`resolve`](Self::resolve), on plain segments. `use` imports are
    /// consulted only when `with_uses` (a `use` path itself is not resolved
    /// through other imports).
    pub fn resolve_segments(&self, segs: &[String], with_uses: bool) -> Vec<String> {
        let Some(first) = segs.first() else {
            return Vec::new();
        };
        match first.as_str() {
            "crate" => segs.to_vec(),
            "self" => join(&self.path, &segs[1..]),
            "super" => {
                let mut base = self.path.clone();
                let mut rest = segs;
                while rest.first().map(String::as_str) == Some("super") {
                    if base.len() > 1 {
                        base.pop();
                    }
                    rest = &rest[1..];
                }
                join(&base, rest)
            }
            _ => {
                if with_uses {
                    if let Some(target) = self.uses.get(first) {
                        let canonical = self.resolve_segments(target, false);
                        return join(&canonical, &segs[1..]);
                    }
                }
                if self.items.contains(first) {
                    join(&self.path, segs)
                } else {
                    segs.to_vec()
                }
            }
        }
    }
}

fn join(base: &[String], rest: &[String]) -> Vec<String> {
    base.iter().chain(rest).cloned().collect()
}

fn collect_use(
    tree: &syn::UseTree,
    prefix: &mut Vec<String>,
    out: &mut BTreeMap<String, Vec<String>>,
) {
    match tree {
        syn::UseTree::Path(p) => {
            prefix.push(p.ident.to_string());
            collect_use(&p.tree, prefix, out);
            prefix.pop();
        }
        syn::UseTree::Name(n) => {
            let name = n.ident.to_string();
            if name == "self" {
                if let Some(last) = prefix.last() {
                    out.insert(last.clone(), prefix.clone());
                }
            } else {
                let mut full = prefix.clone();
                full.push(name.clone());
                out.insert(name, full);
            }
        }
        syn::UseTree::Rename(r) => {
            let mut full = prefix.clone();
            if r.ident != "self" {
                full.push(r.ident.to_string());
            }
            if r.rename != "_" {
                out.insert(r.rename.to_string(), full);
            }
        }
        syn::UseTree::Group(g) => {
            for t in &g.items {
                collect_use(t, prefix, out);
            }
        }
        // Glob imports are not followed (documented limitation).
        syn::UseTree::Glob(_) => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scope(path: &str, items: &[&str], uses: &str) -> ModuleScope {
        let mut s = ModuleScope::new(path.split("::").map(str::to_owned).collect());
        s.items = items.iter().map(|s| s.to_string()).collect();
        let file: syn::File = syn::parse_str(uses).unwrap();
        for item in file.items {
            if let syn::Item::Use(u) = item {
                s.add_use_tree(&u.tree);
            }
        }
        s
    }

    fn r(s: &ModuleScope, p: &str) -> String {
        s.resolve(&syn::parse_str::<syn::Path>(p).unwrap())
            .join("::")
    }

    #[test]
    fn resolves_imports_items_and_relative_paths() {
        let s = scope(
            "crate::app::mail",
            &["Mailer", "smtp"],
            "use crate::transport::{Transport, self as tr}; use super::config::Config as Cfg; use std::sync::Arc;",
        );
        assert_eq!(r(&s, "Transport"), "crate::transport::Transport");
        assert_eq!(r(&s, "tr::Null"), "crate::transport::Null");
        assert_eq!(r(&s, "Cfg"), "crate::app::config::Config");
        assert_eq!(r(&s, "Mailer"), "crate::app::mail::Mailer");
        assert_eq!(r(&s, "smtp::Smtp"), "crate::app::mail::smtp::Smtp");
        assert_eq!(r(&s, "self::Mailer"), "crate::app::mail::Mailer");
        assert_eq!(r(&s, "super::super::Root"), "crate::Root");
        assert_eq!(r(&s, "Arc"), "std::sync::Arc");
        assert_eq!(r(&s, "String"), "String");
        assert_eq!(r(&s, "::ext::Thing"), "ext::Thing");
    }

    #[test]
    fn super_at_root_stays_at_root() {
        let s = scope("crate", &[], "");
        assert_eq!(r(&s, "super::X"), "crate::X");
    }

    #[test]
    fn underscore_rename_and_glob_import_nothing() {
        let s = scope("crate", &[], "use a::Trait as _; use b::*;");
        assert!(s.uses.is_empty());
    }
}
