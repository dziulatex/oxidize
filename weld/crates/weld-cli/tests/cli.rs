//! The `weld` binary against the blog example and against broken fixture crates.
//! These tests run cargo (in a separate target directory) and take a few seconds.

use std::path::{Path, PathBuf};
use std::process::Command;

fn weld_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap()
}

fn weld(args: &[&str]) -> (bool, String, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_weld"))
        .args(args)
        .env(
            "CARGO_TARGET_DIR",
            Path::new(env!("CARGO_TARGET_TMPDIR")).join("cli-target"),
        )
        .output()
        .expect("run weld");
    (
        out.status.success(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

/// Copies a compile-fail fixture of weld-build into a temporary crate.
fn fixture(name: &str) -> PathBuf {
    let root = weld_root();
    let src = root.join("crates/weld-build/tests/fixtures").join(name);
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("cli-fixtures")
        .join(name);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::copy(src.join("build.rs"), dir.join("build.rs")).unwrap();
    std::fs::copy(src.join("src/lib.rs"), dir.join("src/lib.rs")).unwrap();
    let manifest = std::fs::read_to_string(src.join("Cargo.toml.in")).unwrap();
    std::fs::write(
        dir.join("Cargo.toml"),
        manifest.replace("{WELD_ROOT}", &root.display().to_string()),
    )
    .unwrap();
    let _ = std::fs::copy(root.join("Cargo.lock"), dir.join("Cargo.lock"));
    dir.join("Cargo.toml")
}

fn blog() -> String {
    weld_root()
        .join("examples/blog/Cargo.toml")
        .display()
        .to_string()
}

#[test]
fn lint_passes_on_the_blog() {
    let (ok, out, err) = weld(&["lint", "--manifest-path", &blog()]);
    assert!(ok, "{out}{err}");
    assert!(
        out.starts_with("[OK] The container was linted successfully"),
        "{out}"
    );
}

#[test]
fn debug_commands_on_the_blog() {
    let (ok, out, err) = weld(&[
        "debug:container",
        "--manifest-path",
        &blog(),
        "--tag",
        "blog.command",
    ]);
    assert!(ok, "{err}");
    assert!(
        out.contains("blog::console::ListCommand") && out.contains("command: blog:list"),
        "{out}"
    );
    let (ok, out, _) = weld(&[
        "debug:container",
        "notifier::Notifier",
        "--manifest-path",
        &blog(),
    ]);
    assert!(ok);
    assert!(out.contains("iterator [@blog::notifier::SlackChannel, @blog::notifier::EmailChannel, @blog::notifier::LogChannel]"), "{out}");
    let (ok, out, _) = weld(&[
        "debug:container",
        "dispatcher::Dispatcher",
        "--manifest-path",
        &blog(),
    ]);
    assert!(ok);
    assert!(out.contains("lazy iterator [@blog::events::SlugListener, @blog::events::SearchIndexer, @blog::events::AuditListener]"), "{out}");
    let (ok, out, _) = weld(&["debug:autowiring", "AuditLog", "--manifest-path", &blog()]);
    assert!(ok);
    assert!(
        out.contains("Arc<dyn blog::audit::AuditLog>\n     -> blog::audit::PrefixedAudit"),
        "{out}"
    );
    let (ok, out, _) = weld(&[
        "debug:container",
        "--parameters",
        "--manifest-path",
        &blog(),
    ]);
    assert!(ok && out.contains("\"Weld Blog\""), "{out}");
}

/// Generic trait instantiations in the CLI output: per-event iterators, the
/// `type_args` attribute of autoconfigured tags, and one autowiring type per
/// instantiation.
#[test]
fn debug_commands_show_generic_instantiations() {
    let (ok, out, err) = weld(&[
        "debug:container",
        "dispatcher::Dispatcher",
        "--manifest-path",
        &blog(),
    ]);
    assert!(ok, "{err}");
    assert!(
        out.contains(
            "lazy iterator [@blog::events::ModerationListener, @blog::events::SearchIndexer]"
        ),
        "{out}"
    );
    assert!(
        out.contains(
            "moderator: Arc<dyn Listener<CommentPosted>> = @blog::events::ModerationListener"
        ),
        "{out}"
    );
    let (ok, out, _) = weld(&[
        "debug:container",
        "--tag",
        "blog.listener",
        "--manifest-path",
        &blog(),
    ]);
    assert!(ok);
    assert!(
        out.contains("blog::events::ModerationListener")
            && out.contains("type_args: blog::events::CommentPosted"),
        "{out}"
    );
    let (ok, out, _) = weld(&["debug:autowiring", "Listener", "--manifest-path", &blog()]);
    assert!(ok);
    assert!(
        out.contains(
            "Arc<dyn blog::events::Listener<blog::events::CommentPosted>>\n     -> blog::events::ModerationListener"
        ),
        "{out}"
    );
    // Three services implement `Listener<PostPublished>`: no autowiring alias for it.
    assert!(
        !out.contains("Listener<blog::events::PostPublished>>"),
        "{out}"
    );
}

#[test]
fn lint_reports_wiring_errors() {
    let manifest = fixture("missing_service");
    let (ok, _, err) = weld(&["lint", "--manifest-path", manifest.to_str().unwrap()]);
    assert!(!ok);
    assert!(
        err.starts_with("[ERROR] The container is invalid."),
        "{err}"
    );
    assert!(
        err.contains("Cannot autowire service \"fixture_missing_service::Mailer\""),
        "{err}"
    );
}

#[test]
fn lint_reports_type_errors_in_the_generated_container() {
    let manifest = fixture("type_mismatch");
    let (ok, _, err) = weld(&["lint", "--manifest-path", manifest.to_str().unwrap()]);
    assert!(!ok);
    assert!(
        err.contains("error[E0277]") && err.contains("container.rs"),
        "{err}"
    );
}
