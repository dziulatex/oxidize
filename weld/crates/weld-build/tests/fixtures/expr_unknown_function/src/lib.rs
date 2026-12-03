//! `services()` is not an expression function (`service()` is).
use weld::service;

pub struct Report;

#[service]
impl Report {
    pub fn new(#[autowire(expression = "services('x')")] n: u32) -> Self {
        let _ = n;
        Report
    }
}

weld::include_container!();
