//! An expression refers to a parameter that was never set.
use weld::service;

pub struct Report;

#[service]
impl Report {
    pub fn new(#[autowire(expression = "parameter('app.title') ~ '!'")] title: String) -> Self {
        let _ = title;
        Report
    }
}

weld::include_container!();
