//! Symfony console commands written in Rust (`#[command]`), registered by the
//! bundle as real console commands (visible in `bin/console list`).
//!
//! ```ignore
//! #[command(name = "app:rust-report", description = "Monthly report",
//!           args = ["month: The month (1-12)", "year?=2026"],
//!           options = ["format=text: Output format", "shout|s"])]
//! fn report(args: CommandArgs, ctx: &Ctx) -> Result<i32, CommandError> {
//!     let month: u32 = args.argument("month")?;
//!     args.writeln(format!("Report for {month}"));
//!     Ok(0)
//! }
//! ```
//!
//! Argument specs: `name` (required), `name?` (optional), `name?=default`,
//! `name*` (optional list), `name+` (required list). Option specs: `name` or
//! `name|n` (a flag), `name=` (takes a value), `name=default`, `name=*` (list).
//! A `: description` suffix documents either.

use crate::{Ctx, ServiceBackend, ServiceError};
use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::{Map, Value};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::{Arc, Mutex};

/// How an argument is declared.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ArgMode {
    Required,
    Optional,
    /// Optional list.
    Array,
    /// Required list.
    RequiredArray,
}

/// How an option is declared.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum OptionMode {
    /// A flag without a value.
    Flag,
    /// Takes a value.
    Value,
    /// Takes several values (`--tag=a --tag=b`).
    Array,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ArgSpec {
    pub name: &'static str,
    pub mode: ArgMode,
    pub description: &'static str,
    pub default: Option<&'static str>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct OptionSpec {
    pub name: &'static str,
    pub shortcut: Option<&'static str>,
    pub mode: OptionMode,
    pub description: &'static str,
    pub default: Option<&'static str>,
}

pub type CommandFn = fn(CommandArgs, &Ctx<'_>) -> Result<i32, CommandError>;

/// A command declared with `#[command]`.
pub struct Command {
    pub name: &'static str,
    pub description: &'static str,
    pub arguments: &'static [ArgSpec],
    pub options: &'static [OptionSpec],
    pub handler: CommandFn,
}

inventory::collect!(Command);

/// A command failure: printed as an error by the console, exit code 1.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandError(pub String);

impl std::fmt::Display for CommandError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for CommandError {}

impl From<ServiceError> for CommandError {
    fn from(e: ServiceError) -> Self {
        Self(e.to_string())
    }
}

impl From<String> for CommandError {
    fn from(s: String) -> Self {
        Self(s)
    }
}

impl From<&str> for CommandError {
    fn from(s: &str) -> Self {
        Self(s.to_string())
    }
}

/// The input of a run (arguments and declared options) and its output buffer.
/// Output is returned to the console when the command ends (not streamed).
#[derive(Debug, Clone, Default)]
pub struct CommandArgs {
    arguments: Map<String, Value>,
    options: Map<String, Value>,
    output: Arc<Mutex<String>>,
}

impl CommandArgs {
    pub fn new(arguments: Map<String, Value>, options: Map<String, Value>) -> Self {
        Self {
            arguments,
            options,
            output: Arc::default(),
        }
    }

    fn get<T: DeserializeOwned>(
        map: &Map<String, Value>,
        kind: &str,
        name: &str,
    ) -> Result<T, CommandError> {
        let v = map.get(name).cloned().unwrap_or(Value::Null);
        // Console input is text: let "12" be read as a number.
        let v = match v {
            Value::String(s) => {
                serde_json::from_str::<T>(&s).or_else(|_| serde_json::from_value(Value::String(s)))
            }
            other => serde_json::from_value(other),
        };
        v.map_err(|e| CommandError(format!("Invalid {kind} \"{name}\": {e}")))
    }

    /// The value of an argument (`Option<T>` for optional ones).
    pub fn argument<T: DeserializeOwned>(&self, name: &str) -> Result<T, CommandError> {
        Self::get(&self.arguments, "argument", name)
    }

    /// The value of an option (`Option<T>` when it has no default).
    pub fn option<T: DeserializeOwned>(&self, name: &str) -> Result<T, CommandError> {
        Self::get(&self.options, "option", name)
    }

    /// Whether a flag option was given.
    pub fn flag(&self, name: &str) -> bool {
        self.options
            .get(name)
            .and_then(Value::as_bool)
            .unwrap_or(false)
    }

    /// Appends a line to the output.
    pub fn writeln(&self, line: impl AsRef<str>) {
        let mut out = self.output.lock().unwrap_or_else(|p| p.into_inner());
        out.push_str(line.as_ref());
        out.push('\n');
    }

    /// The output written so far.
    pub fn output(&self) -> String {
        self.output
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }
}

/// What a command may return: an exit code, `()` (0), or a `Result` of either.
pub trait IntoExitCode {
    fn into_exit_code(self) -> Result<i32, CommandError>;
}

impl IntoExitCode for i32 {
    fn into_exit_code(self) -> Result<i32, CommandError> {
        Ok(self)
    }
}

impl IntoExitCode for () {
    fn into_exit_code(self) -> Result<i32, CommandError> {
        Ok(0)
    }
}

impl<T: IntoExitCode, E: Into<CommandError>> IntoExitCode for Result<T, E> {
    fn into_exit_code(self) -> Result<i32, CommandError> {
        self.map_err(Into::into)?.into_exit_code()
    }
}

/// The result of a run, handed back to the console.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CommandOutcome {
    pub code: i32,
    pub output: String,
    /// The error message when the command failed.
    pub error: Option<String>,
}

/// All commands, sorted by name.
pub fn commands() -> Vec<&'static Command> {
    let mut all: Vec<_> = inventory::iter::<Command>.into_iter().collect();
    all.sort_by_key(|c| c.name);
    all
}

/// Names declared more than once.
pub fn duplicate_commands() -> Vec<&'static str> {
    let all = commands();
    let mut dups: Vec<_> = all
        .windows(2)
        .filter(|w| w[0].name == w[1].name)
        .map(|w| w[0].name)
        .collect();
    dups.dedup();
    dups
}

/// Runs command `name` with `input` = `{"arguments": {..}, "options": {..}}`.
pub fn run_command(
    name: &str,
    input: Value,
    backend: &dyn ServiceBackend,
) -> Result<CommandOutcome, String> {
    let cmd = inventory::iter::<Command>
        .into_iter()
        .find(|c| c.name == name)
        .ok_or_else(|| format!("No Rust command named \"{name}\""))?;
    let map = |key: &str| {
        input
            .get(key)
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default()
    };
    let args = CommandArgs::new(map("arguments"), map("options"));
    let buffer = args.clone();
    let ctx = Ctx::new(backend);
    let result = catch_unwind(AssertUnwindSafe(|| (cmd.handler)(args, &ctx))).unwrap_or_else(|p| {
        Err(CommandError(format!(
            "Rust command \"{name}\" panicked: {}",
            crate::registry::panic_message(p.as_ref())
        )))
    });
    Ok(match result {
        Ok(code) => CommandOutcome {
            code,
            output: buffer.output(),
            error: None,
        },
        Err(e) => CommandOutcome {
            code: 1,
            output: buffer.output(),
            error: Some(e.0),
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn args(a: Value, o: Value) -> CommandArgs {
        CommandArgs::new(
            a.as_object().cloned().unwrap(),
            o.as_object().cloned().unwrap(),
        )
    }

    #[test]
    fn typed_access_to_console_text() {
        let a = args(
            json!({ "month": "12", "tags": ["a", "b"], "year": null }),
            json!({ "format": "json", "shout": true }),
        );
        assert_eq!(a.argument::<u32>("month").unwrap(), 12);
        assert_eq!(a.argument::<String>("month").unwrap(), "12");
        assert_eq!(a.argument::<Vec<String>>("tags").unwrap(), ["a", "b"]);
        assert_eq!(a.argument::<Option<u32>>("year").unwrap(), None);
        assert_eq!(a.option::<String>("format").unwrap(), "json");
        assert!(a.flag("shout") && !a.flag("quiet"));
        assert!(a
            .argument::<u32>("tags")
            .unwrap_err()
            .0
            .starts_with("Invalid argument \"tags\""));
        a.writeln("one");
        a.clone().writeln("two");
        assert_eq!(a.output(), "one\ntwo\n");
    }

    #[test]
    fn exit_codes() {
        assert_eq!(3.into_exit_code(), Ok(3));
        assert_eq!(().into_exit_code(), Ok(0));
        assert_eq!(
            Err::<i32, _>("bad").into_exit_code(),
            Err(CommandError("bad".into()))
        );
    }
}
