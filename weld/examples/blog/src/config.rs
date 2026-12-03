//! Parameters and env vars (Symfony: `%app.name%`, `%env(int:default:...:BLOG_PORT)%`).

use weld::service;

#[derive(Debug, Clone, PartialEq)]
pub struct AppConfig {
    pub name: String,
    pub port: u16,
    pub debug: bool,
    pub admin_email: String,
}

#[service]
impl AppConfig {
    pub fn new(
        #[param("app.name")] name: String,
        #[env("int:default:app.default_port:BLOG_PORT")] port: u16,
        #[env("bool:default:app.debug_default:BLOG_DEBUG")] debug: bool,
        #[param("app.admin_email")] admin_email: String,
    ) -> Self {
        AppConfig {
            name,
            port,
            debug,
            admin_email,
        }
    }
}
