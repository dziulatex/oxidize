//! Parses, resolves and folds every expression argument (Symfony compiles DI
//! expressions in `PhpDumper`; Weld resolves them here and the dumper emits Rust).
//! Runs before the circular-reference check and the removal of unused services,
//! so `service(..)` references count for both.

use super::CompilerPass;
use crate::definition::{ArgKind, ContainerDefinition};
use crate::error::BuildError;
use crate::expression::resolve::{resolve, Context};

pub struct ExpressionPass;

impl CompilerPass for ExpressionPass {
    fn name(&self) -> &str {
        "expressions"
    }

    fn process(&mut self, c: &mut ContainerDefinition) -> Result<(), Vec<BuildError>> {
        let mut errors = Vec::new();
        let mut updates = Vec::new();
        for def in c.definitions.values() {
            let ctx = Context::new(c, &def.id);
            for (i, (method, arg)) in def.all_args().into_iter().enumerate() {
                let ArgKind::Expression { source, ast: None } = &arg.kind else {
                    continue;
                };
                match resolve(&ctx, source) {
                    Ok(ast) => updates.push((def.id.clone(), i, source.clone(), ast)),
                    Err(BuildError::Expression(m)) => errors.push(BuildError::Expression(format!(
                        "{m} Argument \"{}\" of method \"{method}\".",
                        arg.name
                    ))),
                    Err(e) => errors.push(e),
                }
            }
        }
        for (id, i, source, ast) in updates {
            c.definitions.get_mut(&id).expect("exists").all_args_mut()[i].kind =
                ArgKind::Expression {
                    source,
                    ast: Some(Box::new(ast)),
                };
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
    use crate::definition::{Argument, Constructor, Definition};
    use crate::expression::Expr;

    fn container(source: &str) -> ContainerDefinition {
        let mut c = ContainerDefinition::new("app");
        c.add(Definition::new("app::Mailer", "crate::Mailer"));
        let mut d = Definition::new("app::A", "crate::A");
        d.constructor = Constructor::Method {
            name: "new".into(),
            args: vec![Argument {
                name: "x".into(),
                type_text: "String".into(),
                kind: ArgKind::Expression {
                    source: source.into(),
                    ast: None,
                },
            }],
        };
        c.add(d);
        c
    }

    #[test]
    fn resolves_and_records_service_edges() {
        let mut c = container("service('app::Mailer').name()");
        ExpressionPass.process(&mut c).unwrap();
        let d = &c.definitions["app::A"];
        assert!(
            matches!(&d.args()[0].kind, ArgKind::Expression { ast: Some(a), .. }
            if matches!(&**a, Expr::GetAttr { object, .. } if **object == Expr::Service("app::Mailer".into())))
        );
        assert_eq!(d.service_refs(), ["app::Mailer"]);
    }

    #[test]
    fn errors_name_the_argument() {
        let mut c = container("nope()");
        let e = ExpressionPass.process(&mut c).unwrap_err()[0].to_string();
        assert_eq!(
            e,
            "The function \"nope\" does not exist around position 1 for expression `nope()`. (service \"app::A\") Argument \"x\" of method \"new()\"."
        );
        let mut c = container("service('app::Gone')");
        let e = ExpressionPass.process(&mut c).unwrap_err()[0].to_string();
        assert_eq!(
            e,
            "The service \"app::A\" has a dependency on a non-existent service \"app::Gone\"."
        );
    }
}

#[cfg(test)]
mod pipeline_tests {
    use crate::{ContainerBuilder, MemTree};

    fn compile(src: &str) -> Result<crate::Compiled, crate::BuildErrors> {
        ContainerBuilder::new()
            .crate_name("app")
            .scan_tree(MemTree::default().with("lib.rs", src))
            .compile()
    }

    #[test]
    fn expression_edges_take_part_in_cycle_detection() {
        let e = compile(
            r#"
            pub struct A; #[service(public = true)] impl A { fn new(#[autowire(expression = "service('app::B')")] b: std::sync::Arc<B>) -> Self { A } }
            pub struct B; #[service] impl B { fn new(a: std::sync::Arc<A>) -> Self { B } }
            "#,
        )
        .expect_err("cycle");
        assert!(e.to_string().contains("Circular reference detected for service \"app::A\", path: \"app::A -> app::B -> app::A\"."), "{e}");
    }

    #[test]
    fn expression_parameters_and_bindings_compile() {
        let compiled = ContainerBuilder::new()
            .crate_name("app")
            .parameter("n", 2)
            .parameter("double", "@=parameter('n') * 2")
            .bind("$label", crate::BindValue::Expression("'x' ~ parameter('double')".into()))
            .scan_tree(MemTree::default().with(
                "lib.rs",
                r#"pub struct A; #[service(public = true)] impl A { fn new(#[param("double")] d: u8, label: String) -> Self { A } }"#,
            ))
            .compile()
            .unwrap();
        assert!(compiled.code.contains("crate::A::new(\n            4,\n            ::core::convert::Into::into(\"x4\"),\n        )"), "{}", compiled.code);
    }
}
