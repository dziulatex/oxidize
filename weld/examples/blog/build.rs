//! Compiles the service container from the crate sources (Symfony: `cache:warmup`).

use weld_build::definition::ContainerDefinition;
use weld_build::{BindValue, BuildError, CompilerPass, ContainerBuilder, Defaults};

/// Example user pass: when `mailer.dry_run` is true, every `dyn Transport` goes to the
/// `NullTransport` (like a Symfony pass that swaps an alias per environment).
struct DryRunMailerPass;

impl CompilerPass for DryRunMailerPass {
    fn process(&mut self, c: &mut ContainerDefinition) -> Result<(), Vec<BuildError>> {
        let dry_run = matches!(
            c.parameters.get("mailer.dry_run"),
            Some(weld_build::ParamValue::Bool(true))
        );
        if dry_run {
            c.aliases.insert(
                "blog::transport::Transport".into(),
                "blog::transport::NullTransport".into(),
            );
        }
        Ok(())
    }
}

fn main() {
    ContainerBuilder::new()
        // `_defaults`: services are public in this example so that tests can fetch them;
        // `public = false` services that nobody uses are removed (see src/visibility.rs).
        .defaults(Defaults {
            public: true,
            ..Defaults::default()
        })
        // `bind`: by argument name, and by type + name.
        .bind("$site_name", BindValue::Param("app.name".into()))
        .bind(
            "Arc<dyn AuditLog> $audit_trail",
            BindValue::Service("blog::audit::AuditLog".into()),
        )
        .parameter("app.name", "Weld Blog")
        .parameter("app.default_port", 8080)
        .parameter("app.debug_default", false)
        .parameter("app.admin_email_default", "admin@example.com")
        .parameter("app.http_timeout", 30)
        .parameter("app.slug_separator", "-")
        .parameter("app.theme", "solarized")
        .parameter("app.log_dir", "/var/log/blog")
        // Expressions (src/expressions.rs): an expression parameter and an expression binding.
        .parameter("blog.max_retries", 3)
        .parameter(
            "blog.greeting",
            "@='Welcome to ' ~ parameter('app.name') ~ '!'",
        )
        .bind(
            "$footer_note",
            BindValue::Expression("'(c) ' ~ parameter('app.name')".into()),
        )
        // Defaults for src/settings.rs (env processors).
        .parameter("settings.ratio", 0.75)
        .parameter("settings.flags", r#"{"comments": true, "max_tags": 5}"#)
        .parameter("settings.admins", "alice,\"bob, jr\"")
        .parameter("settings.token", "c2VjcmV0LXRva2Vu")
        .parameter(
            "settings.motd_file",
            concat!(env!("CARGO_MANIFEST_DIR"), "/motd.txt"),
        )
        .parameter(
            "settings.log_path",
            "%app.log_dir%/%kernel.environment%.log",
        )
        .parameter("settings.level", "info")
        .parameter(
            "settings.database",
            "postgres://blog:s3cret@localhost:5432/blog",
        )
        .parameter(
            "settings.tracking",
            "utm_source=weld&utm_medium=rust%20blog",
        )
        .parameter(
            "app.admin_email",
            "%env(default:app.admin_email_default:BLOG_ADMIN_EMAIL)%",
        )
        .parameter(
            "mailer.dry_run",
            std::env::var("BLOG_DRY_RUN").is_ok_and(|v| v == "1"),
        )
        .add_compiler_pass(DryRunMailerPass)
        .scan("src")
        .build();
    println!("cargo:rerun-if-env-changed=BLOG_DRY_RUN");
}
