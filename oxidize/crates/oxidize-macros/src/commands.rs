//! Expansion of `#[command]`.

use proc_macro2::TokenStream as TokenStream2;
use quote::{format_ident, quote};
use syn::{
    parse::Parser, punctuated::Punctuated, Expr, ExprArray, ExprLit, ItemFn, Lit, LitStr, Token,
};

struct Spec {
    name: String,
    description: String,
}

fn split_description(text: &str) -> Spec {
    match text.split_once(':') {
        Some((n, d)) => Spec {
            name: n.trim().to_string(),
            description: d.trim().to_string(),
        },
        None => Spec {
            name: text.trim().to_string(),
            description: String::new(),
        },
    }
}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

fn opt_str(v: Option<&str>) -> TokenStream2 {
    match v {
        Some(s) => quote!(::core::option::Option::Some(#s)),
        None => quote!(::core::option::Option::None),
    }
}

/// `month`, `year?`, `year?=2026`, `tags*`, `files+`.
pub fn argument(lit: &LitStr) -> syn::Result<TokenStream2> {
    let Spec { name, description } = split_description(&lit.value());
    let (name, mode, default) = if let Some(n) = name.strip_suffix('+') {
        (n.to_string(), quote!(RequiredArray), None)
    } else if let Some(n) = name.strip_suffix('*') {
        (n.to_string(), quote!(Array), None)
    } else if let Some((n, d)) = name.split_once("?=") {
        (n.to_string(), quote!(Optional), Some(d.to_string()))
    } else if let Some(n) = name.strip_suffix('?') {
        (n.to_string(), quote!(Optional), None)
    } else {
        (name, quote!(Required), None)
    };
    if !valid_name(&name) {
        return Err(syn::Error::new_spanned(
            lit,
            format!("invalid argument name \"{name}\""),
        ));
    }
    let default = opt_str(default.as_deref());
    Ok(quote!(::oxidize::commands::ArgSpec {
        name: #name, mode: ::oxidize::commands::ArgMode::#mode, description: #description, default: #default,
    }))
}

/// `verbose`, `verbose|v`, `format=`, `format=json`, `tag=*`.
pub fn option(lit: &LitStr) -> syn::Result<TokenStream2> {
    let Spec { name, description } = split_description(&lit.value());
    let (head, value) = match name.split_once('=') {
        Some((h, v)) => (h.to_string(), Some(v.to_string())),
        None => (name, None),
    };
    let (name, shortcut) = match head.split_once('|') {
        Some((n, s)) => (n.to_string(), Some(s.to_string())),
        None => (head, None),
    };
    if !valid_name(&name) || shortcut.as_deref().is_some_and(|s| !valid_name(s)) {
        return Err(syn::Error::new_spanned(
            lit,
            format!("invalid option \"{name}\""),
        ));
    }
    let (mode, default) = match value.as_deref() {
        None => (quote!(Flag), None),
        Some("*") => (quote!(Array), None),
        Some("") => (quote!(Value), None),
        Some(d) => (quote!(Value), Some(d.to_string())),
    };
    let shortcut = opt_str(shortcut.as_deref());
    let default = opt_str(default.as_deref());
    Ok(quote!(::oxidize::commands::OptionSpec {
        name: #name, shortcut: #shortcut, mode: ::oxidize::commands::OptionMode::#mode,
        description: #description, default: #default,
    }))
}

fn strings(e: Expr) -> syn::Result<Vec<LitStr>> {
    let Expr::Array(ExprArray { elems, .. }) = e else {
        return Err(syn::Error::new_spanned(
            e,
            "expected a list of string literals",
        ));
    };
    elems
        .into_iter()
        .map(|el| match el {
            Expr::Lit(ExprLit {
                lit: Lit::Str(s), ..
            }) => Ok(s),
            other => Err(syn::Error::new_spanned(other, "expected a string literal")),
        })
        .collect()
}

pub fn expand(attr: TokenStream2, func: ItemFn) -> syn::Result<TokenStream2> {
    let mut name = None;
    let mut description = String::new();
    let mut args = Vec::new();
    let mut options = Vec::new();
    for e in Punctuated::<Expr, Token![,]>::parse_terminated.parse2(attr)? {
        let Expr::Assign(a) = e else {
            return Err(syn::Error::new_spanned(e, "expected `key = value`"));
        };
        let key = match &*a.left {
            Expr::Path(p) => p
                .path
                .get_ident()
                .map(ToString::to_string)
                .unwrap_or_default(),
            other => return Err(syn::Error::new_spanned(other, "expected an identifier")),
        };
        match (key.as_str(), *a.right) {
            (
                "name",
                Expr::Lit(ExprLit {
                    lit: Lit::Str(s), ..
                }),
            ) => name = Some(s.value()),
            (
                "description",
                Expr::Lit(ExprLit {
                    lit: Lit::Str(s), ..
                }),
            ) => description = s.value(),
            ("args", v) => {
                args = strings(v)?
                    .iter()
                    .map(argument)
                    .collect::<syn::Result<_>>()?
            }
            ("options", v) => {
                options = strings(v)?.iter().map(option).collect::<syn::Result<_>>()?
            }
            (_, other) => {
                return Err(syn::Error::new_spanned(
                    other,
                    format!("unknown or invalid command option `{key}`"),
                ))
            }
        }
    }
    let name = name.ok_or_else(|| {
        syn::Error::new(
            proc_macro2::Span::call_site(),
            "missing `name = \"app:...\"`",
        )
    })?;
    let fn_name = func.sig.ident.clone();
    let wrapper = format_ident!("__oxidize_command_{}", fn_name);
    let call = match func.sig.inputs.len() {
        1 => quote!(#fn_name(__args)),
        2 => quote!(#fn_name(__args, __ctx)),
        _ => {
            return Err(syn::Error::new_spanned(
                &func.sig,
                "a command takes `CommandArgs` and optionally `&Ctx`",
            ))
        }
    };
    Ok(quote! {
        #func

        #[doc(hidden)]
        #[allow(non_snake_case)]
        fn #wrapper(__args: ::oxidize::commands::CommandArgs, __ctx: &::oxidize::Ctx<'_>)
            -> ::core::result::Result<i32, ::oxidize::commands::CommandError> {
            let _ = &__ctx;
            ::oxidize::commands::IntoExitCode::into_exit_code(#call)
        }

        ::oxidize::__private::inventory::submit! {
            ::oxidize::commands::Command {
                name: #name,
                description: #description,
                arguments: &[#(#args),*],
                options: &[#(#options),*],
                handler: #wrapper,
            }
        }
    })
}
