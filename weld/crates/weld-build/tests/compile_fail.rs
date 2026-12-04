//! Compile-fail demonstrations: each fixture under `tests/fixtures/` is a tiny crate
//! that runs `weld-build` from its build script. The test copies it to a temporary
//! directory, runs `cargo build` and checks the error text (or success for `valid`).
//!
//! These tests invoke cargo (the first run compiles `syn` for the fixtures) and are
//! therefore slower than the unit tests.

use std::path::{Path, PathBuf};
use std::process::Command;

fn weld_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap()
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}

/// Builds fixture `name`; returns (success, combined output).
fn build_fixture(name: &str) -> (bool, String) {
    let root = weld_root();
    let tmp = PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
    let dir = tmp.join("fixtures").join(name);
    let _ = std::fs::remove_dir_all(&dir);
    copy_dir(
        &root.join("crates/weld-build/tests/fixtures").join(name),
        &dir,
    );
    let manifest = std::fs::read_to_string(dir.join("Cargo.toml.in")).unwrap();
    std::fs::write(
        dir.join("Cargo.toml"),
        manifest.replace("{WELD_ROOT}", &root.display().to_string()),
    )
    .unwrap();
    // Reuse the workspace lockfile so fixtures resolve the same dependency versions.
    let _ = std::fs::copy(root.join("Cargo.lock"), dir.join("Cargo.lock"));
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
    let out = Command::new(cargo)
        .args(["build", "--quiet", "--color", "never"])
        .current_dir(&dir)
        .env("CARGO_TARGET_DIR", tmp.join("fixture-target"))
        .env_remove("CARGO_PKG_NAME")
        .env_remove("OUT_DIR")
        .output()
        .expect("run cargo");
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    (out.status.success(), text)
}

fn assert_fails_with(name: &str, expected: &[&str]) {
    let (ok, output) = build_fixture(name);
    assert!(!ok, "fixture {name} should not build:\n{output}");
    for e in expected {
        assert!(
            output.contains(e),
            "fixture {name}: expected\n  {e}\nin output:\n{output}"
        );
    }
}

#[test]
fn valid_fixture_builds() {
    let (ok, output) = build_fixture("valid");
    assert!(ok, "{output}");
}

#[test]
fn missing_service() {
    assert_fails_with(
        "missing_service",
        &["Cannot autowire service \"fixture_missing_service::Mailer\": argument \"transport\" of method \"new()\" \
           references trait \"fixture_missing_service::Transport\" but no such service exists. \
           Did you create a service that implements this trait?"],
    );
}

#[test]
fn ambiguous_alias() {
    assert_fails_with(
        "ambiguous_alias",
        &[
            "references trait \"fixture_ambiguous_alias::Transport\" but no such service exists. \
           You should maybe alias this trait to one of these existing services: \
           \"fixture_ambiguous_alias::Null\", \"fixture_ambiguous_alias::Smtp\" \
           (add #[as_alias] to one of the impl blocks).",
        ],
    );
}

/// `Handler<Order>` and `Handler<User>` are different traits: the error names the
/// instantiation and lists only the implementors of `Handler<Order>`.
#[test]
fn generic_instantiation_ambiguous() {
    let (ok, output) = build_fixture("generic_ambiguous");
    assert!(!ok, "{output}");
    assert!(
        output.contains(
            "argument \"handler\" of method \"new()\" references trait \
             \"fixture_generic_ambiguous::Handler<fixture_generic_ambiguous::events::Order>\" \
             but no such service exists. You should maybe alias this trait to one of these \
             existing services: \"fixture_generic_ambiguous::handlers::Audit\", \
             \"fixture_generic_ambiguous::handlers::Email\" (add #[as_alias] to one of the impl blocks)."
        ),
        "{output}"
    );
    assert!(!output.contains("Welcome"), "{output}");
}

#[test]
fn as_alias_on_generic_impl() {
    assert_fails_with(
        "generic_alias_on_generic_impl",
        &[
            "#[as_alias] cannot be put on an impl that is generic over the trait's type arguments \
           (\"crate::Handler<_>\"); alias a concrete instantiation instead \
           (on \"crate::Audit\")",
        ],
    );
}

#[test]
fn circular_reference() {
    assert_fails_with(
        "circular",
        &[
            "Circular reference detected for service \"fixture_circular::A\", path: \
           \"fixture_circular::A -> fixture_circular::B -> fixture_circular::A\".",
        ],
    );
}

/// An eager `Vec` iterator is a construction-time edge; a `ServiceIterator` is not
/// (the blog's Dispatcher <-> AuditListener builds).
#[test]
fn eager_iterator_cycle() {
    assert_fails_with(
        "iterator_eager_cycle",
        &[
            "Circular reference detected for service \"fixture_iterator_eager_cycle::Audit\", path: \
           \"fixture_iterator_eager_cycle::Audit -> fixture_iterator_eager_cycle::Bus -> fixture_iterator_eager_cycle::Audit\".",
        ],
    );
}

#[test]
fn missing_parameter() {
    assert_fails_with(
        "missing_parameter",
        &["The service \"fixture_missing_parameter::Greeter\" has a dependency on a non-existent parameter \"app.greeting\"."],
    );
}

#[test]
fn type_mismatch_is_a_rustc_error_in_generated_code() {
    assert_fails_with("type_mismatch", &["error[E0277]", "container.rs"]);
}

#[test]
fn iterator_without_tag() {
    assert_fails_with(
        "iterator_without_tag",
        &["Cannot autowire service \"fixture_iterator_without_tag::Bus\": argument \"handlers\" of method \"new()\" \
           has #[autowire_iterator] without a tag name, and \"fixture_iterator_without_tag::Handler\" is not a trait with #[autoconfigure_tag]."],
    );
}

#[test]
fn locator_duplicate_key() {
    assert_fails_with(
        "locator_duplicate_key",
        &["has #[autowire_locator(\"handler\")] but the key \"a\" is used by more than one service"],
    );
}

#[test]
fn missing_decorated_service() {
    assert_fails_with(
        "missing_decorated",
        &["The service \"fixture_missing_decorated::LoggingCache\" has a dependency on a non-existent service \"fixture_missing_decorated::Cache\"."],
    );
}

#[test]
fn setter_missing_service() {
    assert_fails_with(
        "setter_missing_service",
        &["Cannot autowire service \"fixture_setter_missing_service::Mailer\": argument \"logger\" of method \"set_logger()\" \
           references class \"fixture_setter_missing_service::Logger\" but no such service exists."],
    );
}

#[test]
fn factory_service_missing() {
    assert_fails_with(
        "factory_service_missing",
        &["Cannot autowire service \"fixture_factory_service_missing::Pool\": argument \"factory\" of method \"create()\" \
           references class \"fixture_factory_service_missing::PoolFactory\" but no such service exists."],
    );
}

#[test]
fn unused_binding() {
    assert_fails_with(
        "unused_binding",
        &["A binding is configured for an argument \"$admin_emial\", but no corresponding argument has been found."],
    );
}

#[test]
fn optional_ambiguous() {
    assert_fails_with(
        "optional_ambiguous",
        &["argument \"transport\" of method \"new()\" references trait \"fixture_optional_ambiguous::Transport\" but no such service exists. You should maybe alias this trait"],
    );
}

#[test]
fn unsupported_env_prefix() {
    assert_fails_with(
        "unsupported_env_prefix",
        &["Unsupported env var prefix \"yaml\" for env name \"APP_CONFIG\" (service \"fixture_unsupported_env_prefix::Config\")."],
    );
}

#[test]
fn expression_unknown_service() {
    assert_fails_with(
        "expr_unknown_service",
        &["The service \"fixture_expr_unknown_service::Report\" has a dependency on a non-existent service \"fixture_expr_unknown_service::Mailer\"."],
    );
}

#[test]
fn expression_unknown_parameter() {
    assert_fails_with(
        "expr_unknown_parameter",
        &["The service \"fixture_expr_unknown_parameter::Report\" has a dependency on a non-existent parameter \"app.title\"."],
    );
}

#[test]
fn expression_syntax_error() {
    assert_fails_with(
        "expr_syntax_error",
        &["Unexpected token \"punctuation\" of value \")\" around position 8 for expression `(1 + 2))`. \
           (service \"fixture_expr_syntax_error::Report\") Argument \"n\" of method \"new()\"."],
    );
}

#[test]
fn expression_unknown_function() {
    assert_fails_with(
        "expr_unknown_function",
        &["The function \"services\" does not exist around position 1 for expression `services('x')`."],
    );
}

#[test]
fn expression_type_mismatch_is_a_rustc_error() {
    assert_fails_with("expr_type_mismatch", &["error[E0308]", "container.rs"]);
}
