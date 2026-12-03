//! Precedence-climbing parser (Symfony's `Parser`): binary operators by the table in
//! [`BinOp::ALL`], unary `not`/`!` (50) and `-`/`+` (500), postfix access binding
//! tightest, and the conditional operators only at the top of an expression.

use super::ast::{BinOp, Expr, UnaryOp};
use super::lexer::{tokenize, Kind, Token};
use super::SyntaxError;

pub fn parse(src: &str) -> Result<Expr, SyntaxError> {
    let mut p = Parser {
        tokens: tokenize(src)?,
        i: 0,
    };
    let e = p.expression(0)?;
    if p.peek().kind != Kind::End {
        return Err(p.unexpected());
    }
    Ok(e)
}

struct Parser {
    tokens: Vec<Token>,
    i: usize,
}

impl Parser {
    fn peek(&self) -> &Token {
        &self.tokens[self.i]
    }

    fn next(&mut self) -> Token {
        let t = self.tokens[self.i].clone();
        if self.i + 1 < self.tokens.len() {
            self.i += 1;
        }
        t
    }

    fn unexpected(&self) -> SyntaxError {
        let t = self.peek();
        SyntaxError {
            message: format!("Unexpected token {}", t.describe()),
            pos: t.pos,
        }
    }

    fn is_punct(&self, c: char) -> bool {
        self.peek().kind == Kind::Punctuation(c)
    }

    fn expect(&mut self, c: char) -> Result<(), SyntaxError> {
        if self.is_punct(c) {
            self.next();
            Ok(())
        } else {
            Err(self.unexpected())
        }
    }

    /// The binary operator at the cursor, with its precedence.
    fn binary_operator(&self) -> Option<(BinOp, u16)> {
        match &self.peek().kind {
            Kind::Operator(text) => BinOp::lookup(text),
            _ => None,
        }
    }

    fn expression(&mut self, min: u16) -> Result<Expr, SyntaxError> {
        let mut left = self.unary()?;
        while let Some((op, prec)) = self.binary_operator().filter(|(_, p)| *p >= min) {
            self.next();
            let right = self.expression(if op.right_assoc() { prec } else { prec + 1 })?;
            left = Expr::Binary {
                op,
                left: Box::new(left),
                right: Box::new(right),
            };
        }
        if min == 0 {
            return self.conditional(left);
        }
        Ok(left)
    }

    fn conditional(&mut self, cond: Expr) -> Result<Expr, SyntaxError> {
        if self.peek().kind == Kind::Punct2("?:") {
            self.next();
            let otherwise = self.expression(0)?;
            return Ok(Expr::Conditional {
                cond: Box::new(cond),
                then: None,
                otherwise: Box::new(otherwise),
            });
        }
        if !self.is_punct('?') {
            return Ok(cond);
        }
        self.next();
        let then = self.expression(0)?;
        let otherwise = if self.is_punct(':') {
            self.next();
            self.expression(0)?
        } else {
            Expr::Null
        };
        Ok(Expr::Conditional {
            cond: Box::new(cond),
            then: Some(Box::new(then)),
            otherwise: Box::new(otherwise),
        })
    }

    fn unary(&mut self) -> Result<Expr, SyntaxError> {
        let op = match &self.peek().kind {
            Kind::Operator(o) if o == "not" || o == "!" => Some(UnaryOp::Not),
            Kind::Operator(o) if o == "-" => Some(UnaryOp::Neg),
            Kind::Operator(o) if o == "+" => Some(UnaryOp::Plus),
            _ => None,
        };
        match op {
            Some(op) => {
                self.next();
                let expr = self.expression(op.precedence())?;
                Ok(Expr::Unary {
                    op,
                    expr: Box::new(expr),
                })
            }
            None => {
                let primary = self.primary()?;
                self.postfix(primary)
            }
        }
    }

    fn primary(&mut self) -> Result<Expr, SyntaxError> {
        let starts_primary = matches!(
            self.peek().kind,
            Kind::Int(_)
                | Kind::Float(_)
                | Kind::Str(_)
                | Kind::Name(_)
                | Kind::Punctuation('(' | '[' | '{')
        );
        if !starts_primary {
            return Err(self.unexpected());
        }
        let t = self.next();
        Ok(match t.kind {
            Kind::Int(n) => Expr::Int(n),
            Kind::Float(f) => Expr::Float(f),
            Kind::Str(s) => Expr::Str(s),
            Kind::Name(name) => match name.as_str() {
                "true" | "TRUE" => Expr::Bool(true),
                "false" | "FALSE" => Expr::Bool(false),
                "null" | "NULL" => Expr::Null,
                _ if self.is_punct('(') => Expr::Function {
                    args: self.arguments()?,
                    name,
                    pos: t.pos,
                },
                _ => Expr::Name { name, pos: t.pos },
            },
            Kind::Punctuation('(') => {
                let e = self.expression(0)?;
                self.expect(')')?;
                e
            }
            Kind::Punctuation('[') => {
                let mut items = Vec::new();
                while !self.is_punct(']') {
                    items.push(self.expression(0)?);
                    if !self.is_punct(']') {
                        self.expect(',')?;
                    }
                }
                self.next();
                Expr::Array(items)
            }
            Kind::Punctuation('{') => {
                let mut pairs = Vec::new();
                while !self.is_punct('}') {
                    let is_key = matches!(
                        self.peek().kind,
                        Kind::Str(_) | Kind::Name(_) | Kind::Int(_) | Kind::Punctuation('(')
                    );
                    if !is_key {
                        return Err(SyntaxError {
                            message: format!(
                                "A hash key must be a quoted string, a number, a name, or an expression enclosed in parentheses (unexpected token {})",
                                self.peek().describe()
                            ),
                            pos: self.peek().pos,
                        });
                    }
                    let key = match self.next() {
                        Token {
                            kind: Kind::Str(s), ..
                        }
                        | Token {
                            kind: Kind::Name(s),
                            ..
                        } => Expr::Str(s),
                        Token {
                            kind: Kind::Int(n), ..
                        } => Expr::Int(n),
                        Token {
                            kind: Kind::Punctuation('('),
                            ..
                        } => {
                            let k = self.expression(0)?;
                            self.expect(')')?;
                            k
                        }
                        _ => unreachable!("checked by is_key"),
                    };
                    self.expect(':')?;
                    pairs.push((key, self.expression(0)?));
                    if !self.is_punct('}') {
                        self.expect(',')?;
                    }
                }
                self.next();
                Expr::Hash(pairs)
            }
            _ => unreachable!("checked by starts_primary"),
        })
    }

    fn arguments(&mut self) -> Result<Vec<Expr>, SyntaxError> {
        self.expect('(')?;
        let mut args = Vec::new();
        while !self.is_punct(')') {
            args.push(self.expression(0)?);
            if !self.is_punct(')') {
                self.expect(',')?;
            }
        }
        self.next();
        Ok(args)
    }

    fn postfix(&mut self, mut e: Expr) -> Result<Expr, SyntaxError> {
        loop {
            let nullsafe = match self.peek().kind {
                Kind::Punctuation('.') => false,
                Kind::Punct2("?.") => true,
                Kind::Punctuation('[') => {
                    self.next();
                    let index = self.expression(0)?;
                    self.expect(']')?;
                    e = Expr::Index {
                        object: Box::new(e),
                        index: Box::new(index),
                    };
                    continue;
                }
                _ => return Ok(e),
            };
            self.next();
            let name = match &self.peek().kind {
                Kind::Name(n) => n.clone(),
                Kind::Operator(n) if n.chars().all(char::is_alphabetic) => n.clone(),
                _ => {
                    return Err(SyntaxError {
                        message: format!("Expected name, got {}", self.peek().describe()),
                        pos: self.peek().pos,
                    })
                }
            };
            self.next();
            let args = if self.is_punct('(') {
                Some(self.arguments()?)
            } else {
                None
            };
            e = Expr::GetAttr {
                object: Box::new(e),
                name,
                args,
                nullsafe,
            };
        }
    }
}

#[cfg(test)]
mod tests;
