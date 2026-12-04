//! Procedural macros for oxidize.

use proc_macro::TokenStream;
use proc_macro2::TokenStream as TokenStream2;
use quote::{format_ident, quote};
use syn::{
    parse::Parser, parse_macro_input, punctuated::Punctuated, Expr, ExprArray, ExprLit, FnArg,
    ItemFn, Lit, LitStr, MetaNameValue, Pat, Token, Type,
};

/// `#[route("/path/{id}", methods = ["GET"], name = "route_name")]`
///
/// Arguments of the handler are filled by type: `Request` (the request),
/// `&Ctx` (services), `Json<T>` (decoded body), `#[inject] x: T` for any
/// `T: FromCtx` (e.g. `GreeterService`, native or PHP); any other argument is
/// the route placeholder with the same name, parsed with `FromStr`.
/// `#[is_granted("ROLE_X")]` attributes must be placed *below* `#[route]`.
///
/// Mode B: `scope = "required"` never runs the handler without a request
/// scope (503 with `Retry-After` when none can be opened in time);
/// `scope = "fallback"` allows per-call PHP requests then; without it the
/// server's `OXIDIZE_SCOPE_POLICY` applies.
#[proc_macro_attribute]
pub fn route(attr: TokenStream, item: TokenStream) -> TokenStream {
    let func = parse_macro_input!(item as ItemFn);
    match expand_route(attr.into(), func) {
        Ok(ts) => ts.into(),
        Err(e) => e.to_compile_error().into(),
    }
}

/// Requires a Symfony security attribute (checked with `isGranted()` before the handler runs).
/// Consumed by `#[route]`; must be placed below it.
#[proc_macro_attribute]
pub fn is_granted(_attr: TokenStream, item: TokenStream) -> TokenStream {
    let item2: TokenStream2 = item.into();
    quote! {
        ::core::compile_error!("#[is_granted] must be placed below #[route], so that #[route] can read it");
        #item2
    }
    .into()
}

struct RouteArgs {
    path: LitStr,
    name: Option<LitStr>,
    methods: Vec<LitStr>,
    fast: bool,
    scope: Option<String>,
}

fn parse_route_args(attr: TokenStream2) -> syn::Result<RouteArgs> {
    let parser = Punctuated::<Expr, Token![,]>::parse_terminated;
    let exprs = parser.parse2(attr)?;
    let mut iter = exprs.into_iter();
    let path = match iter.next() {
        Some(Expr::Lit(ExprLit {
            lit: Lit::Str(s), ..
        })) => s,
        _ => {
            return Err(syn::Error::new(
                proc_macro2::Span::call_site(),
                "expected the route path as the first argument",
            ))
        }
    };
    let mut args = RouteArgs {
        path,
        name: None,
        methods: Vec::new(),
        fast: false,
        scope: None,
    };
    for e in iter {
        if let Expr::Path(p) = &e {
            if p.path.is_ident("fast") {
                args.fast = true;
                continue;
            }
        }
        let Expr::Assign(assign) = e else {
            return Err(syn::Error::new_spanned(e, "expected `key = value`"));
        };
        let key = match &*assign.left {
            Expr::Path(p) if p.path.get_ident().is_some() => {
                p.path.get_ident().unwrap().to_string()
            }
            other => return Err(syn::Error::new_spanned(other, "expected an identifier")),
        };
        match (key.as_str(), *assign.right) {
            (
                "name",
                Expr::Lit(ExprLit {
                    lit: Lit::Str(s), ..
                }),
            ) => args.name = Some(s),
            (
                "fast",
                Expr::Lit(ExprLit {
                    lit: Lit::Bool(b), ..
                }),
            ) => args.fast = b.value,
            (
                "scope",
                Expr::Lit(ExprLit {
                    lit: Lit::Str(s), ..
                }),
            ) => match s.value().as_str() {
                v @ ("required" | "fallback") => args.scope = Some(v.to_string()),
                _ => {
                    return Err(syn::Error::new_spanned(
                        s,
                        "scope must be \"required\" or \"fallback\"",
                    ))
                }
            },
            ("methods", Expr::Array(ExprArray { elems, .. })) => {
                for el in elems {
                    match el {
                        Expr::Lit(ExprLit {
                            lit: Lit::Str(s), ..
                        }) => args.methods.push(s),
                        other => {
                            return Err(syn::Error::new_spanned(
                                other,
                                "methods must be string literals",
                            ))
                        }
                    }
                }
            }
            (_, other) => {
                return Err(syn::Error::new_spanned(
                    other,
                    format!("unknown or invalid route option `{key}`"),
                ))
            }
        }
    }
    Ok(args)
}

fn last_segment(ty: &Type) -> Option<String> {
    match ty {
        Type::Path(p) => p.path.segments.last().map(|s| s.ident.to_string()),
        Type::Reference(r) => last_segment(&r.elem),
        _ => None,
    }
}

fn expand_route(attr: TokenStream2, mut func: ItemFn) -> syn::Result<TokenStream2> {
    let args = parse_route_args(attr)?;

    // Collect and strip #[is_granted("...")] attributes.
    let mut granted: Vec<LitStr> = Vec::new();
    let mut kept = Vec::new();
    for a in func.attrs.drain(..) {
        if a.path().is_ident("is_granted") {
            granted.push(a.parse_args::<LitStr>()?);
        } else if a.path().is_ident("route") {
            return Err(syn::Error::new_spanned(
                a,
                "a handler can have only one #[route]",
            ));
        } else {
            kept.push(a);
        }
    }
    func.attrs = kept;

    let fn_name = func.sig.ident.clone();
    let wrapper = format_ident!("__oxidize_route_{}", fn_name);
    let route_name = args
        .name
        .clone()
        .unwrap_or_else(|| LitStr::new(&fn_name.to_string(), fn_name.span()));
    let path = &args.path;
    let methods = &args.methods;
    let fast = args.fast;
    let scope = match args.scope.as_deref() {
        Some("required") => quote!(::oxidize::registry::ScopePolicy::Required),
        Some(_) => quote!(::oxidize::registry::ScopePolicy::Fallback),
        None => quote!(::oxidize::registry::ScopePolicy::Inherit),
    };

    // `#[inject] x: T` = resolve `T: FromCtx` (typed services); strip the marker.
    let mut injected = std::collections::HashSet::new();
    for (i, input) in func.sig.inputs.iter_mut().enumerate() {
        if let FnArg::Typed(pt) = input {
            let before = pt.attrs.len();
            pt.attrs.retain(|a| !a.path().is_ident("inject"));
            if pt.attrs.len() != before {
                injected.insert(i);
            }
        }
    }

    let mut prelude = Vec::new();
    let mut call_args = Vec::new();
    let mut takes_request = false;
    for (i, input) in func.sig.inputs.iter().enumerate() {
        let FnArg::Typed(pt) = input else {
            return Err(syn::Error::new_spanned(
                input,
                "route handlers must be free functions",
            ));
        };
        let ty = &*pt.ty;
        let var = format_ident!("__arg{}", i);
        if injected.contains(&i) {
            prelude.push(quote! {
                let #var: #ty = match ::oxidize::FromCtx::from_ctx(__ctx) {
                    Ok(v) => v,
                    Err(e) => return ::oxidize::IntoResponse::into_response(::oxidize::HttpError::from(e)),
                };
            });
            call_args.push(quote!(#var));
            continue;
        }
        match last_segment(ty).as_deref() {
            Some("Request") => {
                if takes_request {
                    return Err(syn::Error::new_spanned(
                        ty,
                        "only one Request argument is allowed",
                    ));
                }
                takes_request = true;
                call_args.push(quote!(__req));
                continue;
            }
            Some("Ctx") => call_args.push(quote!(__ctx)),
            Some("Json") => {
                prelude.push(quote! {
                    let #var: #ty = match __req.json() {
                        Ok(v) => ::oxidize::Json(v),
                        Err(e) => return ::oxidize::IntoResponse::into_response(e),
                    };
                });
                call_args.push(quote!(#var));
            }
            _ => {
                let Pat::Ident(pi) = &*pt.pat else {
                    return Err(syn::Error::new_spanned(
                        &pt.pat,
                        "route parameter arguments need a plain name",
                    ));
                };
                let pname = pi.ident.to_string();
                prelude.push(quote! {
                    let #var: #ty = match __req.param(#pname) {
                        Ok(v) => v,
                        Err(e) => return ::oxidize::IntoResponse::into_response(e),
                    };
                });
                call_args.push(quote!(#var));
            }
        }
    }

    Ok(quote! {
        #func

        #[doc(hidden)]
        #[allow(non_snake_case)]
        fn #wrapper(__req: ::oxidize::Request, __ctx: &::oxidize::Ctx<'_>) -> ::oxidize::Response {
            let _ = &__ctx;
            #(#prelude)*
            ::oxidize::IntoResponse::into_response(#fn_name(#(#call_args),*))
        }

        ::oxidize::__private::inventory::submit! {
            ::oxidize::registry::Route {
                name: #route_name,
                path: #path,
                methods: &[#(#methods),*],
                is_granted: &[#(#granted),*],
                fast: #fast,
                scope: #scope,
                handler: #wrapper,
            }
        }
    })
}

/// `#[message_handler(message = "App\\Message\\Foo", name = "optional_id")]`
///
/// The first argument is the message, decoded with serde from the PHP object
/// (normalized by Symfony's serializer); an optional `&Ctx` gives services.
/// Return `()` or `Result<T: Serialize, E: Into<HandlerError>>`.
#[proc_macro_attribute]
pub fn message_handler(attr: TokenStream, item: TokenStream) -> TokenStream {
    let func = parse_macro_input!(item as ItemFn);
    match expand_message_handler(attr.into(), func) {
        Ok(ts) => ts.into(),
        Err(e) => e.to_compile_error().into(),
    }
}

fn expand_message_handler(attr: TokenStream2, func: ItemFn) -> syn::Result<TokenStream2> {
    let parser = Punctuated::<MetaNameValue, Token![,]>::parse_terminated;
    let mut message: Option<LitStr> = None;
    let mut name: Option<LitStr> = None;
    for nv in parser.parse2(attr)? {
        let key = nv
            .path
            .get_ident()
            .map(ToString::to_string)
            .unwrap_or_default();
        let Expr::Lit(ExprLit {
            lit: Lit::Str(s), ..
        }) = nv.value
        else {
            return Err(syn::Error::new_spanned(
                nv.value,
                "expected a string literal",
            ));
        };
        match key.as_str() {
            "message" => message = Some(s),
            "name" => name = Some(s),
            _ => {
                return Err(syn::Error::new_spanned(
                    nv.path,
                    "unknown option (expected `message` or `name`)",
                ))
            }
        }
    }
    let message = message.ok_or_else(|| {
        syn::Error::new(
            proc_macro2::Span::call_site(),
            "missing `message = \"App\\\\Message\\\\Class\"`",
        )
    })?;
    let fn_name = func.sig.ident.clone();
    let name = name.unwrap_or_else(|| LitStr::new(&fn_name.to_string(), fn_name.span()));
    let wrapper = format_ident!("__oxidize_message_{}", fn_name);

    let mut inputs = func.sig.inputs.iter();
    let Some(FnArg::Typed(first)) = inputs.next() else {
        return Err(syn::Error::new_spanned(
            &func.sig,
            "the first argument must be the message",
        ));
    };
    let msg_ty = &*first.ty;
    let mut call_args = vec![quote!(__msg)];
    for input in inputs {
        match input {
            FnArg::Typed(pt) if last_segment(&pt.ty).as_deref() == Some("Ctx") => {
                call_args.push(quote!(__ctx))
            }
            other => {
                return Err(syn::Error::new_spanned(
                    other,
                    "only `&Ctx` may follow the message argument",
                ))
            }
        }
    }

    Ok(quote! {
        #func

        #[doc(hidden)]
        #[allow(non_snake_case)]
        fn #wrapper(
            __value: ::oxidize::__private::serde_json::Value,
            __ctx: &::oxidize::Ctx<'_>,
        ) -> ::core::result::Result<::oxidize::__private::serde_json::Value, ::oxidize::HandlerError> {
            let _ = &__ctx;
            let __msg: #msg_ty = ::oxidize::__private::serde_json::from_value(__value)
                .map_err(|e| ::oxidize::HandlerError::new(format!("Cannot decode message {}: {}", #message, e)))?;
            ::oxidize::IntoHandlerResult::into_handler_result(#fn_name(#(#call_args),*))
        }

        ::oxidize::__private::inventory::submit! {
            ::oxidize::messenger::MessageHandler { name: #name, message: #message, handler: #wrapper }
        }
    })
}

/// `#[listener(event = "kernel.request" | "kernel.response" | "App\\Event\\X", priority = 0)]`
///
/// - `kernel.request`: `fn(&Request[, &Ctx]) -> Option<Response>`; `Some` short-circuits the request.
/// - `kernel.response`: `fn(&mut ResponseEvent[, &Ctx])`; mutate `event.response`.
/// - a PHP event class: `fn(T[, &Ctx]) -> R` with `T: Deserialize` (the normalized
///   event) and `R: IntoEventResult` (`()`, `Option<changes>`, `Result<..>`); returned
///   changes (property path -> value) are written back to the PHP event object.
#[proc_macro_attribute]
pub fn listener(attr: TokenStream, item: TokenStream) -> TokenStream {
    let func = parse_macro_input!(item as ItemFn);
    match listeners::expand(attr.into(), func) {
        Ok(ts) => ts.into(),
        Err(e) => e.to_compile_error().into(),
    }
}

fn parse_i32(e: &Expr) -> syn::Result<i32> {
    match e {
        Expr::Lit(ExprLit {
            lit: Lit::Int(i), ..
        }) => i.base10_parse(),
        Expr::Unary(u) if matches!(u.op, syn::UnOp::Neg(_)) => parse_i32(&u.expr).map(|v| -v),
        other => Err(syn::Error::new_spanned(other, "expected an integer")),
    }
}

/// `#[php_service("App\\Service\\Greeter")]` on a trait generates
/// `<Trait>Proxy<'a>`, an implementation that calls the PHP service, and
/// `<Trait>Service<'a>` (`Box<dyn Trait>`): `let g: GreeterService = ctx.get()?`
/// returns a native implementation when one is provided (e.g. by Weld through
/// `Natives`), and the PHP proxy otherwise. Callers never change.
///
/// Methods take `&self`, return `Result<T, E>` with `E: From<ServiceError>`;
/// the PHP method name is the camelCase of the Rust name unless overridden
/// with `#[php(name = "...")]`. Get one with `ctx.get::<GreeterProxy>()?`.
#[proc_macro_attribute]
pub fn php_service(attr: TokenStream, item: TokenStream) -> TokenStream {
    let id = parse_macro_input!(attr as LitStr);
    let tr = parse_macro_input!(item as syn::ItemTrait);
    match expand_php_service(id, tr) {
        Ok(ts) => ts.into(),
        Err(e) => e.to_compile_error().into(),
    }
}

pub(crate) fn camel_case(snake: &str) -> String {
    let mut out = String::with_capacity(snake.len());
    let mut upper = false;
    for (i, c) in snake.chars().enumerate() {
        if c == '_' && i > 0 {
            upper = true;
        } else if upper {
            out.extend(c.to_uppercase());
            upper = false;
        } else {
            out.push(c);
        }
    }
    out
}

fn expand_php_service(id: LitStr, mut tr: syn::ItemTrait) -> syn::Result<TokenStream2> {
    let trait_name = tr.ident.clone();
    let proxy = format_ident!("{}Proxy", trait_name);
    let vis = tr.vis.clone();
    let mut methods = Vec::new();
    let mut forwards = Vec::new();
    for item in &mut tr.items {
        let syn::TraitItem::Fn(f) = item else {
            return Err(syn::Error::new_spanned(
                item,
                "#[php_service] traits may only contain methods",
            ));
        };
        let mut php_name = camel_case(&f.sig.ident.to_string());
        let mut kept = Vec::new();
        for a in f.attrs.drain(..) {
            if a.path().is_ident("php") {
                let nv: MetaNameValue = a.parse_args()?;
                match (&nv.value, nv.path.is_ident("name")) {
                    (
                        Expr::Lit(ExprLit {
                            lit: Lit::Str(s), ..
                        }),
                        true,
                    ) => php_name = s.value(),
                    _ => {
                        return Err(syn::Error::new_spanned(
                            nv,
                            "expected #[php(name = \"phpMethod\")]",
                        ))
                    }
                }
            } else {
                kept.push(a);
            }
        }
        f.attrs = kept;
        if f.default.is_some() {
            return Err(syn::Error::new_spanned(
                &f.default,
                "#[php_service] methods must not have a body",
            ));
        }
        let sig = f.sig.clone();
        let mut inputs = sig.inputs.iter();
        match inputs.next() {
            Some(FnArg::Receiver(r)) if r.reference.is_some() && r.mutability.is_none() => {}
            _ => {
                return Err(syn::Error::new_spanned(
                    &sig,
                    "#[php_service] methods must take `&self`",
                ))
            }
        }
        let mut args = Vec::new();
        for input in inputs {
            let FnArg::Typed(pt) = input else {
                unreachable!()
            };
            let Pat::Ident(pi) = &*pt.pat else {
                return Err(syn::Error::new_spanned(
                    &pt.pat,
                    "arguments need plain names",
                ));
            };
            args.push(pi.ident.clone());
        }
        let rust_name = &sig.ident;
        methods.push(quote! {
            // `?` converts ServiceError into the method's own error type.
            #[allow(clippy::needless_question_mark)]
            #sig {
                ::core::result::Result::Ok(self.0.call(#php_name, (#(#args,)*))?)
            }
        });
        forwards.push(quote! {
            #sig {
                (**self).#rust_name(#(#args),*)
            }
        });
    }
    let doc = format!(
        "PHP-backed implementation of [`{trait_name}`] (service `{}`).",
        id.value()
    );
    let service_alias = format_ident!("{}Service", trait_name);
    let service_doc = format!(
        "[`{trait_name}`] from the context: native implementation if provided, PHP otherwise."
    );
    Ok(quote! {
        #tr

        #[doc = #doc]
        #vis struct #proxy<'a>(::oxidize::ServiceRef<'a>);

        impl<'a> ::oxidize::FromCtx<'a> for #proxy<'a> {
            fn from_ctx(ctx: &'a ::oxidize::Ctx<'_>) -> ::core::result::Result<Self, ::oxidize::ServiceError> {
                ::core::result::Result::Ok(Self(ctx.service(#id)?))
            }
        }

        impl #trait_name for #proxy<'_> {
            #(#methods)*
        }

        impl<__T: #trait_name + ?::core::marker::Sized> #trait_name for ::std::sync::Arc<__T> {
            #(#forwards)*
        }

        #[doc = #service_doc]
        #vis type #service_alias<'a> = ::std::boxed::Box<dyn #trait_name + 'a>;

        impl<'a> ::oxidize::FromCtx<'a> for ::std::boxed::Box<dyn #trait_name + 'a> {
            fn from_ctx(ctx: &'a ::oxidize::Ctx<'_>) -> ::core::result::Result<Self, ::oxidize::ServiceError> {
                if let ::core::option::Option::Some(native) =
                    ctx.native::<dyn #trait_name>()
                {
                    return ::core::result::Result::Ok(::std::boxed::Box::new(native));
                }
                ::core::result::Result::Ok(::std::boxed::Box::new(#proxy::from_ctx(ctx)?))
            }
        }
    })
}

/// `#[rust_service(implements = "App\\Pricing\\PriceCalculatorInterface")]`
/// on an `impl` block of a `Default + Send + Sync` type.
///
/// Every `pub fn(&self, ...)` becomes a PHP method (camelCase name). Arguments
/// are decoded with serde; an optional `&Ctx` argument gives PHP services.
/// Return a `Serialize` value, or `Result<T: Serialize, E: Display>` (marked
/// with `#[fallible]`), where `Err` becomes a PHP exception.
#[proc_macro_attribute]
pub fn rust_service(attr: TokenStream, item: TokenStream) -> TokenStream {
    let imp = parse_macro_input!(item as syn::ItemImpl);
    match expand_rust_service(attr.into(), imp) {
        Ok(ts) => ts.into(),
        Err(e) => e.to_compile_error().into(),
    }
}

fn expand_rust_service(attr: TokenStream2, mut imp: syn::ItemImpl) -> syn::Result<TokenStream2> {
    let nv: MetaNameValue = syn::parse2(attr)?;
    let implements = match (&nv.value, nv.path.is_ident("implements")) {
        (
            Expr::Lit(ExprLit {
                lit: Lit::Str(s), ..
            }),
            true,
        ) => s.clone(),
        _ => {
            return Err(syn::Error::new_spanned(
                nv,
                "expected `implements = \"App\\\\Interface\"`",
            ))
        }
    };
    if imp.trait_.is_some() {
        return Err(syn::Error::new_spanned(
            &imp,
            "#[rust_service] goes on an inherent impl block",
        ));
    }
    let self_ty = imp.self_ty.clone();
    let type_name = quote!(#self_ty).to_string().replace(' ', "");
    let mut wrappers = Vec::new();
    let mut entries = Vec::new();
    for item in &mut imp.items {
        let syn::ImplItem::Fn(f) = item else { continue };
        if !matches!(f.vis, syn::Visibility::Public(_)) {
            continue;
        }
        let fallible = f.attrs.iter().any(|a| a.path().is_ident("fallible"));
        f.attrs.retain(|a| !a.path().is_ident("fallible"));
        let mut inputs = f.sig.inputs.iter();
        match inputs.next() {
            Some(FnArg::Receiver(r)) if r.reference.is_some() && r.mutability.is_none() => {}
            _ => continue, // associated functions and &mut self are not exposed
        }
        let rust_name = f.sig.ident.clone();
        let php_name = camel_case(&rust_name.to_string());
        let wrapper = format_ident!(
            "__oxidize_svc_{}_{}",
            type_name.replace("::", "_"),
            rust_name
        );
        let mut decode = Vec::new();
        let mut call_args = Vec::new();
        let mut index = 0usize;
        for input in inputs {
            let FnArg::Typed(pt) = input else {
                unreachable!()
            };
            if last_segment(&pt.ty).as_deref() == Some("Ctx") {
                call_args.push(quote!(__ctx));
                continue;
            }
            let Pat::Ident(pi) = &*pt.pat else {
                return Err(syn::Error::new_spanned(
                    &pt.pat,
                    "arguments need plain names",
                ));
            };
            let ty = &*pt.ty;
            let var = format_ident!("__a{}", index);
            let pname = pi.ident.to_string();
            decode.push(quote!(let #var: #ty = ::oxidize::services::arg(__args, #index, #pname)?;));
            call_args.push(quote!(#var));
            index += 1;
        }
        let result = if fallible {
            quote!(::oxidize::services::IntoServiceResult::emit(__svc.#rust_name(#(#call_args),*), __out))
        } else {
            quote!(::oxidize::services::emit(__out, __svc.#rust_name(#(#call_args),*)))
        };
        wrappers.push(quote! {
            #[doc(hidden)]
            #[allow(non_snake_case)]
            fn #wrapper(
                __args: &mut dyn ::oxidize::services::ArgSource,
                __ctx: &::oxidize::Ctx<'_>,
                __out: &mut dyn ::oxidize::services::ResultSink,
            ) -> ::core::result::Result<(), ::std::string::String> {
                let _ = &__ctx;
                #(#decode)*
                let __svc = __instance();
                #result
            }
        });
        entries.push(quote!(::oxidize::services::RustMethod { name: #php_name, func: #wrapper }));
    }
    let module = format_ident!(
        "__oxidize_service_{}",
        type_name.replace("::", "_").to_lowercase()
    );
    Ok(quote! {
        #imp

        #[doc(hidden)]
        #[allow(non_snake_case)]
        mod #module {
            use super::*;

            fn __instance() -> &'static #self_ty {
                static INSTANCE: ::std::sync::OnceLock<#self_ty> = ::std::sync::OnceLock::new();
                INSTANCE.get_or_init(<#self_ty as ::core::default::Default>::default)
            }

            #(#wrappers)*

            ::oxidize::__private::inventory::submit! {
                ::oxidize::services::RustService {
                    implements: #implements,
                    rust_type: #type_name,
                    methods: &[#(#entries),*],
                }
            }
        }
    })
}

/// `#[rust_fn]`, `#[rust_fn(name = "slug", twig = "filter" | "function")]` on a
/// free function: callable from PHP (`$rust->slug(...)` through the bundle's
/// `RustFunctions` service) and, with `twig`, from templates. Arguments are
/// decoded with serde; an optional `&Ctx` argument gives services and state.
/// Return a `Serialize` value, or a `Result` marked with `#[fallible]` on the fn.
#[proc_macro_attribute]
pub fn rust_fn(attr: TokenStream, item: TokenStream) -> TokenStream {
    let func = parse_macro_input!(item as ItemFn);
    match expand_rust_fn(attr.into(), func) {
        Ok(ts) => ts.into(),
        Err(e) => e.to_compile_error().into(),
    }
}

fn expand_rust_fn(attr: TokenStream2, mut func: ItemFn) -> syn::Result<TokenStream2> {
    let parser = Punctuated::<MetaNameValue, Token![,]>::parse_terminated;
    let fn_name = func.sig.ident.clone();
    let mut name = LitStr::new(&fn_name.to_string(), fn_name.span());
    let mut twig = quote!(::oxidize::functions::Twig::None);
    for nv in parser.parse2(attr)? {
        let key = nv
            .path
            .get_ident()
            .map(ToString::to_string)
            .unwrap_or_default();
        let Expr::Lit(ExprLit {
            lit: Lit::Str(s), ..
        }) = &nv.value
        else {
            return Err(syn::Error::new_spanned(
                &nv.value,
                "expected a string literal",
            ));
        };
        match (key.as_str(), s.value().as_str()) {
            ("name", _) => name = s.clone(),
            ("twig", "filter") => twig = quote!(::oxidize::functions::Twig::Filter),
            ("twig", "function") => twig = quote!(::oxidize::functions::Twig::Function),
            _ => {
                return Err(syn::Error::new_spanned(
                    &nv,
                    "expected `name = \"...\"` or `twig = \"filter\" | \"function\"`",
                ))
            }
        }
    }
    let fallible = func.attrs.iter().any(|a| a.path().is_ident("fallible"));
    func.attrs.retain(|a| !a.path().is_ident("fallible"));
    let wrapper = format_ident!("__oxidize_fn_{}", fn_name);
    let mut decode = Vec::new();
    let mut call_args = Vec::new();
    let mut index = 0usize;
    for input in &func.sig.inputs {
        let FnArg::Typed(pt) = input else {
            return Err(syn::Error::new_spanned(
                input,
                "#[rust_fn] goes on free functions",
            ));
        };
        if last_segment(&pt.ty).as_deref() == Some("Ctx") {
            call_args.push(quote!(__ctx));
            continue;
        }
        let Pat::Ident(pi) = &*pt.pat else {
            return Err(syn::Error::new_spanned(
                &pt.pat,
                "arguments need plain names",
            ));
        };
        let ty = &*pt.ty;
        let var = format_ident!("__a{}", index);
        let pname = pi.ident.to_string();
        decode.push(quote!(let #var: #ty = ::oxidize::services::arg(__args, #index, #pname)?;));
        call_args.push(quote!(#var));
        index += 1;
    }
    let result = if fallible {
        quote!(::oxidize::services::IntoServiceResult::emit(#fn_name(#(#call_args),*), __out))
    } else {
        quote!(::oxidize::services::emit(__out, #fn_name(#(#call_args),*)))
    };
    Ok(quote! {
        #func

        #[doc(hidden)]
        #[allow(non_snake_case)]
        fn #wrapper(
            __args: &mut dyn ::oxidize::services::ArgSource,
            __ctx: &::oxidize::Ctx<'_>,
            __out: &mut dyn ::oxidize::services::ResultSink,
        ) -> ::core::result::Result<(), ::std::string::String> {
            let _ = &__ctx;
            #(#decode)*
            #result
        }

        ::oxidize::__private::inventory::submit! {
            ::oxidize::functions::RustFn { name: #name, twig: #twig, func: #wrapper }
        }
    })
}

/// `#[command(name = "app:report", description = "..", args = [..], options = [..])]`
///
/// `fn(args: CommandArgs[, ctx: &Ctx]) -> R` with `R` an exit code (`i32`), `()` or a
/// `Result` of either. Argument specs: `name`, `name?`, `name?=default`, `name*`,
/// `name+`; option specs: `name`/`name|n` (flag), `name=`, `name=default`, `name=*`;
/// a `: description` suffix documents either.
#[proc_macro_attribute]
pub fn command(attr: TokenStream, item: TokenStream) -> TokenStream {
    let func = parse_macro_input!(item as ItemFn);
    match commands::expand(attr.into(), func) {
        Ok(ts) => ts.into(),
        Err(e) => e.to_compile_error().into(),
    }
}

mod commands;
mod listeners;
