//! Source scanner: walks the crate's module tree from `lib.rs` (or `main.rs`),
//! following `mod` declarations, and turns `#[service]` items into definitions.
//!
//! This is Weld's equivalent of Symfony's resource loading with attribute
//! discovery: the metadata comes from the source, read with `syn`.

mod args;
pub mod attrs;
mod extract;
mod register;
pub mod resolve;

use crate::definition::{ContainerDefinition, TraitImpl};
use crate::error::BuildError;
pub use args::PARAM_HINTS;
use extract::{AutoconfigureDecl, FactoryDecl, ImplDecl, StructDecl};
use resolve::ModuleScope;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Where module files come from: the filesystem, or memory in tests.
pub trait SourceTree {
    /// Reads `rel` (relative to the source root); `None` if it does not exist.
    fn read(&self, rel: &Path) -> Option<String>;
}

/// Files under a directory on disk.
pub struct FsTree(pub PathBuf);

impl SourceTree for FsTree {
    fn read(&self, rel: &Path) -> Option<String> {
        std::fs::read_to_string(self.0.join(rel)).ok()
    }
}

/// Files kept in memory (`"lib.rs" => "..."`).
#[derive(Debug, Clone, Default)]
pub struct MemTree(pub BTreeMap<PathBuf, String>);

impl MemTree {
    pub fn with(mut self, path: &str, source: &str) -> Self {
        self.0.insert(PathBuf::from(path), source.to_owned());
        self
    }
}

impl SourceTree for MemTree {
    fn read(&self, rel: &Path) -> Option<String> {
        self.0.get(rel).cloned()
    }
}

/// What the scanner found, before it is merged into a [`ContainerDefinition`].
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ScanResult {
    pub structs: Vec<StructDecl>,
    pub impls: Vec<ImplDecl>,
    pub trait_impls: Vec<TraitImpl>,
    pub autoconfigure: Vec<AutoconfigureDecl>,
    pub factories: Vec<FactoryDecl>,
    /// `(type path, attribute name)` for attributes on structs and inherent impl blocks.
    pub markers: Vec<(String, String)>,
}

/// A parsed module waiting for its items to be analysed.
struct Module {
    scope: ModuleScope,
    items: Vec<syn::Item>,
}

/// Scans the module tree rooted at `lib.rs` (preferred) or `main.rs`.
pub fn scan_tree(tree: &dyn SourceTree) -> Result<ScanResult, Vec<BuildError>> {
    let root = ["lib.rs", "main.rs"]
        .iter()
        .map(PathBuf::from)
        .find(|p| tree.read(p).is_some())
        .ok_or_else(|| {
            vec![BuildError::Config(
                "no lib.rs or main.rs found in the scanned directory".into(),
            )]
        })?;
    let mut modules = Vec::new();
    let mut errors = Vec::new();
    load_file(
        tree,
        &root,
        PathBuf::new(),
        vec!["crate".into()],
        &mut modules,
        &mut errors,
    );
    let mut result = ScanResult::default();
    for m in &modules {
        extract::analyse(&m.scope, &m.items, &mut result, &mut errors);
    }
    if errors.is_empty() {
        Ok(result)
    } else {
        Err(errors)
    }
}

/// Parses `file`; its out-of-line child modules live in `child_dir`.
fn load_file(
    tree: &dyn SourceTree,
    file: &Path,
    child_dir: PathBuf,
    path: Vec<String>,
    modules: &mut Vec<Module>,
    errors: &mut Vec<BuildError>,
) {
    let display = file.display().to_string();
    let Some(src) = tree.read(file) else {
        errors.push(BuildError::Source {
            file: display,
            message: "file not found".into(),
        });
        return;
    };
    match syn::parse_file(&src) {
        Ok(parsed) => load_items(tree, parsed.items, child_dir, path, modules, errors),
        Err(e) => errors.push(BuildError::Source {
            file: display,
            message: e.to_string(),
        }),
    }
}

fn load_items(
    tree: &dyn SourceTree,
    items: Vec<syn::Item>,
    child_dir: PathBuf,
    path: Vec<String>,
    modules: &mut Vec<Module>,
    errors: &mut Vec<BuildError>,
) {
    let mut scope = ModuleScope::new(path.clone());
    let mut kept = Vec::new();
    for item in items {
        if let Some(name) = declared_name(&item) {
            scope.items.insert(name);
        }
        match item {
            syn::Item::Use(u) => scope.add_use_tree(&u.tree),
            syn::Item::Mod(m) if is_cfg_test(&m.attrs) || extract::is_excluded(&m.attrs) => {}
            syn::Item::Mod(m) => {
                let name = m.ident.to_string();
                let mut child_path = path.clone();
                child_path.push(name.clone());
                let dir = child_dir.join(&name);
                match m.content {
                    Some((_, inner)) => load_items(tree, inner, dir, child_path, modules, errors),
                    None => {
                        let flat = child_dir.join(format!("{name}.rs"));
                        let nested = dir.join("mod.rs");
                        if tree.read(&flat).is_some() {
                            load_file(tree, &flat, dir, child_path, modules, errors);
                        } else {
                            load_file(tree, &nested, dir, child_path, modules, errors);
                        }
                    }
                }
            }
            other => kept.push(other),
        }
    }
    modules.push(Module { scope, items: kept });
}

fn declared_name(item: &syn::Item) -> Option<String> {
    let ident = match item {
        syn::Item::Struct(s) => &s.ident,
        syn::Item::Enum(e) => &e.ident,
        syn::Item::Trait(t) => &t.ident,
        syn::Item::Type(t) => &t.ident,
        syn::Item::Mod(m) => &m.ident,
        syn::Item::Union(u) => &u.ident,
        syn::Item::Fn(f) => &f.sig.ident,
        syn::Item::Const(c) => &c.ident,
        syn::Item::Static(s) => &s.ident,
        _ => return None,
    };
    Some(ident.to_string())
}

fn is_cfg_test(attrs: &[syn::Attribute]) -> bool {
    attrs.iter().any(|a| {
        a.path().is_ident("cfg") && a.parse_args::<syn::Ident>().is_ok_and(|i| i == "test")
    })
}

/// A type written with absolute paths (a bundle's `x::Handler<x::Event>`) in the
/// canonical text the scanner produces; `None` if it does not parse.
pub(crate) fn canonical_type(text: &str) -> Option<String> {
    let ty: syn::Type = syn::parse_str(text).ok()?;
    Some(args::type_text(
        &ModuleScope::new(vec!["crate".into()]),
        &ty,
    ))
}

/// Merges a scan into the container: one definition per service type.
pub fn register(
    result: ScanResult,
    container: &mut ContainerDefinition,
) -> Result<(), Vec<BuildError>> {
    register::register(result, container)
}

#[cfg(test)]
mod tests;
