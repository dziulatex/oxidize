//! `weld-orm` command line:
//!
//! ```text
//! weld-orm codegen metadata.json -o src/entity/     generate Rust entities from Doctrine metadata
//! weld-orm codegen metadata.json --check -o DIR     fail when DIR differs from what codegen writes
//! weld-orm schema-check metadata.json --database-url URL
//!                                                   compare Doctrine metadata with the live schema
//! ```

use std::path::PathBuf;
use std::process::ExitCode;
use weld_orm::metadata::MetadataDocument;
use weld_orm::{codegen, schema_check, Database};

const USAGE: &str = "usage:
  weld-orm codegen <metadata.json> -o <dir> [--check]
  weld-orm schema-check <metadata.json> --database-url <url>   (or $DATABASE_URL)";

struct Args {
    command: String,
    input: PathBuf,
    output: Option<PathBuf>,
    check: bool,
    url: Option<String>,
}

fn parse(mut it: impl Iterator<Item = String>) -> Result<Args, String> {
    let command = it.next().ok_or(USAGE)?;
    let mut args = Args {
        command,
        input: PathBuf::new(),
        output: None,
        check: false,
        url: None,
    };
    while let Some(a) = it.next() {
        match a.as_str() {
            "-o" | "--output" => {
                args.output = Some(it.next().ok_or("-o needs a directory")?.into())
            }
            "--check" => args.check = true,
            "--database-url" => args.url = Some(it.next().ok_or("--database-url needs a value")?),
            "-h" | "--help" => return Err(USAGE.into()),
            s if s.starts_with('-') => return Err(format!("unknown option {s}\n{USAGE}")),
            s => args.input = s.into(),
        }
    }
    if args.input.as_os_str().is_empty() {
        return Err(USAGE.into());
    }
    Ok(args)
}

fn load(path: &PathBuf) -> Result<MetadataDocument, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))
}

fn codegen_cmd(a: &Args) -> Result<(), String> {
    let doc = load(&a.input)?;
    let out = a.output.clone().ok_or("codegen needs -o <dir>")?;
    let g = codegen::generate(&doc).map_err(|e| e.to_string())?;
    for w in &g.warnings {
        eprintln!("warning: {w}");
    }
    if a.check {
        let mut stale = Vec::new();
        for (name, content) in &g.files {
            if std::fs::read_to_string(out.join(name)).ok().as_deref() != Some(content.as_str()) {
                stale.push(name.clone());
            }
        }
        if !stale.is_empty() {
            return Err(format!(
                "generated entities are out of date: {}",
                stale.join(", ")
            ));
        }
        println!("{} files up to date in {}", g.files.len(), out.display());
        return Ok(());
    }
    codegen::write(&g, &out).map_err(|e| e.to_string())?;
    println!("{} files written to {}", g.files.len(), out.display());
    Ok(())
}

async fn schema_check_cmd(a: &Args) -> Result<(), String> {
    let doc = load(&a.input)?;
    let url = a
        .url
        .clone()
        .or_else(|| std::env::var("DATABASE_URL").ok())
        .ok_or("--database-url or DATABASE_URL is required")?;
    let db = Database::connect(&url).await.map_err(|e| e.to_string())?;
    let entities: Vec<_> = doc.entities.iter().collect();
    let diffs = schema_check::compare_with_database(&entities, &db)
        .await
        .map_err(|e| e.to_string())?;
    for d in &diffs {
        println!("{d}");
    }
    let errors = schema_check::errors(&diffs).len();
    if errors > 0 {
        return Err(format!("{errors} schema error(s)"));
    }
    println!(
        "schema matches the Doctrine metadata ({} entities, {} warnings)",
        entities.len(),
        diffs.len()
    );
    Ok(())
}

fn main() -> ExitCode {
    let args = match parse(std::env::args().skip(1)) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::from(2);
        }
    };
    let result = match args.command.as_str() {
        "codegen" => codegen_cmd(&args),
        "schema-check" => tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| e.to_string())
            .and_then(|rt| rt.block_on(schema_check_cmd(&args))),
        other => Err(format!("unknown command {other}\n{USAGE}")),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}
