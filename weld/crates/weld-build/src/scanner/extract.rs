//! Turns Weld-annotated items of one module into declarations.

use super::args;
use super::attrs::{self, find_attr, service_options, AttrArgs, ServiceOptions};
use super::resolve::ModuleScope;
use super::ScanResult;
use crate::definition::{generics, Argument, Call, Tag, TraitImpl, TypeRef};
use crate::error::BuildError;

/// A struct carrying Weld attributes (`#[service]`, `#[tag]`, ...).
#[derive(Debug, Clone, PartialEq)]
pub struct StructDecl {
    pub path: String,
    pub unit: bool,
    pub opts: ServiceOptions,
}

/// `#[service] impl Foo { fn new(...) }`
#[derive(Debug, Clone, PartialEq)]
pub struct ImplDecl {
    pub path: String,
    pub opts: ServiceOptions,
    /// `None` when the impl block has no `new` function.
    pub args: Option<Vec<Argument>>,
    /// `#[required]` setters.
    pub calls: Vec<Call>,
}

/// A factory: `#[service] fn make() -> T` (static) or `#[factory] fn create(..) -> T`
/// inside an impl block (static, or a service factory when it takes `&self`).
#[derive(Debug, Clone, PartialEq)]
pub struct FactoryDecl {
    /// Canonical path of the function (`crate::m::make`, `crate::m::Factory::create`).
    pub function: String,
    /// The type it returns (the service class).
    pub class: String,
    /// For a service factory: the factory service type.
    pub receiver: Option<String>,
    pub opts: ServiceOptions,
    pub args: Vec<Argument>,
}

/// `#[autoconfigure_tag("name")]` on a trait (`name: None` = the trait id).
#[derive(Debug, Clone, PartialEq)]
pub struct AutoconfigureDecl {
    pub trait_path: String,
    pub tag: Option<Tag>,
}

/// Items with `#[exclude]` are ignored (Symfony's `#[Exclude]`).
pub fn is_excluded(attrs: &[syn::Attribute]) -> bool {
    find_attr(attrs, "exclude").is_some()
}

pub(super) fn analyse(
    scope: &ModuleScope,
    items: &[syn::Item],
    out: &mut ScanResult,
    errors: &mut Vec<BuildError>,
) {
    let local = |ident: &syn::Ident| {
        scope
            .resolve_segments(&[ident.to_string()], false)
            .join("::")
    };
    for item in items {
        match item {
            syn::Item::Struct(s) if !is_excluded(&s.attrs) => {
                let path = local(&s.ident);
                record_markers(&s.attrs, &path, out);
                match service_options(scope, &s.attrs) {
                    Ok(opts) if opts.is_empty() => {}
                    Ok(opts) => out.structs.push(StructDecl {
                        path,
                        unit: matches!(s.fields, syn::Fields::Unit),
                        opts,
                    }),
                    Err(m) => errors.push(config(&path, m)),
                }
            }
            syn::Item::Trait(t) => {
                if let Some(attr) = find_attr(&t.attrs, "autoconfigure_tag") {
                    let path = local(&t.ident);
                    match autoconfigure(attr) {
                        Ok(tag) => out.autoconfigure.push(AutoconfigureDecl {
                            trait_path: path,
                            tag,
                        }),
                        Err(m) => errors.push(config(&path, m)),
                    }
                }
            }
            syn::Item::Fn(f)
                if !is_excluded(&f.attrs) && find_attr(&f.attrs, "service").is_some() =>
            {
                let function = local(&f.sig.ident);
                match factory(scope, &f.attrs, &f.sig, function.clone(), None) {
                    Ok(decl) => out.factories.push(decl),
                    Err(m) => errors.push(config(&function, m)),
                }
            }
            syn::Item::Impl(imp) if !is_excluded(&imp.attrs) => {
                analyse_impl(scope, imp, out, errors)
            }
            _ => {}
        }
    }
}

pub(super) fn config(path: &str, m: String) -> BuildError {
    BuildError::Config(format!("{m} (on \"{path}\")"))
}

/// `#[autoconfigure_tag]`, `#[autoconfigure_tag("name", priority = n, attr = v)]`.
fn autoconfigure(attr: &syn::Attribute) -> Result<Option<Tag>, String> {
    let args = AttrArgs::parse(attr).map_err(|e| format!("invalid #[autoconfigure_tag]: {e}"))?;
    if args.positional.is_empty() {
        if !args.named.is_empty() {
            return Err("#[autoconfigure_tag] attributes need an explicit tag name first".into());
        }
        return Ok(None);
    }
    attrs::tag(attr).map(Some)
}

/// A factory function; `owner` is the impl's self type for methods.
fn factory(
    scope: &ModuleScope,
    attrs: &[syn::Attribute],
    sig: &syn::Signature,
    function: String,
    owner: Option<&str>,
) -> Result<FactoryDecl, String> {
    let opts = service_options(scope, attrs)?;
    let syn::ReturnType::Type(_, ret) = &sig.output else {
        return Err("a factory must return the service type".into());
    };
    let class = match (&**ret, owner) {
        (syn::Type::Path(p), Some(owner)) if p.path.is_ident("Self") => owner.to_owned(),
        (ty, _) => match args::elem_type(scope, ty) {
            Some(e) if matches!(e.ty, TypeRef::Concrete(ref p) if *p == e.text) => e.text,
            _ => {
                return Err(
                    "a factory must return a named type without generic arguments \
                            (not a trait object, a reference or a generic type)"
                        .into(),
                )
            }
        },
    };
    let receiver = match sig.inputs.first() {
        Some(syn::FnArg::Receiver(r)) if r.reference.is_some() && r.mutability.is_none() => {
            Some(owner.ok_or("only methods can take &self")?.to_owned())
        }
        Some(syn::FnArg::Receiver(_)) => {
            return Err("a service factory method must take &self".into())
        }
        _ => None,
    };
    Ok(FactoryDecl {
        function,
        class,
        receiver,
        opts,
        args: typed_args(scope, sig),
    })
}

fn typed_args(scope: &ModuleScope, sig: &syn::Signature) -> Vec<Argument> {
    sig.inputs
        .iter()
        .filter_map(|input| match input {
            syn::FnArg::Typed(pt) => Some(args::argument(scope, pt)),
            syn::FnArg::Receiver(_) => None,
        })
        .collect()
}

fn analyse_impl(
    scope: &ModuleScope,
    imp: &syn::ItemImpl,
    out: &mut ScanResult,
    errors: &mut Vec<BuildError>,
) {
    let syn::Type::Path(self_ty) = &*imp.self_ty else {
        return;
    };
    let path = scope.resolve(&self_ty.path).join("::");
    if let Some((_, trait_path, _)) = &imp.trait_ {
        let alias = match find_attr(&imp.attrs, "as_alias") {
            None => None,
            Some(attr) => match &attr.meta {
                syn::Meta::Path(_) => Some(None),
                _ => match attr.parse_args::<syn::LitStr>() {
                    Ok(name) => Some(Some(name.value())),
                    Err(e) => {
                        return errors.push(config(&path, format!("invalid #[as_alias]: {e}")))
                    }
                },
            },
        };
        // Generic arguments are resolved through this module's imports; impl type
        // parameters used as arguments (`impl<E> Listener<E> for X`) match any argument.
        let params: Vec<String> = imp
            .generics
            .type_params()
            .map(|p| p.ident.to_string())
            .collect();
        let trait_path = generics::wildcard_params(&args::path_text(scope, trait_path), &params);
        if alias.is_some() && generics::is_pattern(&trait_path) {
            let m = format!(
                "#[as_alias] cannot be put on an impl that is generic over the trait's \
                 type arguments (\"{trait_path}\"); alias a concrete instantiation instead"
            );
            return errors.push(config(&path, m));
        }
        out.trait_impls.push(TraitImpl {
            trait_path,
            type_path: path,
            alias,
        });
        return;
    }
    record_markers(&imp.attrs, &path, out);
    let methods = || {
        imp.items.iter().filter_map(|i| match i {
            syn::ImplItem::Fn(f) if !is_excluded(&f.attrs) => Some(f),
            _ => None,
        })
    };
    for f in methods().filter(|f| find_attr(&f.attrs, "factory").is_some()) {
        let function = format!("{path}::{}", f.sig.ident);
        match factory(scope, &f.attrs, &f.sig, function.clone(), Some(&path)) {
            Ok(decl) => out.factories.push(decl),
            Err(m) => errors.push(config(&function, m)),
        }
    }
    let opts = match service_options(scope, &imp.attrs) {
        Ok(o) if o.is_service => o,
        Ok(o) if o.is_empty() => return,
        Ok(_) => {
            let m = "an impl block with Weld attributes needs #[service] as well".into();
            return errors.push(config(&path, m));
        }
        Err(m) => return errors.push(config(&path, m)),
    };
    let args = methods()
        .find(|f| f.sig.ident == "new")
        .map(|f| typed_args(scope, &f.sig));
    let mut calls = Vec::new();
    for f in methods().filter(|f| find_attr(&f.attrs, "required").is_some()) {
        match f.sig.inputs.first() {
            Some(syn::FnArg::Receiver(r)) if r.reference.is_some() && r.mutability.is_some() => {
                calls.push(Call {
                    method: f.sig.ident.to_string(),
                    args: typed_args(scope, &f.sig),
                });
            }
            _ => errors.push(config(
                &format!("{path}::{}", f.sig.ident),
                "a #[required] setter must take &mut self".into(),
            )),
        }
    }
    out.impls.push(ImplDecl {
        path,
        opts,
        args,
        calls,
    });
}

/// Records the attribute names on a struct or inherent impl block, for attribute
/// autoconfiguration (`ContainerBuilder::autoconfigure_attribute`).
fn record_markers(attrs: &[syn::Attribute], path: &str, out: &mut ScanResult) {
    for a in attrs {
        if let Some(seg) = a.path().segments.last() {
            out.markers.push((path.to_owned(), seg.ident.to_string()));
        }
    }
}
