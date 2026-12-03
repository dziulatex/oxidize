//! Factories (Symfony `factory:`): a free function as a static factory, and a method
//! of another service as a service factory.

use std::sync::Arc;
use weld::{factory, service};

use crate::config::AppConfig;

/// A third-party-like type without `#[service]`: the factory below defines its service.
#[derive(Debug, Clone, PartialEq)]
pub struct HttpClient {
    pub user_agent: String,
    pub timeout_secs: u64,
}

/// Static factory: the return type is the service; arguments are autowired.
#[service]
pub fn http_client(
    config: Arc<AppConfig>,
    #[env("int:default:app.http_timeout:BLOG_HTTP_TIMEOUT")] timeout_secs: u64,
) -> HttpClient {
    HttpClient {
        user_agent: format!("{}/1.0", config.name),
        timeout_secs,
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Slugifier {
    pub separator: String,
}

impl Slugifier {
    pub fn slugify(&self, title: &str) -> String {
        title
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| !w.is_empty())
            .map(str::to_lowercase)
            .collect::<Vec<_>>()
            .join(&self.separator)
    }
}

/// A service whose `&self` method builds another service (a service factory).
#[service]
pub struct SlugifierFactory;

impl SlugifierFactory {
    #[factory]
    pub fn create(&self, #[param("app.slug_separator")] separator: String) -> Slugifier {
        Slugifier { separator }
    }
}

/// A static factory method, non-shared: a fresh `Draft` on every call.
#[derive(Debug, PartialEq)]
pub struct Draft {
    pub title: String,
}

impl Draft {
    #[factory(shared = false)]
    pub fn untitled() -> Self {
        Draft {
            title: "Untitled".into(),
        }
    }
}
