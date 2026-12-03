//! Running cargo: `cargo check --message-format=json` builds the crate's build script,
//! which writes the container and its metadata; the JSON messages tell where.

use serde_json::Value;
use std::path::PathBuf;
use std::process::{Command, Output};

const METADATA: &str = "weld-metadata.json";

fn cargo_check(manifest: Option<&str>, package: Option<&str>) -> Result<Output, String> {
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
    let mut cmd = Command::new(cargo);
    cmd.args(["check", "--message-format=json", "--color", "never"]);
    if let Some(m) = manifest {
        cmd.args(["--manifest-path", m]);
    }
    if let Some(p) = package {
        cmd.args(["--package", p]);
    }
    cmd.output().map_err(|e| format!("cannot run cargo: {e}"))
}

/// `(crate name, metadata path)` of every build script that wrote Weld metadata.
fn metadata_files(stdout: &str) -> Vec<(String, PathBuf)> {
    stdout
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter(|m| m["reason"] == "build-script-executed")
        .filter_map(|m| {
            let path = PathBuf::from(m["out_dir"].as_str()?).join(METADATA);
            let text = std::fs::read_to_string(&path).ok()?;
            let meta: Value = serde_json::from_str(&text).ok()?;
            Some((meta["crate"].as_str()?.to_owned(), path))
        })
        .collect()
}

/// The metadata JSON of the selected crate.
pub fn metadata(manifest: Option<&str>, package: Option<&str>) -> Result<String, String> {
    let out = cargo_check(manifest, package)?;
    let stdout = String::from_utf8_lossy(&out.stdout);
    let mut files = metadata_files(&stdout);
    if !out.status.success() && files.is_empty() {
        return Err(format!(
            "cargo check failed; run `weld lint` for details.\n{}",
            build_errors(&String::from_utf8_lossy(&out.stderr)).join("\n")
        ));
    }
    if let Some(p) = package {
        let wanted = p.replace('-', "_");
        files.retain(|(name, _)| *name == wanted);
    }
    match files.as_slice() {
        [] => Err("no Weld container found (does the crate's build.rs call weld_build::ContainerBuilder::build()?)".into()),
        [(_, path)] => std::fs::read_to_string(path).map_err(|e| format!("cannot read {}: {e}", path.display())),
        many => Err(format!(
            "several crates have a Weld container ({}); choose one with --package",
            many.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>().join(", ")
        )),
    }
}

/// Weld errors printed by a failing build script (the text after the header line).
pub fn build_errors(stderr: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut inside = false;
    for line in stderr.lines() {
        let line = line.trim();
        if line.starts_with("weld: the container could not be compiled") {
            inside = true;
            continue;
        }
        if inside {
            if line.starts_with("note: run with `RUST_BACKTRACE")
                || line.starts_with("warning: build failed")
                || line.starts_with("error:")
            {
                inside = false;
            } else if !line.is_empty() {
                out.push(line.to_owned());
            }
        }
    }
    out
}

/// Rustc errors located in a generated `container.rs`.
pub fn container_type_errors(stdout: &str) -> Vec<String> {
    stdout
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter(|m| m["reason"] == "compiler-message" && m["message"]["level"] == "error")
        .filter(|m| {
            m["message"]["spans"].as_array().is_some_and(|spans| {
                spans.iter().any(|s| {
                    s["file_name"]
                        .as_str()
                        .is_some_and(|f| f.ends_with("container.rs"))
                })
            })
        })
        .filter_map(|m| {
            m["message"]["rendered"]
                .as_str()
                .map(|r| r.trim_end().to_owned())
        })
        .collect()
}

/// `lint`: wiring errors from the build script and type errors in the generated code.
pub fn lint(manifest: Option<&str>, package: Option<&str>) -> Result<String, String> {
    let out = cargo_check(manifest, package)?;
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    report(out.status.success(), &stdout, &stderr)
}

/// Turns cargo's output into the lint verdict.
pub fn report(success: bool, stdout: &str, stderr: &str) -> Result<String, String> {
    let wiring = build_errors(stderr);
    let types = container_type_errors(stdout);
    if success {
        return Ok(
            "[OK] The container was linted successfully: all services are injected with values \
                   that are compatible with their type declarations."
                .into(),
        );
    }
    let mut msg = String::from("[ERROR] The container is invalid.\n");
    for e in &wiring {
        msg.push_str(&format!("\n  {e}"));
    }
    for e in &types {
        msg.push_str(&format!("\n{e}\n"));
    }
    if wiring.is_empty() && types.is_empty() {
        msg.push_str("\ncargo check failed outside the container:\n");
        msg.push_str(stderr.trim_end());
    }
    Err(msg)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_build_script_errors() {
        let stderr = "error: failed to run custom build command for `app`\n\n  --- stderr\n\n  thread 'main' panicked at x:\n\n  weld: the container could not be compiled (2 error(s)):\n\n    Cannot autowire service \"a\": ...\n\n    Circular reference detected ...\n\n  note: run with `RUST_BACKTRACE=1` environment variable\n";
        assert_eq!(
            build_errors(stderr),
            [
                "Cannot autowire service \"a\": ...",
                "Circular reference detected ..."
            ]
        );
        let r = report(false, "", stderr).unwrap_err();
        assert!(
            r.starts_with("[ERROR] The container is invalid.") && r.contains("Circular reference"),
            "{r}"
        );
    }

    /// Since the build script exits instead of panicking, there is no `note:` line
    /// after the errors; the next cargo `error:` line ends them.
    #[test]
    fn extracts_build_script_errors_without_panic_note() {
        let stderr = "error: failed to run custom build command for `app`\n\n  --- stderr\n\n  weld: the container could not be compiled (1 error(s)):\n\n    Cannot autowire service \"a\": ...\n\nerror: could not compile `app`\n";
        assert_eq!(build_errors(stderr), ["Cannot autowire service \"a\": ..."]);
    }

    #[test]
    fn extracts_type_errors_in_container_rs_only() {
        let msg = |file: &str, text: &str| {
            serde_json::json!({
                "reason": "compiler-message",
                "message": { "level": "error", "rendered": text, "spans": [{ "file_name": file }] }
            })
            .to_string()
        };
        let stdout = [
            msg("/out/container.rs", "error[E0277]: mismatch"),
            msg("src/lib.rs", "error: other"),
        ]
        .join("\n");
        assert_eq!(container_type_errors(&stdout), ["error[E0277]: mismatch"]);
        assert!(report(true, &stdout, "").unwrap().starts_with("[OK]"));
        assert!(report(false, "", "error: something else")
            .unwrap_err()
            .contains("outside the container"));
    }

    #[test]
    fn finds_metadata_written_by_build_scripts() {
        let dir = std::env::temp_dir().join(format!("weld-cli-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(METADATA), r#"{"version":1,"crate":"blog"}"#).unwrap();
        let line =
            serde_json::json!({ "reason": "build-script-executed", "out_dir": dir }).to_string();
        let other =
            serde_json::json!({ "reason": "build-script-executed", "out_dir": "/nonexistent" })
                .to_string();
        let found = metadata_files(&format!("{line}\n{other}\nnot json"));
        assert_eq!(found, [("blog".to_owned(), dir.join(METADATA))]);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
