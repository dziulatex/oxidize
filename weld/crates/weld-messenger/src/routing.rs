//! Routing: message class → transport names (`framework.messenger.routing`), and the
//! senders it resolves to (Symfony's `SendersLocator`).

use std::collections::BTreeMap;

use crate::envelope::Envelope;
use crate::message::Message;
use crate::stamps::TransportNamesStamp;

/// `routing:` entries. Keys are PHP class names, `Namespace\*` wildcards, or `*`.
#[derive(Debug, Clone, Default)]
pub struct Routing {
    routes: BTreeMap<String, Vec<String>>,
}

impl Routing {
    pub fn new() -> Self {
        Self::default()
    }

    /// Routes a PHP class, `App\Message\*`, or `*` to transports.
    pub fn route<I, S>(&mut self, class_or_pattern: &str, transports: I) -> &mut Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.routes
            .entry(class_or_pattern.to_owned())
            .or_default()
            .extend(transports.into_iter().map(Into::into));
        self
    }

    /// Routes the message type `M`.
    pub fn route_type<M: Message, I, S>(&mut self, transports: I) -> &mut Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.route(M::PHP_CLASS, transports)
    }

    /// Transport names for an envelope: its `TransportNamesStamp` if any, else the routes of
    /// the class, else of the closest namespace wildcard, else of `*`.
    pub fn transports_for(&self, envelope: &Envelope) -> Vec<String> {
        if let Some(stamp) = envelope.last::<TransportNamesStamp>() {
            return stamp.transport_names.clone();
        }
        self.transports_for_class(envelope.message().php_class())
    }

    pub fn transports_for_class(&self, class: &str) -> Vec<String> {
        if let Some(t) = self.routes.get(class) {
            return t.clone();
        }
        // App\Message\Sub\X → App\Message\Sub\*, App\Message\*, App\*
        let mut prefix = class;
        while let Some(i) = prefix.rfind('\\') {
            prefix = &prefix[..i];
            if let Some(t) = self.routes.get(&format!("{prefix}\\*")) {
                return t.clone();
            }
        }
        self.routes.get("*").cloned().unwrap_or_default()
    }

    /// Every transport name some route points to.
    pub fn targets(&self) -> impl Iterator<Item = &str> {
        self.routes.values().flatten().map(String::as_str)
    }

    pub fn is_empty(&self) -> bool {
        self.routes.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_then_namespace_then_star() {
        let mut r = Routing::new();
        r.route("App\\Message\\A", ["a"])
            .route("App\\Message\\*", ["ns"])
            .route("App\\*", ["app"])
            .route("*", ["all"]);
        assert_eq!(r.transports_for_class("App\\Message\\A"), ["a"]);
        assert_eq!(r.transports_for_class("App\\Message\\B"), ["ns"]);
        assert_eq!(r.transports_for_class("App\\Message\\Sub\\C"), ["ns"]);
        assert_eq!(r.transports_for_class("App\\Other"), ["app"]);
        assert_eq!(r.transports_for_class("Vendor\\X"), ["all"]);
        assert!(Routing::new().transports_for_class("X").is_empty());
    }
}
