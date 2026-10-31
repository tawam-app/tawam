//! Reconnect timing: immediately, then 1 s, 2 s, 4 s ... up to a cap, each
//! with ±20 % jitter so many phones don't retry in lockstep.

use std::time::Duration;

#[derive(Debug)]
pub struct Backoff {
    attempt: u32,
    max: Duration,
}

impl Backoff {
    pub fn new(max: Duration) -> Self {
        Self { attempt: 0, max }
    }

    /// Delay before the next attempt.
    pub fn next_delay(&mut self) -> Duration {
        let base = self.base(self.attempt);
        self.attempt = self.attempt.saturating_add(1);
        jitter(base)
    }

    /// Start over: something changed (network, screen on, desktop announced itself).
    pub fn reset(&mut self) {
        self.attempt = 0;
    }

    fn base(&self, attempt: u32) -> Duration {
        if attempt == 0 {
            return Duration::ZERO;
        }
        let exp = Duration::from_secs(1u64 << (attempt - 1).min(16));
        exp.min(self.max)
    }
}

/// Scales `d` by a random factor in [0.8, 1.2].
fn jitter(d: Duration) -> Duration {
    if d.is_zero() {
        return d;
    }
    let mut byte = [0u8; 1];
    crate::pairing::random_bytes(&mut byte);
    let factor = 0.8 + 0.4 * (f64::from(byte[0]) / 255.0);
    d.mul_f64(factor)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grows_to_the_cap_then_stays() {
        let b = Backoff::new(Duration::from_secs(30));
        let secs: Vec<u64> = (0..9).map(|n| b.base(n).as_secs()).collect();
        assert_eq!(secs, [0, 1, 2, 4, 8, 16, 30, 30, 30]);
        assert_eq!(b.base(u32::MAX), Duration::from_secs(30));
    }

    #[test]
    fn first_retry_is_immediate_and_reset_starts_over() {
        let mut b = Backoff::new(Duration::from_secs(30));
        assert_eq!(b.next_delay(), Duration::ZERO);
        b.next_delay();
        b.next_delay();
        b.reset();
        assert_eq!(b.next_delay(), Duration::ZERO);
    }

    #[test]
    fn jitter_stays_within_twenty_percent() {
        for _ in 0..200 {
            let d = jitter(Duration::from_secs(10));
            assert!(
                d >= Duration::from_secs(8) && d <= Duration::from_secs(12),
                "{d:?}"
            );
        }
    }
}
