//! Control case: the same shapes, correctly wired, must build.
use std::sync::Arc;
use weld::{as_alias, service};

pub trait Transport: Send + Sync {}

#[service]
pub struct Smtp;
#[as_alias]
impl Transport for Smtp {}

#[service]
pub struct Null;
impl Transport for Null {}

pub struct Server;
#[service]
impl Server {
    pub fn new(transport: Arc<dyn Transport>, #[param("app.port")] port: u16) -> Self {
        let _ = (transport, port);
        Server
    }
}

weld::include_container!();
