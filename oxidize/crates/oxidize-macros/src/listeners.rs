//! Expansion of `#[listener]`.

use proc_macro2::TokenStream as TokenStream2;
use quote::{format_ident, quote};
use syn::{
    parse::Parser, punctuated::Punctuated, Expr, ExprLit, FnArg, ItemFn, Lit, LitStr,
    MetaNameValue, Token,
};

pub fn expand(attr: TokenStream2, func: ItemFn) -> syn::Result<TokenStream2> {
    let parser = Punctuated::<MetaNameValue, Token![,]>::parse_terminated;
    let mut event: Option<LitStr> = None;
    let mut priority: i32 = 0;
    for nv in parser.parse2(attr)? {
        let key = nv
            .path
            .get_ident()
            .map(ToString::to_string)
            .unwrap_or_default();
        match (key.as_str(), &nv.value) {
            (
                "event",
                Expr::Lit(ExprLit {
                    lit: Lit::Str(s), ..
                }),
            ) => event = Some(s.clone()),
            ("priority", value) => priority = crate::parse_i32(value)?,
            _ => {
                return Err(syn::Error::new_spanned(
                    &nv,
                    "expected `event = \"...\"` or `priority = <int>`",
                ))
            }
        }
    }
    let event = event.ok_or_else(|| {
        syn::Error::new(
            proc_macro2::Span::call_site(),
            "missing `event = \"kernel.request\"`",
        )
    })?;
    let fn_name = func.sig.ident.clone();
    let name = LitStr::new(&fn_name.to_string(), fn_name.span());
    let wrapper = format_ident!("__oxidize_listener_{}", fn_name);
    let takes_ctx = func.sig.inputs.len() == 2;
    if func.sig.inputs.is_empty() || func.sig.inputs.len() > 2 {
        return Err(syn::Error::new_spanned(
            &func.sig,
            "a listener takes the event and optionally `&Ctx`",
        ));
    }
    let call = if takes_ctx {
        quote!(#fn_name(__ev, __ctx))
    } else {
        quote!(#fn_name(__ev))
    };
    let (variant, sig, body) = match event.value().as_str() {
        "kernel.request" => (
            quote!(Request),
            quote!((__ev: &::oxidize::Request, __ctx: &::oxidize::Ctx<'_>) -> ::core::option::Option<::oxidize::Response>),
            quote!(#call),
        ),
        "kernel.response" => (
            quote!(Response),
            quote!((__ev: &mut ::oxidize::ResponseEvent, __ctx: &::oxidize::Ctx<'_>)),
            quote!(#call),
        ),
        other if other.starts_with("kernel.") => {
            return Err(syn::Error::new_spanned(
                &event,
                format!("unsupported kernel event \"{other}\" (supported: kernel.request, kernel.response, or a PHP event class)"),
            ))
        }
        class => {
            let FnArg::Typed(first) = &func.sig.inputs[0] else {
                return Err(syn::Error::new_spanned(&func.sig, "the first argument must be the event"));
            };
            let ty = &first.ty;
            let decode_err = format!("Rust listener \"{fn_name}\" cannot decode {class}: {{}}");
            (
                quote!(Event),
                quote!((__payload: ::oxidize::__private::serde_json::Value, __ctx: &::oxidize::Ctx<'_>)
                    -> ::core::result::Result<::core::option::Option<::oxidize::__private::serde_json::Value>, ::std::string::String>),
                quote! {
                    let __ev: #ty = ::oxidize::__private::serde_json::from_value(__payload)
                        .map_err(|e| ::std::format!(#decode_err, e))?;
                    ::oxidize::listeners::IntoEventResult::into_event_result(#call)
                },
            )
        }
    };
    Ok(quote! {
        #func

        #[doc(hidden)]
        #[allow(non_snake_case)]
        fn #wrapper #sig {
            let _ = &__ctx;
            #body
        }

        ::oxidize::__private::inventory::submit! {
            ::oxidize::listeners::Listener {
                name: #name,
                event: #event,
                priority: #priority,
                handler: ::oxidize::listeners::ListenerFn::#variant(#wrapper),
            }
        }
    })
}
