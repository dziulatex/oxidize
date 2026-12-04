//! Retry strategies (Symfony's `RetryStrategyInterface` / `MultiplierRetryStrategy`).

use crate::envelope::Envelope;
use crate::error::HandlerError;

/// Decides whether and when a failed message is retried.
pub trait RetryStrategy: Send + Sync {
    fn is_retryable(&self, envelope: &Envelope, error: Option<&HandlerError>) -> bool;
    /// Milliseconds to wait before the retry.
    fn waiting_time(&self, envelope: &Envelope, error: Option<&HandlerError>) -> u64;
}

/// `framework.messenger.transports.<name>.retry_strategy`: `max_retries`, `delay`,
/// `multiplier`, `max_delay`, `jitter` with Symfony's defaults (3, 1000, 2, 0, 0.1).
#[derive(Debug, Clone, PartialEq)]
pub struct MultiplierRetryStrategy {
    pub max_retries: u32,
    pub delay_ms: u64,
    pub multiplier: f64,
    /// 0 = no maximum.
    pub max_delay_ms: u64,
    /// Random ± fraction of the delay, in `[0, 1]`.
    pub jitter: f64,
}

impl Default for MultiplierRetryStrategy {
    /// The values FrameworkBundle uses when a transport has no `retry_strategy`.
    fn default() -> Self {
        MultiplierRetryStrategy {
            max_retries: 3,
            delay_ms: 1000,
            multiplier: 2.0,
            max_delay_ms: 0,
            jitter: 0.1,
        }
    }
}

impl MultiplierRetryStrategy {
    /// # Panics
    /// On the values Symfony rejects: `multiplier < 1`, `jitter` outside `[0, 1]`.
    pub fn new(max_retries: u32, delay_ms: u64, multiplier: f64, max_delay_ms: u64) -> Self {
        assert!(
            multiplier >= 1.0,
            "Multiplier must be greater than zero: \"{multiplier}\" given."
        );
        MultiplierRetryStrategy {
            max_retries,
            delay_ms,
            multiplier,
            max_delay_ms,
            jitter: 0.0,
        }
    }

    pub fn with_jitter(mut self, jitter: f64) -> Self {
        assert!(
            (0.0..=1.0).contains(&jitter),
            "Jitter must be between 0 and 1: \"{jitter}\" given."
        );
        self.jitter = jitter;
        self
    }

    /// The delay for the retry after `retries` previous ones, given a random number in
    /// `[-randomness, randomness]` picked by `rand` (PHP: `random_int`).
    pub fn delay_for(&self, retries: u32, rand: impl FnOnce(i64) -> i64) -> u64 {
        let mut delay = self.delay_ms as f64 * self.multiplier.powi(retries as i32);
        if self.jitter > 0.0 {
            let randomness = (delay * self.jitter).min(i64::MAX as f64) as i64;
            delay += rand(randomness) as f64;
        }
        if self.max_delay_ms != 0 && delay > self.max_delay_ms as f64 {
            return self.max_delay_ms;
        }
        delay.ceil().clamp(0.0, i64::MAX as f64) as u64
    }
}

impl RetryStrategy for MultiplierRetryStrategy {
    fn is_retryable(&self, envelope: &Envelope, _: Option<&HandlerError>) -> bool {
        envelope.retry_count() < self.max_retries
    }

    fn waiting_time(&self, envelope: &Envelope, _: Option<&HandlerError>) -> u64 {
        use rand::Rng;
        self.delay_for(envelope.retry_count(), |r| {
            if r <= 0 {
                0
            } else {
                rand::thread_rng().gen_range(-r..=r)
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn symfony_examples() {
        // delay 1000, multiplier 2: 1000, 2000, 4000; max_delay caps
        let s = MultiplierRetryStrategy::new(3, 1000, 2.0, 0);
        assert_eq!([0, 1, 2].map(|r| s.delay_for(r, |_| 0)), [1000, 2000, 4000]);
        let s = MultiplierRetryStrategy::new(3, 1000, 2.0, 3000);
        assert_eq!(s.delay_for(2, |_| 0), 3000);
        let s = MultiplierRetryStrategy::new(3, 1000, 1.5, 0);
        assert_eq!(s.delay_for(1, |_| 0), 1500);
        assert_eq!(s.delay_for(3, |_| 0), 3375);
    }

    proptest! {
        /// With jitter, the delay stays within ±jitter of the base delay (before the cap),
        /// never exceeds max_delay, and the base sequence is non-decreasing.
        #[test]
        fn delay_bounds(delay in 0u64..100_000, mult in 1.0f64..4.0, retries in 0u32..12,
                        max in prop_oneof![Just(0u64), 1u64..1_000_000], jitter in 0.0f64..=1.0,
                        pick in -1.0f64..=1.0) {
            let s = MultiplierRetryStrategy::new(5, delay, mult, max).with_jitter(jitter);
            let base = delay as f64 * mult.powi(retries as i32);
            let got = s.delay_for(retries, |r| (r as f64 * pick) as i64);
            if max != 0 {
                prop_assert!(got <= max);
            }
            let bound = base * jitter + 1.0;
            if max == 0 || base + bound < max as f64 {
                prop_assert!((got as f64 - base).abs() <= bound, "got {got}, base {base}");
            }
            let plain = MultiplierRetryStrategy::new(5, delay, mult, max);
            prop_assert!(plain.delay_for(retries, |_| 0) <= plain.delay_for(retries + 1, |_| 0));
        }
    }
}
