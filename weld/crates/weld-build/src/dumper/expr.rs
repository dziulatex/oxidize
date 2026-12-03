//! Rust expressions for constructor arguments.

use super::{rust_path, RustDumper, ARC};
use crate::definition::{
    ArgKind, Argument, Configurator, Constructor, Definition, EnvCast, EnvLookup, EnvStep,
    ParamValue, Wrapper,
};
use std::fmt::Write;

impl RustDumper<'_> {
    /// Body of `build_<service>()`: construction, setter calls, configurator.
    pub(super) fn build_body(&self, d: &Definition) -> String {
        let ctor = match &d.constructor {
            Constructor::Unit => rust_path(&d.class),
            Constructor::Default => format!(
                "<{} as ::core::default::Default>::default()",
                rust_path(&d.class)
            ),
            Constructor::Method { name, args } => {
                format!("{}::{name}({})", rust_path(&d.class), self.arg_list(args))
            }
            Constructor::Function { path, args } => {
                format!("{}({})", rust_path(path), self.arg_list(args))
            }
            Constructor::ServiceMethod { method, args } => {
                let (receiver, rest) = args.split_first().expect("factory receiver");
                format!(
                    "{}.{method}({})",
                    self.arg_expr(&receiver.kind),
                    self.arg_list(rest)
                )
            }
        };
        if d.calls.is_empty() && d.configurator.is_none() {
            return ctor;
        }
        let mut body = format!("let mut service: {} = {ctor};", rust_path(&d.class));
        for call in &d.calls {
            let _ = write!(
                body,
                "\n        service.{}({});",
                call.method,
                self.arg_list(&call.args)
            );
        }
        match &d.configurator {
            Some(Configurator::Function(path)) => {
                let _ = write!(body, "\n        {}(&mut service);", rust_path(path));
            }
            Some(Configurator::Service { receiver, method }) => {
                let _ = write!(
                    body,
                    "\n        {}.{method}(&mut service);",
                    self.arg_expr(&receiver.kind)
                );
            }
            None => {}
        }
        body.push_str("\n        service");
        body
    }

    fn arg_list(&self, args: &[Argument]) -> String {
        if args.is_empty() {
            return String::new();
        }
        let mut out = String::new();
        for a in args {
            let _ = write!(out, "\n            {},", self.arg_expr(&a.kind));
        }
        out.push_str("\n        ");
        out
    }

    pub(super) fn arg_expr(&self, kind: &ArgKind) -> String {
        match kind {
            ArgKind::Service(id) => format!("self.{}()", self.g(id)),
            ArgKind::OptionalService(Some(id)) => {
                format!("::core::option::Option::Some(self.{}())", self.g(id))
            }
            ArgKind::OptionalService(None) => "::core::option::Option::None".into(),
            ArgKind::Value(ParamValue::String(s)) => format!("::core::convert::Into::into({s:?})"),
            ArgKind::Value(ParamValue::Int(n)) => n.to_string(),
            ArgKind::Value(ParamValue::Float(f)) => float_literal(*f),
            ArgKind::Value(ParamValue::Bool(b)) => b.to_string(),
            ArgKind::Env(l) => self.env_code(l),
            ArgKind::Expression { ast: Some(ast), .. } => crate::expression::codegen::emit_argument(ast, self),
            ArgKind::ServiceList { elem, ids, lazy: true } => {
                let mut e = format!("::weld::ServiceIterator::<{}>::new(::std::vec![", elem.text);
                for id in ids {
                    let _ = write!(
                        e,
                        "\n                {{\n                    let weak = self.weak.clone();\n                    ::std::boxed::Box::new(move || -> {ARC}<{t}> {{ Self::upgrade(&weak).{g}() }}) as ::weld::locator::Factory<{t}>\n                }},",
                        t = elem.text,
                        g = self.g(id)
                    );
                }
                if !ids.is_empty() {
                    e.push_str("\n            ");
                }
                e.push_str("])");
                e
            }
            ArgKind::ServiceList { elem, ids, lazy: false } => {
                if ids.is_empty() {
                    return "::std::vec::Vec::new()".into();
                }
                let items: Vec<String> = ids
                    .iter()
                    .map(|id| format!("self.{}() as {ARC}<{}>", self.g(id), elem.text))
                    .collect();
                format!("::std::vec![{}]", items.join(", "))
            }
            ArgKind::ServiceMap { elem, entries } => {
                let mut e = format!("::weld::ServiceLocator::<{}>::new(::std::vec![", elem.text);
                for (key, id) in entries {
                    let _ = write!(
                        e,
                        "\n                {{\n                    let weak = self.weak.clone();\n                    ::weld::locator::entry({key:?}, move || -> {ARC}<{}> {{ Self::upgrade(&weak).{}() }})\n                }},",
                        elem.text,
                        self.g(id)
                    );
                }
                if !entries.is_empty() {
                    e.push_str("\n            ");
                }
                e.push_str("])");
                e
            }
            ArgKind::Lazy { elem, id: Some(id), .. } => format!(
                "{{\n                let weak = self.weak.clone();\n                ::weld::Lazy::<{t}>::new(move || -> {ARC}<{t}> {{ Self::upgrade(&weak).{g}() }})\n            }}",
                t = elem.text,
                g = self.g(id)
            ),
            ArgKind::ServiceClosure { wrapper, elem, id: Some(id) } => format!(
                "{{\n                let weak = self.weak.clone();\n                {w}::new(move || -> {ARC}<{t}> {{ Self::upgrade(&weak).{g}() }})\n            }}",
                w = wrapper_path(*wrapper),
                t = elem.text,
                g = self.g(id)
            ),
            ArgKind::Callable { wrapper, method, params, ret, lazy, id: Some(id), .. } => {
                let names: Vec<String> = (0..params.len()).map(|i| format!("a{i}")).collect();
                let typed: Vec<String> = names.iter().zip(params).map(|(n, t)| format!("{n}: {t}")).collect();
                let (capture, target) = if *lazy {
                    ("let weak = self.weak.clone();".to_owned(), format!("Self::upgrade(&weak).{}()", self.g(id)))
                } else {
                    (format!("let service = self.{}();", self.g(id)), "service".to_owned())
                };
                format!(
                    "{{\n                {capture}\n                {w}::new(move |{args}| -> {ret} {{ {target}.{method}({call}) }})\n            }}",
                    w = wrapper_path(*wrapper),
                    args = typed.join(", "),
                    call = names.join(", "),
                )
            }
            other => panic!("weld: argument not resolved before dumping: {other:?}"),
        }
    }
}

impl crate::expression::codegen::Emitter for RustDumper<'_> {
    fn getter(&self, id: &str) -> String {
        self.g(id).to_owned()
    }

    fn env(&self, lookup: &EnvLookup) -> String {
        self.env_code(lookup)
    }
}

impl RustDumper<'_> {
    /// `::weld::env::var("NAME")` followed by the processor chain and the cast.
    fn env_code(&self, l: &EnvLookup) -> String {
        let mut e = format!("::weld::env::var({:?})", l.name);
        for step in &l.steps {
            match step {
                EnvStep::Default(d) => {
                    let _ = write!(e, ".or_default({d:?})");
                }
                EnvStep::Base64 => e.push_str(".base64()"),
                EnvStep::File => e.push_str(".file()"),
                EnvStep::Trim => e.push_str(".trim()"),
                EnvStep::Resolve => {
                    let pairs: Vec<String> = self
                        .c
                        .parameters
                        .iter()
                        .filter_map(|(k, v)| v.as_fallback().map(|v| format!("({k:?}, {v:?})")))
                        .collect();
                    let _ = write!(e, ".resolve(&[{}])", pairs.join(", "));
                }
            }
        }
        match &l.cast {
            EnvCast::String => e.push_str(".string()"),
            EnvCast::Int => e.push_str(".int()"),
            EnvCast::Float => e.push_str(".float()"),
            EnvCast::Bool => e.push_str(".bool()"),
            EnvCast::Json => e.push_str(".json()"),
            EnvCast::Csv => e.push_str(".csv()"),
            EnvCast::Url => e.push_str(".url()"),
            EnvCast::QueryString => e.push_str(".query_string()"),
            EnvCast::Enum(ty) => {
                let _ = write!(e, ".parse_enum::<{ty}>()");
            }
        }
        e
    }
}

pub(crate) fn float_literal(f: f64) -> String {
    if f.is_nan() {
        "::core::primitive::f64::NAN".into()
    } else if f.is_infinite() {
        format!(
            "{}::core::primitive::f64::INFINITY",
            if f < 0.0 { "-" } else { "" }
        )
    } else {
        format!("{f:?}")
    }
}

fn wrapper_path(w: Wrapper) -> &'static str {
    match w {
        Wrapper::Arc => "::std::sync::Arc",
        Wrapper::Box => "::std::boxed::Box",
    }
}
