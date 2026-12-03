//! Oxidize: write Symfony controllers in Rust.
//!
//! ```ignore
//! use oxidize::prelude::*;
//!
//! #[route("/hello/{name}", methods = ["GET"])]
//! #[is_granted("ROLE_USER")]
//! fn hello(name: String) -> String {
//!     format!("Hello, {name}!")
//! }
//! ```
//! Handlers do not depend on the transport: the PHP extension (mode A) and a
//! native server (mode B) call them through [`registry::dispatch`].

mod body;
pub mod bridges;
pub mod commands;
mod ctx;
pub mod functions;
mod http;
pub mod listeners;
pub mod messenger;
pub mod pipeline;
pub mod registry;
pub mod services;
pub mod shared;
pub mod testing;
pub mod tree;

pub use bridges::Violation;
pub use ctx::{Attributes, ChainBackend, Session, Ctx, FromCtx, Natives, NoServices, ServiceBackend, ServiceError, ServiceRef};
pub use body::Body;
pub use http::{HttpError, IntoResponse, Json, Request, Response, User};
pub use messenger::{HandlerError, IntoHandlerResult};
pub use listeners::ResponseEvent;
pub use commands::{CommandArgs, CommandError};
pub use oxidize_macros::{command, is_granted, listener, message_handler, php_service, route, rust_fn, rust_service};

pub mod prelude {
    pub use crate::{Body, command, CommandArgs, CommandError, is_granted, listener, message_handler, php_service, route, rust_fn, rust_service, FromCtx, ServiceError, Ctx, HandlerError, ResponseEvent, HttpError, IntoResponse, Json, Request, Response, User};
}

#[doc(hidden)]
pub mod __private {
    pub use inventory;
    pub use serde_json;
}
