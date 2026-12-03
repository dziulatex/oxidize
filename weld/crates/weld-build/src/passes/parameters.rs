//! Resolves `#[param("name")]` and `#[env("...")]` arguments
//! (Symfony's `ResolveParameterPlaceHoldersPass` + env placeholder validation).

use super::env::parse_env;
use super::CompilerPass;
use crate::definition::{ArgKind, ContainerDefinition, ParamValue};
use crate::error::BuildError;

pub struct ResolveParametersPass;

impl CompilerPass for ResolveParametersPass {
    fn name(&self) -> &str {
        "resolve_parameters"
    }

    fn process(&mut self, c: &mut ContainerDefinition) -> Result<(), Vec<BuildError>> {
        let mut errors = Vec::new();
        let params = c.parameters.clone();
        let crate_name = c.crate_name.clone();
        for def in c.definitions.values_mut() {
            let id = def.id.clone();
            for arg in def.all_args_mut() {
                let resolved = match &arg.kind {
                    ArgKind::Param(name) => match params.get(name) {
                        None => Err(BuildError::ParameterNotFound {
                            service: id.clone(),
                            parameter: name.clone(),
                        }),
                        Some(ParamValue::Env(expr)) => {
                            parse_env(expr, &params, &id, &crate_name).map(ArgKind::Env)
                        }
                        Some(ParamValue::Expression(source)) => Ok(ArgKind::Expression {
                            source: source.clone(),
                            ast: None,
                        }),
                        Some(v) => Ok(ArgKind::Value(v.clone())),
                    },
                    ArgKind::EnvExpr(expr) => {
                        parse_env(expr, &params, &id, &crate_name).map(ArgKind::Env)
                    }
                    _ => continue,
                };
                match resolved {
                    Ok(kind) => arg.kind = kind,
                    Err(e) => errors.push(e),
                }
            }
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::definition::{Argument, Constructor, Definition, EnvCast, EnvStep};

    fn params() -> std::collections::BTreeMap<String, ParamValue> {
        [("port".to_owned(), ParamValue::Int(8080))].into()
    }

    #[test]
    fn pass_resolves_params_and_reports_missing() {
        let mut c = ContainerDefinition::new("app");
        c.parameters = params();
        c.parameters.insert("name".into(), "Blog".into());
        c.parameters
            .insert("env_name".into(), "%env(APP_NAME)%".into());
        let mut d = Definition::new("app::A", "crate::A");
        let arg = |n: &str, kind| Argument {
            name: n.into(),
            type_text: "String".into(),
            kind,
        };
        d.constructor = Constructor::Method {
            name: "new".into(),
            args: vec![
                arg("a", ArgKind::Param("name".into())),
                arg("b", ArgKind::Param("env_name".into())),
                arg("c", ArgKind::EnvExpr("int:PORT".into())),
            ],
        };
        c.add(d.clone());
        ResolveParametersPass.process(&mut c).unwrap();
        let kinds: Vec<_> = c.definitions["app::A"]
            .args()
            .iter()
            .map(|a| a.kind.clone())
            .collect();
        assert_eq!(kinds[0], ArgKind::Value(ParamValue::String("Blog".into())));
        assert!(matches!(&kinds[1], ArgKind::Env(l) if l.name == "APP_NAME"));
        assert!(matches!(&kinds[2], ArgKind::Env(l) if l.cast == EnvCast::Int));

        d.args_mut()[0].kind = ArgKind::Param("missing".into());
        c.add(d);
        let e = ResolveParametersPass.process(&mut c).unwrap_err();
        assert_eq!(
            e[0].to_string(),
            "The service \"app::A\" has a dependency on a non-existent parameter \"missing\"."
        );
    }

    #[test]
    fn env_parameter_with_default() {
        let mut c = ContainerDefinition::new("app");
        c.parameters = params();
        c.parameters
            .insert("p".into(), "%env(int:default:port:PORT)%".into());
        let mut d = Definition::new("app::A", "crate::A");
        d.constructor = Constructor::Method {
            name: "new".into(),
            args: vec![Argument {
                name: "p".into(),
                type_text: "u16".into(),
                kind: ArgKind::Param("p".into()),
            }],
        };
        c.add(d);
        ResolveParametersPass.process(&mut c).unwrap();
        assert!(matches!(&c.definitions["app::A"].args()[0].kind,
            ArgKind::Env(l) if l.cast == EnvCast::Int && l.steps == [EnvStep::Default("8080".into())]));
    }
}
