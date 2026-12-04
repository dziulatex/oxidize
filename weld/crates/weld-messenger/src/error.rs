//! Errors: [`MessengerError`] for the bus, transports and worker; [`HandlerError`] for handlers.

use std::fmt;

use crate::envelope::Envelope;

/// What a handler returns on failure (Symfony: the exception a handler throws).
///
/// Any `std::error::Error` converts into it with `?`. The retry decision mirrors Symfony's
/// marker interfaces: [`HandlerError::unrecoverable`] is never retried
/// (`UnrecoverableExceptionInterface`), [`HandlerError::recoverable`] is always retried
/// (`RecoverableExceptionInterface`), optionally after a fixed delay.
#[derive(Debug, Clone)]
pub struct HandlerError {
    /// Written as `exceptionClass` in the `ErrorDetailsStamp` (a Rust type name here).
    pub class: String,
    pub message: String,
    /// `exceptionCode` in the `ErrorDetailsStamp`.
    pub code: i64,
    pub retry: RetryHint,
}

/// How a failure affects retrying.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RetryHint {
    /// Ask the transport's retry strategy (the default).
    Strategy,
    /// Never retry (`UnrecoverableMessageHandlingException`).
    Never,
    /// Always retry, optionally after this many milliseconds
    /// (`RecoverableMessageHandlingException` with `retryDelay`).
    Always(Option<u64>),
}

impl HandlerError {
    /// A failure that follows the transport's retry strategy.
    pub fn new(message: impl Into<String>) -> Self {
        HandlerError {
            class: "weld_messenger::HandlerError".into(),
            message: message.into(),
            code: 0,
            retry: RetryHint::Strategy,
        }
    }

    /// A failure that is never retried.
    pub fn unrecoverable(message: impl Into<String>) -> Self {
        HandlerError {
            class:
                "Symfony\\Component\\Messenger\\Exception\\UnrecoverableMessageHandlingException"
                    .into(),
            retry: RetryHint::Never,
            ..Self::new(message)
        }
    }

    /// A failure that is always retried (even past `max_retries`).
    pub fn recoverable(message: impl Into<String>) -> Self {
        HandlerError {
            class: "Symfony\\Component\\Messenger\\Exception\\RecoverableMessageHandlingException"
                .into(),
            retry: RetryHint::Always(None),
            ..Self::new(message)
        }
    }

    /// For a recoverable failure: retry after `ms` milliseconds instead of the strategy delay.
    pub fn with_retry_delay(mut self, ms: u64) -> Self {
        self.retry = RetryHint::Always(Some(ms));
        self
    }

    pub fn with_code(mut self, code: i64) -> Self {
        self.code = code;
        self
    }

    pub fn with_class(mut self, class: impl Into<String>) -> Self {
        self.class = class.into();
        self
    }
}

impl fmt::Display for HandlerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl<E: std::error::Error + Send + Sync + 'static> From<E> for HandlerError {
    fn from(e: E) -> Self {
        HandlerError::new(e.to_string()).with_class(std::any::type_name::<E>())
    }
}

/// One failed handler inside [`MessengerError::HandlerFailed`].
#[derive(Debug, Clone)]
pub struct HandlerFailure {
    pub handler: String,
    pub error: HandlerError,
}

/// Errors of the bus, the transports and the worker.
#[derive(Debug)]
pub enum MessengerError {
    /// The envelope could not be decoded (Symfony: `MessageDecodingFailedException`).
    Decoding(String),
    /// No handler for this message on this bus/transport (`NoHandlerForMessageException`).
    NoHandler { class: String },
    /// One or more handlers failed (`HandlerFailedException`). The envelope carries the
    /// `HandledStamp`s of the handlers that succeeded, so a retry skips them.
    HandlerFailed {
        envelope: Box<Envelope>,
        failures: Vec<HandlerFailure>,
    },
    /// A transport could not send, receive, ack or reject (`TransportException`).
    Transport(String),
    /// Misconfiguration: unknown transport/bus, invalid DSN or option (`InvalidArgumentException`).
    Config(String),
}

impl MessengerError {
    pub fn transport(e: impl fmt::Display) -> Self {
        MessengerError::Transport(e.to_string())
    }

    pub fn config(e: impl fmt::Display) -> Self {
        MessengerError::Config(e.to_string())
    }

    /// The handler errors, if this is a handler failure.
    pub fn handler_failures(&self) -> &[HandlerFailure] {
        match self {
            MessengerError::HandlerFailed { failures, .. } => failures,
            _ => &[],
        }
    }
}

impl fmt::Display for MessengerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            MessengerError::Decoding(m) => write!(f, "could not decode message: {m}"),
            MessengerError::NoHandler { class } => {
                write!(f, "No handler for message \"{class}\".")
            }
            MessengerError::HandlerFailed { envelope, failures } => {
                let class = envelope.message().php_class().to_owned();
                let first = failures
                    .first()
                    .map(|x| x.error.message.as_str())
                    .unwrap_or("");
                if failures.len() == 1 {
                    write!(f, "Handling \"{class}\" failed: {first}")
                } else {
                    write!(
                        f,
                        "Handling \"{class}\" failed: {first} (and {} more)",
                        failures.len() - 1
                    )
                }
            }
            MessengerError::Transport(m) => write!(f, "transport error: {m}"),
            MessengerError::Config(m) => write!(f, "{m}"),
        }
    }
}

impl std::error::Error for MessengerError {}

impl From<serde_json::Error> for MessengerError {
    fn from(e: serde_json::Error) -> Self {
        MessengerError::Decoding(e.to_string())
    }
}

pub type Result<T, E = MessengerError> = std::result::Result<T, E>;
