//! Rust code for resolved expressions. The result is an expression evaluated inside
//! a `ContainerServices` method, so `self` is the container.

use super::ast::{BinOp, Expr, UnaryOp};

/// What code generation needs from the dumper.
pub trait Emitter {
    /// Getter method name of a service id.
    fn getter(&self, id: &str) -> String;
    /// Code reading an env variable through its processor chain.
    fn env(&self, lookup: &crate::definition::EnvLookup) -> String;
}

/// Code for an expression used as an argument. String results are passed through
/// `Into::into`, so they fit `String`, `&'static str`, `Arc<str>`, ...
pub fn emit_argument(e: &Expr, em: &dyn Emitter) -> String {
    let code = emit(e, em);
    if is_stringy(e) {
        format!("::core::convert::Into::into({code})")
    } else {
        code
    }
}

/// Whether the value is certainly a string literal or a concatenation.
fn is_stringy(e: &Expr) -> bool {
    match e {
        Expr::Str(_)
        | Expr::Binary {
            op: BinOp::Concat, ..
        } => true,
        Expr::Conditional {
            cond,
            then,
            otherwise,
        } => is_stringy(then.as_deref().unwrap_or(cond)) && is_stringy(otherwise),
        _ => false,
    }
}

fn list(items: &[Expr], em: &dyn Emitter) -> String {
    items
        .iter()
        .map(|i| emit(i, em))
        .collect::<Vec<_>>()
        .join(", ")
}

pub fn emit(e: &Expr, em: &dyn Emitter) -> String {
    match e {
        Expr::Null => "::core::option::Option::None".into(),
        Expr::Bool(b) => b.to_string(),
        Expr::Int(n) if *n < 0 => format!("({n})"),
        Expr::Int(n) => n.to_string(),
        Expr::Float(f) => crate::dumper::float_literal(*f),
        Expr::Str(s) => format!("{s:?}"),
        Expr::Array(items) => format!("::std::vec![{}]", list(items, em)),
        Expr::Hash(pairs) => {
            let items: Vec<String> = pairs
                .iter()
                .map(|(k, v)| format!("({}, {})", emit(k, em), emit(v, em)))
                .collect();
            format!("::std::collections::BTreeMap::from([{}])", items.join(", "))
        }
        Expr::Service(id) => format!("self.{}()", em.getter(id)),
        Expr::Env(l) => em.env(l),
        Expr::Constant(p) => p.clone(),
        Expr::Container => "self".into(),
        Expr::Unary { op, expr } => {
            let inner = emit(expr, em);
            match op {
                UnaryOp::Not => format!("(!::weld::expr::truthy(&{inner}))"),
                UnaryOp::Neg => format!("(-{inner})"),
                UnaryOp::Plus => inner,
            }
        }
        Expr::Binary { op, left, right } => binary(*op, left, right, em),
        Expr::Conditional {
            cond,
            then,
            otherwise,
        } => {
            let c = emit(cond, em);
            // Both branches as `String` when they are strings, so their types agree.
            let o = if is_stringy(e) {
                format!("::std::string::String::from({})", emit(otherwise, em))
            } else {
                emit(otherwise, em)
            };
            match then {
                Some(t) => {
                    let t = if is_stringy(e) {
                        format!("::std::string::String::from({})", emit(t, em))
                    } else {
                        emit(t, em)
                    };
                    format!("(if ::weld::expr::truthy(&{c}) {{ {t} }} else {{ {o} }})")
                }
                None => {
                    let c = if is_stringy(e) {
                        format!("::std::string::String::from({c})")
                    } else {
                        c
                    };
                    format!("{{ let value = {c}; if ::weld::expr::truthy(&value) {{ value }} else {{ {o} }} }}")
                }
            }
        }
        Expr::GetAttr {
            object,
            name,
            args,
            nullsafe,
        } => {
            let obj = emit(object, em);
            let access = match args {
                Some(a) => format!("{name}({})", list(a, em)),
                None => format!("{name}.clone()"),
            };
            if *nullsafe {
                format!("{obj}.as_ref().map(|value| value.{access})")
            } else {
                format!("{obj}.{access}")
            }
        }
        Expr::Index { object, index } => {
            format!("{}[{}].clone()", emit(object, em), emit(index, em))
        }
        // Unresolved nodes never reach code generation (resolution replaces them).
        Expr::Name { name, .. } => panic!("weld: unresolved variable {name}"),
        Expr::Function { name, .. } => panic!("weld: unresolved function {name}"),
    }
}

fn binary(op: BinOp, left: &Expr, right: &Expr, em: &dyn Emitter) -> String {
    use BinOp::*;
    let l = emit(left, em);
    let r = emit(right, em);
    let range = |e: &Expr| match e {
        Expr::Binary {
            op: Range,
            left,
            right,
        } => Some(format!("({}..={})", emit(left, em), emit(right, em))),
        _ => None,
    };
    match op {
        Or => format!("(::weld::expr::truthy(&{l}) || ::weld::expr::truthy(&{r}))"),
        And => format!("(::weld::expr::truthy(&{l}) && ::weld::expr::truthy(&{r}))"),
        Eq | Identical => format!("({l} == {r})"),
        NotEq | NotIdentical => format!("({l} != {r})"),
        Lt => format!("({l} < {r})"),
        Gt => format!("({l} > {r})"),
        Le => format!("({l} <= {r})"),
        Ge => format!("({l} >= {r})"),
        BitOr => format!("({l} | {r})"),
        BitXor => format!("({l} ^ {r})"),
        BitAnd => format!("({l} & {r})"),
        Add => format!("({l} + {r})"),
        Sub => format!("({l} - {r})"),
        Mul => format!("({l} * {r})"),
        Div => format!("({l} / {r})"),
        Mod => format!("({l} % {r})"),
        Pow => format!("{l}.pow({r})"),
        Concat => format!("::std::format!(\"{{}}{{}}\", {l}, {r})"),
        Range => format!("({l}..={r}).collect::<::std::vec::Vec<_>>()"),
        In | NotIn => {
            let haystack = range(right).unwrap_or(r);
            let neg = if op == NotIn { "!" } else { "" };
            format!("({neg}{haystack}.contains(&{l}))")
        }
        Contains => format!("{l}.contains(&*{r})"),
        StartsWith => format!("{l}.starts_with(&*{r})"),
        EndsWith => format!("{l}.ends_with(&*{r})"),
        Matches => {
            let Expr::Str(pattern) = right else {
                panic!("weld: matches needs a constant pattern")
            };
            let regex = super::fold::pcre_to_regex(pattern).expect("validated during resolution");
            format!(
                "{{ static RE: ::std::sync::OnceLock<::weld::expr::Regex> = ::std::sync::OnceLock::new(); \
                 RE.get_or_init(|| ::weld::expr::Regex::new({regex:?}).expect(\"validated at build time\")).is_match(&{l}) }}"
            )
        }
        Coalesce => format!("{l}.unwrap_or_else(|| {r})"),
    }
}
