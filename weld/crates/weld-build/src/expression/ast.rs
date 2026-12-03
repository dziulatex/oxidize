//! Expression syntax tree and its printer (minimal parentheses, so that printing
//! and re-parsing exercises precedence and associativity).

use crate::definition::EnvLookup;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnaryOp {
    Not,
    Neg,
    Plus,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinOp {
    Or,
    And,
    BitOr,
    BitXor,
    BitAnd,
    Eq,
    Identical,
    NotEq,
    NotIdentical,
    Lt,
    Gt,
    Le,
    Ge,
    In,
    NotIn,
    Matches,
    Contains,
    StartsWith,
    EndsWith,
    Range,
    Add,
    Sub,
    Concat,
    Mul,
    Div,
    Mod,
    Pow,
    Coalesce,
}

impl BinOp {
    /// Symfony's operator table (plus `??`, below `or`).
    pub const ALL: &'static [(&'static str, BinOp, u16)] = &[
        ("??", BinOp::Coalesce, 6),
        ("or", BinOp::Or, 10),
        ("||", BinOp::Or, 10),
        ("and", BinOp::And, 15),
        ("&&", BinOp::And, 15),
        ("|", BinOp::BitOr, 16),
        ("^", BinOp::BitXor, 17),
        ("&", BinOp::BitAnd, 18),
        ("===", BinOp::Identical, 20),
        ("!==", BinOp::NotIdentical, 20),
        ("==", BinOp::Eq, 20),
        ("!=", BinOp::NotEq, 20),
        ("<=", BinOp::Le, 20),
        (">=", BinOp::Ge, 20),
        ("<", BinOp::Lt, 20),
        (">", BinOp::Gt, 20),
        ("not in", BinOp::NotIn, 20),
        ("in", BinOp::In, 20),
        ("matches", BinOp::Matches, 20),
        ("contains", BinOp::Contains, 20),
        ("starts with", BinOp::StartsWith, 20),
        ("ends with", BinOp::EndsWith, 20),
        ("..", BinOp::Range, 25),
        ("+", BinOp::Add, 30),
        ("-", BinOp::Sub, 30),
        ("~", BinOp::Concat, 40),
        ("*", BinOp::Mul, 60),
        ("/", BinOp::Div, 60),
        ("%", BinOp::Mod, 60),
        ("**", BinOp::Pow, 200),
    ];

    pub fn lookup(text: &str) -> Option<(BinOp, u16)> {
        Self::ALL
            .iter()
            .find(|(t, _, _)| *t == text)
            .map(|(_, op, p)| (*op, *p))
    }

    /// Canonical spelling and precedence.
    pub fn info(self) -> (&'static str, u16) {
        let (t, _, p) = Self::ALL
            .iter()
            .find(|(_, op, _)| *op == self)
            .expect("listed");
        (t, *p)
    }

    pub fn right_assoc(self) -> bool {
        self == BinOp::Pow
    }
}

impl UnaryOp {
    pub const NOT_PRECEDENCE: u16 = 50;
    pub const SIGN_PRECEDENCE: u16 = 500;

    pub fn precedence(self) -> u16 {
        match self {
            UnaryOp::Not => Self::NOT_PRECEDENCE,
            UnaryOp::Neg | UnaryOp::Plus => Self::SIGN_PRECEDENCE,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Expr {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(String),
    Array(Vec<Expr>),
    Hash(Vec<(Expr, Expr)>),
    /// A variable (`container`); `pos` is 1-based, for messages.
    Name {
        name: String,
        pos: usize,
    },
    Function {
        name: String,
        args: Vec<Expr>,
        pos: usize,
    },
    Unary {
        op: UnaryOp,
        expr: Box<Expr>,
    },
    Binary {
        op: BinOp,
        left: Box<Expr>,
        right: Box<Expr>,
    },
    /// `cond ? then : else`; `then: None` is the elvis form `cond ?: else`.
    Conditional {
        cond: Box<Expr>,
        then: Option<Box<Expr>>,
        otherwise: Box<Expr>,
    },
    /// `object.name`, `object.name(args)`, `object?.name..`.
    GetAttr {
        object: Box<Expr>,
        name: String,
        args: Option<Vec<Expr>>,
        nullsafe: bool,
    },
    Index {
        object: Box<Expr>,
        index: Box<Expr>,
    },
    // Nodes produced by resolution (never by the parser).
    /// `service('id')`, resolved to a service id.
    Service(String),
    /// `env(..)` or an env-backed `parameter(..)`.
    Env(EnvLookup),
    /// `constant('path')`, canonical path.
    Constant(String),
    /// The `container` variable.
    Container,
}

/// Precedence of a node when printed (atoms are highest).
fn precedence(e: &Expr) -> u16 {
    match e {
        Expr::Conditional { .. } => 0,
        Expr::Binary { op, .. } => op.info().1,
        Expr::Unary { op, .. } => op.precedence(),
        Expr::Int(n) if *n < 0 => UnaryOp::SIGN_PRECEDENCE,
        Expr::Float(f) if *f < 0.0 || (*f == 0.0 && f.is_sign_negative()) => {
            UnaryOp::SIGN_PRECEDENCE
        }
        _ => u16::MAX,
    }
}

fn paren(e: &Expr, min: u16) -> String {
    let s = print(e);
    if precedence(e) < min {
        format!("({s})")
    } else {
        s
    }
}

fn quote(s: &str) -> String {
    let mut out = String::from("'");
    for c in s.chars() {
        match c {
            '\'' => out.push_str("\\'"),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out.push('\'');
    out
}

fn list(items: &[Expr]) -> String {
    items.iter().map(print).collect::<Vec<_>>().join(", ")
}

/// Prints an expression in Symfony syntax with as few parentheses as possible.
pub fn print(e: &Expr) -> String {
    match e {
        Expr::Null => "null".into(),
        Expr::Bool(b) => b.to_string(),
        Expr::Int(n) => n.to_string(),
        Expr::Float(f) => {
            let s = format!("{f:?}");
            if s.contains(['.', 'e', 'i', 'N']) {
                s
            } else {
                format!("{s}.0")
            }
        }
        Expr::Str(s) => quote(s),
        Expr::Array(items) => format!("[{}]", list(items)),
        Expr::Hash(pairs) => {
            let items: Vec<String> = pairs
                .iter()
                .map(|(k, v)| {
                    let key = match k {
                        Expr::Str(_) | Expr::Int(_) => print(k),
                        other => format!("({})", print(other)),
                    };
                    format!("{key}: {}", print(v))
                })
                .collect();
            format!("{{{}}}", items.join(", "))
        }
        Expr::Name { name, .. } => name.clone(),
        Expr::Function { name, args, .. } => format!("{name}({})", list(args)),
        Expr::Unary { op, expr } => {
            let (sym, sep) = match op {
                UnaryOp::Not => ("not", " "),
                UnaryOp::Neg => ("-", ""),
                UnaryOp::Plus => ("+", ""),
            };
            // Operands of signs are parenthesized when signed themselves (`- -1`).
            let min = if *op == UnaryOp::Not {
                op.precedence()
            } else {
                u16::MAX
            };
            format!("{sym}{sep}{}", paren(expr, min))
        }
        Expr::Binary { op, left, right } => {
            let (sym, p) = op.info();
            let (lmin, rmin) = if op.right_assoc() {
                (p + 1, p)
            } else {
                (p, p + 1)
            };
            format!("{} {sym} {}", paren(left, lmin), paren(right, rmin))
        }
        Expr::Conditional {
            cond,
            then,
            otherwise,
        } => {
            let c = paren(cond, 1);
            match then {
                Some(t) => format!("{c} ? {} : {}", print(t), print(otherwise)),
                None => format!("{c} ?: {}", print(otherwise)),
            }
        }
        Expr::GetAttr {
            object,
            name,
            args,
            nullsafe,
        } => {
            let dot = if *nullsafe { "?." } else { "." };
            let call = args
                .as_ref()
                .map(|a| format!("({})", list(a)))
                .unwrap_or_default();
            format!("{}{dot}{name}{call}", paren(object, u16::MAX))
        }
        Expr::Index { object, index } => format!("{}[{}]", paren(object, u16::MAX), print(index)),
        Expr::Service(id) => format!("service({})", quote(id)),
        Expr::Env(l) => format!("env({})", quote(&l.name)),
        Expr::Constant(p) => format!("constant({})", quote(p)),
        Expr::Container => "container".into(),
    }
}

impl Expr {
    /// The same tree with every position set to 0 (for comparisons in tests).
    pub fn without_positions(&self) -> Expr {
        let b = |e: &Expr| Box::new(e.without_positions());
        let v = |l: &[Expr]| l.iter().map(Expr::without_positions).collect::<Vec<_>>();
        match self {
            Expr::Name { name, .. } => Expr::Name {
                name: name.clone(),
                pos: 0,
            },
            Expr::Function { name, args, .. } => Expr::Function {
                name: name.clone(),
                args: v(args),
                pos: 0,
            },
            Expr::Array(items) => Expr::Array(v(items)),
            Expr::Hash(pairs) => Expr::Hash(
                pairs
                    .iter()
                    .map(|(k, x)| (k.without_positions(), x.without_positions()))
                    .collect(),
            ),
            Expr::Unary { op, expr } => Expr::Unary {
                op: *op,
                expr: b(expr),
            },
            Expr::Binary { op, left, right } => Expr::Binary {
                op: *op,
                left: b(left),
                right: b(right),
            },
            Expr::Conditional {
                cond,
                then,
                otherwise,
            } => Expr::Conditional {
                cond: b(cond),
                then: then.as_deref().map(b),
                otherwise: b(otherwise),
            },
            Expr::GetAttr {
                object,
                name,
                args,
                nullsafe,
            } => Expr::GetAttr {
                object: b(object),
                name: name.clone(),
                args: args.as_deref().map(v),
                nullsafe: *nullsafe,
            },
            Expr::Index { object, index } => Expr::Index {
                object: b(object),
                index: b(index),
            },
            other => other.clone(),
        }
    }

    /// Calls `f` on every node, children first.
    pub fn walk<'a>(&'a self, f: &mut dyn FnMut(&'a Expr)) {
        match self {
            Expr::Array(items) | Expr::Function { args: items, .. } => {
                items.iter().for_each(|e| e.walk(f))
            }
            Expr::Hash(pairs) => pairs.iter().for_each(|(k, v)| {
                k.walk(f);
                v.walk(f);
            }),
            Expr::Unary { expr, .. } => expr.walk(f),
            Expr::Binary { left, right, .. } => {
                left.walk(f);
                right.walk(f);
            }
            Expr::Conditional {
                cond,
                then,
                otherwise,
            } => {
                cond.walk(f);
                if let Some(t) = then {
                    t.walk(f);
                }
                otherwise.walk(f);
            }
            Expr::GetAttr { object, args, .. } => {
                object.walk(f);
                args.iter().flatten().for_each(|e| e.walk(f));
            }
            Expr::Index { object, index } => {
                object.walk(f);
                index.walk(f);
            }
            _ => {}
        }
        f(self);
    }
}
