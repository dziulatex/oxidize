//! Services already moved to Rust, wired by a Weld container (see build.rs).
//! The mode B server provides them to handlers before falling back to PHP.

use crate::handlers::Greeter;
use oxidize::ServiceError;
use weld::{as_alias, service};

/// Replaces `App\Service\Greeter` for Rust callers: `GreeterService` resolves here.
#[service]
pub struct RustGreeter;

#[as_alias]
impl Greeter for RustGreeter {
    fn greet(&self, name: &str) -> Result<String, ServiceError> {
        if name.trim().is_empty() || name == "error" {
            return Err(ServiceError::Call {
                id: "RustGreeter".into(),
                method: "greet".into(),
                message: "InvalidArgumentException: Name must not be empty".into(),
            });
        }
        Ok(format!("Hello, {name}! (greeted by Rust)"))
    }
}
