//! `#[command]` through the registry, without PHP.

use oxidize::commands::{commands, run_command, ArgMode, ArgSpec, OptionMode, OptionSpec};
use oxidize::prelude::*;
use oxidize::NoServices;
use serde_json::json;

#[command(
    name = "app:report",
    description = "Monthly report",
    args = ["month: The month (1-12)", "year?=2026", "tags*"],
    options = ["format=text: Output format", "shout|s", "limit=", "only=*"]
)]
fn report(args: CommandArgs, _ctx: &Ctx) -> Result<i32, CommandError> {
    let month: u32 = args.argument("month")?;
    if month > 12 {
        return Err(CommandError::from(format!("no month {month}")));
    }
    let line = format!(
        "{}/{} as {}",
        month,
        args.argument::<String>("year")?,
        args.option::<String>("format")?
    );
    args.writeln(if args.flag("shout") {
        line.to_uppercase()
    } else {
        line
    });
    Ok(0)
}

#[command(name = "app:noop")]
fn noop(_args: CommandArgs) {}

#[command(name = "app:explode")]
fn explode(args: CommandArgs) -> i32 {
    args.writeln("before");
    panic!("command exploded")
}

#[test]
fn registered_with_specs() {
    let names: Vec<_> = commands().iter().map(|c| c.name).collect();
    assert_eq!(names, ["app:explode", "app:noop", "app:report"]);
    let r = commands()
        .into_iter()
        .find(|c| c.name == "app:report")
        .unwrap();
    assert_eq!(r.description, "Monthly report");
    assert_eq!(
        r.arguments,
        &[
            ArgSpec {
                name: "month",
                mode: ArgMode::Required,
                description: "The month (1-12)",
                default: None
            },
            ArgSpec {
                name: "year",
                mode: ArgMode::Optional,
                description: "",
                default: Some("2026")
            },
            ArgSpec {
                name: "tags",
                mode: ArgMode::Array,
                description: "",
                default: None
            },
        ]
    );
    assert_eq!(
        r.options[0],
        OptionSpec {
            name: "format",
            shortcut: None,
            mode: OptionMode::Value,
            description: "Output format",
            default: Some("text")
        }
    );
    assert_eq!(
        r.options[1],
        OptionSpec {
            name: "shout",
            shortcut: Some("s"),
            mode: OptionMode::Flag,
            description: "",
            default: None
        }
    );
    assert_eq!(
        (r.options[2].mode, r.options[2].default),
        (OptionMode::Value, None)
    );
    assert_eq!(r.options[3].mode, OptionMode::Array);
}

#[test]
fn runs_with_output_codes_and_errors() {
    let input = json!({ "arguments": { "month": "3", "year": "2026" }, "options": { "format": "csv", "shout": true } });
    let out = run_command("app:report", input, &NoServices).unwrap();
    assert_eq!(
        (out.code, out.output.as_str(), out.error),
        (0, "3/2026 AS CSV\n", None)
    );
    let bad = run_command(
        "app:report",
        json!({ "arguments": { "month": "13" } }),
        &NoServices,
    )
    .unwrap();
    assert_eq!((bad.code, bad.error.as_deref()), (1, Some("no month 13")));
    assert_eq!(
        run_command("app:noop", json!({}), &NoServices)
            .unwrap()
            .code,
        0
    );
    let boom = run_command("app:explode", json!({}), &NoServices).unwrap();
    assert_eq!((boom.code, boom.output.as_str()), (1, "before\n"));
    assert!(boom.error.unwrap().contains("panicked: command exploded"));
    assert!(run_command("app:nope", json!({}), &NoServices)
        .unwrap_err()
        .contains("No Rust command named"));
}
