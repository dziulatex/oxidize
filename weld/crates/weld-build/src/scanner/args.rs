//! Constructor arguments: injection hints and the types they are declared with.

use super::attrs::{self, find_attr, AttrArgs};
use super::resolve::ModuleScope;
use crate::definition::{ArgKind, Argument, ElemType, LocatorSource, TypeRef, Wrapper};
use quote::ToTokens;

/// Auto traits ignored when picking the principal trait of `dyn A + Send + Sync`.
const AUTO_TRAITS: &[&str] = &["Send", "Sync", "Unpin", "UnwindSafe", "RefUnwindSafe"];

/// Parameter attributes understood on constructor arguments (stripped by `#[service]`).
pub const PARAM_HINTS: &[&str] = &[
    "param",
    "env",
    "target",
    "autowire_service_closure",
    "autowire_callable",
    "autowire_iterator",
    "autowire_locator",
    "inner",
    "autowire",
];

pub fn argument(scope: &ModuleScope, pt: &syn::PatType) -> Argument {
    let name = match &*pt.pat {
        syn::Pat::Ident(i) => i.ident.to_string(),
        other => other.to_token_stream().to_string(),
    };
    let type_text = tidy(&pt.ty.to_token_stream().to_string());
    let kind = kind(scope, pt).unwrap_or_else(ArgKind::Invalid);
    Argument {
        name,
        type_text,
        kind,
    }
}

fn kind(scope: &ModuleScope, pt: &syn::PatType) -> Result<ArgKind, String> {
    let lit_hint = |n: &str| -> Result<Option<String>, String> {
        match find_attr(&pt.attrs, n) {
            None => Ok(None),
            Some(a) => a
                .parse_args::<syn::LitStr>()
                .map(|l| Some(l.value()))
                .map_err(|e| format!("invalid #[{n}]: {e}")),
        }
    };
    if let Some(p) = lit_hint("param")? {
        return Ok(ArgKind::Param(p));
    }
    if let Some(e) = lit_hint("env")? {
        return Ok(ArgKind::EnvExpr(resolve_enum_path(scope, &e)));
    }
    if let Some(attr) = find_attr(&pt.attrs, "autowire") {
        return autowire(scope, attr);
    }
    if let Some(attr) = find_attr(&pt.attrs, "inner") {
        if !matches!(attr.meta, syn::Meta::Path(_)) {
            return Err("#[inner] takes no arguments".into());
        }
        if arc_inner(scope, &pt.ty).is_some() {
            return Ok(ArgKind::Inner { optional: false });
        }
        if single_generic(&pt.ty, "Option")
            .and_then(|t| arc_inner(scope, t))
            .is_some()
        {
            return Ok(ArgKind::Inner { optional: true });
        }
        return Err("#[inner] expects an argument of type Arc<..> or Option<Arc<..>>".into());
    }
    if let Some(attr) = find_attr(&pt.attrs, "autowire_iterator") {
        let args =
            AttrArgs::parse(attr).map_err(|e| format!("invalid #[autowire_iterator]: {e}"))?;
        args.only("autowire_iterator", &[])?;
        let tag = match args.positional.as_slice() {
            [] => None,
            [t] => Some(attrs::string(t).ok_or("#[autowire_iterator] expects a tag name string")?),
            _ => return Err("#[autowire_iterator] takes at most one tag name".into()),
        };
        let (elem, lazy) = match generic_param(scope, &pt.ty, "ServiceIterator") {
            Some(elem) => (elem, true),
            None => (
                generic_arc(scope, &pt.ty, "Vec").ok_or(
                    "#[autowire_iterator] expects an argument of type Vec<Arc<dyn Trait>> or ServiceIterator<dyn Trait>",
                )?,
                false,
            ),
        };
        return Ok(ArgKind::TaggedIterator { tag, elem, lazy });
    }
    if let Some(attr) = find_attr(&pt.attrs, "autowire_locator") {
        let args =
            AttrArgs::parse(attr).map_err(|e| format!("invalid #[autowire_locator]: {e}"))?;
        args.only("autowire_locator", &["index_by"])?;
        let index_by = args
            .get("index_by")
            .map(|e| attrs::string(e).ok_or("`index_by` expects a string"))
            .transpose()?;
        let source = match args.positional.as_slice() {
            [] => LocatorSource::Tag {
                name: None,
                index_by,
            },
            [t] if attrs::string(t).is_some() => LocatorSource::Tag {
                name: attrs::string(t),
                index_by,
            },
            list => {
                if index_by.is_some() {
                    return Err("`index_by` only applies to a tag locator".into());
                }
                let types = list
                    .iter()
                    .map(|e| attrs::path(scope, e).map(TypeRef::Concrete))
                    .collect::<Option<Vec<_>>>()
                    .ok_or("#[autowire_locator] expects a tag name or a list of service types")?;
                LocatorSource::Services(types)
            }
        };
        let elem = generic_param(scope, &pt.ty, "ServiceLocator")
            .ok_or("#[autowire_locator] expects an argument of type ServiceLocator<dyn Trait>")?;
        return Ok(ArgKind::Locator { source, elem });
    }
    if let Some(attr) = find_attr(&pt.attrs, "autowire_service_closure") {
        return service_closure(scope, attr, &pt.ty);
    }
    if let Some(attr) = find_attr(&pt.attrs, "autowire_callable") {
        return callable(scope, attr, &pt.ty);
    }
    let target = lit_hint("target")?;
    if let Some(elem) = generic_param(scope, &pt.ty, "Lazy") {
        return Ok(ArgKind::Lazy {
            elem,
            target,
            id: None,
        });
    }
    if let Some(elem) = single_generic(&pt.ty, "Option").and_then(|t| arc_inner(scope, t)) {
        return Ok(ArgKind::OptionalAutowire {
            ty: elem.ty,
            target,
        });
    }
    Ok(match arc_inner(scope, &pt.ty) {
        Some(ty) => ArgKind::Autowire { ty: ty.ty, target },
        None => ArgKind::Unsupported,
    })
}

/// `Arc<dyn Fn(A, B) -> R + ..>` or `Box<..>` → (wrapper, parameter types, return type).
fn fn_object(ty: &syn::Type) -> Option<(Wrapper, Vec<&syn::Type>, Option<&syn::Type>)> {
    let (wrapper, inner) = match (single_generic(ty, "Arc"), single_generic(ty, "Box")) {
        (Some(t), _) => (Wrapper::Arc, t),
        (_, Some(t)) => (Wrapper::Box, t),
        _ => return None,
    };
    let syn::Type::TraitObject(obj) = inner else {
        return None;
    };
    obj.bounds.iter().find_map(|b| match b {
        syn::TypeParamBound::Trait(t) => {
            let last = t.path.segments.last()?;
            let syn::PathArguments::Parenthesized(args) = &last.arguments else {
                return None;
            };
            if last.ident != "Fn" {
                return None;
            }
            let ret = match &args.output {
                syn::ReturnType::Type(_, ty) => Some(&**ty),
                syn::ReturnType::Default => None,
            };
            Some((wrapper, args.inputs.iter().collect(), ret))
        }
        _ => None,
    })
}

/// `#[autowire_service_closure]` / `#[autowire_service_closure(Type)]` on
/// `Arc<dyn Fn() -> Arc<T> + Send + Sync>` (or `Box<..>`).
fn service_closure(
    scope: &ModuleScope,
    attr: &syn::Attribute,
    ty: &syn::Type,
) -> Result<ArgKind, String> {
    const SHAPE: &str = "#[autowire_service_closure] expects an argument of type Arc<dyn Fn() -> Arc<T> + Send + Sync>";
    let args =
        AttrArgs::parse(attr).map_err(|e| format!("invalid #[autowire_service_closure]: {e}"))?;
    args.only("autowire_service_closure", &[])?;
    let (wrapper, params, ret) = fn_object(ty).ok_or(SHAPE)?;
    let ret = ret.and_then(|r| arc_inner(scope, r)).ok_or(SHAPE)?;
    if !params.is_empty() {
        return Err(SHAPE.into());
    }
    let elem = match args.positional.as_slice() {
        [] => ret,
        [p] => {
            let path = attrs::path(scope, p)
                .ok_or("#[autowire_service_closure] expects a service type")?;
            ElemType {
                text: ret.text,
                ty: TypeRef::Concrete(path),
            }
        }
        _ => return Err("#[autowire_service_closure] takes at most one service type".into()),
    };
    Ok(ArgKind::ServiceClosure {
        wrapper,
        elem,
        id: None,
    })
}

/// `#[autowire_callable(service = Type, method = "name", lazy = bool)]` on
/// `Arc<dyn Fn(A..) -> R + Send + Sync>` (or `Box<..>`).
fn callable(scope: &ModuleScope, attr: &syn::Attribute, ty: &syn::Type) -> Result<ArgKind, String> {
    let args = AttrArgs::parse(attr).map_err(|e| format!("invalid #[autowire_callable]: {e}"))?;
    args.only("autowire_callable", &["service", "method", "lazy"])?;
    let service = args
        .get("service")
        .and_then(|e| attrs::path(scope, e))
        .ok_or("#[autowire_callable] needs service = Type")?;
    let method = args
        .get("method")
        .and_then(attrs::string)
        .ok_or("#[autowire_callable] needs method = \"name\"")?;
    let lazy = match args.get("lazy") {
        Some(e) => attrs::boolean(e).ok_or("`lazy` expects true or false")?,
        None => false,
    };
    let (wrapper, params, ret) = fn_object(ty).ok_or(
        "#[autowire_callable] expects an argument of type Arc<dyn Fn(..) -> R + Send + Sync>",
    )?;
    Ok(ArgKind::Callable {
        wrapper,
        service: TypeRef::Concrete(service),
        method,
        params: params.iter().map(|p| type_text(scope, p)).collect(),
        ret: ret.map_or_else(|| "()".to_owned(), |r| type_text(scope, r)),
        lazy,
        id: None,
    })
}

/// A type as Rust source with crate paths made canonical, generic arguments included
/// (`Handler<Order>` with `use crate::shop::Order` → `crate::Handler<crate::shop::Order>`),
/// so the text means the same in the generated container as in the module it was
/// written in.
pub fn type_text(scope: &ModuleScope, ty: &syn::Type) -> String {
    match ty {
        syn::Type::Reference(r) => {
            let lifetime = r
                .lifetime
                .as_ref()
                .map(|l| format!("{l} "))
                .unwrap_or_default();
            let mutability = if r.mutability.is_some() { "mut " } else { "" };
            format!("&{lifetime}{mutability}{}", type_text(scope, &r.elem))
        }
        syn::Type::Path(p) if p.qself.is_none() => path_text(scope, &p.path),
        syn::Type::Tuple(t) => {
            let items: Vec<String> = t.elems.iter().map(|e| type_text(scope, e)).collect();
            if items.len() == 1 {
                format!("({},)", items[0])
            } else {
                format!("({})", items.join(", "))
            }
        }
        syn::Type::TraitObject(obj) => trait_object(scope, obj).0,
        syn::Type::Slice(s) => format!("[{}]", type_text(scope, &s.elem)),
        syn::Type::Array(a) => format!(
            "[{}; {}]",
            type_text(scope, &a.elem),
            tidy(&a.len.to_token_stream().to_string())
        ),
        syn::Type::Paren(p) => format!("({})", type_text(scope, &p.elem)),
        other => tidy(&other.to_token_stream().to_string()),
    }
}

/// A path resolved to its canonical form, with the last segment's generic arguments
/// resolved too.
pub(super) fn path_text(scope: &ModuleScope, path: &syn::Path) -> String {
    format!(
        "{}{}",
        scope.resolve(path).join("::"),
        generics_text(scope, path)
    )
}

/// `dyn A<X> + Send + 'a` → (canonical text, principal trait id: its canonical path
/// and canonical generic arguments, `crate::A<crate::X>`).
fn trait_object(scope: &ModuleScope, obj: &syn::TypeTraitObject) -> (String, Option<String>) {
    let mut principal = None;
    let mut parts = Vec::new();
    for b in &obj.bounds {
        match b {
            syn::TypeParamBound::Trait(t) => {
                let path = scope.resolve(&t.path).join("::");
                let is_auto = t
                    .path
                    .segments
                    .last()
                    .is_some_and(|s| AUTO_TRAITS.contains(&s.ident.to_string().as_str()));
                let full = format!("{path}{}", generics_text(scope, &t.path));
                if !is_auto && principal.is_none() {
                    principal = Some(full.clone());
                }
                parts.push(full);
            }
            other => parts.push(other.to_token_stream().to_string()),
        }
    }
    (format!("dyn {}", parts.join(" + ")), principal)
}

/// `Outer<Arc<X>>` → `X`.
fn generic_arc(scope: &ModuleScope, ty: &syn::Type, outer: &str) -> Option<ElemType> {
    arc_inner(scope, single_generic(ty, outer)?)
}

/// `Outer<X>` → `X`.
fn generic_param(scope: &ModuleScope, ty: &syn::Type, outer: &str) -> Option<ElemType> {
    elem_type(scope, single_generic(ty, outer)?)
}

fn single_generic<'a>(ty: &'a syn::Type, outer: &str) -> Option<&'a syn::Type> {
    let syn::Type::Path(tp) = ty else { return None };
    let last = tp.path.segments.last()?;
    if last.ident != outer {
        return None;
    }
    let syn::PathArguments::AngleBracketed(args) = &last.arguments else {
        return None;
    };
    match args.args.first()? {
        syn::GenericArgument::Type(inner) => Some(match inner {
            syn::Type::Paren(p) => &p.elem,
            t => t,
        }),
        _ => None,
    }
}

/// `Arc<X>` → `X`.
pub fn arc_inner(scope: &ModuleScope, ty: &syn::Type) -> Option<ElemType> {
    elem_type(scope, single_generic(ty, "Arc")?)
}

/// A type as an [`ElemType`]: canonical text plus principal [`TypeRef`].
pub fn elem_type(scope: &ModuleScope, ty: &syn::Type) -> Option<ElemType> {
    match ty {
        syn::Type::Path(p) if p.qself.is_none() => Some(ElemType {
            text: path_text(scope, &p.path),
            ty: TypeRef::Concrete(scope.resolve(&p.path).join("::")),
        }),
        syn::Type::TraitObject(obj) => {
            let (text, principal) = trait_object(scope, obj);
            Some(ElemType {
                text,
                ty: TypeRef::Dyn(principal?),
            })
        }
        _ => None,
    }
}

/// Generic arguments of the last path segment, each type resolved like
/// [`type_text`]: `<A, B = C>` or, for `Fn` traits, `(A) -> R`.
fn generics_text(scope: &ModuleScope, path: &syn::Path) -> String {
    match path.segments.last().map(|s| &s.arguments) {
        Some(syn::PathArguments::AngleBracketed(args)) => {
            let items: Vec<String> = args
                .args
                .iter()
                .map(|a| match a {
                    syn::GenericArgument::Type(t) => type_text(scope, t),
                    syn::GenericArgument::AssocType(b) if b.generics.is_none() => {
                        format!("{} = {}", b.ident, type_text(scope, &b.ty))
                    }
                    other => tidy(&other.to_token_stream().to_string()),
                })
                .collect();
            format!("<{}>", items.join(", "))
        }
        Some(syn::PathArguments::Parenthesized(args)) => {
            let inputs: Vec<String> = args.inputs.iter().map(|t| type_text(scope, t)).collect();
            let output = match &args.output {
                syn::ReturnType::Type(_, t) => format!(" -> {}", type_text(scope, t)),
                syn::ReturnType::Default => String::new(),
            };
            format!("({}){output}", inputs.join(", "))
        }
        _ => String::new(),
    }
}

/// `Arc < dyn T >` → `Arc<dyn T>`.
fn tidy(s: &str) -> String {
    s.replace(" < ", "<")
        .replace("< ", "<")
        .replace(" <", "<")
        .replace(" >", ">")
        .replace(" ,", ",")
}

/// Resolves the type after `enum:` in an env expression through the module's imports.
fn resolve_enum_path(scope: &ModuleScope, expr: &str) -> String {
    let mut tokens: Vec<String> = crate::passes::env::split(expr)
        .into_iter()
        .map(str::to_owned)
        .collect();
    for i in 0..tokens.len().saturating_sub(1) {
        if tokens[i] == "enum" {
            let segs: Vec<String> = tokens[i + 1].split("::").map(str::to_owned).collect();
            tokens[i + 1] = scope.resolve_segments(&segs, true).join("::");
        }
    }
    tokens.join(":")
}

/// `#[autowire(expression = "..")]`, `#[autowire(service = "id" | Type)]`,
/// `#[autowire(param = "name")]` or `#[autowire(env = "PROCESSORS:NAME")]`
/// (Symfony's `#[Autowire]`); exactly one of them.
fn autowire(scope: &ModuleScope, attr: &syn::Attribute) -> Result<ArgKind, String> {
    let args = AttrArgs::parse(attr).map_err(|e| format!("invalid #[autowire]: {e}"))?;
    args.only("autowire", &["expression", "service", "param", "env"])?;
    let [(key, value)] = args.named.as_slice() else {
        return Err("#[autowire] takes exactly one of expression, service, param or env".into());
    };
    let text = || attrs::string(value).ok_or_else(|| format!("`{key}` expects a string"));
    Ok(match key.as_str() {
        "expression" => ArgKind::Expression {
            source: text()?,
            ast: None,
        },
        "param" => ArgKind::Param(text()?),
        "env" => ArgKind::EnvExpr(resolve_enum_path(scope, &text()?)),
        _ => match attrs::path(scope, value) {
            Some(path) => ArgKind::Autowire {
                ty: TypeRef::Concrete(path),
                target: None,
            },
            None => {
                let id = text()?.replace('\\', "\\\\").replace('\'', "\\'");
                ArgKind::Expression {
                    source: format!("service('{id}')"),
                    ast: None,
                }
            }
        },
    })
}

#[cfg(test)]
mod tests;
