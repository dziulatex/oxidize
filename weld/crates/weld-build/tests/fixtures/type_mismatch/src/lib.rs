//! A string parameter injected into a u16: the build script accepts it, rustc rejects
//! the generated container. (Public: unused private services are removed before dumping.)
use weld::service;

pub struct Server;
#[service(public = true)]
impl Server {
    pub fn new(#[param("app.port")] port: u16) -> Self {
        let _ = port;
        Server
    }
}

weld::include_container!();
