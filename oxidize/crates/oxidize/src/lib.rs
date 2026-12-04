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
pub mod log;
pub mod messenger;
pub mod pipeline;
pub mod registry;
pub mod services;
pub mod shared;
pub mod testing;
pub mod tree;

pub use body::Body;
pub use bridges::Violation;
pub use commands::{CommandArgs, CommandError};
pub use ctx::{
    Attributes, ChainBackend, Ctx, FromCtx, Natives, NoServices, ServiceBackend, ServiceError,
    ServiceRef, Session,
};
pub use http::{debug_errors, HttpError, IntoResponse, Json, Request, Response, User};
pub use listeners::ResponseEvent;
pub use messenger::{HandlerError, IntoHandlerResult};
pub use oxidize_macros::{
    command, is_granted, listener, message_handler, php_service, route, rust_fn, rust_service,
};

/// Version of the wire protocol between the Rust side and the Symfony bundle:
/// the mode B server's internal requests (request scope frames, the
/// authorization replay, the service endpoint, the access map) and the mode A
/// extension's `Oxidize\Kernel` API. The bundle has the same constant
/// (`Oxidize\Bundle\Protocol::VERSION`); both sides refuse to work with a
/// different one, so the bundle and the Rust binary must be deployed together.
/// Bump it with every incompatible change on either side.
pub const PROTOCOL_VERSION: u32 = 1;

pub mod prelude {
    pub use crate::{
        command, is_granted, listener, message_handler, php_service, route, rust_fn, rust_service,
        Body, CommandArgs, CommandError, Ctx, FromCtx, HandlerError, HttpError, IntoResponse, Json,
        Request, Response, ResponseEvent, ServiceError, User,
    };
}

#[doc(hidden)]
pub mod __private {
    pub use inventory;
    pub use serde_json;
}
