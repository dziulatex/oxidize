//! Resolution of functions and variables, and constant folding.

use super::ast::{BinOp, Expr};
use super::fold::{equal, fold_binary, fold_unary, is_const, truthy};
use super::{parse, SyntaxError};
use crate::definition::{ContainerDefinition, ParamValue};
use crate::error::BuildError;
use crate::passes::autowire::resolve_alias;
use crate::passes::env::parse_env;
use std::collections::BTreeMap;

/// What resolution needs to know about the container.
pub struct Context<'a> {
    pub container: &'a ContainerDefinition,
    /// The service whose argument holds the expression (for messages).
    pub service: &'a str,
    /// Getter name → service id, so `container.mailer()` counts as a reference.
    pub getters: BTreeMap<String, String>,
}

impl<'a> Context<'a> {
    pub fn new(container: &'a ContainerDefinition, service: &'a str) -> Self {
        let getters = crate::dumper::getter_names(container)
            .into_iter()
            .map(|(id, g)| (g, id.to_owned()))
            .collect();
        Context {
            container,
            service,
            getters,
        }
    }
}

/// Parses and resolves `source`; errors carry Symfony-like messages.
pub fn resolve(ctx: &Context, source: &str) -> Result<Expr, BuildError> {
    resolve_with_stack(ctx, source, &mut Vec::new())
}

fn resolve_with_stack(
    ctx: &Context,
    source: &str,
    stack: &mut Vec<String>,
) -> Result<Expr, BuildError> {
    let syntax = |e: SyntaxError| {
        BuildError::Expression(format!(
            "{} (service \"{}\")",
            e.render(source),
            ctx.service
        ))
    };
    let tree = parse(source).map_err(syntax)?;
    let mut r = Resolver { ctx, source, stack };
    r.node(tree)
}

struct Resolver<'c, 'a, 's> {
    ctx: &'c Context<'a>,
    source: &'c str,
    stack: &'s mut Vec<String>,
}

impl Resolver<'_, '_, '_> {
    fn at(&self, message: String, pos: usize) -> BuildError {
        let e = SyntaxError { message, pos };
        BuildError::Expression(format!(
            "{} (service \"{}\")",
            e.render(self.source),
            self.ctx.service
        ))
    }

    fn node(&mut self, e: Expr) -> Result<Expr, BuildError> {
        let b = |e: Expr| Box::new(e);
        Ok(match e {
            Expr::Name { name, pos } => match name.as_str() {
                "container" => Expr::Container,
                _ => return Err(self.at(format!("Variable \"{name}\" is not valid"), pos)),
            },
            Expr::Function { name, args, pos } => {
                let args = args
                    .into_iter()
                    .map(|a| self.node(a))
                    .collect::<Result<Vec<_>, _>>()?;
                self.function(&name, args, pos)?
            }
            Expr::Array(items) => Expr::Array(
                items
                    .into_iter()
                    .map(|i| self.node(i))
                    .collect::<Result<_, _>>()?,
            ),
            Expr::Hash(pairs) => Expr::Hash(
                pairs
                    .into_iter()
                    .map(|(k, v)| Ok((self.node(k)?, self.node(v)?)))
                    .collect::<Result<_, BuildError>>()?,
            ),
            Expr::Unary { op, expr } => fold_unary(op, self.node(*expr)?),
            Expr::Binary {
                op: op @ (BinOp::In | BinOp::NotIn),
                left,
                right,
            } if matches!(
                *right,
                Expr::Binary {
                    op: BinOp::Range,
                    ..
                }
            ) =>
            {
                // `x in a..b` with a runtime `x` stays a range check instead of a vector.
                let l = self.node(*left)?;
                let Expr::Binary {
                    left: lo,
                    right: hi,
                    ..
                } = *right
                else {
                    unreachable!()
                };
                let (lo, hi) = (self.node(*lo)?, self.node(*hi)?);
                if is_const(&l) {
                    let r = fold_binary(BinOp::Range, lo, hi).map_err(|m| self.at(m, 1))?;
                    fold_binary(op, l, r).map_err(|m| self.at(m, 1))?
                } else {
                    let range = Expr::Binary {
                        op: BinOp::Range,
                        left: b(lo),
                        right: b(hi),
                    };
                    Expr::Binary {
                        op,
                        left: b(l),
                        right: b(range),
                    }
                }
            }
            Expr::Binary { op, left, right } => {
                let (l, r) = (self.node(*left)?, self.node(*right)?);
                fold_binary(op, l, r).map_err(|m| self.at(m, 1))?
            }
            Expr::Conditional {
                cond,
                then,
                otherwise,
            } => {
                let cond = self.node(*cond)?;
                let then = then.map(|t| self.node(*t)).transpose()?;
                let otherwise = self.node(*otherwise)?;
                match (truthy(&cond), then) {
                    (Some(true), Some(t)) => t,
                    (Some(true), None) => cond,
                    (Some(false), _) => otherwise,
                    (None, then) => Expr::Conditional {
                        cond: b(cond),
                        then: then.map(b),
                        otherwise: b(otherwise),
                    },
                }
            }
            Expr::GetAttr {
                object,
                name,
                args,
                nullsafe,
            } => {
                let object = self.node(*object)?;
                let args = args
                    .map(|a| {
                        a.into_iter()
                            .map(|x| self.node(x))
                            .collect::<Result<Vec<_>, _>>()
                    })
                    .transpose()?;
                match (&object, &args) {
                    (Expr::Container, Some(a))
                        if a.is_empty() && self.ctx.getters.contains_key(&name) =>
                    {
                        Expr::Service(self.ctx.getters[&name].clone())
                    }
                    _ => Expr::GetAttr {
                        object: b(object),
                        name,
                        args,
                        nullsafe,
                    },
                }
            }
            Expr::Index { object, index } => {
                let (object, index) = (self.node(*object)?, self.node(*index)?);
                match (&object, &index) {
                    (Expr::Array(items), Expr::Int(i))
                        if *i >= 0 && (*i as usize) < items.len() =>
                    {
                        items[*i as usize].clone()
                    }
                    (Expr::Hash(pairs), k) if is_const(k) => {
                        match pairs.iter().find(|(pk, _)| equal(pk, k) == Some(true)) {
                            Some((_, v)) => v.clone(),
                            None => Expr::Index {
                                object: b(object),
                                index: b(index),
                            },
                        }
                    }
                    _ => Expr::Index {
                        object: b(object),
                        index: b(index),
                    },
                }
            }
            other => other,
        })
    }

    fn function(&mut self, name: &str, args: Vec<Expr>, pos: usize) -> Result<Expr, BuildError> {
        const KNOWN: &[&str] = &["service", "parameter", "env", "constant"];
        if name == "arg" {
            return Err(self.at(
                "The function \"arg\" is not available here: Weld expressions are evaluated when a service is built, outside any service closure".into(),
                pos,
            ));
        }
        if !KNOWN.contains(&name) {
            return Err(self.at(format!("The function \"{name}\" does not exist"), pos));
        }
        let text = match args.as_slice() {
            [Expr::Str(s)] => s.clone(),
            [_] => {
                return Err(self.at(
                    format!("The function \"{name}\" expects a constant string argument"),
                    pos,
                ))
            }
            _ => {
                return Err(self.at(
                    format!(
                        "The function \"{name}\" expects exactly 1 argument, {} given",
                        args.len()
                    ),
                    pos,
                ))
            }
        };
        let c = self.ctx.container;
        let svc = self.ctx.service;
        match name {
            "service" => {
                let id = resolve_alias(c, &text)
                    .or_else(|| c.id_for_class(&text).map(str::to_owned))
                    .ok_or_else(|| {
                        BuildError::Config(format!("The service \"{svc}\" has a dependency on a non-existent service \"{text}\"."))
                    })?;
                Ok(Expr::Service(id))
            }
            "parameter" => match c.parameters.get(&text) {
                None => Err(BuildError::ParameterNotFound {
                    service: svc.to_owned(),
                    parameter: text,
                }),
                Some(ParamValue::String(s)) => Ok(Expr::Str(s.clone())),
                Some(ParamValue::Int(n)) => Ok(Expr::Int(*n)),
                Some(ParamValue::Float(f)) => Ok(Expr::Float(*f)),
                Some(ParamValue::Bool(v)) => Ok(Expr::Bool(*v)),
                Some(ParamValue::Env(e)) => {
                    Ok(Expr::Env(parse_env(e, &c.parameters, svc, &c.crate_name)?))
                }
                Some(ParamValue::Expression(src)) => {
                    if self.stack.contains(&text) {
                        self.stack.push(text.clone());
                        return Err(BuildError::Config(format!(
                            "Circular reference detected for parameter \"{}\" (\"{}\").",
                            self.stack[0],
                            self.stack.join("\" > \"")
                        )));
                    }
                    self.stack.push(text);
                    let src = src.clone();
                    let e = resolve_with_stack(self.ctx, &src, self.stack)?;
                    self.stack.pop();
                    Ok(e)
                }
            },
            "env" => {
                let lookup = parse_env(&text, &c.parameters, svc, &c.crate_name)?;
                Ok(Expr::Env(lookup))
            }
            _ => {
                let path = match text.strip_prefix(&format!("{}::", c.crate_name)) {
                    Some(rest) => format!("crate::{rest}"),
                    None => text,
                };
                Ok(Expr::Constant(path))
            }
        }
    }
}
