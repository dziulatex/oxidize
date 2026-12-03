//! The expression yields a string but the argument is a `u32`: the build script
//! accepts it, rustc rejects the generated container.
use weld::service;

#[service]
#[derive(Default)]
pub struct Config {
    pub name: String,
}

pub struct Report;

#[service(public = true)]
impl Report {
    pub fn new(#[autowire(expression = "service('fixture_expr_type_mismatch::Config').name")] retries: u32) -> Self {
        let _ = retries;
        Report
    }
}

weld::include_container!();
