//! Constructor injection of a trait object and of another service.

use crate::config::AppConfig;
use crate::transport::Transport;
use std::sync::Arc;
use weld::service;

pub struct Mailer {
    transport: Arc<dyn Transport>,
    config: Arc<AppConfig>,
}

#[service]
impl Mailer {
    pub fn new(transport: Arc<dyn Transport>, config: Arc<AppConfig>) -> Self {
        Mailer { transport, config }
    }

    pub fn notify_admin(&self, subject: &str) -> String {
        let body = format!("[{}] {subject}", self.config.name);
        self.transport.send(&self.config.admin_email, &body)
    }
}
