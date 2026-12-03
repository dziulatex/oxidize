//! An expression with an extra closing parenthesis.
use weld::service;

pub struct Report;

#[service]
impl Report {
    pub fn new(#[autowire(expression = "(1 + 2))")] n: u32) -> Self {
        let _ = n;
        Report
    }
}

weld::include_container!();
