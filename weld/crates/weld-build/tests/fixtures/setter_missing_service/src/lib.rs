//! A #[required] setter asks for a service that does not exist.
use std::sync::Arc;
use weld::{required, service};

pub struct Logger;

pub struct Mailer {
    logger: Option<Arc<Logger>>,
}

#[service]
impl Mailer {
    pub fn new() -> Self {
        Mailer { logger: None }
    }

    #[required]
    pub fn set_logger(&mut self, logger: Arc<Logger>) {
        self.logger = Some(logger);
    }
}

weld::include_container!();
