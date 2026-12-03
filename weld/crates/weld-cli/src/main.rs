//! `weld`: inspect and lint Weld containers (Symfony's `debug:container`,
//! `debug:autowiring` and `lint:container`).
//!
//! The commands read the metadata written by `weld-build` next to the generated
//! container (`$OUT_DIR/weld-metadata.json`), obtained by running `cargo check` on
//! the crate, or a metadata file given with `--metadata`.

mod cargo;
mod render;

use serde_json::Value;
use std::process::ExitCode;

const USAGE: &str = "\
Usage: weld <command> [options]

Commands:
  debug:container [ID]   List services, or show one service (exact id or substring)
      --show-private     Include private services in the list
      --tag NAME         Services carrying a tag, with priorities and attributes
      --parameters       List parameters
  debug:autowiring [Q]   Types usable for autowiring (filtered by substring Q)
  lint                   Compile the container (cargo check) and report problems

Options:
  --manifest-path PATH   Cargo.toml of the crate (default: ./Cargo.toml)
  -p, --package NAME     Package to inspect in a workspace
  --metadata FILE        Read a weld-metadata.json instead of running cargo
  -h, --help             Show this help";

/// Parsed command line.
#[derive(Debug, Default, PartialEq)]
pub struct Cli {
    pub command: String,
    pub positional: Option<String>,
    pub show_private: bool,
    pub tag: Option<String>,
    pub parameters: bool,
    pub manifest_path: Option<String>,
    pub package: Option<String>,
    pub metadata: Option<String>,
}

pub fn parse_args(args: &[String]) -> Result<Cli, String> {
    let mut cli = Cli::default();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let mut value = |flag: &str| {
            it.next()
                .cloned()
                .ok_or_else(|| format!("{flag} needs a value"))
        };
        match a.as_str() {
            "-h" | "--help" => cli.command = "help".into(),
            "--show-private" => cli.show_private = true,
            "--parameters" => cli.parameters = true,
            "--tag" => cli.tag = Some(value(a)?),
            "--manifest-path" => cli.manifest_path = Some(value(a)?),
            "-p" | "--package" => cli.package = Some(value(a)?),
            "--metadata" => cli.metadata = Some(value(a)?),
            flag if flag.starts_with('-') => return Err(format!("unknown option {flag}")),
            word if cli.command.is_empty() => cli.command = word.to_owned(),
            word if cli.positional.is_none() => cli.positional = Some(word.to_owned()),
            word => return Err(format!("unexpected argument {word}")),
        }
    }
    if cli.command.is_empty() {
        cli.command = "help".into();
    }
    Ok(cli)
}

fn load(cli: &Cli) -> Result<Value, String> {
    let text = match &cli.metadata {
        Some(file) => {
            std::fs::read_to_string(file).map_err(|e| format!("cannot read {file}: {e}"))?
        }
        None => cargo::metadata(cli.manifest_path.as_deref(), cli.package.as_deref())?,
    };
    let value: Value = serde_json::from_str(&text).map_err(|e| format!("invalid metadata: {e}"))?;
    if value["version"] != 1 {
        return Err("unsupported metadata version (rebuild with a matching weld-build)".into());
    }
    Ok(value)
}

fn run(cli: &Cli) -> Result<String, String> {
    match cli.command.as_str() {
        "help" | "list" => Ok(USAGE.to_owned()),
        "debug:container" => {
            let m = load(cli)?;
            if cli.parameters {
                Ok(render::parameters(&m))
            } else if let Some(tag) = &cli.tag {
                Ok(render::tagged(&m, tag))
            } else if let Some(id) = &cli.positional {
                render::service(&m, id)
            } else {
                Ok(render::services(&m, cli.show_private))
            }
        }
        "debug:autowiring" => Ok(render::autowiring(&load(cli)?, cli.positional.as_deref())),
        "lint" => cargo::lint(cli.manifest_path.as_deref(), cli.package.as_deref()),
        other => Err(format!("Command \"{other}\" is not defined.\n\n{USAGE}")),
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = parse_args(&args).and_then(|cli| run(&cli));
    match result {
        Ok(out) => {
            println!("{out}");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(s: &str) -> Vec<String> {
        s.split_whitespace().map(str::to_owned).collect()
    }

    #[test]
    fn parses_commands_and_options() {
        let cli = parse_args(&args(
            "debug:container mailer --show-private -p blog --manifest-path x/Cargo.toml",
        ))
        .unwrap();
        assert_eq!(cli.command, "debug:container");
        assert_eq!(cli.positional.as_deref(), Some("mailer"));
        assert!(cli.show_private);
        assert_eq!(cli.package.as_deref(), Some("blog"));
        assert_eq!(cli.manifest_path.as_deref(), Some("x/Cargo.toml"));
        assert_eq!(parse_args(&[]).unwrap().command, "help");
        assert!(parse_args(&args("lint --bogus"))
            .unwrap_err()
            .contains("unknown option"));
        assert!(parse_args(&args("debug:container --tag"))
            .unwrap_err()
            .contains("needs a value"));
        assert!(parse_args(&args("a b c"))
            .unwrap_err()
            .contains("unexpected argument"));
    }

    #[test]
    fn unknown_command() {
        let e = run(&parse_args(&args("debug:router")).unwrap()).unwrap_err();
        assert!(e.starts_with("Command \"debug:router\" is not defined."));
    }
}
