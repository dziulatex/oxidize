//! Parsing and validation of `%env(...)%` expressions (Symfony's env processors).
//!
//! Syntax: `[cast:][processor:]*NAME`, processors applied right to left as in
//! Symfony. Casts (one, leftmost): `string`, `int`, `float`, `bool`, `json`, `csv`,
//! `url`, `query_string`, `enum:Type`. Processors: `default:param`, `base64`, `file`,
//! `trim`, `resolve`. `::` inside `enum:` type paths is not a separator.

use crate::definition::{EnvCast, EnvLookup, EnvStep, ParamValue};
use crate::error::BuildError;
use std::collections::BTreeMap;

const CASTS: &str = "string, int, float, bool, json, csv, url, query_string, enum";
const PROCESSORS: &str = "default, base64, file, trim, resolve";

/// Splits on `:` but not on `::`.
pub fn split(expr: &str) -> Vec<&str> {
    let bytes = expr.as_bytes();
    let mut parts = Vec::new();
    let mut start = 0;
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b':' {
            if bytes.get(i + 1) == Some(&b':') {
                i += 2;
                continue;
            }
            parts.push(&expr[start..i]);
            start = i + 1;
        }
        i += 1;
    }
    parts.push(&expr[start..]);
    parts
}

/// Parses an expression. `crate_name` turns public ids in `enum:` paths
/// (`blog::Level`) into crate paths (`crate::Level`).
pub fn parse_env(
    expr: &str,
    params: &BTreeMap<String, ParamValue>,
    service: &str,
    crate_name: &str,
) -> Result<EnvLookup, BuildError> {
    let invalid = |why: String| {
        BuildError::Env(format!(
            "Invalid env \"%env({expr})%\" (service \"{service}\"): {why}"
        ))
    };
    let tokens = split(expr);
    let (name, prefixes) = tokens
        .split_last()
        .expect("split yields at least one token");
    if name.is_empty()
        || !name
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
    {
        return Err(BuildError::Env(format!(
            "Invalid env name \"{name}\" in \"%env({expr})%\" (service \"{service}\"): only A-Z, 0-9 and _ are allowed."
        )));
    }
    let mut cast = None;
    let mut steps = Vec::new();
    let mut i = 0;
    while i < prefixes.len() {
        let p = prefixes[i];
        let mut arg = || -> Result<&str, BuildError> {
            i += 1;
            prefixes
                .get(i)
                .copied()
                .filter(|a| !a.is_empty())
                .ok_or_else(|| {
                    invalid(format!(
                        "\"{p}:\" needs an argument, as in \"{p}:value:{name}\"."
                    ))
                })
        };
        let new_cast = match p {
            "string" => Some(EnvCast::String),
            "int" => Some(EnvCast::Int),
            "float" => Some(EnvCast::Float),
            "bool" => Some(EnvCast::Bool),
            "json" => Some(EnvCast::Json),
            "csv" => Some(EnvCast::Csv),
            "url" => Some(EnvCast::Url),
            "query_string" => Some(EnvCast::QueryString),
            "enum" => {
                let ty = arg()?;
                let ty = match ty.strip_prefix(&format!("{crate_name}::")) {
                    Some(rest) => format!("crate::{rest}"),
                    None => ty.to_owned(),
                };
                Some(EnvCast::Enum(ty))
            }
            "default" => {
                let fallback = arg()?;
                let value = params.get(fallback).ok_or_else(|| BuildError::ParameterNotFound {
                    service: service.to_owned(),
                    parameter: fallback.to_owned(),
                })?;
                let value = value.as_fallback().ok_or_else(|| {
                    invalid(format!("the fallback parameter \"{fallback}\" must not itself be an env var."))
                })?;
                steps.push(EnvStep::Default(value));
                None
            }
            "base64" => {
                steps.push(EnvStep::Base64);
                None
            }
            "file" => {
                steps.push(EnvStep::File);
                None
            }
            "trim" => {
                steps.push(EnvStep::Trim);
                None
            }
            "resolve" => {
                steps.push(EnvStep::Resolve);
                None
            }
            other => {
                return Err(BuildError::Env(format!(
                    "Unsupported env var prefix \"{other}\" for env name \"{name}\" (service \"{service}\"). \
                     Casts: {CASTS}; processors: {PROCESSORS}."
                )))
            }
        };
        if let Some(c) = new_cast {
            if cast.is_some() || !steps.is_empty() {
                return Err(invalid(format!(
                    "a single cast (\"{p}:\") is allowed and it must come first."
                )));
            }
            cast = Some(c);
        }
        i += 1;
    }
    steps.reverse();
    Ok(EnvLookup {
        name: (*name).to_owned(),
        cast: cast.unwrap_or(EnvCast::String),
        steps,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn params() -> BTreeMap<String, ParamValue> {
        [
            ("port".to_owned(), ParamValue::Int(8080)),
            ("e".to_owned(), ParamValue::Env("X".into())),
        ]
        .into()
    }

    fn parse(e: &str) -> Result<EnvLookup, BuildError> {
        parse_env(e, &params(), "s", "app")
    }

    #[test]
    fn splits_on_single_colons_only() {
        assert_eq!(
            split("enum:app::m::Level:LEVEL"),
            ["enum", "app::m::Level", "LEVEL"]
        );
        assert_eq!(split("X"), ["X"]);
        assert_eq!(split("int:"), ["int", ""]);
    }

    #[test]
    fn parses_chains_in_application_order() {
        assert_eq!(
            parse("int:trim:file:default:port:PORT").unwrap(),
            EnvLookup {
                name: "PORT".into(),
                cast: EnvCast::Int,
                steps: vec![
                    EnvStep::Default("8080".into()),
                    EnvStep::File,
                    EnvStep::Trim
                ],
            }
        );
        assert_eq!(parse("HOME").unwrap().cast, EnvCast::String);
        assert_eq!(
            parse("enum:app::m::Level:L").unwrap().cast,
            EnvCast::Enum("crate::m::Level".into())
        );
        assert_eq!(
            parse("enum:std::cmp::Ordering:L").unwrap().cast,
            EnvCast::Enum("std::cmp::Ordering".into())
        );
        for (e, c) in [
            ("float:X", EnvCast::Float),
            ("json:X", EnvCast::Json),
            ("csv:X", EnvCast::Csv),
            ("url:X", EnvCast::Url),
            ("query_string:X", EnvCast::QueryString),
        ] {
            assert_eq!(parse(e).unwrap().cast, c);
        }
        assert_eq!(
            parse("resolve:base64:X").unwrap().steps,
            [EnvStep::Base64, EnvStep::Resolve]
        );
    }

    #[test]
    fn rejects_bad_chains() {
        let msg = |e: &str| parse(e).unwrap_err().to_string();
        assert!(msg("yaml:X").starts_with("Unsupported env var prefix \"yaml\" for env name \"X\""));
        assert!(msg("int:bool:X").contains("single cast"));
        assert!(msg("trim:int:X").contains("must come first"));
        assert!(msg("default:X").contains("needs an argument"));
        assert!(
            msg("default::X").contains("Invalid env name"),
            "`::` is not a separator"
        );
        assert!(msg("enum:X").contains("needs an argument"));
        assert_eq!(
            msg("default:nope:X"),
            "The service \"s\" has a dependency on a non-existent parameter \"nope\"."
        );
        assert!(msg("default:e:X").contains("must not itself be an env var"));
        assert!(msg("int:").contains("Invalid env name"));
        assert!(msg("lower-case").contains("Invalid env name"));
    }

    fn cast_strategy() -> impl Strategy<Value = Option<(&'static str, EnvCast)>> {
        prop::option::of(prop_oneof![
            Just(("string:", EnvCast::String)),
            Just(("int:", EnvCast::Int)),
            Just(("float:", EnvCast::Float)),
            Just(("bool:", EnvCast::Bool)),
            Just(("json:", EnvCast::Json)),
            Just(("csv:", EnvCast::Csv)),
            Just(("url:", EnvCast::Url)),
            Just(("query_string:", EnvCast::QueryString)),
            Just(("enum:app::Level:", EnvCast::Enum("crate::Level".into()))),
        ])
    }

    fn step_strategy() -> impl Strategy<Value = (&'static str, EnvStep)> {
        prop_oneof![
            Just(("default:port:", EnvStep::Default("8080".into()))),
            Just(("base64:", EnvStep::Base64)),
            Just(("file:", EnvStep::File)),
            Just(("trim:", EnvStep::Trim)),
            Just(("resolve:", EnvStep::Resolve)),
        ]
    }

    proptest! {
        /// Any valid chain parses back to its components, steps reversed into
        /// application order.
        #[test]
        fn chain_roundtrip(
            cast in cast_strategy(),
            steps in prop::collection::vec(step_strategy(), 0..5),
            name in "[A-Z_][A-Z0-9_]{0,12}",
        ) {
            let mut expr = String::new();
            if let Some((text, _)) = &cast {
                expr.push_str(text);
            }
            for (text, _) in &steps {
                expr.push_str(text);
            }
            expr.push_str(&name);
            let l = parse(&expr).unwrap();
            prop_assert_eq!(l.name, name);
            prop_assert_eq!(l.cast, cast.map_or(EnvCast::String, |c| c.1));
            let expected: Vec<EnvStep> = steps.into_iter().rev().map(|s| s.1).collect();
            prop_assert_eq!(l.steps, expected);
        }
    }
}
