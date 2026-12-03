//! Build errors, worded after Symfony's DependencyInjection exceptions.

use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BuildError {
    /// A source file could not be read or parsed.
    Source { file: String, message: String },
    /// Autowiring failed (missing or ambiguous service, unsupported argument).
    Autowire(String),
    /// `Circular reference detected for service "a", path: "a -> b -> a".`
    CircularReference { id: String, path: Vec<String> },
    /// A parameter referenced by a service does not exist.
    ParameterNotFound { service: String, parameter: String },
    /// A malformed or unsupported `%env()%` expression.
    Env(String),
    /// A user compiler pass failed.
    Pass(String),
    /// Invalid configuration (duplicate attributes, bad arguments...).
    Config(String),
    /// A syntax or resolution error in an expression.
    Expression(String),
}

impl fmt::Display for BuildError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            BuildError::Source { file, message } => write!(f, "Cannot load \"{file}\": {message}"),
            BuildError::Autowire(m) | BuildError::Env(m) | BuildError::Pass(m) | BuildError::Config(m) | BuildError::Expression(m) => {
                f.write_str(m)
            }
            BuildError::CircularReference { id, path } => write!(
                f,
                "Circular reference detected for service \"{id}\", path: \"{}\".",
                path.join(" -> ")
            ),
            BuildError::ParameterNotFound { service, parameter } => write!(
                f,
                "The service \"{service}\" has a dependency on a non-existent parameter \"{parameter}\"."
            ),
        }
    }
}

impl std::error::Error for BuildError {}

/// All errors of one build, printed one per paragraph.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuildErrors(pub Vec<BuildError>);

impl fmt::Display for BuildErrors {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        writeln!(
            f,
            "weld: the container could not be compiled ({} error(s)):",
            self.0.len()
        )?;
        for e in &self.0 {
            writeln!(f, "\n  {e}")?;
        }
        Ok(())
    }
}

impl std::error::Error for BuildErrors {}
