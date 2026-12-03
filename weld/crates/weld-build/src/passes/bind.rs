//! Argument binding (Symfony's `_defaults: { bind: .. }`, `ResolveBindingsPass`).
//!
//! Keys: `"$name"` (argument name), `"Type $name"` (type as written + name) or
//! `"Type"`. Precedence: type and name, then name, then type. Bindings apply to
//! arguments that would otherwise be autowired or are unsupported, and win over
//! autowiring. A binding that matches no argument is an error, as in Symfony.

use super::autowire::resolve_alias;
use super::CompilerPass;
use crate::definition::{ArgKind, Argument, BindValue, ContainerDefinition};
use crate::error::BuildError;
use std::collections::BTreeSet;

pub struct BindPass;

/// A parsed binding key.
struct Key<'a> {
    raw: &'a str,
    ty: Option<String>,
    name: Option<&'a str>,
}

fn parse_key(raw: &str) -> Key<'_> {
    let (ty, name) = match raw.rsplit_once('$') {
        Some((ty, name)) => (ty.trim(), Some(name)),
        None => (raw.trim(), None),
    };
    Key {
        raw,
        ty: (!ty.is_empty()).then(|| normalize(ty)),
        name,
    }
}

/// Type texts compared without whitespace.
fn normalize(ty: &str) -> String {
    ty.chars().filter(|c| !c.is_whitespace()).collect()
}

fn matches(key: &Key, arg: &Argument) -> bool {
    key.name.is_none_or(|n| n == arg.name)
        && key
            .ty
            .as_ref()
            .is_none_or(|t| *t == normalize(&arg.type_text))
}

/// Higher is more specific.
fn rank(key: &Key) -> u8 {
    match (key.ty.is_some(), key.name.is_some()) {
        (true, true) => 3,
        (false, true) => 2,
        _ => 1,
    }
}

impl CompilerPass for BindPass {
    fn name(&self) -> &str {
        "bind"
    }

    fn process(&mut self, c: &mut ContainerDefinition) -> Result<(), Vec<BuildError>> {
        if c.defaults.bind.is_empty() {
            return Ok(());
        }
        let keys: Vec<Key> = c.defaults.bind.keys().map(|k| parse_key(k)).collect();
        let mut used = BTreeSet::new();
        let mut errors = Vec::new();
        let mut updates = Vec::new();
        for def in c.definitions.values() {
            for (i, (_, arg)) in def.all_args().into_iter().enumerate() {
                let optional = match arg.kind {
                    ArgKind::Autowire { .. } | ArgKind::Unsupported => false,
                    ArgKind::OptionalAutowire { .. } => true,
                    _ => continue,
                };
                let Some(key) = keys
                    .iter()
                    .filter(|k| matches(k, arg))
                    .max_by_key(|k| rank(k))
                else {
                    continue;
                };
                used.insert(key.raw);
                match bound_kind(c, &c.defaults.bind[key.raw], optional) {
                    Ok(kind) => updates.push((def.id.clone(), i, kind)),
                    Err(m) => errors.push(BuildError::Config(format!(
                        "A binding for \"{}\" {m}",
                        key.raw
                    ))),
                }
            }
        }
        for key in &keys {
            if !used.contains(key.raw) {
                errors.push(BuildError::Config(format!(
                    "A binding is configured for an argument \"{}\", but no corresponding argument has been found. \
                     It may be unused and should be removed, or it may have a typo.",
                    key.raw
                )));
            }
        }
        for (id, i, kind) in updates {
            c.definitions.get_mut(&id).expect("exists").all_args_mut()[i].kind = kind;
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors)
        }
    }
}

fn bound_kind(
    c: &ContainerDefinition,
    value: &BindValue,
    optional: bool,
) -> Result<ArgKind, String> {
    Ok(match value {
        BindValue::Param(p) => ArgKind::Param(p.clone()),
        BindValue::Env(e) => ArgKind::EnvExpr(e.clone()),
        BindValue::Value(v) => ArgKind::Value(v.clone()),
        BindValue::Expression(e) => ArgKind::Expression {
            source: e.clone(),
            ast: None,
        },
        BindValue::Service(s) => {
            let id = resolve_alias(c, s)
                .or_else(|| c.id_for_class(s).map(str::to_owned))
                .or_else(|| resolve_alias(c, &c.public_id(s)))
                .ok_or_else(|| format!("references a non-existent service \"{s}\"."))?;
            if optional {
                ArgKind::OptionalService(Some(id))
            } else {
                ArgKind::Service(id)
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::definition::{Constructor, Definition, ParamValue, TypeRef};

    fn arg(name: &str, ty: &str, kind: ArgKind) -> Argument {
        Argument {
            name: name.into(),
            type_text: ty.into(),
            kind,
        }
    }

    fn container(binds: &[(&str, BindValue)]) -> ContainerDefinition {
        let mut c = ContainerDefinition::new("app");
        c.add(Definition::new("app::Log", "crate::Log"));
        let mut d = Definition::new("app::A", "crate::A");
        let auto = || ArgKind::Autowire {
            ty: TypeRef::Concrete("crate::Log".into()),
            target: None,
        };
        d.constructor = Constructor::Method {
            name: "new".into(),
            args: vec![
                arg("admin_email", "String", ArgKind::Unsupported),
                arg("logger", "Arc<Log>", auto()),
                arg("audit", "Arc < Log >", auto()),
                arg("limit", "u32", ArgKind::Value(ParamValue::Int(1))),
            ],
        };
        c.add(d);
        c.defaults.bind = binds
            .iter()
            .map(|(k, v)| (k.to_string(), v.clone()))
            .collect();
        c
    }

    fn kinds(c: &ContainerDefinition) -> Vec<ArgKind> {
        c.definitions["app::A"]
            .args()
            .iter()
            .map(|a| a.kind.clone())
            .collect()
    }

    #[test]
    fn binds_by_name_type_and_both_with_precedence() {
        let mut c = container(&[
            ("$admin_email", BindValue::Param("app.admin".into())),
            ("Arc<Log>", BindValue::Service("app::Log".into())),
            (
                "Arc<Log> $audit",
                BindValue::Value(ParamValue::String("x".into())),
            ),
        ]);
        BindPass.process(&mut c).unwrap();
        let k = kinds(&c);
        assert_eq!(k[0], ArgKind::Param("app.admin".into()));
        assert_eq!(k[1], ArgKind::Service("app::Log".into()));
        assert_eq!(k[2], ArgKind::Value(ParamValue::String("x".into())));
        assert_eq!(
            k[3],
            ArgKind::Value(ParamValue::Int(1)),
            "explicit values are not rebound"
        );
    }

    #[test]
    fn unused_and_dangling_bindings_are_errors() {
        let mut c = container(&[("$nope", BindValue::Env("X".into()))]);
        let e = BindPass.process(&mut c).unwrap_err();
        assert!(
            e[0].to_string()
                .contains("argument \"$nope\", but no corresponding argument"),
            "{e:?}"
        );
        let mut c = container(&[("$logger", BindValue::Service("crate::Gone".into()))]);
        let e = BindPass.process(&mut c).unwrap_err();
        assert!(
            e[0].to_string()
                .contains("references a non-existent service \"crate::Gone\""),
            "{e:?}"
        );
    }

    #[test]
    fn service_by_class_path() {
        let mut c = container(&[("$logger", BindValue::Service("crate::Log".into()))]);
        BindPass.process(&mut c).unwrap();
        assert_eq!(kinds(&c)[1], ArgKind::Service("app::Log".into()));
    }
}
