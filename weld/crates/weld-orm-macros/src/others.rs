//! `#[derive(Embeddable)]`, `#[derive(BackedEnum)]`, `#[derive(Repository)]` and
//! `#[lifecycle_callbacks]`.

use crate::attrs::*;
use proc_macro2::TokenStream;
use quote::quote;
use syn::{Data, DeriveInput, Error, Fields, ImplItem, ItemImpl, Lit, Result, Type};

pub fn embeddable(input: DeriveInput) -> Result<TokenStream> {
    let name = &input.ident;
    let Data::Struct(s) = &input.data else {
        return Err(Error::new_spanned(
            &input,
            "#[derive(Embeddable)] needs a struct",
        ));
    };
    let Fields::Named(fields) = &s.fields else {
        return Err(Error::new_spanned(
            &input,
            "#[derive(Embeddable)] needs named fields",
        ));
    };
    let (mut metas, mut to, mut from, mut inits) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for f in &fields.named {
        let ident = f.ident.clone().expect("named");
        let ty = &f.ty;
        if !has(&f.attrs, "column") {
            inits.push(quote!(#ident: ::std::default::Default::default()));
            continue;
        }
        let attr = column_attr(&f.attrs)?;
        let field = ident.to_string().trim_start_matches("r#").to_owned();
        let column = attr.name.clone().unwrap_or_else(|| field.clone());
        let dt = match &attr.ty {
            Some(t) => doctrine_type(t)?,
            None => quote!(<#ty as ::weld_orm::DbValue>::DOCTRINE_TYPE),
        };
        let nullable = match attr.nullable {
            Some(b) => quote!(#b),
            None => quote!(<#ty as ::weld_orm::DbValue>::NULLABLE),
        };
        let opt = |v: Option<u32>| match v {
            Some(n) => quote!(Some(#n)),
            None => quote!(None),
        };
        let (length, precision, scale, unique) = (
            opt(attr.length),
            opt(attr.precision),
            opt(attr.scale),
            attr.unique,
        );
        metas.push(quote! {{
            let mut f = ::weld_orm::metadata::FieldMapping::new(#field, #column, #dt);
            f.nullable = #nullable; f.length = #length; f.precision = #precision; f.scale = #scale; f.unique = #unique;
            f.enum_type = <#ty as ::weld_orm::DbValue>::ENUM_TYPE.map(::std::string::String::from);
            out.push(f);
        }});
        to.push(quote!(out.push(::weld_orm::DbValue::to_value(&self.#ident));));
        from.push(quote!(let #ident: #ty = ::weld_orm::DbValue::from_value(values.next().unwrap_or(::weld_orm::Value::Null))?;));
        inits.push(quote!(#ident));
    }
    Ok(quote! {
        impl ::weld_orm::Embeddable for #name {
            fn fields() -> ::std::vec::Vec<::weld_orm::metadata::FieldMapping> {
                let mut out = ::std::vec::Vec::new();
                #(#metas)*
                out
            }
            fn to_values(&self, out: &mut ::std::vec::Vec<::weld_orm::Value>) { #(#to)* }
            fn from_values(values: &mut ::std::vec::IntoIter<::weld_orm::Value>) -> ::weld_orm::Result<Self> {
                #(#from)*
                Ok(#name { #(#inits,)* })
            }
        }
    })
}

pub fn backed_enum(input: DeriveInput) -> Result<TokenStream> {
    let name = &input.ident;
    let name_str = name.to_string();
    let Data::Enum(e) = &input.data else {
        return Err(Error::new_spanned(
            &input,
            "#[derive(BackedEnum)] needs an enum",
        ));
    };
    let mut int_backed = false;
    if let Some(a) = find(&input.attrs, "backed_enum") {
        each(a, |k, m| {
            if k != "type" {
                return Err(m.error("expected `type = \"string\" | \"int\"`"));
            }
            let v: syn::LitStr = m.value()?.parse()?;
            int_backed = match v.value().as_str() {
                "string" => false,
                "int" | "integer" => true,
                _ => return Err(Error::new(v.span(), "expected \"string\" or \"int\"")),
            };
            Ok(())
        })?;
    }
    let (mut to, mut from, mut cases) = (Vec::new(), Vec::new(), Vec::new());
    for v in &e.variants {
        let ident = &v.ident;
        let lit: Lit = match find(&v.attrs, "value") {
            Some(a) => match &a.meta {
                syn::Meta::NameValue(nv) => syn::parse2(quote!(#nv.value)).or_else(|_| {
                    let expr = &nv.value;
                    syn::parse2(quote!(#expr))
                })?,
                _ => a.parse_args()?,
            },
            None if !int_backed => Lit::Str(syn::LitStr::new(&ident.to_string(), ident.span())),
            None => {
                return Err(Error::new_spanned(
                    v,
                    "int-backed variants need #[value(n)]",
                ))
            }
        };
        let case = ident.to_string();
        match (&lit, int_backed) {
            (Lit::Str(s), false) => {
                to.push(quote!(#name::#ident => ::weld_orm::Value::String(#s.into()),));
                from.push(quote!(::weld_orm::Value::String(s) if s == #s => Ok(#name::#ident),));
                cases.push(quote!((#case, #s)));
            }
            (Lit::Int(i), true) => {
                let n: i64 = i.base10_parse()?;
                let s = n.to_string();
                to.push(quote!(#name::#ident => ::weld_orm::Value::Int(#n),));
                from.push(quote!(::weld_orm::Value::Int(#n) => Ok(#name::#ident),));
                cases.push(quote!((#case, #s)));
            }
            _ => {
                return Err(Error::new_spanned(
                    &lit,
                    "value literal does not match the backing type",
                ))
            }
        }
    }
    let dt = if int_backed {
        quote!(Integer)
    } else {
        quote!(String)
    };
    Ok(quote! {
        impl #name {
            /// `(case name, backing value)` pairs, like PHP's `cases()`.
            pub const CASES: &'static [(&'static str, &'static str)] = &[#(#cases),*];
        }
        impl ::weld_orm::DbValue for #name {
            const DOCTRINE_TYPE: ::weld_orm::DoctrineType = ::weld_orm::DoctrineType::#dt;
            const ENUM_TYPE: ::std::option::Option<&'static str> = Some(#name_str);
            fn to_value(&self) -> ::weld_orm::Value {
                match self { #(#to)* }
            }
            fn from_value(value: ::weld_orm::Value) -> ::weld_orm::Result<Self> {
                match value {
                    #(#from)*
                    other => Err(::weld_orm::Error::Conversion(format!("{:?} is not a valid {} case", other, #name_str))),
                }
            }
        }
        impl ::std::convert::From<#name> for ::weld_orm::Value {
            fn from(v: #name) -> Self { ::weld_orm::DbValue::to_value(&v) }
        }
    })
}

pub fn repository(input: DeriveInput) -> Result<TokenStream> {
    let name = &input.ident;
    let entity: Type = find(&input.attrs, "repository")
        .ok_or_else(|| {
            Error::new_spanned(
                name,
                "#[derive(Repository)] needs #[repository(entity = Type)]",
            )
        })?
        .parse_args_with(|p: syn::parse::ParseStream| {
            let key: syn::Ident = p.parse()?;
            if key != "entity" {
                return Err(Error::new(key.span(), "expected `entity = Type`"));
            }
            p.parse::<syn::Token![=]>()?;
            p.parse()
        })?;
    let Data::Struct(s) = &input.data else {
        return Err(Error::new_spanned(
            name,
            "#[derive(Repository)] needs a struct",
        ));
    };
    let Fields::Unnamed(f) = &s.fields else {
        return Err(Error::new_spanned(
            name,
            "expected a tuple struct: struct R(EntityRepository<Entity>);",
        ));
    };
    if f.unnamed.len() != 1 {
        return Err(Error::new_spanned(
            name,
            "expected exactly one field: EntityRepository<Entity>",
        ));
    }
    Ok(quote! {
        impl ::weld_orm::Repository<#entity> for #name {
            fn from_entity_manager(em: ::weld_orm::EntityManager) -> Self {
                #name(::weld_orm::EntityRepository::new(em))
            }
        }
        impl ::std::ops::Deref for #name {
            type Target = ::weld_orm::EntityRepository<#entity>;
            fn deref(&self) -> &Self::Target { &self.0 }
        }
    })
}

pub fn lifecycle_callbacks(mut item: ItemImpl) -> Result<TokenStream> {
    let self_ty = item.self_ty.clone();
    let (mut pre_persist, mut pre_update, mut post_load) = (Vec::new(), Vec::new(), Vec::new());
    for it in &mut item.items {
        let ImplItem::Fn(f) = it else { continue };
        let ident = f.sig.ident.clone();
        for (attr, list) in [
            ("pre_persist", &mut pre_persist),
            ("pre_update", &mut pre_update),
            ("post_load", &mut post_load),
        ] {
            if has(&f.attrs, attr) {
                list.push(quote!(self.#ident();));
            }
        }
        f.attrs.retain(|a| {
            !["pre_persist", "pre_update", "post_load"]
                .iter()
                .any(|n| a.path().is_ident(n))
        });
    }
    Ok(quote! {
        #item
        impl ::weld_orm::Lifecycle for #self_ty {
            fn pre_persist(&mut self) { #(#pre_persist)* }
            fn pre_update(&mut self) { #(#pre_update)* }
            fn post_load(&mut self) { #(#post_load)* }
        }
    })
}
