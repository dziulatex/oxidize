//! Tags and autoconfiguration: every `Channel` implementation is tagged automatically
//! (`#[autoconfigure_tag]`, Symfony's `#[AutoconfigureTag]`), then injected as a
//! priority-ordered list (`#[autowire_iterator]`) and as a lazy keyed locator
//! (`#[autowire_locator]`).

use crate::mailer::Mailer;
use std::sync::Arc;
use weld::{as_tagged_item, autoconfigure_tag, service, tag, ServiceLocator};

#[autoconfigure_tag]
pub trait Channel: Send + Sync {
    fn deliver(&self, message: &str) -> String;
}

/// Priority 10 and locator key "email" for its autoconfigured tag.
pub struct EmailChannel {
    mailer: Arc<Mailer>,
}

#[service]
#[as_tagged_item(index = "email", priority = 10)]
impl EmailChannel {
    pub fn new(mailer: Arc<Mailer>) -> Self {
        EmailChannel { mailer }
    }
}

impl Channel for EmailChannel {
    fn deliver(&self, message: &str) -> String {
        self.mailer.notify_admin(message)
    }
}

/// Default priority 0; locator key falls back to the service id.
#[service]
pub struct LogChannel;

impl Channel for LogChannel {
    fn deliver(&self, message: &str) -> String {
        format!("log:{message}")
    }
}

/// An explicit tag with the same name wins over the autoconfigured one.
#[service]
#[tag("blog::notifier::Channel", priority = 20, key = "slack")]
pub struct SlackChannel;

impl Channel for SlackChannel {
    fn deliver(&self, message: &str) -> String {
        format!("slack:{message}")
    }
}

/// Sends to every channel, highest priority first.
pub struct Notifier {
    channels: Vec<Arc<dyn Channel>>,
}

#[service]
impl Notifier {
    pub fn new(#[autowire_iterator] channels: Vec<Arc<dyn Channel>>) -> Self {
        Notifier { channels }
    }

    pub fn broadcast(&self, message: &str) -> Vec<String> {
        self.channels.iter().map(|c| c.deliver(message)).collect()
    }
}

/// Picks one channel by key; channels are built only when asked for.
pub struct ChannelRegistry {
    channels: ServiceLocator<dyn Channel>,
}

#[service]
impl ChannelRegistry {
    pub fn new(#[autowire_locator] channels: ServiceLocator<dyn Channel>) -> Self {
        ChannelRegistry { channels }
    }

    pub fn send(&self, key: &str, message: &str) -> Option<String> {
        self.channels.get(key).map(|c| c.deliver(message))
    }

    pub fn keys(&self) -> Vec<&'static str> {
        self.channels.keys().collect()
    }
}
