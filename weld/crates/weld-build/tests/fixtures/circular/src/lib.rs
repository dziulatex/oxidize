//! A needs B, B needs A.
use std::sync::Arc;
use weld::service;

pub struct A;
#[service]
impl A {
    pub fn new(b: Arc<B>) -> Self {
        let _ = b;
        A
    }
}

pub struct B;
#[service]
impl B {
    pub fn new(a: Arc<A>) -> Self {
        let _ = a;
        B
    }
}

weld::include_container!();
