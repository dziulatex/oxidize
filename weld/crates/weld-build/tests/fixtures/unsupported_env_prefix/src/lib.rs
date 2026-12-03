//! `yaml:` is not an env processor.
use weld::service;

pub struct Config;

#[service]
impl Config {
    pub fn new(#[env("yaml:APP_CONFIG")] raw: String) -> Self {
        let _ = raw;
        Config
    }
}

weld::include_container!();
