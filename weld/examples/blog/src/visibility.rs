//! Public/private services, removal of unused private ones, synthetic services,
//! abstract/parent definitions and bindings.

use crate::audit::AuditLog;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use weld::{configurator, service, tag, Lazy};

/// Private but used by `Stats`: kept, yet no getter is public.
#[service(public = false)]
#[derive(Default)]
pub struct HitCounter {
    hits: AtomicUsize,
}

impl HitCounter {
    pub fn hit(&self) -> usize {
        self.hits.fetch_add(1, Ordering::SeqCst) + 1
    }
}

pub struct Stats {
    counter: Arc<HitCounter>,
}

#[service]
impl Stats {
    pub fn new(counter: Arc<HitCounter>) -> Self {
        Stats { counter }
    }

    pub fn record(&self) -> usize {
        self.counter.hit()
    }
}

/// Private and unused: removed from the compiled container.
#[service(public = false)]
pub struct UnusedHelper;

/// Synthetic: the application sets it at runtime (`container.set_current_request(..)`).
#[service(synthetic = true)]
pub struct CurrentRequest {
    pub path: String,
}

pub struct RequestLogger {
    request: Lazy<CurrentRequest>,
}

#[service]
impl RequestLogger {
    pub fn new(request: Lazy<CurrentRequest>) -> Self {
        RequestLogger { request }
    }

    pub fn line(&self) -> String {
        format!("GET {}", self.request.path)
    }
}

/// Abstract template: children inherit its tag and configurator.
pub trait Widget: Send + Sync {
    fn title(&self) -> String;
    fn mark_configured(&mut self);
}

#[service(is_abstract = true)]
#[tag("blog.widget")]
#[configurator(configure_widget)]
pub struct WidgetDefaults;

pub fn configure_widget<W: Widget>(widget: &mut W) {
    widget.mark_configured();
}

#[service(parent = WidgetDefaults)]
#[derive(Default)]
pub struct RecentPostsWidget {
    configured: bool,
}

impl Widget for RecentPostsWidget {
    fn title(&self) -> String {
        format!("Recent posts (configured: {})", self.configured)
    }
    fn mark_configured(&mut self) {
        self.configured = true;
    }
}

#[service(parent = WidgetDefaults)]
#[derive(Default)]
pub struct TagCloudWidget {
    configured: bool,
}

impl Widget for TagCloudWidget {
    fn title(&self) -> String {
        format!("Tag cloud (configured: {})", self.configured)
    }
    fn mark_configured(&mut self) {
        self.configured = true;
    }
}

pub struct Sidebar {
    widgets: Vec<Arc<dyn Widget>>,
}

#[service]
impl Sidebar {
    pub fn new(#[autowire_iterator("blog.widget")] widgets: Vec<Arc<dyn Widget>>) -> Self {
        Sidebar { widgets }
    }

    pub fn titles(&self) -> Vec<String> {
        self.widgets.iter().map(|w| w.title()).collect()
    }
}

/// Both arguments come from `bind` in build.rs: `$site_name` (by name) and
/// `Arc<dyn AuditLog> $audit_trail` (by type and name).
pub struct Footer {
    pub site_name: String,
    audit_trail: Arc<dyn AuditLog>,
}

#[service]
impl Footer {
    pub fn new(site_name: String, audit_trail: Arc<dyn AuditLog>) -> Self {
        Footer {
            site_name,
            audit_trail,
        }
    }

    pub fn render(&self) -> String {
        self.audit_trail
            .record(&format!("footer of {}", self.site_name))
    }
}
