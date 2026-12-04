//! #[as_alias] on an impl that covers every Handler<E>: there is no single trait to alias.
use weld::{as_alias, service};

pub trait Handler<E>: Send + Sync {}

#[service]
pub struct Audit;
#[as_alias]
impl<E> Handler<E> for Audit {}

weld::include_container!();
