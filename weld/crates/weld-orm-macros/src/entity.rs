//! `#[derive(Entity)]`.

use crate::attrs::*;
use proc_macro2::TokenStream;
use quote::{format_ident, quote};
use syn::{Data, DeriveInput, Error, Fields, Ident, Result, Type};

enum Member {
    Column {
        ident: Ident,
        ty: Type,
        attr: ColumnAttr,
        id: bool,
    },
    Embedded {
        ident: Ident,
        ty: Type,
        prefix: Option<String>,
    },
    ToOne {
        ident: Ident,
        target: Type,
        attr: AssocAttr,
        kind: Kind,
    },
    InverseOne {
        ident: Ident,
        target: Type,
        attr: AssocAttr,
    },
    Many {
        ident: Ident,
        target: Type,
        attr: AssocAttr,
        kind: Kind,
    },
    Transient {
        ident: Ident,
    },
}

fn name_of(ident: &Ident) -> String {
    ident.to_string().trim_start_matches("r#").to_owned()
}

fn opt_str(v: &Option<String>) -> TokenStream {
    match v {
        Some(s) => quote!(::std::option::Option::Some(::std::string::String::from(#s))),
        None => quote!(::std::option::Option::None),
    }
}

fn opt_u32(v: Option<u32>) -> TokenStream {
    match v {
        Some(n) => quote!(::std::option::Option::Some(#n)),
        None => quote!(::std::option::Option::None),
    }
}

fn strip_option(ty: &Type) -> &Type {
    generic_of(ty, "Option").unwrap_or(ty)
}

fn members(input: &DeriveInput) -> Result<Vec<Member>> {
    let Data::Struct(s) = &input.data else {
        return Err(Error::new_spanned(
            input,
            "#[derive(Entity)] needs a struct",
        ));
    };
    let Fields::Named(fields) = &s.fields else {
        return Err(Error::new_spanned(
            input,
            "#[derive(Entity)] needs named fields",
        ));
    };
    let mut out = Vec::new();
    for f in &fields.named {
        let ident = f.ident.clone().expect("named");
        let ty = f.ty.clone();
        if let Some((kind, attr, _)) = assoc_attr(&f.attrs)? {
            let (wrapper, inverse_one) = match kind {
                Kind::ManyToOne => ("Ref", false),
                Kind::OneToOne if attr.mapped_by.is_some() => ("InverseRef", true),
                Kind::OneToOne => ("Ref", false),
                Kind::OneToMany | Kind::ManyToMany => ("Collection", false),
            };
            let target = generic_of(&ty, wrapper).cloned().ok_or_else(|| {
                Error::new_spanned(
                    &ty,
                    format!(
                        "#[{}] expects a field of type {wrapper}<Target>",
                        kind.attr()
                    ),
                )
            })?;
            if kind == Kind::OneToMany && attr.mapped_by.is_none() {
                return Err(Error::new_spanned(
                    &ident,
                    "#[one_to_many] needs mapped_by = \"..\"",
                ));
            }
            out.push(match (kind, inverse_one) {
                (_, true) => Member::InverseOne {
                    ident,
                    target,
                    attr,
                },
                (Kind::ManyToOne | Kind::OneToOne, _) => Member::ToOne {
                    ident,
                    target,
                    attr,
                    kind,
                },
                _ => Member::Many {
                    ident,
                    target,
                    attr,
                    kind,
                },
            });
        } else if let Some(prefix) = embedded_attr(&f.attrs)? {
            let prefix = match prefix {
                None => Some(format!("{}_", name_of(&ident))),
                Some(p) => p,
            };
            out.push(Member::Embedded { ident, ty, prefix });
        } else if has(&f.attrs, "column") || has(&f.attrs, "id") {
            let attr = column_attr(&f.attrs)?;
            out.push(Member::Column {
                ident,
                ty,
                attr,
                id: has(&f.attrs, "id"),
            });
        } else {
            out.push(Member::Transient { ident });
        }
    }
    Ok(out)
}

fn column_type(ty: &Type, attr: &ColumnAttr) -> Result<TokenStream> {
    Ok(match &attr.ty {
        Some(t) => doctrine_type(t)?,
        None => quote!(<#ty as ::weld_orm::DbValue>::DOCTRINE_TYPE),
    })
}

pub fn derive(input: DeriveInput) -> Result<TokenStream> {
    let name = &input.ident;
    let name_str = name.to_string();
    let vis = &input.vis;
    let ea = entity_attr(&input.attrs)?;
    let table = ea.table.clone().unwrap_or_else(|| snake(&name_str));
    let members = members(&input)?;
    let ids: Vec<_> = members
        .iter()
        .filter(|m| matches!(m, Member::Column { id: true, .. }))
        .collect();
    let [Member::Column {
        ident: id_ident,
        ty: id_ty,
        attr: id_attr,
        ..
    }] = ids.as_slice()
    else {
        return Err(Error::new_spanned(
            name,
            "an entity needs exactly one #[id] field (composite identifiers are not supported)",
        ));
    };
    let id_name = name_of(id_ident);
    let id_type = column_type(strip_option(id_ty), id_attr)?;
    let gen = generated_attr(&match &input.data {
        Data::Struct(s) => s
            .fields
            .iter()
            .find(|f| f.ident.as_ref() == Some(id_ident))
            .map(|f| f.attrs.clone())
            .unwrap_or_default(),
        _ => Vec::new(),
    })?;
    let (generator, sequence) = match &gen {
        None => (quote!(None), quote!(None)),
        Some(g) => {
            let gen_ident = format_ident!(
                "{}",
                match g.strategy.as_str() {
                    "identity" => "Identity",
                    "sequence" => "Sequence",
                    "uuid" => "Uuid",
                    _ => "None",
                }
            );
            let seq = if g.strategy == "sequence" {
                let n = g
                    .sequence_name
                    .clone()
                    .unwrap_or_else(|| format!("{table}_{id_name}_seq"));
                quote!(Some(::weld_orm::metadata::SequenceDefinition { name: #n.into(), allocation_size: 1, initial_value: 1 }))
            } else {
                quote!(None)
            };
            (quote!(#gen_ident), seq)
        }
    };

    let mut field_pushes = Vec::new();
    let mut to_cols = Vec::new();
    let mut from_cols = Vec::new();
    let mut assoc_defs = Vec::new();
    let mut join_to = Vec::new();
    let mut join_from = Vec::new();
    let mut inits = Vec::new();
    let mut ref_states = Vec::new();
    let mut coll_states = Vec::new();
    let mut eager_arms = Vec::new();
    let mut accessors = Vec::new();
    let mut target_ids = Vec::new();
    let mut typed_fields = Vec::new();
    let mut typed_inits = Vec::new();

    for m in &members {
        match m {
            Member::Column {
                ident,
                ty,
                attr,
                id,
            } => {
                let field = name_of(ident);
                let column = attr.name.clone().unwrap_or_else(|| field.clone());
                let dt = column_type(ty, attr)?;
                let nullable = match attr.nullable {
                    Some(b) => quote!(#b),
                    None => quote!(<#ty as ::weld_orm::DbValue>::NULLABLE),
                };
                let (unique, length, precision, scale) = (
                    attr.unique,
                    opt_u32(attr.length),
                    opt_u32(attr.precision),
                    opt_u32(attr.scale),
                );
                field_pushes.push(quote! {{
                    let mut f = ::weld_orm::metadata::FieldMapping::new(#field, #column, #dt);
                    f.nullable = #nullable; f.unique = #unique; f.length = #length;
                    f.precision = #precision; f.scale = #scale; f.id = #id;
                    f.enum_type = <#ty as ::weld_orm::DbValue>::ENUM_TYPE.map(::std::string::String::from);
                    fields.push(f);
                }});
                to_cols.push(quote!(v.push(::weld_orm::DbValue::to_value(&self.#ident));));
                from_cols.push(quote! {
                    let #ident: #ty = ::weld_orm::DbValue::from_value(it.next().unwrap_or(::weld_orm::Value::Null))
                        .map_err(|e| ::weld_orm::Error::Conversion(format!("{}#{}: {}", #name_str, #field, e)))?;
                });
                inits.push(quote!(#ident));
                let inner = strip_option(ty);
                typed_fields.push(quote!(pub #ident: ::weld_orm::Field<#name, #inner>));
                typed_inits.push(quote!(#ident: ::weld_orm::Field::new(#field, #column, #dt)));
            }
            Member::Embedded { ident, ty, prefix } => {
                let field = name_of(ident);
                let prefix = prefix.clone().unwrap_or_default();
                field_pushes.push(quote! {
                    for mut f in <#ty as ::weld_orm::Embeddable>::fields() {
                        f.field = format!("{}.{}", #field, f.field);
                        f.column = format!("{}{}", #prefix, f.column);
                        f.declared_field = Some(#field.into());
                        fields.push(f);
                    }
                    embedded.push(::weld_orm::metadata::EmbeddedMapping {
                        field: #field.into(), class: ::std::any::type_name::<#ty>().into(),
                        column_prefix: if #prefix.is_empty() { None } else { Some(#prefix.into()) },
                    });
                });
                to_cols.push(quote!(::weld_orm::Embeddable::to_values(&self.#ident, &mut v);));
                from_cols.push(
                    quote!(let #ident = <#ty as ::weld_orm::Embeddable>::from_values(&mut it)?;),
                );
                inits.push(quote!(#ident));
            }
            Member::ToOne {
                ident,
                target,
                attr,
                kind,
            } => {
                let field = name_of(ident);
                let tname = type_name(target).unwrap_or_default();
                let jc = attr
                    .join_column
                    .clone()
                    .unwrap_or_else(|| format!("{field}_id"));
                let rc = attr
                    .referenced_column
                    .clone()
                    .unwrap_or_else(|| "id".into());
                let nullable = attr.nullable.unwrap_or(true);
                let unique = attr.unique.unwrap_or(*kind == Kind::OneToOne);
                let on_delete = opt_str(&attr.on_delete);
                let kind_ident = format_ident!(
                    "{}",
                    if *kind == Kind::OneToOne {
                        "OneToOne"
                    } else {
                        "ManyToOne"
                    }
                );
                let inversed = opt_str(&attr.inversed_by);
                let cascade = &attr.cascade;
                assoc_defs.push(quote! {
                    ::weld_orm::metadata::AssociationMapping {
                        field: #field.into(), kind: ::weld_orm::metadata::AssociationKind::#kind_ident,
                        target: ::std::any::type_name::<#target>().into(), target_name: #tname.into(), owning: true,
                        mapped_by: None, inversed_by: #inversed,
                        join_columns: vec![::weld_orm::metadata::JoinColumn { name: #jc.into(), referenced_column: #rc.into(), nullable: #nullable, unique: #unique, on_delete: #on_delete }],
                        join_table: None, order_by: Default::default(), cascade: vec![#(#cascade.into()),*], orphan_removal: false,
                    }
                });
                join_to.push(quote!(v.push(self.#ident.id());));
                join_from.push(quote!(let #ident = ::weld_orm::Ref::<#target>::from_id(it.next().unwrap_or(::weld_orm::Value::Null));));
                inits.push(quote!(#ident));
                ref_states.push(quote!(self.#ident.state(#field)));
                let acc = format_ident!("__weld_orm_{}", name_of(ident));
                accessors.push(quote!(fn #acc(e: &mut #name) -> &mut ::weld_orm::Ref<#target> { &mut e.#ident }));
                eager_arms.push(quote!(#field => ::weld_orm::loading::load_to_one::<#name, #target>(em, items, Self::#acc, rest).await,));
                target_ids.push(quote!(#tname => <#target as ::weld_orm::Entity>::id_type(),));
                typed_fields.push(quote!(pub #ident: ::weld_orm::Assoc<#name, #target>));
                typed_inits.push(quote!(#ident: ::weld_orm::Assoc::new(#field)));
            }
            Member::InverseOne {
                ident,
                target,
                attr,
            }
            | Member::Many {
                ident,
                target,
                attr,
                ..
            } => {
                let field = name_of(ident);
                let tname = type_name(target).unwrap_or_default();
                let kind = match m {
                    Member::Many { kind, .. } => *kind,
                    _ => Kind::OneToOne,
                };
                let owning = kind == Kind::ManyToMany && attr.mapped_by.is_none();
                let kind_ident = format_ident!(
                    "{}",
                    match kind {
                        Kind::OneToMany => "OneToMany",
                        Kind::ManyToMany => "ManyToMany",
                        _ => "OneToOne",
                    }
                );
                let join_table = if owning {
                    let jt = attr
                        .join_table
                        .clone()
                        .unwrap_or_else(|| format!("{}_{}", snake(&name_str), snake(&tname)));
                    let a = attr
                        .join_column
                        .clone()
                        .unwrap_or_else(|| format!("{}_id", snake(&name_str)));
                    let b = attr
                        .inverse_join_column
                        .clone()
                        .unwrap_or_else(|| format!("{}_id", snake(&tname)));
                    quote!(Some(::weld_orm::metadata::JoinTable {
                        name: #jt.into(),
                        join_columns: vec![::weld_orm::metadata::JoinColumn { name: #a.into(), referenced_column: "id".into(), nullable: false, unique: false, on_delete: Some("CASCADE".into()) }],
                        inverse_join_columns: vec![::weld_orm::metadata::JoinColumn { name: #b.into(), referenced_column: "id".into(), nullable: false, unique: false, on_delete: Some("CASCADE".into()) }],
                    }))
                } else {
                    quote!(None)
                };
                let mapped = opt_str(&attr.mapped_by);
                let inversed = opt_str(&attr.inversed_by);
                let order_by: Vec<_> = attr
                    .order_by
                    .iter()
                    .map(|(f, d)| quote!((#f.to_string(), #d.to_string())))
                    .collect();
                let cascade = &attr.cascade;
                let orphan = attr.orphan_removal;
                assoc_defs.push(quote! {
                    ::weld_orm::metadata::AssociationMapping {
                        field: #field.into(), kind: ::weld_orm::metadata::AssociationKind::#kind_ident,
                        target: ::std::any::type_name::<#target>().into(), target_name: #tname.into(), owning: #owning,
                        mapped_by: #mapped, inversed_by: #inversed, join_columns: vec![], join_table: #join_table,
                        order_by: [#(#order_by),*].into_iter().collect(), cascade: vec![#(#cascade.into()),*], orphan_removal: #orphan,
                    }
                });
                let acc = format_ident!("__weld_orm_{}", name_of(ident));
                let (container, loader, init) = match kind {
                    Kind::OneToMany => (
                        quote!(::weld_orm::Collection<#target>),
                        quote!(load_one_to_many),
                        quote!(::weld_orm::Collection::unloaded()),
                    ),
                    Kind::ManyToMany => (
                        quote!(::weld_orm::Collection<#target>),
                        quote!(load_many_to_many),
                        quote!(::weld_orm::Collection::unloaded()),
                    ),
                    _ => (
                        quote!(::weld_orm::InverseRef<#target>),
                        quote!(load_inverse_one_to_one),
                        quote!(::std::default::Default::default()),
                    ),
                };
                inits.push(quote!(#ident: #init));
                accessors.push(quote!(fn #acc(e: &mut #name) -> &mut #container { &mut e.#ident }));
                eager_arms.push(quote!(#field => ::weld_orm::loading::#loader::<#name, #target>(em, items, #field, Self::#acc, rest).await,));
                if owning {
                    coll_states.push(quote!(self.#ident.state(#field)));
                }
                typed_fields.push(quote!(pub #ident: ::weld_orm::Assoc<#name, #target>));
                typed_inits.push(quote!(#ident: ::weld_orm::Assoc::new(#field)));
            }
            Member::Transient { ident } => {
                inits.push(quote!(#ident: ::std::default::Default::default()))
            }
        }
    }

    let repository = match &ea.repository {
        Some(p) => quote!(#p),
        None => quote!(::weld_orm::EntityRepository<#name>),
    };
    let repository_class = match &ea.repository {
        Some(p) => {
            let s = quote!(#p).to_string().replace(' ', "");
            quote!(Some(#s.into()))
        }
        None => quote!(None),
    };
    let index_defs = index_tokens(&indexes(&input.attrs, "index")?);
    let uniques = index_tokens(&indexes(&input.attrs, "unique_constraint")?);
    let lifecycle = if has(&input.attrs, "has_lifecycle_callbacks") {
        quote!()
    } else {
        quote!(impl ::weld_orm::Lifecycle for #name {})
    };
    let fields_struct = format_ident!("{}Fields", name);

    Ok(quote! {
        #lifecycle

        /// Typed fields and associations of the entity, for the query builder.
        #[allow(dead_code)]
        #vis struct #fields_struct { #(#typed_fields,)* }

        impl #name {
            /// Typed fields for `EntityManager::query`.
            #[allow(dead_code)]
            #vis fn fields() -> #fields_struct { #fields_struct { #(#typed_inits,)* } }
            #(#[doc(hidden)] #[allow(non_snake_case)] #accessors)*
        }

        impl ::weld_orm::Entity for #name {
            type Repository = #repository;

            fn metadata() -> &'static ::weld_orm::EntityMetadata {
                static M: ::weld_orm::__private::OnceLock<::weld_orm::EntityMetadata> = ::weld_orm::__private::OnceLock::new();
                M.get_or_init(|| {
                    let mut fields: ::std::vec::Vec<::weld_orm::metadata::FieldMapping> = ::std::vec::Vec::new();
                    #[allow(unused_mut)]
                    let mut embedded: ::std::vec::Vec<::weld_orm::metadata::EmbeddedMapping> = ::std::vec::Vec::new();
                    #(#field_pushes)*
                    ::weld_orm::EntityMetadata {
                        class: concat!(module_path!(), "::", #name_str).into(),
                        name: #name_str.into(),
                        table: #table.into(),
                        repository_class: #repository_class,
                        identifier: vec![#id_name.into()],
                        id_generator: ::weld_orm::metadata::IdGenerator::#generator,
                        sequence: #sequence,
                        inheritance: ::std::default::Default::default(),
                        fields,
                        embedded,
                        associations: vec![#(#assoc_defs),*],
                        indexes: vec![#(#index_defs),*],
                        unique_constraints: vec![#(#uniques),*],
                        lifecycle_callbacks: ::std::default::Default::default(),
                    }
                })
            }

            fn id_type() -> ::weld_orm::DoctrineType { #id_type }

            fn columns() -> &'static [::weld_orm::metadata::Column] {
                static C: ::weld_orm::__private::OnceLock<::std::vec::Vec<::weld_orm::metadata::Column>> = ::weld_orm::__private::OnceLock::new();
                C.get_or_init(|| Self::metadata().row_columns(|target| match target {
                    #(#target_ids)*
                    _ => ::weld_orm::DoctrineType::Integer,
                }))
            }

            fn to_columns(&self) -> ::weld_orm::Result<::std::vec::Vec<::weld_orm::Value>> {
                let mut v = ::std::vec::Vec::new();
                #(#to_cols)*
                #(#join_to)*
                Ok(v)
            }

            fn from_columns(values: ::std::vec::Vec<::weld_orm::Value>) -> ::weld_orm::Result<Self> {
                #[allow(unused_mut)]
                let mut it = values.into_iter();
                #(#from_cols)*
                #(#join_from)*
                Ok(#name { #(#inits,)* })
            }

            fn id_value(&self) -> ::weld_orm::Value { ::weld_orm::DbValue::to_value(&self.#id_ident) }

            fn set_id_value(&mut self, value: ::weld_orm::Value) -> ::weld_orm::Result<()> {
                self.#id_ident = ::weld_orm::DbValue::from_value(value)?;
                Ok(())
            }

            fn to_one_refs(&self) -> ::std::vec::Vec<::weld_orm::entity::RefState> { vec![#(#ref_states),*] }

            fn owning_collections(&self) -> ::std::vec::Vec<::weld_orm::entity::CollectionState> { vec![#(#coll_states),*] }

            fn eager_load<'a>(
                em: &'a ::weld_orm::EntityManager,
                items: &'a [::weld_orm::Handle<Self>],
                field: &'a str,
                rest: ::std::option::Option<&'a str>,
            ) -> ::weld_orm::__private::BoxFuture<'a, ::weld_orm::Result<()>> {
                ::std::boxed::Box::pin(async move {
                    #[allow(unused_variables)]
                    let _ = (em, items, rest);
                    match field {
                        #(#eager_arms)*
                        _ => Err(::weld_orm::loading::unknown_association::<Self>(field)),
                    }
                })
            }
        }

        ::weld_orm::__private::inventory::submit! {
            ::weld_orm::EntityRegistration { metadata: <#name as ::weld_orm::Entity>::metadata }
        }
    })
}

fn index_tokens(list: &[(Option<String>, Vec<String>)]) -> Vec<TokenStream> {
    list.iter()
        .map(|(n, cols)| {
            let n = opt_str(n);
            quote!(::weld_orm::metadata::IndexDefinition { name: #n, columns: vec![#(#cols.into()),*] })
        })
        .collect()
}
