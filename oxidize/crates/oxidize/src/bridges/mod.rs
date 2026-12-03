//! Bridges to Symfony components, reachable from Rust through `Ctx`. Each one is a
//! group of state operations served by the bundle (`Bridge\Ops\*`), so it works in
//! mode A (extension) and mode B (internal service endpoint) alike.

pub mod cache;
pub mod dbal;
pub mod events;
pub mod serializer;
pub mod twig;
pub mod validator;

pub use cache::Cache;
pub use dbal::Dbal;
pub use validator::Violation;
