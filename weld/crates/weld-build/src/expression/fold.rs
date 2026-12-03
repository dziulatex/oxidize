//! Constant folding (with PHP-like semantics where they matter) and validation of
//! `matches` patterns.

use super::ast::{BinOp, Expr, UnaryOp};

pub fn is_const(e: &Expr) -> bool {
    match e {
        Expr::Null | Expr::Bool(_) | Expr::Int(_) | Expr::Float(_) | Expr::Str(_) => true,
        Expr::Array(items) => items.iter().all(is_const),
        Expr::Hash(pairs) => pairs.iter().all(|(k, v)| is_const(k) && is_const(v)),
        _ => false,
    }
}

/// Truthiness of a constant (PHP rules); `None` when not constant.
pub fn truthy(e: &Expr) -> Option<bool> {
    Some(match e {
        Expr::Null => false,
        Expr::Bool(b) => *b,
        Expr::Int(n) => *n != 0,
        Expr::Float(f) => *f != 0.0,
        Expr::Str(s) => !(s.is_empty() || s == "0"),
        Expr::Array(items) if is_const(e) => !items.is_empty(),
        Expr::Hash(pairs) if is_const(e) => !pairs.is_empty(),
        _ => return None,
    })
}

fn number(e: &Expr) -> Option<f64> {
    match e {
        Expr::Int(n) => Some(*n as f64),
        Expr::Float(f) => Some(*f),
        _ => None,
    }
}

/// Strict equality of constants (numbers compare across int/float).
pub fn equal(a: &Expr, b: &Expr) -> Option<bool> {
    if !is_const(a) || !is_const(b) {
        return None;
    }
    Some(match (number(a), number(b)) {
        (Some(x), Some(y)) => x == y,
        _ => a == b,
    })
}

/// String form for `~` (PHP's conversion: `true` → "1", `false`/`null` → "").
fn text(e: &Expr) -> Option<String> {
    Some(match e {
        Expr::Str(s) => s.clone(),
        Expr::Int(n) => n.to_string(),
        Expr::Float(f) => f.to_string(),
        Expr::Bool(true) => "1".into(),
        Expr::Bool(false) | Expr::Null => String::new(),
        _ => return None,
    })
}

pub fn fold_unary(op: UnaryOp, e: Expr) -> Expr {
    match (op, &e) {
        (UnaryOp::Not, _) if truthy(&e).is_some() => Expr::Bool(!truthy(&e).unwrap()),
        (UnaryOp::Neg, Expr::Int(n)) if n.checked_neg().is_some() => Expr::Int(-n),
        (UnaryOp::Neg, Expr::Float(f)) => Expr::Float(-f),
        (UnaryOp::Plus, Expr::Int(_) | Expr::Float(_)) => e,
        _ => Expr::Unary {
            op,
            expr: Box::new(e),
        },
    }
}

/// Folds `l op r` when both sides are constants; validates `matches` patterns.
pub fn fold_binary(op: BinOp, l: Expr, r: Expr) -> Result<Expr, String> {
    use BinOp::*;
    if op == Matches {
        let Expr::Str(pattern) = &r else {
            return Err("The right side of \"matches\" must be a constant string".into());
        };
        let regex = pcre_to_regex(pattern)?;
        if let Expr::Str(subject) = &l {
            let re = regex::Regex::new(&regex)
                .map_err(|e| format!("Invalid regular expression \"{pattern}\": {e}"))?;
            return Ok(Expr::Bool(re.is_match(subject)));
        }
        return Ok(Expr::Binary {
            op,
            left: Box::new(l),
            right: Box::new(Expr::Str(pattern.clone())),
        });
    }
    let keep = |l: Expr, r: Expr| {
        Ok(Expr::Binary {
            op,
            left: Box::new(l),
            right: Box::new(r),
        })
    };
    if op == Coalesce {
        return match l {
            Expr::Null => Ok(r),
            l if is_const(&l) => Ok(l),
            l => keep(l, r),
        };
    }
    if !is_const(&l) || !is_const(&r) {
        // `false and x` / `true or x` short-circuit even when `x` is not constant.
        return match (op, truthy(&l)) {
            (And, Some(false)) => Ok(Expr::Bool(false)),
            (Or, Some(true)) => Ok(Expr::Bool(true)),
            _ => keep(l, r),
        };
    }
    let overflow = || "Integer overflow in a constant expression".to_owned();
    Ok(match (op, &l, &r) {
        (Or, _, _) => Expr::Bool(truthy(&l).unwrap() || truthy(&r).unwrap()),
        (And, _, _) => Expr::Bool(truthy(&l).unwrap() && truthy(&r).unwrap()),
        (Eq | Identical, _, _) => Expr::Bool(equal(&l, &r).unwrap()),
        (NotEq | NotIdentical, _, _) => Expr::Bool(!equal(&l, &r).unwrap()),
        (Concat, _, _) => match (text(&l), text(&r)) {
            (Some(a), Some(b)) => Expr::Str(a + &b),
            _ => return keep(l, r),
        },
        (Add | Sub | Mul | Mod | BitOr | BitXor | BitAnd, Expr::Int(a), Expr::Int(b)) => Expr::Int(
            match op {
                Add => a.checked_add(*b),
                Sub => a.checked_sub(*b),
                Mul => a.checked_mul(*b),
                Mod if *b == 0 => return Err("Modulo by zero".into()),
                Mod => a.checked_rem(*b),
                BitOr => Some(a | b),
                BitXor => Some(a ^ b),
                _ => Some(a & b),
            }
            .ok_or_else(overflow)?,
        ),
        (Div, _, _) if number(&r) == Some(0.0) => return Err("Division by zero".into()),
        (Div, Expr::Int(a), Expr::Int(b)) if a % b == 0 => {
            Expr::Int(a.checked_div(*b).ok_or_else(overflow)?)
        }
        (Pow, Expr::Int(a), Expr::Int(b)) if *b >= 0 => Expr::Int(
            u32::try_from(*b)
                .ok()
                .and_then(|e| a.checked_pow(e))
                .ok_or_else(overflow)?,
        ),
        (Add | Sub | Mul | Div | Pow, _, _) => match (number(&l), number(&r)) {
            (Some(a), Some(b)) => Expr::Float(match op {
                Add => a + b,
                Sub => a - b,
                Mul => a * b,
                Div => a / b,
                _ => a.powf(b),
            }),
            _ => return keep(l, r),
        },
        (Lt | Gt | Le | Ge, _, _) => {
            let ord = match (number(&l), number(&r), &l, &r) {
                (Some(a), Some(b), _, _) => a.partial_cmp(&b),
                (_, _, Expr::Str(a), Expr::Str(b)) => Some(a.cmp(b)),
                _ => return keep(l, r),
            };
            let Some(ord) = ord else { return keep(l, r) };
            Expr::Bool(match op {
                Lt => ord.is_lt(),
                Gt => ord.is_gt(),
                Le => ord.is_le(),
                _ => ord.is_ge(),
            })
        }
        (Range, Expr::Int(a), Expr::Int(b)) if b.saturating_sub(*a) <= 10_000 => {
            Expr::Array((*a..=*b).map(Expr::Int).collect())
        }
        (In | NotIn, _, Expr::Array(items)) => {
            let found = items.iter().any(|i| equal(i, &l) == Some(true));
            Expr::Bool(found == (op == In))
        }
        (Contains | StartsWith | EndsWith, Expr::Str(a), Expr::Str(b)) => Expr::Bool(match op {
            Contains => a.contains(b.as_str()),
            StartsWith => a.starts_with(b.as_str()),
            _ => a.ends_with(b.as_str()),
        }),
        _ => return keep(l, r),
    })
}

/// `/pattern/flags` (PCRE with delimiters, as Symfony expects) → Rust regex syntax.
pub fn pcre_to_regex(pattern: &str) -> Result<String, String> {
    let bad = || {
        format!("Invalid regular expression \"{pattern}\": expected a delimited pattern such as \"/^a.c$/i\"")
    };
    let delim = pattern
        .chars()
        .next()
        .filter(|c| !c.is_alphanumeric() && !c.is_whitespace() && *c != '\\')
        .ok_or_else(bad)?;
    let close = match delim {
        '(' => ')',
        '{' => '}',
        '[' => ']',
        '<' => '>',
        d => d,
    };
    let end = pattern.rfind(close).filter(|e| *e > 0).ok_or_else(bad)?;
    let body = &pattern[delim.len_utf8()..end];
    let mut flags = String::new();
    for f in pattern[end + close.len_utf8()..].chars() {
        match f {
            'i' | 'm' | 's' | 'x' => flags.push(f),
            'u' => {}
            other => {
                return Err(format!(
                    "Invalid regular expression \"{pattern}\": unsupported modifier \"{other}\""
                ))
            }
        }
    }
    let regex = if flags.is_empty() {
        body.to_owned()
    } else {
        format!("(?{flags}){body}")
    };
    regex::Regex::new(&regex)
        .map_err(|e| format!("Invalid regular expression \"{pattern}\": {e}"))?;
    Ok(regex)
}
