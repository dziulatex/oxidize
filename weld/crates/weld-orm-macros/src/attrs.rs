//! Parsing of the mapping attributes (`#[entity(..)]`, `#[column(..)]`, ...).

use proc_macro2::{Span, TokenStream};
use quote::quote;
use syn::meta::ParseNestedMeta;
use syn::{
    Attribute, Error, Expr, GenericArgument, Lit, LitStr, Path, PathArguments, Result, Type,
};

pub const TYPES: &[&str] = &[
    "string",
    "ascii_string",
    "text",
    "integer",
    "bigint",
    "smallint",
    "boolean",
    "decimal",
    "float",
    "datetime",
    "datetime_immutable",
    "datetimetz",
    "datetimetz_immutable",
    "date",
    "date_immutable",
    "time",
    "time_immutable",
    "json",
    "uuid",
    "guid",
    "simple_array",
    "binary",
    "blob",
];

/// `"datetime_immutable"` → `::weld_orm::DoctrineType::DatetimeImmutable`.
pub fn doctrine_type(name: &LitStr) -> Result<TokenStream> {
    let v = name.value();
    if !TYPES.contains(&v.as_str()) {
        return Err(Error::new(
            name.span(),
            format!(
                "unknown Doctrine type '{v}'; expected one of: {}",
                TYPES.join(", ")
            ),
        ));
    }
    let camel: String = v
        .split('_')
        .map(|p| {
            let mut c = p.chars();
            c.next()
                .map(|f| f.to_ascii_uppercase().to_string() + c.as_str())
                .unwrap_or_default()
        })
        .collect();
    let ident = syn::Ident::new(&camel, name.span());
    Ok(quote!(::weld_orm::DoctrineType::#ident))
}

pub fn snake(s: &str) -> String {
    let mut out = String::new();
    for (i, ch) in s.chars().enumerate() {
        if ch.is_ascii_uppercase() {
            if i > 0 {
                out.push('_');
            }
            out.push(ch.to_ascii_lowercase());
        } else {
            out.push(ch);
        }
    }
    out
}

pub fn has(attrs: &[Attribute], name: &str) -> bool {
    attrs.iter().any(|a| a.path().is_ident(name))
}

pub fn find<'a>(attrs: &'a [Attribute], name: &str) -> Option<&'a Attribute> {
    attrs.iter().find(|a| a.path().is_ident(name))
}

fn lit_str(meta: &ParseNestedMeta) -> Result<LitStr> {
    meta.value()?.parse()
}

fn lit_u32(meta: &ParseNestedMeta) -> Result<u32> {
    let l: syn::LitInt = meta.value()?.parse()?;
    l.base10_parse()
}

fn lit_bool(meta: &ParseNestedMeta) -> Result<bool> {
    let l: syn::LitBool = meta.value()?.parse()?;
    Ok(l.value)
}

fn str_list(meta: &ParseNestedMeta) -> Result<Vec<String>> {
    let e: Expr = meta.value()?.parse()?;
    let Expr::Array(arr) = e else {
        return Err(meta.error("expected [\"a\", \"b\"]"));
    };
    arr.elems
        .iter()
        .map(|e| match e {
            Expr::Lit(syn::ExprLit {
                lit: Lit::Str(s), ..
            }) => Ok(s.value()),
            _ => Err(Error::new_spanned(e, "expected a string literal")),
        })
        .collect()
}

/// Calls `f` for each `key = value` of an attribute; a bare `#[name]` is accepted.
pub fn each(
    attr: &Attribute,
    mut f: impl FnMut(&str, &ParseNestedMeta) -> Result<()>,
) -> Result<()> {
    if matches!(attr.meta, syn::Meta::Path(_)) {
        return Ok(());
    }
    attr.parse_nested_meta(|meta| {
        let key = meta
            .path
            .get_ident()
            .map(|i| i.to_string())
            .unwrap_or_default();
        f(&key, &meta)
    })
}

#[derive(Default)]
pub struct EntityAttr {
    pub table: Option<String>,
    pub repository: Option<Path>,
}

pub fn entity_attr(attrs: &[Attribute]) -> Result<EntityAttr> {
    let mut out = EntityAttr::default();
    if let Some(a) = find(attrs, "entity") {
        each(a, |k, m| {
            match k {
                "table" => out.table = Some(lit_str(m)?.value()),
                "repository" => out.repository = Some(m.value()?.parse()?),
                _ => return Err(m.error("expected `table` or `repository`")),
            }
            Ok(())
        })?;
    }
    Ok(out)
}

/// `#[index(name = "..", columns = [..])]` / `#[unique_constraint(..)]`.
pub fn indexes(attrs: &[Attribute], name: &str) -> Result<Vec<(Option<String>, Vec<String>)>> {
    let mut out = Vec::new();
    for a in attrs.iter().filter(|a| a.path().is_ident(name)) {
        let (mut n, mut cols) = (None, Vec::new());
        each(a, |k, m| {
            match k {
                "name" => n = Some(lit_str(m)?.value()),
                "columns" => cols = str_list(m)?,
                _ => return Err(m.error("expected `name` or `columns`")),
            }
            Ok(())
        })?;
        out.push((n, cols));
    }
    Ok(out)
}

#[derive(Default)]
pub struct ColumnAttr {
    pub name: Option<String>,
    pub ty: Option<LitStr>,
    pub length: Option<u32>,
    pub nullable: Option<bool>,
    pub unique: bool,
    pub precision: Option<u32>,
    pub scale: Option<u32>,
}

pub fn column_attr(attrs: &[Attribute]) -> Result<ColumnAttr> {
    let mut out = ColumnAttr::default();
    if let Some(a) = find(attrs, "column") {
        each(a, |k, m| {
            match k {
                "name" => out.name = Some(lit_str(m)?.value()),
                "type" => out.ty = Some(lit_str(m)?),
                "length" => out.length = Some(lit_u32(m)?),
                "nullable" => out.nullable = Some(lit_bool(m)?),
                "unique" => out.unique = lit_bool(m)?,
                "precision" => out.precision = Some(lit_u32(m)?),
                "scale" => out.scale = Some(lit_u32(m)?),
                _ => {
                    return Err(m.error(
                        "expected name, type, length, nullable, unique, precision or scale",
                    ))
                }
            }
            Ok(())
        })?;
    }
    if let Some(t) = &out.ty {
        doctrine_type(t)?;
    }
    Ok(out)
}

#[derive(Default)]
pub struct GeneratedAttr {
    pub strategy: String,
    pub sequence_name: Option<String>,
}

pub fn generated_attr(attrs: &[Attribute]) -> Result<Option<GeneratedAttr>> {
    let Some(a) = find(attrs, "generated_value") else {
        return Ok(None);
    };
    let mut out = GeneratedAttr {
        strategy: "identity".into(),
        sequence_name: None,
    };
    each(a, |k, m| {
        match k {
            "strategy" => {
                let s = lit_str(m)?;
                match s.value().as_str() {
                    "identity" | "auto" => out.strategy = "identity".into(),
                    "sequence" | "uuid" | "none" => out.strategy = s.value(),
                    _ => {
                        return Err(Error::new(
                            s.span(),
                            "expected identity, auto, sequence, uuid or none",
                        ))
                    }
                }
            }
            "sequence_name" => out.sequence_name = Some(lit_str(m)?.value()),
            _ => return Err(m.error("expected `strategy` or `sequence_name`")),
        }
        Ok(())
    })?;
    Ok(Some(out))
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    ManyToOne,
    OneToMany,
    ManyToMany,
    OneToOne,
}

impl Kind {
    pub fn attr(self) -> &'static str {
        match self {
            Kind::ManyToOne => "many_to_one",
            Kind::OneToMany => "one_to_many",
            Kind::ManyToMany => "many_to_many",
            Kind::OneToOne => "one_to_one",
        }
    }
}

#[derive(Default)]
pub struct AssocAttr {
    pub join_column: Option<String>,
    pub referenced_column: Option<String>,
    pub nullable: Option<bool>,
    pub unique: Option<bool>,
    pub on_delete: Option<String>,
    pub mapped_by: Option<String>,
    pub inversed_by: Option<String>,
    pub join_table: Option<String>,
    pub inverse_join_column: Option<String>,
    pub order_by: Vec<(String, String)>,
    pub cascade: Vec<String>,
    pub orphan_removal: bool,
}

pub fn assoc_attr(attrs: &[Attribute]) -> Result<Option<(Kind, AssocAttr, Span)>> {
    for kind in [
        Kind::ManyToOne,
        Kind::OneToMany,
        Kind::ManyToMany,
        Kind::OneToOne,
    ] {
        let Some(a) = find(attrs, kind.attr()) else {
            continue;
        };
        let mut out = AssocAttr::default();
        each(a, |k, m| {
            match k {
                "target" => {
                    let _: Path = m.value()?.parse()?;
                }
                "join_column" => out.join_column = Some(lit_str(m)?.value()),
                "referenced_column" => out.referenced_column = Some(lit_str(m)?.value()),
                "nullable" => out.nullable = Some(lit_bool(m)?),
                "unique" => out.unique = Some(lit_bool(m)?),
                "on_delete" => out.on_delete = Some(lit_str(m)?.value()),
                "mapped_by" => out.mapped_by = Some(lit_str(m)?.value()),
                "inversed_by" => out.inversed_by = Some(lit_str(m)?.value()),
                "join_table" => out.join_table = Some(lit_str(m)?.value()),
                "inverse_join_column" => out.inverse_join_column = Some(lit_str(m)?.value()),
                "order_by" => {
                    let v = lit_str(m)?.value();
                    for part in v.split(',') {
                        let mut it = part.split_whitespace();
                        if let Some(f) = it.next() {
                            out.order_by
                                .push((f.to_owned(), it.next().unwrap_or("ASC").to_uppercase()));
                        }
                    }
                }
                "cascade" => out.cascade = str_list(m)?,
                "orphan_removal" => out.orphan_removal = lit_bool(m)?,
                _ => return Err(m.error("unknown association option")),
            }
            Ok(())
        })?;
        return Ok(Some((kind, out, Span::call_site())));
    }
    Ok(None)
}

/// `Some(T)` for `Wrapper<T>` whose last segment is `wrapper`.
pub fn generic_of<'a>(ty: &'a Type, wrapper: &str) -> Option<&'a Type> {
    let Type::Path(p) = ty else { return None };
    let seg = p.path.segments.last()?;
    if seg.ident != wrapper {
        return None;
    }
    let PathArguments::AngleBracketed(args) = &seg.arguments else {
        return None;
    };
    args.args.iter().find_map(|a| match a {
        GenericArgument::Type(t) => Some(t),
        _ => None,
    })
}

/// The last identifier of a type path (`crate::entity::Customer` → `Customer`).
pub fn type_name(ty: &Type) -> Option<String> {
    let Type::Path(p) = ty else { return None };
    p.path.segments.last().map(|s| s.ident.to_string())
}

/// `#[embedded(column_prefix = "x_" | false)]`: `None` = default prefix, `Some(None)` = none.
pub fn embedded_attr(attrs: &[Attribute]) -> Result<Option<Option<Option<String>>>> {
    let Some(a) = find(attrs, "embedded") else {
        return Ok(None);
    };
    let mut prefix: Option<Option<String>> = None;
    each(a, |k, m| {
        if k != "column_prefix" {
            return Err(m.error("expected `column_prefix`"));
        }
        let v: Lit = m.value()?.parse()?;
        prefix = Some(match v {
            Lit::Str(s) => Some(s.value()),
            Lit::Bool(b) if !b.value => None,
            _ => return Err(m.error("expected a string or `false`")),
        });
        Ok(())
    })?;
    Ok(Some(prefix))
}
