//! A unit-struct service: constructed as `SystemClock`, no constructor needed.

use weld::service;

#[service]
pub struct SystemClock;

impl SystemClock {
    /// Seconds since the Unix epoch.
    pub fn now(&self) -> u64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs())
    }
}
