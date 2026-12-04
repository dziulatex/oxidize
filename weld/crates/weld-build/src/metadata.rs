//! Machine-readable description of a compiled container, written next to
//! `container.rs` as `weld-metadata.json` and read by the `weld` CLI
//! (`debug:container`, `debug:autowiring`).

use crate::definition::{
    ArgKind, Argument, Configurator, Constructor, ContainerDefinition, Definition, EnvCast,
    EnvLookup, EnvStep, OnInvalid, ParamValue,
};
use crate::dumper::RustDumper;
use serde_json::{json, Map, Value};

/// File name of the metadata in `OUT_DIR`.
pub const FILE_NAME: &str = "weld-metadata.json";

/// Format version, bumped on incompatible changes.
pub const VERSION: u64 = 1;

pub fn to_json(c: &ContainerDefinition) -> Value {
    let dumper = RustDumper::new(c);
    let services: Vec<Value> = c
        .definitions
        .values()
        .map(|d| service(c, &dumper, d))
        .collect();
    let aliases: Map<String, Value> = c
        .aliases
        .iter()
        .map(|(a, t)| (a.clone(), json!(t)))
        .collect();
    let parameters: Map<String, Value> = c
        .parameters
        .iter()
        .map(|(k, v)| (k.clone(), param(v)))
        .collect();
    json!({
        "version": VERSION,
        "crate": c.crate_name,
        "environment": c.environment,
        "bundles": c.bundles,
        "services": services,
        "aliases": aliases,
        "parameters": parameters,
        "autowiring": autowiring(c),
    })
}

fn param(v: &ParamValue) -> Value {
    match v {
        ParamValue::String(s) => json!(s),
        ParamValue::Int(n) => json!(n),
        ParamValue::Float(f) => json!(f),
        ParamValue::Bool(b) => json!(b),
        ParamValue::Env(e) => json!(format!("%env({e})%")),
        ParamValue::Expression(e) => json!(format!("@={e}")),
    }
}

fn service(c: &ContainerDefinition, dumper: &RustDumper, d: &Definition) -> Value {
    let constructor = match &d.constructor {
        Constructor::Unit => format!("{} (unit struct)", d.class),
        Constructor::Default => format!("<{} as Default>::default()", d.class),
        Constructor::Method { name, .. } => format!("{}::{name}()", d.class),
        Constructor::Function { path, .. } => format!("{path}() (factory)"),
        Constructor::ServiceMethod { method, args } => {
            format!(
                "{}.{method}() (service factory)",
                describe(c, &args[0].kind)
            )
        }
    };
    let tags: Vec<Value> = d
        .tags
        .iter()
        .map(|t| {
            let attrs: Map<String, Value> = t
                .attributes
                .iter()
                .map(|(k, v)| (k.clone(), param(v)))
                .collect();
            json!({ "name": t.name, "priority": d.tag_priority(t), "attributes": attrs })
        })
        .collect();
    let args = |list: &[Argument]| -> Vec<Value> {
        list.iter()
            .map(|a| json!({ "name": a.name, "type": a.type_text, "value": describe(c, &a.kind) }))
            .collect()
    };
    let calls: Vec<Value> = d
        .calls
        .iter()
        .map(|call| json!({ "method": call.method, "arguments": args(&call.args) }))
        .collect();
    let configurator = d.configurator.as_ref().map(|cfg| match cfg {
        Configurator::Function(p) => format!("{p}(&mut service)"),
        Configurator::Service { receiver, method } => {
            format!("{}.{method}(&mut service)", describe(c, &receiver.kind))
        }
    });
    let decorates = d.decorates.as_ref().map(|dec| {
        json!({
            "target": c.public_id(&dec.target),
            "priority": dec.priority,
            "on_invalid": match dec.on_invalid {
                OnInvalid::Exception => "exception",
                OnInvalid::Ignore => "ignore",
                OnInvalid::Null => "null",
            },
        })
    });
    let ctor_args = match &d.constructor {
        Constructor::ServiceMethod { args: a, .. } => args(&a[1..]),
        _ => args(d.args()),
    };
    json!({
        "id": d.id,
        "class": c.public_id(&d.class),
        "getter": dumper.getter(&d.id),
        "public": d.is_public(),
        "shared": d.shared,
        "synthetic": d.synthetic,
        "constructor": constructor,
        "arguments": ctor_args,
        "calls": calls,
        "configurator": configurator,
        "tags": tags,
        "decorates": decorates,
    })
}

/// Autowirable types: concrete service types, default trait aliases and named aliases.
fn autowiring(c: &ContainerDefinition) -> Vec<Value> {
    let mut out: Vec<Value> = c
        .definitions
        .values()
        .map(|d| json!({ "type": format!("Arc<{}>", c.public_id(&d.class)), "service": d.id, "target": null }))
        .collect();
    for (alias, target) in &c.aliases {
        let target =
            crate::passes::autowire::resolve_alias(c, target).unwrap_or_else(|| target.clone());
        let entry = match crate::definition::generics::split_alias(alias) {
            Some((ty, name)) => {
                json!({ "type": format!("Arc<dyn {ty}>"), "service": target, "target": name })
            }
            None => {
                json!({ "type": format!("Arc<dyn {alias}>"), "service": target, "target": null })
            }
        };
        out.push(entry);
    }
    out
}

/// A human-readable description of an argument's value.
pub fn describe(c: &ContainerDefinition, kind: &ArgKind) -> String {
    let id = |id: &str| format!("@{id}");
    match kind {
        ArgKind::Service(s) => id(s),
        ArgKind::OptionalService(Some(s)) => format!("Some({})", id(s)),
        ArgKind::OptionalService(None) => "None (no such service)".into(),
        ArgKind::Value(v) => match v {
            ParamValue::String(s) => format!("{s:?}"),
            other => param(other).to_string(),
        },
        ArgKind::Env(l) => env(l),
        ArgKind::Expression { source, .. } => format!("expression `{source}`"),
        ArgKind::ServiceList { ids, lazy, .. } => {
            format!(
                "{}iterator [{}]",
                if *lazy { "lazy " } else { "" },
                ids.iter().map(|s| id(s)).collect::<Vec<_>>().join(", ")
            )
        }
        ArgKind::ServiceMap { entries, .. } => format!(
            "locator {{{}}}",
            entries
                .iter()
                .map(|(k, s)| format!("{k:?}: {}", id(s)))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        ArgKind::Lazy { id: Some(s), .. } => format!("lazy {}", id(s)),
        ArgKind::ServiceClosure { id: Some(s), .. } => format!("closure returning {}", id(s)),
        ArgKind::Callable {
            id: Some(s),
            method,
            lazy,
            ..
        } => {
            format!(
                "callable {}::{method}{}",
                id(s),
                if *lazy { " (lazy)" } else { "" }
            )
        }
        ArgKind::Autowire { ty, .. } | ArgKind::OptionalAutowire { ty, .. } => {
            format!("autowire {}", c.public_id(ty.path()))
        }
        other => format!("{other:?}"),
    }
}

fn env(l: &EnvLookup) -> String {
    let mut parts: Vec<String> = Vec::new();
    parts.push(match &l.cast {
        EnvCast::String => "string".into(),
        EnvCast::Int => "int".into(),
        EnvCast::Float => "float".into(),
        EnvCast::Bool => "bool".into(),
        EnvCast::Json => "json".into(),
        EnvCast::Csv => "csv".into(),
        EnvCast::Url => "url".into(),
        EnvCast::QueryString => "query_string".into(),
        EnvCast::Enum(t) => format!("enum:{t}"),
    });
    for step in l.steps.iter().rev() {
        parts.push(match step {
            EnvStep::Default(v) => format!("default({v:?})"),
            EnvStep::Base64 => "base64".into(),
            EnvStep::File => "file".into(),
            EnvStep::Trim => "trim".into(),
            EnvStep::Resolve => "resolve".into(),
        });
    }
    parts.push(l.name.clone());
    format!("%env({})%", parts.join(":"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{ContainerBuilder, Defaults, MemTree};

    #[test]
    fn describes_a_compiled_container() {
        let tree = MemTree::default().with(
            "lib.rs",
            r#"
            use std::sync::Arc;
            pub trait Transport {}
            #[service] #[tag("t", priority = 3, k = "v")] pub struct Smtp;
            impl Transport for Smtp {}
            pub struct Mailer;
            #[service] impl Mailer {
                fn new(t: Arc<dyn Transport>, #[param("app.name")] n: String, #[env("int:default:port:PORT")] p: u16) -> Self { Mailer }
            }
            "#,
        );
        let compiled = ContainerBuilder::new()
            .crate_name("app")
            .parameter("app.name", "Blog")
            .parameter("port", 80)
            .defaults(Defaults {
                public: true,
                ..Defaults::default()
            })
            .scan_tree(tree)
            .compile()
            .unwrap();
        let m = to_json(&compiled.container);
        assert_eq!(m["version"], 1);
        assert_eq!(m["crate"], "app");
        let mailer = m["services"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["id"] == "app::Mailer")
            .unwrap();
        assert_eq!(mailer["getter"], "mailer");
        assert_eq!(mailer["constructor"], "crate::Mailer::new()");
        let values: Vec<&str> = mailer["arguments"]
            .as_array()
            .unwrap()
            .iter()
            .map(|a| a["value"].as_str().unwrap())
            .collect();
        assert_eq!(
            values,
            ["@app::Smtp", "\"Blog\"", "%env(int:default(\"80\"):PORT)%"]
        );
        let smtp = m["services"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["id"] == "app::Smtp")
            .unwrap();
        assert_eq!(
            smtp["tags"][0],
            json!({ "name": "t", "priority": 3, "attributes": { "k": "v" } })
        );
        assert_eq!(m["aliases"]["app::Transport"], "app::Smtp");
        let types: Vec<&str> = m["autowiring"]
            .as_array()
            .unwrap()
            .iter()
            .map(|a| a["type"].as_str().unwrap())
            .collect();
        assert!(
            types.contains(&"Arc<dyn app::Transport>") && types.contains(&"Arc<app::Mailer>"),
            "{types:?}"
        );
        assert_eq!(m["parameters"]["kernel.environment"], "dev");
    }
}
