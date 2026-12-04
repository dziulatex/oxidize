//! Message buses and [`Messenger`], the configured whole (Symfony's `framework.messenger`).

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

use crate::envelope::Envelope;
use crate::error::{MessengerError, Result};
use crate::handler::{HandlerDescriptor, HandlersLocator};
use crate::message::{Message, MessageRegistry};
use crate::middleware::{
    AddBusNameStampMiddleware, HandleMessageMiddleware, Middleware, SendMessageMiddleware, Stack,
    Transports,
};
use crate::retry::{MultiplierRetryStrategy, RetryStrategy};
use crate::routing::Routing;
use crate::serializer::{Serializer, SymfonySerializer};
use crate::stamp::StampBox;
use crate::transport::{SharedTransport, Transport};

/// Symfony's default bus name.
pub const DEFAULT_BUS: &str = "messenger.bus.default";

/// A message bus: a middleware chain (Symfony's `MessageBus`).
#[derive(Clone)]
pub struct MessageBus {
    name: String,
    middleware: Arc<[Arc<dyn Middleware>]>,
}

impl MessageBus {
    pub fn new(name: impl Into<String>, middleware: Vec<Arc<dyn Middleware>>) -> Self {
        MessageBus {
            name: name.into(),
            middleware: middleware.into(),
        }
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    /// Dispatches a message (or an envelope) with extra stamps; returns the final envelope.
    ///
    /// ```ignore
    /// bus.dispatch(OrderPlaced { .. }, vec![DelayStamp::new(5_000).into()]).await?;
    /// ```
    pub async fn dispatch(
        &self,
        message: impl Into<Envelope>,
        stamps: Vec<StampBox>,
    ) -> Result<Envelope> {
        let envelope = message.into().with_all(stamps);
        Stack::new(&self.middleware).next(envelope).await
    }
}

/// The configured messenger: buses, transports, routing, retry and failure transports.
pub struct Messenger {
    buses: HashMap<String, MessageBus>,
    default_bus: String,
    transports: Arc<Transports>,
    retry: HashMap<String, Arc<dyn RetryStrategy>>,
    failure_transports: HashMap<String, String>,
    serializer: Arc<dyn Serializer>,
}

impl Messenger {
    pub fn builder() -> MessengerBuilder {
        MessengerBuilder::default()
    }

    /// The default bus.
    pub fn bus(&self) -> &MessageBus {
        &self.buses[&self.default_bus]
    }

    pub fn bus_named(&self, name: &str) -> Option<&MessageBus> {
        self.buses.get(name)
    }

    /// The bus a received envelope belongs to (its `BusNameStamp`), else the default bus
    /// (Symfony's `RoutableMessageBus`).
    pub fn bus_for(&self, envelope: &Envelope) -> Result<&MessageBus> {
        match envelope.last::<crate::stamps::BusNameStamp>() {
            Some(s) => self.buses.get(&s.bus_name).or_else(|| {
                // PHP may name buses the Rust side does not define: fall back like Symfony
                // does when a fallback bus is configured.
                self.buses.get(&self.default_bus)
            }),
            None => self.buses.get(&self.default_bus),
        }
        .ok_or_else(|| MessengerError::config("no message bus is configured"))
    }

    /// Dispatches on the default bus.
    pub async fn dispatch(
        &self,
        message: impl Into<Envelope>,
        stamps: Vec<StampBox>,
    ) -> Result<Envelope> {
        self.bus().dispatch(message, stamps).await
    }

    pub fn transport(&self, name: &str) -> Result<&SharedTransport> {
        self.transports.get(name).ok_or_else(|| {
            MessengerError::config(format!("The receiver \"{name}\" does not exist."))
        })
    }

    pub fn transport_names(&self) -> impl Iterator<Item = &str> {
        self.transports.keys().map(String::as_str)
    }

    pub fn retry_strategy(&self, transport: &str) -> Option<&Arc<dyn RetryStrategy>> {
        self.retry.get(transport)
    }

    /// The failure transport for messages failing on `transport`.
    pub fn failure_transport_for(&self, transport: &str) -> Option<&str> {
        self.failure_transports.get(transport).map(String::as_str)
    }

    pub fn serializer(&self) -> &Arc<dyn Serializer> {
        &self.serializer
    }

    /// `messenger:setup-transports`.
    pub async fn setup_transports(&self) -> Result<()> {
        for t in self.transports.values() {
            t.setup().await?;
        }
        Ok(())
    }
}

struct BusConfig {
    middleware: Vec<Arc<dyn Middleware>>,
    allow_no_handlers: bool,
}

/// Builds a [`Messenger`]; method names follow `framework.messenger` keys.
pub struct MessengerBuilder {
    registry: Option<MessageRegistry>,
    serializer: Option<Arc<dyn Serializer>>,
    transports: Transports,
    dsns: Vec<(String, String, BTreeMap<String, String>)>,
    routing: Routing,
    handlers: HandlersLocator,
    buses: BTreeMap<String, BusConfig>,
    default_bus: String,
    retry: HashMap<String, Option<Arc<dyn RetryStrategy>>>,
    failure_transport: Option<String>,
    failure_per_transport: HashMap<String, String>,
    connections: crate::transport::dsn_factory::Connections,
}

impl Default for MessengerBuilder {
    fn default() -> Self {
        MessengerBuilder {
            registry: None,
            serializer: None,
            transports: Transports::new(),
            dsns: Vec::new(),
            routing: Routing::new(),
            handlers: HandlersLocator::from_inventory(),
            buses: BTreeMap::new(),
            default_bus: DEFAULT_BUS.into(),
            retry: HashMap::new(),
            failure_transport: None,
            failure_per_transport: HashMap::new(),
            connections: Default::default(),
        }
    }
}

impl MessengerBuilder {
    /// Message types to decode (default: every `#[message]` type in the binary).
    pub fn registry(mut self, registry: MessageRegistry) -> Self {
        self.registry = Some(registry);
        self
    }

    /// The serializer for every transport (default: [`SymfonySerializer`]).
    pub fn serializer(mut self, serializer: Arc<dyn Serializer>) -> Self {
        self.serializer = Some(serializer);
        self
    }

    /// A transport instance (`transports: name: ...`).
    pub fn transport(mut self, name: &str, transport: impl Transport + 'static) -> Self {
        self.transports.insert(name.into(), Arc::new(transport));
        self
    }

    pub fn shared_transport(mut self, name: &str, transport: SharedTransport) -> Self {
        self.transports.insert(name.into(), transport);
        self
    }

    /// A transport from a DSN (`transports: name: '%env(DSN)%'`), created at `build()`.
    pub fn transport_dsn(self, name: &str, dsn: &str) -> Self {
        self.transport_dsn_with(name, dsn, BTreeMap::new())
    }

    /// Like [`transport_dsn`](Self::transport_dsn) with `options:`.
    pub fn transport_dsn_with(
        mut self,
        name: &str,
        dsn: &str,
        options: BTreeMap<String, String>,
    ) -> Self {
        self.dsns.push((name.into(), dsn.into(), options));
        self
    }

    /// A Doctrine connection for `doctrine://<name>` DSNs (`doctrine.dbal.connections`).
    /// Accepts DBAL URLs (`sqlite:///path`, `postgresql://...?serverVersion=16`) and sqlx URLs.
    pub fn doctrine_connection(mut self, name: &str, url: &str) -> Self {
        self.connections.urls.insert(name.into(), url.into());
        self
    }

    /// `routing: 'App\Message\X': [transports]` (also `App\Message\*` and `*`).
    pub fn route<I: IntoIterator<Item = S>, S: Into<String>>(
        mut self,
        class: &str,
        transports: I,
    ) -> Self {
        self.routing.route(class, transports);
        self
    }

    pub fn route_type<M: Message, I: IntoIterator<Item = S>, S: Into<String>>(
        mut self,
        transports: I,
    ) -> Self {
        self.routing.route_type::<M, _, _>(transports);
        self
    }

    /// Replaces the handlers (default: every `#[as_message_handler]` free function).
    pub fn handlers(mut self, handlers: HandlersLocator) -> Self {
        self.handlers = handlers;
        self
    }

    pub fn handler(mut self, handler: HandlerDescriptor) -> Self {
        self.handlers.add(handler);
        self
    }

    /// Declares a bus (`buses: name: { middleware: [...] }`). Custom middleware runs after
    /// `add_bus_name_stamp_middleware` and before sending/handling, as in Symfony.
    pub fn bus(mut self, name: &str, middleware: Vec<Arc<dyn Middleware>>) -> Self {
        self.buses.insert(
            name.into(),
            BusConfig {
                middleware,
                allow_no_handlers: false,
            },
        );
        self
    }

    /// `default_middleware: { allow_no_handlers: true }` for a bus.
    pub fn allow_no_handlers(mut self, bus: &str) -> Self {
        if let Some(b) = self.buses.get_mut(bus) {
            b.allow_no_handlers = true;
        } else {
            self.buses.insert(
                bus.into(),
                BusConfig {
                    middleware: Vec::new(),
                    allow_no_handlers: true,
                },
            );
        }
        self
    }

    /// `default_bus:`.
    pub fn default_bus(mut self, name: &str) -> Self {
        self.default_bus = name.into();
        self
    }

    /// `transports: name: { retry_strategy: ... }`. Every other transport gets Symfony's
    /// default (3 retries, 1 s, ×2, 10 % jitter).
    pub fn retry_strategy(
        mut self,
        transport: &str,
        strategy: impl RetryStrategy + 'static,
    ) -> Self {
        self.retry
            .insert(transport.into(), Some(Arc::new(strategy)));
        self
    }

    /// No retries on this transport.
    pub fn no_retry(mut self, transport: &str) -> Self {
        self.retry.insert(transport.into(), None);
        self
    }

    /// `failure_transport:` (global).
    pub fn failure_transport(mut self, name: &str) -> Self {
        self.failure_transport = Some(name.into());
        self
    }

    /// `transports: name: { failure_transport: ... }`.
    pub fn failure_transport_for(mut self, transport: &str, failure: &str) -> Self {
        self.failure_per_transport
            .insert(transport.into(), failure.into());
        self
    }

    pub fn build(mut self) -> Result<Messenger> {
        let registry = self
            .registry
            .take()
            .unwrap_or_else(|| MessageRegistry::global().clone());
        let serializer = self
            .serializer
            .take()
            .unwrap_or_else(|| Arc::new(SymfonySerializer::new(registry)));
        for (name, dsn, options) in std::mem::take(&mut self.dsns) {
            let t = crate::transport::dsn_factory::create(
                &dsn,
                &options,
                &serializer,
                &self.connections,
            )?;
            self.transports.insert(name, t);
        }
        if !self.buses.contains_key(&self.default_bus) {
            self.buses.insert(
                self.default_bus.clone(),
                BusConfig {
                    middleware: Vec::new(),
                    allow_no_handlers: false,
                },
            );
        }
        for name in self.routing.targets() {
            if !self.transports.contains_key(name) {
                return Err(MessengerError::config(format!(
                    "Invalid Messenger routing configuration: invalid transport \"{name}\"."
                )));
            }
        }
        let transports = Arc::new(self.transports);
        let routing = Arc::new(self.routing);
        let handlers = Arc::new(self.handlers);
        let mut buses = HashMap::new();
        for (name, cfg) in self.buses {
            let mut chain: Vec<Arc<dyn Middleware>> = vec![Arc::new(AddBusNameStampMiddleware {
                bus_name: name.clone(),
            })];
            chain.extend(cfg.middleware);
            chain.push(Arc::new(SendMessageMiddleware {
                routing: Arc::clone(&routing),
                transports: Arc::clone(&transports),
            }));
            chain.push(Arc::new(HandleMessageMiddleware {
                handlers: Arc::clone(&handlers),
                bus_name: name.clone(),
                allow_no_handlers: cfg.allow_no_handlers,
            }));
            buses.insert(name.clone(), MessageBus::new(name, chain));
        }
        let mut retry = HashMap::new();
        for (name, t) in transports.iter() {
            if t.is_sync() {
                continue;
            }
            match self.retry.remove(name) {
                Some(Some(s)) => {
                    retry.insert(name.clone(), s);
                }
                Some(None) => {}
                None => {
                    retry.insert(
                        name.clone(),
                        Arc::new(MultiplierRetryStrategy::default()) as Arc<dyn RetryStrategy>,
                    );
                }
            }
        }
        let mut failure_transports = HashMap::new();
        for name in transports.keys() {
            let target = self
                .failure_per_transport
                .get(name)
                .or(self.failure_transport.as_ref());
            if let Some(f) = target {
                if !transports.contains_key(f) {
                    return Err(MessengerError::config(format!(
                        "The failure transport \"{f}\" does not exist."
                    )));
                }
                if f != name {
                    failure_transports.insert(name.clone(), f.clone());
                }
            }
        }
        Ok(Messenger {
            buses,
            default_bus: self.default_bus,
            transports,
            retry,
            failure_transports,
            serializer,
        })
    }
}
