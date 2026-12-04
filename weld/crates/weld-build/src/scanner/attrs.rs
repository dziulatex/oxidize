//! Parsing of Weld attributes: a small generic argument parser plus the
//! service-level options (`#[service(..)]`, `#[tag(..)]`, `#[as_tagged_item(..)]`).

use super::resolve::ModuleScope;
use crate::definition::{Decoration, OnInvalid, ParamValue, Tag, TaggedItem};
use syn::punctuated::Punctuated;
use syn::{Expr, Token};

/// Arguments of an attribute: positional expressions and `name = value` pairs.
#[derive(Default)]
pub struct AttrArgs {
    pub positional: Vec<Expr>,
    pub named: Vec<(String, Expr)>,
}

impl AttrArgs {
    pub fn parse(attr: &syn::Attribute) -> syn::Result<Self> {
        let mut out = AttrArgs::default();
        if matches!(attr.meta, syn::Meta::Path(_)) {
            return Ok(out);
        }
        let exprs = attr.parse_args_with(Punctuated::<Expr, Token![,]>::parse_terminated)?;
        out.extend(exprs)?;
        Ok(out)
    }

    fn extend(&mut self, exprs: impl IntoIterator<Item = Expr>) -> syn::Result<()> {
        let out = self;
        for e in exprs {
            match e {
                Expr::Assign(a) => match &*a.left {
                    Expr::Path(p) if p.path.get_ident().is_some() => {
                        out.named
                            .push((p.path.get_ident().unwrap().to_string(), *a.right));
                    }
                    other => return Err(syn::Error::new_spanned(other, "expected `name = value`")),
                },
                other => out.positional.push(other),
            }
        }
        Ok(())
    }

    /// Arguments whose first item is a type (`#[as_decorator(Handler<Event>, ..)]`,
    /// which does not parse as an expression), then `name = value` pairs.
    pub fn parse_with_type(attr: &syn::Attribute) -> syn::Result<(syn::Type, Self)> {
        attr.parse_args_with(|input: syn::parse::ParseStream| {
            let ty: syn::Type = input.parse()?;
            let mut out = AttrArgs::default();
            if !input.is_empty() {
                input.parse::<Token![,]>()?;
                out.extend(Punctuated::<Expr, Token![,]>::parse_terminated(input)?)?;
            }
            Ok((ty, out))
        })
    }

    pub fn get(&self, name: &str) -> Option<&Expr> {
        self.named.iter().find(|(n, _)| n == name).map(|(_, e)| e)
    }

    /// Fails on a named argument outside `allowed`.
    pub fn only(&self, attr: &str, allowed: &[&str]) -> Result<(), String> {
        match self
            .named
            .iter()
            .find(|(n, _)| !allowed.contains(&n.as_str()))
        {
            Some((n, _)) => Err(format!(
                "unknown #[{attr}] argument `{n}`; supported: {}",
                allowed.join(", ")
            )),
            None => Ok(()),
        }
    }
}

/// A literal (or negated number) as a [`ParamValue`].
pub fn value(e: &Expr) -> Option<ParamValue> {
    match e {
        Expr::Lit(l) => match &l.lit {
            syn::Lit::Str(s) => Some(ParamValue::String(s.value())),
            syn::Lit::Int(i) => i.base10_parse().ok().map(ParamValue::Int),
            syn::Lit::Float(f) => f.base10_parse().ok().map(ParamValue::Float),
            syn::Lit::Bool(b) => Some(ParamValue::Bool(b.value)),
            _ => None,
        },
        Expr::Unary(u) if matches!(u.op, syn::UnOp::Neg(_)) => match value(&u.expr)? {
            ParamValue::Int(n) => Some(ParamValue::Int(-n)),
            ParamValue::Float(f) => Some(ParamValue::Float(-f)),
            _ => None,
        },
        Expr::Group(g) => value(&g.expr),
        _ => None,
    }
}

pub fn string(e: &Expr) -> Option<String> {
    match value(e)? {
        ParamValue::String(s) => Some(s),
        _ => None,
    }
}

pub fn int(e: &Expr) -> Option<i64> {
    match value(e)? {
        ParamValue::Int(n) => Some(n),
        _ => None,
    }
}

pub fn boolean(e: &Expr) -> Option<bool> {
    match value(e)? {
        ParamValue::Bool(b) => Some(b),
        _ => None,
    }
}

/// A path expression, resolved in `scope`.
pub fn path(scope: &ModuleScope, e: &Expr) -> Option<String> {
    match e {
        Expr::Path(p) => Some(scope.resolve(&p.path).join("::")),
        _ => None,
    }
}

pub fn find_attr<'a>(attrs: &'a [syn::Attribute], name: &str) -> Option<&'a syn::Attribute> {
    attrs.iter().find(|a| is_named(a, name))
}

pub fn find_attrs<'a>(
    attrs: &'a [syn::Attribute],
    name: &'a str,
) -> impl Iterator<Item = &'a syn::Attribute> {
    attrs.iter().filter(move |a| is_named(a, name))
}

fn is_named(a: &syn::Attribute, name: &str) -> bool {
    a.path().segments.last().is_some_and(|s| s.ident == name)
}

/// Arguments accepted by `#[service(..)]` / `#[factory(..)]`.
pub const SERVICE_ARGS: &[&str] = &["shared", "public", "synthetic", "is_abstract", "parent"];

/// Service-level options gathered from the attributes of a struct or impl block.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ServiceOptions {
    /// The item carries `#[service]` itself.
    pub is_service: bool,
    pub shared: Option<bool>,
    pub tags: Vec<Tag>,
    pub tagged_item: TaggedItem,
    pub decorates: Option<Decoration>,
    /// `#[configurator(path)]`, canonical; function or `Service::method`.
    pub configurator: Option<String>,
    /// `#[when(env = "..")]`: active only in one of these environments.
    pub when: Vec<String>,
    /// `#[when_not(env = "..")]`: inactive in these environments.
    pub when_not: Vec<String>,
    pub public: Option<bool>,
    pub synthetic: bool,
    pub is_abstract: bool,
    pub parent: Option<String>,
}

impl ServiceOptions {
    /// Whether the item carries any Weld service-level attribute.
    pub fn is_empty(&self) -> bool {
        *self == ServiceOptions::default()
    }

    /// Combines struct-level and impl-level options; `false` wins for `shared`.
    pub fn merge(&mut self, other: &ServiceOptions) -> Result<(), String> {
        self.is_service |= other.is_service;
        self.shared = match (self.shared, other.shared) {
            (Some(a), Some(b)) => Some(a && b),
            (a, b) => a.or(b),
        };
        self.tags.extend(other.tags.iter().cloned());
        if self.decorates.is_some() && other.decorates.is_some() {
            return Err("#[as_decorator] is set twice".into());
        }
        if self.decorates.is_none() {
            self.decorates = other.decorates.clone();
        }
        if self.configurator.is_some() && other.configurator.is_some() {
            return Err("#[configurator] is set twice".into());
        }
        if self.configurator.is_none() {
            self.configurator = other.configurator.clone();
        }
        self.when.extend(other.when.iter().cloned());
        self.when_not.extend(other.when_not.iter().cloned());
        self.public = match (self.public, other.public) {
            (Some(a), Some(b)) if a != b => {
                return Err("`public` is set to both true and false".into())
            }
            (a, b) => a.or(b),
        };
        self.synthetic |= other.synthetic;
        self.is_abstract |= other.is_abstract;
        if self.parent.is_some() && other.parent.is_some() {
            return Err("`parent` is set twice".into());
        }
        if self.parent.is_none() {
            self.parent = other.parent.clone();
        }
        if self.tagged_item.priority.is_some() && other.tagged_item.priority.is_some() {
            return Err("#[as_tagged_item(priority)] is set twice".into());
        }
        self.tagged_item.priority = self.tagged_item.priority.or(other.tagged_item.priority);
        if self.tagged_item.index.is_some() && other.tagged_item.index.is_some() {
            return Err("#[as_tagged_item(index)] is set twice".into());
        }
        if self.tagged_item.index.is_none() {
            self.tagged_item.index = other.tagged_item.index.clone();
        }
        Ok(())
    }
}

/// Parses all service-level attributes of an item.
pub fn service_options(
    scope: &ModuleScope,
    attrs: &[syn::Attribute],
) -> Result<ServiceOptions, String> {
    let mut o = ServiceOptions::default();
    // `#[factory]` on a method declares a service exactly like `#[service]` does.
    if let Some(attr) = find_attr(attrs, "service").or_else(|| find_attr(attrs, "factory")) {
        o.is_service = true;
        let args = AttrArgs::parse(attr).map_err(|e| format!("invalid #[service]: {e}"))?;
        args.only("service", SERVICE_ARGS).map_err(|e| {
            e.replace(
                "#[service]",
                &format!("#[{}]", attr.path().segments.last().unwrap().ident),
            )
        })?;
        if !args.positional.is_empty() {
            return Err("#[service] takes only `name = value` arguments".into());
        }
        if let Some(e) = args.get("shared") {
            o.shared = Some(boolean(e).ok_or("`shared` expects true or false")?);
        }
        if let Some(e) = args.get("public") {
            o.public = Some(boolean(e).ok_or("`public` expects true or false")?);
        }
        if let Some(e) = args.get("synthetic") {
            o.synthetic = boolean(e).ok_or("`synthetic` expects true or false")?;
        }
        if let Some(e) = args.get("is_abstract") {
            o.is_abstract = boolean(e).ok_or("`is_abstract` expects true or false")?;
        }
        if let Some(e) = args.get("parent") {
            o.parent = Some(path(scope, e).ok_or("`parent` expects a type path")?);
        }
    }
    for attr in find_attrs(attrs, "tag") {
        o.tags.push(tag(attr)?);
    }
    if let Some(attr) = find_attr(attrs, "as_tagged_item") {
        let args = AttrArgs::parse(attr).map_err(|e| format!("invalid #[as_tagged_item]: {e}"))?;
        args.only("as_tagged_item", &["index", "priority"])?;
        if let Some(e) = args.get("index") {
            o.tagged_item.index = Some(string(e).ok_or("`index` expects a string")?);
        }
        if let Some(e) = args.get("priority") {
            o.tagged_item.priority = Some(int(e).ok_or("`priority` expects an integer")?);
        }
    }
    if let Some(attr) = find_attr(attrs, "configurator") {
        let args = AttrArgs::parse(attr).map_err(|e| format!("invalid #[configurator]: {e}"))?;
        args.only("configurator", &[])?;
        let [p] = args.positional.as_slice() else {
            return Err("#[configurator] expects a function or Service::method path".into());
        };
        o.configurator = Some(
            path(scope, p).ok_or("#[configurator] expects a function or Service::method path")?,
        );
    }
    for (name, list) in [("when", &mut o.when), ("when_not", &mut o.when_not)] {
        for attr in find_attrs(attrs, name) {
            let args = AttrArgs::parse(attr).map_err(|e| format!("invalid #[{name}]: {e}"))?;
            args.only(name, &["env"])?;
            let env = args.get("env").and_then(string);
            list.push(env.ok_or_else(|| format!("#[{name}] expects env = \"name\""))?);
        }
    }
    if let Some(attr) = find_attr(attrs, "as_decorator") {
        o.decorates = Some(decoration(scope, attr)?);
    }
    Ok(o)
}

/// `#[as_decorator(Target, priority = n, on_invalid = "exception" | "ignore" | "null")]`.
fn decoration(scope: &ModuleScope, attr: &syn::Attribute) -> Result<Decoration, String> {
    if matches!(attr.meta, syn::Meta::Path(_)) {
        return Err("#[as_decorator] expects the decorated type or trait first".into());
    }
    let (target, args) =
        AttrArgs::parse_with_type(attr).map_err(|e| format!("invalid #[as_decorator]: {e}"))?;
    args.only("as_decorator", &["priority", "on_invalid"])?;
    if !args.positional.is_empty() {
        return Err("#[as_decorator] expects the decorated type or trait first".into());
    }
    let target = match target {
        // `Handler<OrderPlaced>`: the trait id with canonical generic arguments.
        syn::Type::Path(p) if p.qself.is_none() => super::args::path_text(scope, &p.path),
        _ => return Err("#[as_decorator] expects a type or trait path".into()),
    };
    let priority = match args.get("priority") {
        Some(e) => int(e).ok_or("`priority` expects an integer")?,
        None => 0,
    };
    let on_invalid = match args.get("on_invalid").map(string) {
        None => OnInvalid::Exception,
        Some(Some(v)) if v == "exception" => OnInvalid::Exception,
        Some(Some(v)) if v == "ignore" => OnInvalid::Ignore,
        Some(Some(v)) if v == "null" => OnInvalid::Null,
        Some(_) => return Err("`on_invalid` expects \"exception\", \"ignore\" or \"null\"".into()),
    };
    Ok(Decoration {
        target,
        priority,
        on_invalid,
    })
}

/// `#[tag("name", priority = 10, attr = value, ...)]`.
pub fn tag(attr: &syn::Attribute) -> Result<Tag, String> {
    let args = AttrArgs::parse(attr).map_err(|e| format!("invalid #[tag]: {e}"))?;
    let [name] = args.positional.as_slice() else {
        return Err("#[tag] expects the tag name as its first argument".into());
    };
    let mut tag = Tag::new(string(name).ok_or("the tag name must be a string literal")?);
    for (k, v) in &args.named {
        if k == "priority" {
            tag.priority = Some(int(v).ok_or("tag `priority` expects an integer")?);
        } else {
            let v = value(v).ok_or_else(|| format!("tag attribute `{k}` expects a literal"))?;
            tag.attributes.insert(k.clone(), v);
        }
    }
    Ok(tag)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn attrs(src: &str) -> Vec<syn::Attribute> {
        let item: syn::ItemStruct = syn::parse_str(&format!("{src} struct X;")).unwrap();
        item.attrs
    }

    #[test]
    fn parses_tags_and_tagged_item() {
        let o = service_options(&ModuleScope::new(vec!["crate".into()]), &attrs(
            r#"#[service(shared = false)] #[tag("a", priority = -5, channel = "mail", n = 2, on = true)]
               #[tag("b")] #[as_tagged_item(index = "smtp", priority = 3)]"#,
        ))
        .unwrap();
        assert_eq!(o.shared, Some(false));
        assert_eq!(o.tags.len(), 2);
        assert_eq!(o.tags[0].priority, Some(-5));
        assert_eq!(
            o.tags[0].attributes["channel"],
            ParamValue::String("mail".into())
        );
        assert_eq!(o.tags[0].attributes["n"], ParamValue::Int(2));
        assert_eq!(o.tags[0].attributes["on"], ParamValue::Bool(true));
        assert_eq!(
            o.tagged_item,
            TaggedItem {
                index: Some("smtp".into()),
                priority: Some(3)
            }
        );
    }

    #[test]
    fn rejects_bad_arguments() {
        for (src, msg) in [
            (
                "#[service(lazy = true)]",
                "unknown #[service] argument `lazy`",
            ),
            ("#[tag]", "expects the tag name"),
            ("#[tag(1)]", "string literal"),
            ("#[tag(\"a\", priority = \"x\")]", "expects an integer"),
            (
                "#[as_tagged_item(weight = 1)]",
                "unknown #[as_tagged_item] argument",
            ),
        ] {
            let err =
                service_options(&ModuleScope::new(vec!["crate".into()]), &attrs(src)).unwrap_err();
            assert!(err.contains(msg), "{src}: {err}");
        }
    }

    #[test]
    fn merge_rules() {
        let mut a = service_options(
            &ModuleScope::new(vec!["crate".into()]),
            &attrs("#[tag(\"x\")] #[as_tagged_item(priority = 1)]"),
        )
        .unwrap();
        let b = service_options(
            &ModuleScope::new(vec!["crate".into()]),
            &attrs("#[service(shared = false)] #[tag(\"y\")]"),
        )
        .unwrap();
        a.merge(&b).unwrap();
        assert!(a.is_service);
        assert_eq!(a.shared, Some(false));
        assert_eq!(a.tags.len(), 2);
        assert!(a.merge(&a.clone()).unwrap_err().contains("set twice"));
    }
}
