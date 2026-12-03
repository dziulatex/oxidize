//! An expression refers to a service that does not exist.
use weld::service;

pub struct Report;

#[service]
impl Report {
    pub fn new(#[autowire(expression = "service('fixture_expr_unknown_service::Mailer').name()")] by: String) -> Self {
        let _ = by;
        Report
    }
}

weld::include_container!();
