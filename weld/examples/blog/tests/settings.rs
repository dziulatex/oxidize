//! Env processors, first with their `default:` fallbacks, then with real variables.
//! One test only: tests in a binary share the process environment.

use blog::settings::{FeatureFlags, LogLevel};
use blog::Container;

#[test]
fn every_processor_with_defaults() {
    let s = Container::new().settings();
    assert_eq!(s.ratio, 0.75);
    assert_eq!(
        s.flags,
        FeatureFlags {
            comments: true,
            max_tags: 5
        }
    );
    assert_eq!(s.admins, ["alice", "bob, jr"]);
    assert_eq!(s.api_token, "secret-token");
    assert_eq!(s.motd, "Welcome to the Weld blog!");
    assert_eq!(s.log_path, "/var/log/blog/dev.log");
    assert_eq!(s.level, LogLevel::Info);
    assert_eq!(s.database.scheme, "postgres");
    assert_eq!(s.database.user.as_deref(), Some("blog"));
    assert_eq!(s.database.pass.as_deref(), Some("s3cret"));
    assert_eq!(s.database.port, Some(5432));
    assert_eq!(s.database.path, "blog");
    assert_eq!(s.tracking["utm_medium"], "rust blog");

    std::env::set_var("BLOG_RATIO", "1.5");
    std::env::set_var("BLOG_FLAGS", r#"{"comments": false, "max_tags": 1}"#);
    std::env::set_var("BLOG_ADMINS", "carol");
    std::env::set_var("BLOG_API_TOKEN", "b3RoZXI=");
    std::env::set_var("BLOG_LOG_PATH", "%app.log_dir%/custom.log");
    std::env::set_var("BLOG_LOG_LEVEL", "error");
    std::env::set_var("BLOG_DATABASE_URL", "mysql://root@db/app");
    std::env::set_var("BLOG_TRACKING", "a=1&b=two+words");
    let s = Container::new().settings();
    assert_eq!(s.ratio, 1.5);
    assert!(!s.flags.comments);
    assert_eq!(s.admins, ["carol"]);
    assert_eq!(s.api_token, "other");
    assert_eq!(s.log_path, "/var/log/blog/custom.log");
    assert_eq!(s.level, LogLevel::Error);
    assert_eq!(
        (
            s.database.scheme.as_str(),
            s.database.host.as_str(),
            s.database.port
        ),
        ("mysql", "db", None)
    );
    assert_eq!(s.tracking["b"], "two words");
}
