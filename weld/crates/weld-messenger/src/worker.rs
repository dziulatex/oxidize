//! The worker (Symfony's `Worker` + `messenger:consume`): receives, dispatches, acks or
//! rejects, retries with the transport's strategy, and moves exhausted messages to the
//! failure transport.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::sync::Notify;

use crate::bus::Messenger;
use crate::envelope::Envelope;
use crate::error::{HandlerError, HandlerFailure, MessengerError, Result, RetryHint};
use crate::stamp::{Stamp, StampBox};
use crate::stamps::{
    DelayStamp, ErrorDetailsStamp, ReceivedStamp, RedeliveryStamp, SentToFailureTransportStamp,
};

/// `messenger:consume` options.
#[derive(Debug, Clone)]
pub struct WorkerOptions {
    /// `--limit`: stop after this many messages.
    pub limit: Option<u64>,
    /// `--failure-limit`: stop after this many failed messages.
    pub failure_limit: Option<u64>,
    /// `--time-limit`.
    pub time_limit: Option<Duration>,
    /// `--memory-limit`, in bytes (resident set size of the process).
    pub memory_limit: Option<u64>,
    /// `--sleep`: pause when no receiver had a message (default 1 s).
    pub sleep: Duration,
    /// How many `DelayStamp`/`RedeliveryStamp`s a retried envelope keeps (Symfony: 10).
    pub history_size: usize,
}

impl Default for WorkerOptions {
    fn default() -> Self {
        WorkerOptions {
            limit: None,
            failure_limit: None,
            time_limit: None,
            memory_limit: None,
            sleep: Duration::from_secs(1),
            history_size: 10,
        }
    }
}

/// Counters returned by [`Worker::run`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WorkerStats {
    pub handled: u64,
    pub failed: u64,
    pub retried: u64,
    pub sent_to_failure_transport: u64,
}

/// Stops a running worker after the message in progress (`messenger:stop-workers`, SIGTERM).
#[derive(Clone, Default)]
pub struct StopHandle {
    stop: Arc<AtomicBool>,
    notify: Arc<Notify>,
}

impl StopHandle {
    pub fn stop(&self) {
        self.stop.store(true, Ordering::SeqCst);
        self.notify.notify_waiters();
    }

    pub fn is_stopped(&self) -> bool {
        self.stop.load(Ordering::SeqCst)
    }

    async fn sleep(&self, d: Duration) {
        let notified = self.notify.notified();
        if self.is_stopped() {
            return;
        }
        tokio::select! {
            _ = tokio::time::sleep(d) => {}
            _ = notified => {}
        }
    }
}

pub struct Worker {
    messenger: Arc<Messenger>,
    receivers: Vec<String>,
    options: WorkerOptions,
    stop: StopHandle,
}

impl Worker {
    /// A worker consuming `receivers` in priority order (the first one is drained first).
    pub fn new<I: IntoIterator<Item = S>, S: Into<String>>(
        messenger: Arc<Messenger>,
        receivers: I,
        options: WorkerOptions,
    ) -> Self {
        Worker {
            messenger,
            receivers: receivers.into_iter().map(Into::into).collect(),
            options,
            stop: StopHandle::default(),
        }
    }

    pub fn stop_handle(&self) -> StopHandle {
        self.stop.clone()
    }

    /// Runs until a limit is reached or SIGTERM/SIGINT arrives; the message being handled
    /// when the signal comes is finished first.
    pub async fn run_until_signal(&self) -> Result<WorkerStats> {
        let stop = self.stop.clone();
        let signals = tokio::spawn(async move {
            wait_for_signal().await;
            tracing::info!("signal received, stopping the worker after the current message");
            stop.stop();
        });
        let result = self.run().await;
        signals.abort();
        result
    }

    /// Runs until a limit is reached or [`StopHandle::stop`] is called.
    pub async fn run(&self) -> Result<WorkerStats> {
        let mut transports = Vec::new();
        for name in &self.receivers {
            transports.push((name.clone(), Arc::clone(self.messenger.transport(name)?)));
        }
        let started = Instant::now();
        let mut stats = WorkerStats::default();
        while !self.stop.is_stopped() {
            let mut handled_any = false;
            for (name, transport) in &transports {
                let envelopes = match transport.get().await {
                    Ok(e) => e,
                    Err(e @ MessengerError::Decoding(_)) => {
                        // the receiver already rejected it (Symfony drops undecodable messages)
                        tracing::error!(transport = %name, error = %e, "could not decode a message");
                        handled_any = true;
                        continue;
                    }
                    Err(e) => return Err(e),
                };
                for envelope in envelopes {
                    handled_any = true;
                    self.handle(envelope, name, &mut stats).await?;
                    if self.should_stop(&stats, started) {
                        self.stop.stop();
                        break;
                    }
                }
                if handled_any {
                    // restart from the highest-priority receiver
                    break;
                }
            }
            if self.should_stop(&stats, started) {
                break;
            }
            if !handled_any {
                self.stop.sleep(self.options.sleep).await;
            }
        }
        Ok(stats)
    }

    fn should_stop(&self, stats: &WorkerStats, started: Instant) -> bool {
        let o = &self.options;
        o.limit.is_some_and(|l| stats.handled + stats.failed >= l)
            || o.failure_limit.is_some_and(|l| stats.failed >= l)
            || o.time_limit.is_some_and(|t| started.elapsed() >= t)
            || o.memory_limit
                .is_some_and(|m| resident_memory().is_some_and(|r| r > m))
    }

    async fn handle(
        &self,
        envelope: Envelope,
        transport: &str,
        stats: &mut WorkerStats,
    ) -> Result<()> {
        let receiver = self.messenger.transport(transport)?;
        let envelope = envelope.with(ReceivedStamp {
            transport_name: transport.to_owned(),
        });
        let class = envelope.message().php_class().to_owned();
        let result = match self.messenger.bus_for(&envelope) {
            Ok(bus) => bus.dispatch(envelope.clone(), Vec::new()).await,
            Err(e) => Err(e),
        };
        match result {
            Ok(_) => {
                tracing::info!(transport, class = %class, "message handled");
                receiver.ack(&envelope).await?;
                stats.handled += 1;
            }
            Err(error) => {
                stats.failed += 1;
                let (failed, failures) = match error {
                    MessengerError::HandlerFailed { envelope, failures } => (*envelope, failures),
                    other => (
                        envelope.clone(),
                        vec![HandlerFailure {
                            handler: String::new(),
                            error: HandlerError::new(other.to_string()).with_class(match other {
                                MessengerError::NoHandler { .. } => {
                                    "Symfony\\Component\\Messenger\\Exception\\NoHandlerForMessageException"
                                }
                                _ => "weld_messenger::MessengerError",
                            }),
                        }],
                    ),
                };
                tracing::warn!(transport, class = %class, error = %failures[0].error, "message failed");
                self.on_failed(failed, transport, &failures, stats).await?;
                receiver.reject(&envelope).await?;
            }
        }
        Ok(())
    }

    /// `AddErrorDetailsStampListener`, `SendFailedMessageForRetryListener` and
    /// `SendFailedMessageToFailureTransportListener`, in that order.
    async fn on_failed(
        &self,
        mut envelope: Envelope,
        transport: &str,
        failures: &[HandlerFailure],
        stats: &mut WorkerStats,
    ) -> Result<()> {
        let first = &failures[0].error;
        let details = ErrorDetailsStamp::new(&first.class, first.code, &first.message);
        if envelope
            .last::<ErrorDetailsStamp>()
            .is_none_or(|p| !p.same_error(&details))
        {
            envelope = envelope.with(details);
        }
        // what was received must not travel with the copy we send
        envelope.stamps_mut().retain(|s| s.0.sendable());

        let strategy = self.messenger.retry_strategy(transport);
        let hints: Vec<RetryHint> = failures.iter().map(|f| f.error.retry).collect();
        let should_retry = strategy.is_some()
            && (hints.iter().any(|h| matches!(h, RetryHint::Always(_)))
                || (!hints.iter().all(|h| *h == RetryHint::Never)
                    && strategy.unwrap().is_retryable(&envelope, Some(first))));
        if let (true, Some(strategy)) = (should_retry, strategy) {
            let fixed = hints
                .iter()
                .filter_map(|h| match h {
                    RetryHint::Always(Some(d)) => Some(*d),
                    _ => None,
                })
                .min();
            let delay = fixed.unwrap_or_else(|| strategy.waiting_time(&envelope, Some(first)));
            let count = envelope.retry_count() + 1;
            let h = self.options.history_size;
            let retry = with_limited_history(envelope, DelayStamp::new(delay as i64), h);
            let retry = with_limited_history(retry, RedeliveryStamp::new(count), h);
            tracing::warn!(
                transport,
                retry = count,
                delay_ms = delay,
                "sending for retry"
            );
            self.messenger.transport(transport)?.send(retry).await?;
            stats.retried += 1;
            return Ok(());
        }

        let Some(failure) = self.messenger.failure_transport_for(transport) else {
            tracing::error!(transport, "removing message from transport after failure");
            return Ok(());
        };
        if envelope
            .last::<SentToFailureTransportStamp>()
            .is_some_and(|s| s.original_receiver_name == transport)
        {
            return Ok(());
        }
        let envelope = envelope
            .with(SentToFailureTransportStamp {
                original_receiver_name: transport.to_owned(),
            })
            .with(DelayStamp::new(0))
            .with(RedeliveryStamp::new(0));
        tracing::info!(
            transport,
            failure_transport = failure,
            "sending to the failure transport"
        );
        self.messenger.transport(failure)?.send(envelope).await?;
        stats.sent_to_failure_transport += 1;
        Ok(())
    }
}

/// Adds `stamp`, keeping at most `size` stamps of its class: the first one and the newest
/// (Symfony's `withLimitedHistory`).
pub fn with_limited_history<S: Stamp>(envelope: Envelope, stamp: S, size: usize) -> Envelope {
    let history: Vec<S> = envelope.all::<S>().into_iter().cloned().collect();
    if history.len() < size {
        return envelope.with(stamp);
    }
    let mut kept = vec![history[0].clone()];
    let tail = size.saturating_sub(2);
    kept.extend(
        history[history.len().saturating_sub(tail)..]
            .iter()
            .cloned(),
    );
    kept.push(stamp);
    envelope
        .without_all::<S>()
        .with_all(kept.into_iter().map(StampBox::from))
}

/// Resident set size in bytes (Linux; `None` elsewhere).
pub fn resident_memory() -> Option<u64> {
    let statm = std::fs::read_to_string("/proc/self/statm").ok()?;
    let pages: u64 = statm.split_whitespace().nth(1)?.parse().ok()?;
    Some(pages * 4096)
}

async fn wait_for_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        let (Ok(mut term), Ok(mut int)) = (
            signal(SignalKind::terminate()),
            signal(SignalKind::interrupt()),
        ) else {
            return std::future::pending().await;
        };
        tokio::select! {
            _ = term.recv() => {}
            _ = int.recv() => {}
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}
