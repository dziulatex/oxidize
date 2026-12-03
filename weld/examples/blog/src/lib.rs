//! A tiny blog whose services are wired by a Weld container compiled in `build.rs`.

pub mod audit;
pub mod blog;
pub mod clock;
pub mod config;
pub mod console;
pub mod dispatcher;
pub mod environments;
pub mod events;
pub mod expressions;
pub mod factory;
pub mod lazy;
pub mod mailer;
pub mod notifier;
pub mod rendering;
pub mod repository;
pub mod request_id;
pub mod settings;
pub mod transport;
pub mod visibility;

weld::include_container!();
