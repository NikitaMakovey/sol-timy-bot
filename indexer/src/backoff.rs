//! Exponential backoff used by the webhook dispatcher and the WS reconnect loop.

use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Backoff {
    pub base: Duration,
    pub max: Duration,
}

impl Backoff {
    pub const WEBHOOK: Backoff = Backoff { base: Duration::from_secs(2), max: Duration::from_secs(15 * 60) };
    pub const RECONNECT: Backoff = Backoff { base: Duration::from_millis(500), max: Duration::from_secs(30) };

    /// Deterministic delay before retry number `attempt` (1-based):
    /// `base * 2^(attempt-1)`, capped at `max`. Never overflows.
    pub fn delay(&self, attempt: u32) -> Duration {
        let exp = attempt.saturating_sub(1).min(31);
        self.base.checked_mul(1u32 << exp).map_or(self.max, |d| d.min(self.max))
    }

    /// `delay(attempt)` with "equal jitter": uniformly in `[d/2, d]`, so
    /// replicas retrying the same failure spread out but never retry sooner
    /// than half the nominal delay.
    pub fn delay_with_jitter(&self, attempt: u32) -> Duration {
        let d = self.delay(attempt);
        let half = d / 2;
        let extra = rand::random_range(0..=half.as_millis() as u64);
        half + Duration::from_millis(extra)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn doubles_and_caps() {
        let b = Backoff { base: Duration::from_secs(2), max: Duration::from_secs(60) };
        let got: Vec<u64> = (1..=8).map(|a| b.delay(a).as_secs()).collect();
        assert_eq!(got, vec![2, 4, 8, 16, 32, 60, 60, 60]);
        assert_eq!(b.delay(0), Duration::from_secs(2));
        assert_eq!(b.delay(u32::MAX), Duration::from_secs(60));
        assert_eq!(Backoff::WEBHOOK.delay(1_000), Backoff::WEBHOOK.max);
    }

    #[test]
    fn jitter_stays_in_bounds() {
        let b = Backoff { base: Duration::from_millis(1000), max: Duration::from_secs(10) };
        for attempt in 1..6 {
            let nominal = b.delay(attempt);
            for _ in 0..200 {
                let d = b.delay_with_jitter(attempt);
                assert!(d >= nominal / 2 && d <= nominal, "{d:?} vs {nominal:?}");
            }
        }
    }
}
