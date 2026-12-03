//! The constructor asks for a parameter that was never set on the builder.
use weld::service;

pub struct Greeter;
#[service]
impl Greeter {
    pub fn new(#[param("app.greeting")] greeting: String) -> Self {
        let _ = greeting;
        Greeter
    }
}

weld::include_container!();
