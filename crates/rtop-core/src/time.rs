// Copyright (c) 2026 Martin Schröder <info@swedishembedded.com>
//
// SPDX-License-Identifier: Apache-2.0

//! Monotonic time used for every rate computation.
//!
//! Wall-clock time can jump; rates are always derived from [`Timestamp`]s
//! produced by a [`Clock`]. Tests inject [`VirtualClock`] so schedules and
//! rates are deterministic.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// Nanoseconds on a monotonic clock with an arbitrary origin.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Timestamp(pub u64);

impl Timestamp {
    pub const ZERO: Timestamp = Timestamp(0);

    pub fn from_millis(ms: u64) -> Self {
        Timestamp(ms.saturating_mul(1_000_000))
    }

    pub fn as_nanos(self) -> u64 {
        self.0
    }

    /// Elapsed time since `earlier`, or `None` when `earlier` is not earlier.
    pub fn since(self, earlier: Timestamp) -> Option<Duration> {
        self.0
            .checked_sub(earlier.0)
            .filter(|d| *d > 0)
            .map(Duration::from_nanos)
    }

    /// Saturating elapsed time (zero when `earlier` is in the future).
    pub fn saturating_since(self, earlier: Timestamp) -> Duration {
        Duration::from_nanos(self.0.saturating_sub(earlier.0))
    }

    pub fn plus(self, d: Duration) -> Timestamp {
        Timestamp(
            self.0
                .saturating_add(u64::try_from(d.as_nanos()).unwrap_or(u64::MAX)),
        )
    }
}

/// Source of monotonic timestamps.
pub trait Clock: Send + Sync + std::fmt::Debug {
    fn now(&self) -> Timestamp;
}

/// Real monotonic clock (CLOCK_MONOTONIC via [`Instant`]).
#[derive(Debug, Clone)]
pub struct MonotonicClock {
    origin: Instant,
}

impl MonotonicClock {
    pub fn new() -> Self {
        MonotonicClock {
            origin: Instant::now(),
        }
    }
}

impl Default for MonotonicClock {
    fn default() -> Self {
        Self::new()
    }
}

impl Clock for MonotonicClock {
    fn now(&self) -> Timestamp {
        // +1 so that the first reading is never Timestamp::ZERO, which
        // callers use as "never observed".
        Timestamp(u64::try_from(self.origin.elapsed().as_nanos()).unwrap_or(u64::MAX - 1) + 1)
    }
}

/// Manually advanced clock for deterministic tests.
#[derive(Debug, Clone, Default)]
pub struct VirtualClock {
    nanos: Arc<AtomicU64>,
}

impl VirtualClock {
    pub fn new(start: Timestamp) -> Self {
        VirtualClock {
            nanos: Arc::new(AtomicU64::new(start.0)),
        }
    }

    pub fn advance(&self, d: Duration) {
        let n = u64::try_from(d.as_nanos()).unwrap_or(u64::MAX);
        self.nanos.fetch_add(n, Ordering::SeqCst);
    }

    pub fn set(&self, t: Timestamp) {
        self.nanos.store(t.0, Ordering::SeqCst);
    }
}

impl Clock for VirtualClock {
    fn now(&self) -> Timestamp {
        Timestamp(self.nanos.load(Ordering::SeqCst))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn since_rejects_non_positive_elapsed() {
        assert_eq!(Timestamp(5).since(Timestamp(5)), None);
        assert_eq!(Timestamp(4).since(Timestamp(5)), None);
        assert_eq!(
            Timestamp(7).since(Timestamp(5)),
            Some(Duration::from_nanos(2))
        );
    }

    #[test]
    fn virtual_clock_is_shared_between_clones() {
        let c = VirtualClock::new(Timestamp::from_millis(1));
        let d = c.clone();
        c.advance(Duration::from_millis(9));
        assert_eq!(d.now(), Timestamp::from_millis(10));
    }

    #[test]
    fn timestamp_arithmetic_is_exact_and_saturating() {
        assert_eq!(Timestamp(42).as_nanos(), 42);
        assert_eq!(
            Timestamp(9).saturating_since(Timestamp(4)),
            Duration::from_nanos(5)
        );
        assert_eq!(Timestamp(4).saturating_since(Timestamp(9)), Duration::ZERO);
        assert_eq!(Timestamp(10).plus(Duration::from_nanos(5)), Timestamp(15));
        assert_eq!(
            Timestamp(u64::MAX - 1).plus(Duration::from_secs(1)),
            Timestamp(u64::MAX)
        );
        assert_eq!(Timestamp::from_millis(u64::MAX), Timestamp(u64::MAX));
    }

    #[test]
    fn virtual_clock_can_be_set_and_real_clock_is_nonzero_and_monotonic() {
        let c = VirtualClock::default();
        assert_eq!(c.now(), Timestamp::ZERO);
        c.set(Timestamp(77));
        assert_eq!(c.now(), Timestamp(77));

        let m = MonotonicClock::default();
        let first = m.now();
        assert!(
            first > Timestamp::ZERO,
            "ZERO is reserved for never observed"
        );
        std::thread::sleep(Duration::from_millis(20));
        let elapsed = m.now().since(first).expect("time moves forward");
        assert!(elapsed >= Duration::from_millis(20));
    }
}
