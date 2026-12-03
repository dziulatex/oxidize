//! Two implementations of one trait: `#[as_alias]` picks the one `Arc<dyn Transport>` gets.

use std::sync::Mutex;
use weld::{as_alias, as_decorator, service};

pub trait Transport: Send + Sync {
    /// Delivers a message and returns a delivery receipt.
    fn send(&self, to: &str, body: &str) -> String;
}

#[service]
#[derive(Default)]
pub struct SmtpTransport {
    sent: Mutex<Vec<String>>,
}

impl SmtpTransport {
    pub fn sent(&self) -> Vec<String> {
        self.sent.lock().unwrap().clone()
    }
}

#[as_alias]
impl Transport for SmtpTransport {
    fn send(&self, to: &str, body: &str) -> String {
        self.sent.lock().unwrap().push(format!("{to}: {body}"));
        format!("smtp:{to}")
    }
}

#[service]
pub struct NullTransport;

impl Transport for NullTransport {
    fn send(&self, to: &str, _body: &str) -> String {
        format!("null:{to}")
    }
}

/// Decorator (Symfony `#[AsDecorator]`): wraps whatever `dyn Transport` resolves to.
/// Priority 10 is applied first, so it sits directly around `SmtpTransport`.
pub struct LoggingTransport {
    inner: std::sync::Arc<dyn Transport>,
    log: Mutex<Vec<String>>,
}

#[service]
#[as_decorator(Transport, priority = 10)]
impl LoggingTransport {
    pub fn new(#[inner] inner: std::sync::Arc<dyn Transport>) -> Self {
        LoggingTransport {
            inner,
            log: Mutex::new(Vec::new()),
        }
    }

    pub fn log(&self) -> Vec<String> {
        self.log.lock().unwrap().clone()
    }
}

impl Transport for LoggingTransport {
    fn send(&self, to: &str, body: &str) -> String {
        self.log.lock().unwrap().push(format!("sending to {to}"));
        self.inner.send(to, body)
    }
}

/// A second, stacked decorator (priority 5): the outermost one, wrapping `LoggingTransport`.
pub struct MetricsTransport {
    inner: std::sync::Arc<dyn Transport>,
    sent: std::sync::atomic::AtomicUsize,
}

#[service]
#[as_decorator(Transport, priority = 5)]
impl MetricsTransport {
    pub fn new(#[inner] inner: std::sync::Arc<dyn Transport>) -> Self {
        MetricsTransport {
            inner,
            sent: Default::default(),
        }
    }

    pub fn sent_count(&self) -> usize {
        self.sent.load(std::sync::atomic::Ordering::SeqCst)
    }
}

impl Transport for MetricsTransport {
    fn send(&self, to: &str, body: &str) -> String {
        self.sent.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.inner.send(to, body)
    }
}
