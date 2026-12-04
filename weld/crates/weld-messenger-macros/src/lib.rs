//! `#[message]` and `#[as_message_handler]` for weld-messenger.
//!
//! Symfony → Rust:
//! - `#[AsMessage]`-less PHP class mapping → `#[message(php = "App\\Message\\X")]`;
//! - `#[AsMessageHandler(fromTransport: 'a', handles: X::class, bus: 'b', priority: 10,
//!   method: 'm')]` → `#[as_message_handler(from_transport = "a", handles = X, bus = "b",
//!   priority = 10, method = "m")]`, on a free function or on an `impl` block.

use proc_macro::TokenStream;
use proc_macro2::{Span, TokenStream as TokenStream2};
use quote::{format_ident, quote};
use syn::parse::Parser;
use syn::punctuated::Punctuated;
use syn::spanned::Spanned;
use syn::{Expr, FnArg, ImplItem, Item, Lit, Meta, Token, Type};

/// Maps a serde type to a PHP class and registers it for decoding.
///
/// ```ignore
/// #[message(php = "App\\Message\\OrderPlaced")]
/// #[derive(Clone, Serialize, Deserialize)]
/// pub struct OrderPlaced { pub order_id: String }
/// ```
#[proc_macro_attribute]
pub fn message(args: TokenStream, input: TokenStream) -> TokenStream {
    expand_message(args.into(), input.into())
        .unwrap_or_else(syn::Error::into_compile_error)
        .into()
}

/// Registers a handler. On a free function: registered at link time (`inventory`). On an
/// `impl` block: implements `HandlerProvider`, so a container (Weld) can supply the service.
#[proc_macro_attribute]
pub fn as_message_handler(args: TokenStream, input: TokenStream) -> TokenStream {
    expand_handler(args.into(), input.into())
        .unwrap_or_else(syn::Error::into_compile_error)
        .into()
}

fn parse_args(args: TokenStream2) -> syn::Result<Vec<(String, Expr, Span)>> {
    let metas = Punctuated::<Meta, Token![,]>::parse_terminated.parse2(args)?;
    metas
        .into_iter()
        .map(|m| match m {
            Meta::NameValue(nv) => {
                let key = nv
                    .path
                    .get_ident()
                    .map(|i| i.to_string())
                    .unwrap_or_default();
                Ok((key, nv.value, nv.path.span()))
            }
            other => Err(syn::Error::new(other.span(), "expected `key = value`")),
        })
        .collect()
}

fn lit_str(e: &Expr) -> syn::Result<String> {
    match e {
        Expr::Lit(l) => match &l.lit {
            Lit::Str(s) => Ok(s.value()),
            _ => Err(syn::Error::new(e.span(), "expected a string")),
        },
        _ => Err(syn::Error::new(e.span(), "expected a string")),
    }
}

fn expand_message(args: TokenStream2, input: TokenStream2) -> syn::Result<TokenStream2> {
    let item: Item = syn::parse2(input)?;
    let (ident, generics) = match &item {
        Item::Struct(s) => (&s.ident, &s.generics),
        Item::Enum(e) => (&e.ident, &e.generics),
        other => {
            return Err(syn::Error::new(
                other.span(),
                "#[message] goes on a struct or an enum",
            ))
        }
    };
    if !generics.params.is_empty() {
        return Err(syn::Error::new(
            generics.span(),
            "#[message] types cannot be generic",
        ));
    }
    let mut php = None;
    for (key, value, span) in parse_args(args)? {
        match key.as_str() {
            "php" => php = Some(lit_str(&value)?),
            _ => {
                return Err(syn::Error::new(
                    span,
                    "unknown option; expected `php = \"App\\\\Message\\\\X\"`",
                ))
            }
        }
    }
    let php = php.ok_or_else(|| {
        syn::Error::new(
            Span::call_site(),
            "missing `php = \"App\\\\Message\\\\X\"`: the PHP class of the message",
        )
    })?;
    let name = ident.to_string();
    Ok(quote! {
        #item
        impl ::weld_messenger::Message for #ident {
            const PHP_CLASS: &'static str = #php;
        }
        ::weld_messenger::__private::inventory::submit! {
            ::weld_messenger::__private::MessageType {
                php_class: #php,
                rust_type: ::core::concat!(::core::module_path!(), "::", #name),
                decode: ::weld_messenger::__private::decode_as::<#ident>,
            }
        }
    })
}

#[derive(Default, Clone)]
struct HandlerOptions {
    from_transport: Option<String>,
    bus: Option<String>,
    priority: Option<Expr>,
    handles: Option<Type>,
    method: Option<String>,
}

impl HandlerOptions {
    fn parse(args: TokenStream2, allow_method: bool) -> syn::Result<Self> {
        let mut o = HandlerOptions::default();
        for (key, value, span) in parse_args(args)? {
            match key.as_str() {
                "from_transport" => o.from_transport = Some(lit_str(&value)?),
                "bus" => o.bus = Some(lit_str(&value)?),
                "priority" => o.priority = Some(value),
                "handles" => o.handles = Some(syn::parse2(quote!(#value))?),
                "method" if allow_method => o.method = Some(lit_str(&value)?),
                _ => {
                    return Err(syn::Error::new(
                        span,
                        "unknown option; expected from_transport, handles, priority, bus or method",
                    ))
                }
            }
        }
        Ok(o)
    }

    fn merged(&self, over: &HandlerOptions) -> HandlerOptions {
        HandlerOptions {
            from_transport: over
                .from_transport
                .clone()
                .or_else(|| self.from_transport.clone()),
            bus: over.bus.clone().or_else(|| self.bus.clone()),
            priority: over.priority.clone().or_else(|| self.priority.clone()),
            handles: over.handles.clone().or_else(|| self.handles.clone()),
            method: None,
        }
    }

    fn apply(&self) -> TokenStream2 {
        let mut out = TokenStream2::new();
        if let Some(t) = &self.from_transport {
            out.extend(quote!(.from_transport(#t)));
        }
        if let Some(b) = &self.bus {
            out.extend(quote!(.bus(#b)));
        }
        if let Some(p) = &self.priority {
            out.extend(quote!(.priority(#p)));
        }
        out
    }
}

/// The message type and whether the handler also wants `&Envelope`.
fn signature(sig: &syn::Signature, opts: &HandlerOptions) -> syn::Result<(Type, bool)> {
    let typed: Vec<&syn::PatType> = sig
        .inputs
        .iter()
        .filter_map(|a| match a {
            FnArg::Typed(t) => Some(t),
            FnArg::Receiver(_) => None,
        })
        .collect();
    let first = typed.first().ok_or_else(|| {
        syn::Error::new(
            sig.span(),
            "a handler takes the message as its first argument",
        )
    })?;
    if let Type::Reference(r) = &*first.ty {
        return Err(syn::Error::new(
            r.span(),
            "take the message by value (it is cloned out of the envelope)",
        ));
    }
    let wants_envelope = match typed.get(1) {
        None => false,
        Some(t) => match &*t.ty {
            Type::Reference(r) if matches!(&*r.elem, Type::Path(p) if p.path.segments.last().is_some_and(|s| s.ident == "Envelope")) => {
                true
            }
            other => {
                return Err(syn::Error::new(
                    other.span(),
                    "the optional second argument is `&Envelope`",
                ))
            }
        },
    };
    if typed.len() > 2 {
        return Err(syn::Error::new(
            typed[2].span(),
            "a handler takes the message and optionally `&Envelope`",
        ));
    }
    let ty = opts.handles.clone().unwrap_or_else(|| (*first.ty).clone());
    Ok((ty, wants_envelope))
}

/// A closure `Fn(&Envelope) -> BoxFuture<..>` calling the handler; `prelude` runs per call
/// (methods clone their `Arc<Self>` there).
fn call_body(
    callee: TokenStream2,
    prelude: TokenStream2,
    sig: &syn::Signature,
    ty: &Type,
    wants_envelope: bool,
) -> TokenStream2 {
    let env_arg = if wants_envelope {
        quote!(, __env)
    } else {
        quote!()
    };
    let call = if sig.asyncness.is_some() {
        quote!(#callee(__msg #env_arg).await)
    } else {
        quote!(#callee(__msg #env_arg))
    };
    quote! {
        move |__env| {
            #prelude
            let __msg = ::weld_messenger::Envelope::message_as::<#ty>(__env).cloned();
            ::std::boxed::Box::pin(async move {
                let __msg = __msg.ok_or_else(|| ::weld_messenger::HandlerError::new("handler received another message type"))?;
                ::weld_messenger::IntoHandlerResult::into_handler_result(#call)
            })
        }
    }
}

fn expand_handler(args: TokenStream2, input: TokenStream2) -> syn::Result<TokenStream2> {
    match syn::parse2::<Item>(input)? {
        Item::Fn(f) => {
            let opts = HandlerOptions::parse(args, false)?;
            let (ty, wants_envelope) = signature(&f.sig, &opts)?;
            let ident = &f.sig.ident;
            let name = ident.to_string();
            let body = call_body(quote!(#ident), quote!(), &f.sig, &ty, wants_envelope);
            let apply = opts.apply();
            let build = format_ident!("__weld_messenger_handler_{}", ident);
            Ok(quote! {
                #f
                #[doc(hidden)]
                #[allow(non_snake_case)]
                fn #build() -> ::weld_messenger::HandlerDescriptor {
                    ::weld_messenger::HandlerDescriptor::erased(
                        ::core::concat!(::core::module_path!(), "::", #name),
                        <#ty as ::weld_messenger::Message>::PHP_CLASS,
                        ::weld_messenger::__private::erase(#body),
                    ) #apply
                }
                ::weld_messenger::__private::inventory::submit! {
                    ::weld_messenger::__private::HandlerRegistration { build: #build }
                }
            })
        }
        Item::Impl(mut imp) => {
            let outer = HandlerOptions::parse(args, true)?;
            if imp.trait_.is_some() {
                return Err(syn::Error::new(
                    imp.span(),
                    "#[as_message_handler] goes on an inherent impl block",
                ));
            }
            let self_ty = imp.self_ty.clone();
            let mut marked = Vec::new();
            for item in &mut imp.items {
                if let ImplItem::Fn(m) = item {
                    let pos = m
                        .attrs
                        .iter()
                        .position(|a| a.path().is_ident("as_message_handler"));
                    if let Some(pos) = pos {
                        let attr = m.attrs.remove(pos);
                        let args = match attr.meta {
                            Meta::Path(_) => TokenStream2::new(),
                            Meta::List(l) => l.tokens,
                            Meta::NameValue(nv) => {
                                return Err(syn::Error::new(
                                    nv.span(),
                                    "use #[as_message_handler(..)]",
                                ))
                            }
                        };
                        marked.push((
                            m.sig.clone(),
                            outer.merged(&HandlerOptions::parse(args, false)?),
                        ));
                    }
                }
            }
            if marked.is_empty() {
                let wanted: Vec<String> = match &outer.method {
                    Some(m) => vec![m.clone()],
                    None => vec!["__invoke".into(), "handle".into()],
                };
                let found = imp.items.iter().find_map(|i| match i {
                    ImplItem::Fn(m) if wanted.contains(&m.sig.ident.to_string()) => {
                        Some(m.sig.clone())
                    }
                    _ => None,
                });
                let sig = found.ok_or_else(|| {
                    syn::Error::new(imp.self_ty.span(), format!("no handler method: expected `{}` (or mark methods with #[as_message_handler])", wanted.join("` or `")))
                })?;
                marked.push((sig, outer.merged(&HandlerOptions::default())));
            }
            let mut descriptors = Vec::new();
            for (sig, opts) in &marked {
                if !matches!(sig.inputs.first(), Some(FnArg::Receiver(_))) {
                    return Err(syn::Error::new(sig.span(), "handler methods take `&self`"));
                }
                let (ty, wants_envelope) = signature(sig, opts)?;
                let m = &sig.ident;
                let mname = m.to_string();
                let body = call_body(
                    quote!(__this.#m),
                    quote!(let __this = ::std::sync::Arc::clone(&__this);),
                    sig,
                    &ty,
                    wants_envelope,
                );
                let apply = opts.apply();
                descriptors.push(quote! {{
                    let __this = ::std::sync::Arc::clone(&self);
                    ::weld_messenger::HandlerDescriptor::erased(
                        ::std::format!("{}::{}", ::std::any::type_name::<#self_ty>(), #mname),
                        <#ty as ::weld_messenger::Message>::PHP_CLASS,
                        ::weld_messenger::__private::erase(#body),
                    ) #apply
                }});
            }
            Ok(quote! {
                #imp
                impl ::weld_messenger::HandlerProvider for #self_ty {
                    fn message_handlers(self: ::std::sync::Arc<Self>) -> ::std::vec::Vec<::weld_messenger::HandlerDescriptor> {
                        ::std::vec![#(#descriptors),*]
                    }
                }
            })
        }
        other => Err(syn::Error::new(
            other.span(),
            "#[as_message_handler] goes on a function or an impl block",
        )),
    }
}
