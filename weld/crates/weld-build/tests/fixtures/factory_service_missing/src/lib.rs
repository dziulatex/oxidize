//! A service factory method on a type that is not a service.
use weld::factory;

pub struct Pool;

pub struct PoolFactory;

impl PoolFactory {
    #[factory]
    pub fn create(&self) -> Pool {
        Pool
    }
}

weld::include_container!();
