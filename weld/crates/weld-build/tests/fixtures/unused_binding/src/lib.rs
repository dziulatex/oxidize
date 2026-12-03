//! A binding with a typo (`$admin_emial`) matches no argument.
use weld::service;

pub struct Mailer;

#[service]
impl Mailer {
    pub fn new(#[param("app.admin_email")] admin_email: String) -> Self {
        let _ = admin_email;
        Mailer
    }
}

weld::include_container!();
