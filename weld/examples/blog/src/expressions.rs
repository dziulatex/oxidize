//! The expression language (Symfony's `#[Autowire(expression: ..)]`), compiled at
//! build time into Rust inside the generated container, where rustc type-checks it.

use crate::clock::SystemClock;
use std::sync::Arc;
use weld::service;

/// Private and referenced only from an expression: kept, because expression
/// references count like any other dependency.
#[service(public = false)]
pub struct Motto {
    pub text: String,
}

impl Default for Motto {
    fn default() -> Self {
        Motto {
            text: "Compiled, not reflected.".into(),
        }
    }
}

pub const MAX_TITLE_LENGTH: usize = 60;

pub struct Branding {
    pub title: String,
    pub port_label: String,
    pub example_admin: bool,
    pub retry_limit: u32,
    pub slug: String,
    pub greeting: String,
    pub motto: String,
    pub footer_note: String,
    pub weld_named: bool,
    pub blog_named: bool,
    pub max_title: usize,
    pub clock: Arc<SystemClock>,
}

#[service]
impl Branding {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        // Folded at build time into a string literal.
        #[autowire(
            expression = "parameter('app.name') ~ ' (' ~ parameter('kernel.environment') ~ ')'"
        )]
        title: String,
        // A field of another service in a conditional.
        #[autowire(
            expression = "service('blog::config::AppConfig').port > 1024 ? 'high port' : 'low port'"
        )]
        port_label: String,
        #[autowire(
            expression = "service('blog::config::AppConfig').admin_email ends with '@example.com'"
        )]
        example_admin: bool,
        #[autowire(expression = "parameter('blog.max_retries') * 2")] retry_limit: u32,
        // A method call on a service with a parameter argument.
        #[autowire(
            expression = "service('blog::factory::Slugifier').slugify(parameter('app.name'))"
        )]
        slug: String,
        // A parameter whose value is an expression (set with `@=` in build.rs).
        #[autowire(param = "blog.greeting")] greeting: String,
        #[autowire(expression = "service('blog::expressions::Motto').text")] motto: String,
        // Bound in build.rs with `BindValue::Expression`.
        footer_note: String,
        #[autowire(expression = "parameter('app.name') matches '/^weld/i'")] weld_named: bool,
        // `matches` on a runtime value: a regex compiled once and cached.
        #[autowire(expression = "service('blog::config::AppConfig').name matches '/blog$/i'")]
        blog_named: bool,
        #[autowire(expression = "constant('blog::expressions::MAX_TITLE_LENGTH')")]
        max_title: usize,
        #[autowire(service = "blog::clock::SystemClock")] clock: Arc<SystemClock>,
    ) -> Self {
        Branding {
            title,
            port_label,
            example_admin,
            retry_limit,
            slug,
            greeting,
            motto,
            footer_note,
            weld_named,
            blog_named,
            max_title,
            clock,
        }
    }
}
