//! Attribute macros for Weld.
//!
//! The container is compiled by `weld-build` from the crate *source* (like Symfony's
//! container is compiled from definitions), so these macros carry no wiring logic.
//! Their job is to make annotated code compile:
//!
//! * `#[service]` on an `impl` block removes the injection hints placed on constructor
//!   parameters (`#[param("...")]`, `#[env("...")]`, `#[target("...")]`), which Rust
//!   would otherwise reject as unknown attributes.
//! * `#[service]` on a struct and `#[as_alias]` on a trait impl are pass-through markers.
//!
//! Arguments are syntax-checked here so that typos surface as compiler errors at the
//! annotation, not only as build-script errors.

use proc_macro::TokenStream;
use quote::ToTokens;
use syn::parse::Parser;
use syn::punctuated::Punctuated;
use syn::{parse_macro_input, Expr, FnArg, ImplItem, Item, Lit, Meta, Token};

/// Parameter attributes stripped by `#[service]` from function arguments.
const PARAM_HINTS: &[&str] = &[
    "param",
    "env",
    "target",
    "autowire_iterator",
    "autowire_locator",
    "inner",
    "autowire_service_closure",
    "autowire_callable",
    "autowire",
];

/// Arguments accepted by `#[service(...)]`.
const SERVICE_ARGS: &[&str] = &["shared", "public", "synthetic", "is_abstract", "parent"];

/// Marks a struct or an inherent `impl` block as a service definition.
///
/// Accepted arguments: `shared = <bool>` (default `true`), `public = <bool>`,
/// `synthetic = <bool>`, `is_abstract = <bool>`, `parent = Type`.
#[proc_macro_attribute]
pub fn service(args: TokenStream, input: TokenStream) -> TokenStream {
    if let Err(err) = check_service_args(args.into()) {
        return err.to_compile_error().into();
    }
    let mut item = parse_macro_input!(input as Item);
    match &mut item {
        Item::Impl(imp) => {
            for member in &mut imp.items {
                if let ImplItem::Fn(f) = member {
                    strip_hints(&mut f.sig);
                }
            }
        }
        Item::Fn(f) => strip_hints(&mut f.sig),
        Item::Struct(_) => {}
        other => {
            return syn::Error::new_spanned(
                other.to_token_stream(),
                "#[service] can only be used on a struct, an impl block or a factory function",
            )
            .to_compile_error()
            .into();
        }
    }
    item.into_token_stream().into()
}

/// Marks `impl Trait for Service` as the default implementation used when autowiring
/// `Arc<dyn Trait>`. `#[as_alias("name")]` registers a named alias selectable with
/// `#[target("name")]` instead.
#[proc_macro_attribute]
pub fn as_alias(args: TokenStream, input: TokenStream) -> TokenStream {
    let args: proc_macro2::TokenStream = args.into();
    if !args.is_empty() {
        if let Err(err) = syn::parse2::<syn::LitStr>(args) {
            return err.to_compile_error().into();
        }
    }
    let item = parse_macro_input!(input as Item);
    match item {
        Item::Impl(ref imp) if imp.trait_.is_some() => item.into_token_stream().into(),
        other => syn::Error::new_spanned(
            other.to_token_stream(),
            "#[as_alias] can only be used on `impl Trait for Type`",
        )
        .to_compile_error()
        .into(),
    }
}

fn strip_hints(sig: &mut syn::Signature) {
    for input in &mut sig.inputs {
        if let FnArg::Typed(pt) = input {
            pt.attrs.retain(|a| !has_name(a, PARAM_HINTS));
        }
    }
}

/// Strips injection hints from a method's parameters (`#[factory]`, `#[required]`).
fn method_marker(
    args: TokenStream,
    input: TokenStream,
    name: &str,
    check: fn(&Args) -> Result<(), &'static str>,
) -> TokenStream {
    let parsed = match Args::parse_terminated.parse(args) {
        Ok(a) => a,
        Err(e) => return e.to_compile_error().into(),
    };
    if let Err(msg) = check(&parsed) {
        return syn::Error::new(proc_macro2::Span::call_site(), msg)
            .to_compile_error()
            .into();
    }
    let mut f = match syn::parse::<syn::ImplItemFn>(input) {
        Ok(f) => f,
        Err(_) => {
            let msg = format!("#[{name}] can only be used on a method in an impl block");
            return syn::Error::new(proc_macro2::Span::call_site(), msg)
                .to_compile_error()
                .into();
        }
    };
    strip_hints(&mut f.sig);
    f.into_token_stream().into()
}

/// A factory method: the method's return type becomes a service. Static when it has
/// no receiver, a service factory when it takes `&self`. Accepts `shared = <bool>`.
#[proc_macro_attribute]
pub fn factory(args: TokenStream, input: TokenStream) -> TokenStream {
    method_marker(args, input, "factory", named_shape)
}

/// Setter injection (Symfony `#[Required]`): called with autowired arguments right
/// after construction. Must take `&mut self`.
#[proc_macro_attribute]
pub fn required(args: TokenStream, input: TokenStream) -> TokenStream {
    method_marker(args, input, "required", empty_shape)
}

/// Calls a function (`fn(&mut T)`) or a service method (`Service::method`) with the
/// new instance: `#[configurator(configure_theme)]`.
#[proc_macro_attribute]
pub fn configurator(args: TokenStream, input: TokenStream) -> TokenStream {
    passthrough(args, input, single_path_shape)
}

/// Registers the service only in the given environment: `#[when(env = "dev")]`.
#[proc_macro_attribute]
pub fn when(args: TokenStream, input: TokenStream) -> TokenStream {
    passthrough(args, input, env_shape)
}

/// Skips the service in the given environment: `#[when_not(env = "prod")]`.
#[proc_macro_attribute]
pub fn when_not(args: TokenStream, input: TokenStream) -> TokenStream {
    passthrough(args, input, env_shape)
}

/// Excludes an item (or a whole module) from the container scan.
#[proc_macro_attribute]
pub fn exclude(args: TokenStream, input: TokenStream) -> TokenStream {
    passthrough(args, input, empty_shape)
}

fn empty_shape(args: &Args) -> Result<(), &'static str> {
    if args.is_empty() {
        Ok(())
    } else {
        Err("this attribute takes no arguments")
    }
}

fn single_path_shape(args: &Args) -> Result<(), &'static str> {
    match (args.len(), args.first()) {
        (1, Some(Expr::Path(_))) => Ok(()),
        _ => Err("expected a function or Service::method path"),
    }
}

fn env_shape(args: &Args) -> Result<(), &'static str> {
    match (args.len(), args.first()) {
        (1, Some(Expr::Assign(a))) if matches!(&*a.left, Expr::Path(p) if p.path.is_ident("env")) => {
            Ok(())
        }
        _ => Err("expected env = \"name\""),
    }
}

fn has_name(attr: &syn::Attribute, names: &[&str]) -> bool {
    attr.path()
        .segments
        .last()
        .is_some_and(|s| names.contains(&s.ident.to_string().as_str()))
}

/// Tags a service: `#[tag("name", priority = 10, attr = "value")]`.
#[proc_macro_attribute]
pub fn tag(args: TokenStream, input: TokenStream) -> TokenStream {
    passthrough(args, input, tag_shape)
}

/// Declares the service as a decorator:
/// `#[as_decorator(Transport, priority = 10, on_invalid = "ignore")]`.
#[proc_macro_attribute]
pub fn as_decorator(args: TokenStream, input: TokenStream) -> TokenStream {
    passthrough(args, input, decorator_shape)
}

/// Default index/priority for every tag of a service:
/// `#[as_tagged_item(index = "smtp", priority = 10)]`.
#[proc_macro_attribute]
pub fn as_tagged_item(args: TokenStream, input: TokenStream) -> TokenStream {
    passthrough(args, input, named_shape)
}

/// On a trait: every service implementing it gets the tag (named after the trait
/// unless a name is given). Symfony's `#[AutoconfigureTag]`.
#[proc_macro_attribute]
pub fn autoconfigure_tag(args: TokenStream, input: TokenStream) -> TokenStream {
    let item = parse_macro_input!(input as Item);
    if !matches!(item, Item::Trait(_)) {
        return syn::Error::new_spanned(
            item.to_token_stream(),
            "#[autoconfigure_tag] can only be used on a trait",
        )
        .to_compile_error()
        .into();
    }
    if let Err(e) = Punctuated::<Expr, Token![,]>::parse_terminated.parse(args) {
        return e.to_compile_error().into();
    }
    item.into_token_stream().into()
}

type Args = Punctuated<Expr, Token![,]>;

fn tag_shape(args: &Args) -> Result<(), &'static str> {
    match args.first() {
        Some(Expr::Lit(l)) if matches!(l.lit, Lit::Str(_)) => Ok(()),
        _ => Err("#[tag] expects a tag name string first: #[tag(\"name\", priority = 10)]"),
    }
}

fn decorator_shape(args: &Args) -> Result<(), &'static str> {
    match args.first() {
        Some(Expr::Path(_)) if args.iter().skip(1).all(|e| matches!(e, Expr::Assign(_))) => Ok(()),
        _ => Err("#[as_decorator] expects the decorated type or trait first: #[as_decorator(Transport, priority = 10)]"),
    }
}

fn named_shape(args: &Args) -> Result<(), &'static str> {
    if args.iter().all(|e| matches!(e, Expr::Assign(_))) {
        Ok(())
    } else {
        Err("expected `name = value` arguments")
    }
}

/// Checks the argument shape and returns the item unchanged.
fn passthrough(
    args: TokenStream,
    input: TokenStream,
    check: fn(&Args) -> Result<(), &'static str>,
) -> TokenStream {
    match Args::parse_terminated.parse(args) {
        Err(e) => e.to_compile_error().into(),
        Ok(a) => match check(&a) {
            Ok(()) => input,
            Err(msg) => syn::Error::new(proc_macro2::Span::call_site(), msg)
                .to_compile_error()
                .into(),
        },
    }
}

fn check_service_args(args: proc_macro2::TokenStream) -> syn::Result<()> {
    let metas = Punctuated::<Meta, Token![,]>::parse_terminated.parse2(args)?;
    for meta in metas {
        match &meta {
            Meta::NameValue(nv) if nv.path.is_ident("shared") => match &nv.value {
                Expr::Lit(l) if matches!(l.lit, Lit::Bool(_)) => {}
                v => return Err(syn::Error::new_spanned(v, "`shared` expects true or false")),
            },
            Meta::NameValue(nv)
                if nv
                    .path
                    .get_ident()
                    .is_some_and(|i| SERVICE_ARGS.contains(&i.to_string().as_str())) => {}
            other => {
                return Err(syn::Error::new_spanned(
                    other,
                    format!(
                        "unknown #[service] argument; supported: {}",
                        SERVICE_ARGS.join(", ")
                    ),
                ))
            }
        }
    }
    Ok(())
}
