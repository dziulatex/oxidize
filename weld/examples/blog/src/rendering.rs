//! Configurators (Symfony `configurator:`) and setter injection (`#[Required]`).

use crate::audit::AuditLog;
use crate::factory::Slugifier;
use std::sync::Arc;
use weld::{configurator, required, service};

/// Configured by a plain function after construction.
#[service]
#[derive(Default)]
#[configurator(enable_extensions)]
pub struct MarkdownRenderer {
    pub extensions: Vec<&'static str>,
}

pub fn enable_extensions(renderer: &mut MarkdownRenderer) {
    renderer.extensions.extend(["tables", "footnotes"]);
}

/// A configurator service: its method receives every `Theme` it configures.
#[service]
pub struct ThemeConfigurator {
    name: String,
}

#[service]
impl ThemeConfigurator {
    pub fn new(#[param("app.theme")] name: String) -> Self {
        ThemeConfigurator { name }
    }

    pub fn configure(&self, theme: &mut Theme) {
        theme.name = self.name.clone();
    }
}

#[service]
#[derive(Default)]
#[configurator(ThemeConfigurator::configure)]
pub struct Theme {
    pub name: String,
}

/// Setter injection: `set_audit` and `set_slugifier` run right after `new()`.
#[derive(Default)]
pub struct Newsletter {
    audit: Option<Arc<dyn AuditLog>>,
    slugifier: Option<Arc<Slugifier>>,
}

#[service]
impl Newsletter {
    pub fn new() -> Self {
        Self::default()
    }

    #[required]
    pub fn set_audit(&mut self, audit: Arc<dyn AuditLog>) {
        self.audit = Some(audit);
    }

    #[required]
    pub fn set_slugifier(&mut self, slugifier: Arc<Slugifier>) {
        self.slugifier = Some(slugifier);
    }

    pub fn send(&self, title: &str) -> String {
        let slug = self.slugifier.as_ref().expect("injected").slugify(title);
        self.audit
            .as_ref()
            .expect("injected")
            .record(&format!("newsletter {slug}"))
    }
}
