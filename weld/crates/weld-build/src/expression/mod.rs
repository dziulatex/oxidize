//! The DI expression language (Symfony's ExpressionLanguage as used by the
//! DependencyInjection component), compiled at build time into Rust code inside the
//! generated container, where rustc type-checks it.
//!
//! * [`parser::parse`]: source → [`ast::Expr`];
//! * [`resolve::resolve`]: functions (`service`, `parameter`, `env`, `constant`) and the
//!   `container` variable are checked and resolved; constant sub-expressions are folded;
//! * [`codegen::emit`]: resolved tree → Rust expression (used by the dumper).

pub mod ast;
pub mod codegen;
pub mod fold;
pub mod lexer;
pub mod parser;
pub mod resolve;

pub use ast::{print, Expr};
pub use parser::parse;

/// A syntax or resolution problem at a position of the expression.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyntaxError {
    pub message: String,
    /// 1-based character position.
    pub pos: usize,
}

impl SyntaxError {
    /// Symfony's wording: `... around position 5 for expression `1 + #`.`
    pub fn render(&self, source: &str) -> String {
        format!(
            "{} around position {} for expression `{source}`.",
            self.message, self.pos
        )
    }
}

/// Ids of the services an expression needs (each `service(..)`).
pub fn service_refs(e: &Expr) -> Vec<String> {
    let mut out = Vec::new();
    e.walk(&mut |node| {
        if let Expr::Service(id) = node {
            out.push(id.clone());
        }
    });
    out
}

#[cfg(test)]
mod tests;
