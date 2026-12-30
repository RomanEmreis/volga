//! Tools and data structures for a GCRA (Generic Cell Rate Algorithm) limiter.

use super::{
    MICROS_PER_SEC, RateLimiter, SystemTimeSource, TimeSource,
    storage::{self, Storage},
    store::{GcraParams, GcraStore},
};
use std::{
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering::*},
    },
    time::Duration,
};

const DEFAULT_EVICTION: Duration = Duration::from_secs(60);

/// Internal per-key state for the GCRA algorithm.
///
/// - `tat_us`: theoretical arrival time (TAT) in microseconds
/// - `last_seen_us`: last access time in microseconds (for eviction)
#[derive(Debug)]
struct Entry {
    /// Theoretical arrival time in seconds since UNIX_EPOCH.
    tat_us: AtomicU64,

    /// Last access time in microseconds (for eviction)
    last_seen_us: AtomicU64,
}

impl storage::Entry for Entry {
    #[inline]
    fn last_active(&self) -> u64 {
        self.last_seen_us.load(Acquire)
    }
}

/// In-memory [`GcraStore`] backed by a concurrent hash map.
///
/// This is the default store used by [`GcraRateLimiter`].
/// It holds per-key TAT state in a `DashMap` and evicts idle keys
/// during `check` calls.
#[derive(Debug, Clone)]
pub struct InMemoryGcraStore {
    storage: Arc<Storage<Entry>>,
}

impl InMemoryGcraStore {
    /// Creates a new empty in-memory GCRA store.
    pub fn new() -> Self {
        Self {
            storage: Arc::new(Storage::new(MICROS_PER_SEC)),
        }
    }
}

impl Default for InMemoryGcraStore {
    fn default() -> Self {
        Self::new()
    }
}

impl GcraStore for InMemoryGcraStore {
    #[inline]
    fn check_and_advance(&self, params: GcraParams) -> bool {
        let GcraParams {
            key,
            now_us,
            emission_interval_us,
            burst_allowance_us,
            eviction_grace_us,
        } = params;

        let entry = self
            .storage
            .entry(key, now_us, eviction_grace_us, || Entry {
                tat_us: AtomicU64::new(now_us),
                last_seen_us: AtomicU64::new(now_us),
            });

        // Touch last_seen (best-effort; eviction is approximate anyway).
        entry.last_seen_us.store(now_us, Release);

        let mut current_tat = entry.tat_us.load(Relaxed);
        loop {
            // limit boundary: allow if now >= tat - allowance
            let limit = current_tat.saturating_sub(burst_allowance_us);
            if now_us < limit {
                return false;
            }

            // next tat: max(now, tat) + tau
            let base = now_us.max(current_tat);
            let next_tat = base.saturating_add(emission_interval_us);

            match entry
                .tat_us
                .compare_exchange(current_tat, next_tat, AcqRel, Relaxed)
            {
                Ok(_) => return true,
                Err(next) => current_tat = next,
            }
        }
    }
}

/// A GCRA (Generic Cell Rate Algorithm) rate limiter.
///
/// GCRA enforces an average rate with optional burst tolerance, using
/// the "theoretical arrival time" of the next allowed request.
///
/// ## Characteristics
///
/// - **Smooth traffic** with strong average rate guarantees.
/// - **Burst tolerance** controlled via a configurable burst size.
/// - **Lock-free hot path** using atomic updates.
/// - **Eviction** of inactive keys without a background task.
///
/// ## Algorithm
///
/// The algorithm uses:
///
/// - `t = now`
/// - `tau = 1 / rate` (emission interval)
/// - `burst = burst_size` (maximum burst tokens)
/// - `limit = tau * burst`
///
/// Request is allowed if:
///
/// ```text
/// t + limit >= tat
/// ```
///
/// When allowed, the new `tat` is:
///
/// ```text
/// tat = max(t, tat) + tau
/// ```
///
/// ## Eviction
///
/// Entries not touched for longer than `eviction_grace_us` are removed during
/// `check` calls, those of keys that never come back included: all of them are
/// looked at once per grace period at most. No background jobs are required.
///
/// The period is never shorter than a spent burst takes to recover, `tau * burst`: an entry
/// evicted earlier would give its client the whole burst before it is due.
///
/// ## When to use
///
/// This limiter is suitable when:
///
/// - smooth request pacing is desired,
/// - burst tolerance should be explicit,
/// - an O(1) per-request algorithm is needed.
#[derive(Debug)]
pub struct GcraRateLimiter<T: TimeSource = SystemTimeSource, S: GcraStore = InMemoryGcraStore> {
    store: S,
    emission_interval_us: u64,
    burst_allowance_us: u64,
    burst: u32,
    eviction_grace_us: u64,
    time_source: T,
}

impl<T: TimeSource, S: GcraStore> RateLimiter for GcraRateLimiter<T, S> {
    /// Checks whether the rate limit has been exceeded for the given `key`.
    ///
    /// Returns `true` if the request is allowed, or `false` if the rate
    /// limit has been reached.
    #[inline]
    fn check(&self, key: u64) -> bool {
        self.store.check_and_advance(GcraParams {
            key,
            now_us: self.time_source.now_micros(),
            emission_interval_us: self.emission_interval_us,
            burst_allowance_us: self.burst_allowance_us,
            eviction_grace_us: self.eviction_grace_us,
        })
    }
}

impl GcraRateLimiter {
    /// Creates a new GCRA rate limiter using the system clock
    /// and the default in-memory store.
    ///
    /// # Parameters
    ///
    /// - `rate_per_second`: average rate in requests per second.
    /// - `burst`: maximum burst size allowed.
    ///
    /// # Panics
    ///
    /// Panics if:
    ///
    /// - `rate_per_second` is not finite (`NaN` or +/-infinity).
    /// - `rate_per_second` is not positive (`<= 0.0`).
    /// - `burst` is `0` (must be at least `1`).
    ///
    /// # Example
    /// ```
    /// use volga_rate_limiter::{RateLimiter, GcraRateLimiter};
    ///
    /// let limiter = GcraRateLimiter::new(0.1, 2);
    /// let client = 42; // a client's partition key, such as a hashed IP
    ///
    /// assert!(limiter.check(client));
    /// assert!(limiter.check(client));
    /// assert!(!limiter.check(client));
    /// ```
    #[inline]
    pub fn new(rate_per_second: f64, burst: u32) -> Self {
        Self::with_time_source(rate_per_second, burst, SystemTimeSource)
    }
}

impl<T: TimeSource> GcraRateLimiter<T> {
    /// Creates a [`GcraRateLimiter`] with a custom [`TimeSource`].
    ///
    /// This is primarily useful for testing and deterministic scenarios.
    ///
    /// # Panics
    ///
    /// See [`GcraRateLimiter::new`] for the full list of panic conditions.
    #[inline]
    pub fn with_time_source(rate_per_second: f64, burst: u32, time_source: T) -> Self {
        Self::with_time_source_and_store(
            rate_per_second,
            burst,
            time_source,
            InMemoryGcraStore::new(),
        )
    }
}

impl<S: GcraStore> GcraRateLimiter<SystemTimeSource, S> {
    /// Creates a [`GcraRateLimiter`] with a custom [`GcraStore`].
    ///
    /// # Panics
    ///
    /// See [`GcraRateLimiter::new`] for the full list of panic conditions.
    #[inline]
    pub fn with_store(rate_per_second: f64, burst: u32, store: S) -> Self {
        Self::with_time_source_and_store(rate_per_second, burst, SystemTimeSource, store)
    }
}

impl<T: TimeSource, S: GcraStore> GcraRateLimiter<T, S> {
    /// Creates a [`GcraRateLimiter`] with a custom [`TimeSource`] and [`GcraStore`].
    ///
    /// # Panics
    ///
    /// See [`GcraRateLimiter::new`] for the full list of panic conditions.
    #[inline]
    pub fn with_time_source_and_store(
        rate_per_second: f64,
        burst: u32,
        time_source: T,
        store: S,
    ) -> Self {
        assert!(
            rate_per_second.is_finite(),
            "rate_per_second must be finite"
        );
        assert!(rate_per_second > 0.0, "rate_per_second must be > 0");
        assert!(burst >= 1, "burst must be >= 1");

        // tau_us = ceil(1_000_000 / rate)
        // ceil is conservative: never allows more than a configured rate.
        let tau_f = MICROS_PER_SEC as f64 / rate_per_second;
        let emission_interval_us = tau_f.ceil() as u64;
        let burst_allowance_us = emission_interval_us.saturating_mul((burst - 1) as u64);

        let mut limiter = Self {
            store,
            emission_interval_us,
            burst_allowance_us,
            burst,
            eviction_grace_us: 0,
            time_source,
        };
        limiter.set_eviction(DEFAULT_EVICTION);
        limiter
    }

    /// Sets the eviction grace period for inactive entries.
    ///
    /// Entries that have not been accessed for longer than this duration
    /// may be removed during subsequent `check` calls.
    ///
    /// A period shorter than a spent burst takes to recover, `burst / rate_per_second`
    /// seconds, is raised to that time, so that a client does not get the burst back before
    /// it is due.
    ///
    /// # Example
    /// ```
    /// use std::time::Duration;
    /// use volga_rate_limiter::GcraRateLimiter;
    ///
    /// let mut limiter = GcraRateLimiter::new(10.0, 20);
    /// limiter.set_eviction(Duration::from_secs(600));
    /// ```
    #[inline]
    pub fn set_eviction(&mut self, eviction: Duration) {
        let eviction_us = eviction.as_micros().try_into().unwrap_or(u64::MAX);
        // The arrival time is at most this far ahead of the last check that moved it
        let recovery_us = self
            .burst_allowance_us
            .saturating_add(self.emission_interval_us);

        self.eviction_grace_us = recovery_us.max(eviction_us);
    }

    /// Average allowed rate in requests per second.
    #[inline(always)]
    pub fn rate_per_second(&self) -> f64 {
        (MICROS_PER_SEC / self.emission_interval_us) as f64
    }

    /// Maximum burst size allowed.
    #[inline(always)]
    pub fn burst(&self) -> u32 {
        self.burst
    }

    /// Time after which inactive entries are eligible for eviction.
    #[inline(always)]
    pub fn eviction_grace_secs(&self) -> u64 {
        self.eviction_grace_us / MICROS_PER_SEC
    }
}

#[cfg(test)]
mod tests {
    use super::super::test_utils::{MockTimeSource, assert_same_answers};
    use super::*;

    #[test]
    fn gcra_allows_burst_then_limits() {
        let time = MockTimeSource::new(0);
        let limiter = GcraRateLimiter::with_time_source(1.0, 3, time.clone());
        let key = 10;

        assert!(limiter.check(key));
        assert!(limiter.check(key));
        assert!(limiter.check(key));
        assert!(!limiter.check(key));
    }

    #[test]
    fn gcra_refills_over_time() {
        let time = MockTimeSource::new(100);
        let limiter = GcraRateLimiter::with_time_source(1.0, 1, time.clone());
        let key = 5;

        assert!(limiter.check(key));
        assert!(!limiter.check(key));

        time.advance(1);
        assert!(limiter.check(key));
    }

    #[test]
    fn gcra_isolated_per_key() {
        let limiter = GcraRateLimiter::new(1.0, 1);

        assert!(limiter.check(1));
        assert!(!limiter.check(1));
        assert!(limiter.check(2));
    }

    #[test]
    fn gcra_with_custom_store_delegates_to_store() {
        use crate::rate_limiter::store::{GcraParams, GcraStore};
        use std::sync::Arc;
        use std::sync::atomic::{AtomicU32, Ordering::Relaxed};

        struct CountingStore {
            inner: InMemoryGcraStore,
            calls: Arc<AtomicU32>,
        }
        impl GcraStore for CountingStore {
            fn check_and_advance(&self, params: GcraParams) -> bool {
                self.calls.fetch_add(1, Relaxed);
                self.inner.check_and_advance(params)
            }
        }

        let calls = Arc::new(AtomicU32::new(0));
        let store = CountingStore {
            inner: InMemoryGcraStore::new(),
            calls: calls.clone(),
        };
        let limiter = GcraRateLimiter::with_store(1.0, 3, store);

        assert!(limiter.check(10));
        assert_eq!(calls.load(Relaxed), 1);
    }

    #[test]
    #[should_panic(expected = "rate_per_second must be finite")]
    fn panics_when_rate_is_nan() {
        let _ = GcraRateLimiter::with_time_source(f64::NAN, 1, SystemTimeSource);
    }

    #[test]
    #[should_panic(expected = "rate_per_second must be finite")]
    fn panics_when_rate_is_infinite() {
        let _ = GcraRateLimiter::with_time_source(f64::INFINITY, 1, SystemTimeSource);
    }

    #[test]
    #[should_panic(expected = "rate_per_second must be > 0")]
    fn panics_when_rate_is_zero() {
        let _ = GcraRateLimiter::with_time_source(0.0, 1, SystemTimeSource);
    }

    #[test]
    #[should_panic(expected = "rate_per_second must be > 0")]
    fn panics_when_rate_is_negative() {
        let _ = GcraRateLimiter::with_time_source(-1.0, 1, SystemTimeSource);
    }

    #[test]
    #[should_panic(expected = "burst must be >= 1")]
    fn panics_when_burst_is_zero() {
        let _ = GcraRateLimiter::with_time_source(1.0, 0, SystemTimeSource);
    }

    #[test]
    #[should_panic(expected = "rate_per_second must be > 0")]
    fn gcra_with_store_panics_on_zero_rate() {
        let _ = GcraRateLimiter::with_store(0.0, 1, InMemoryGcraStore::new());
    }

    #[test]
    #[should_panic(expected = "burst must be >= 1")]
    fn gcra_with_store_panics_on_zero_burst() {
        let _ = GcraRateLimiter::with_store(1.0, 0, InMemoryGcraStore::new());
    }

    #[test]
    fn it_releases_keys_that_never_come_back() {
        let time = MockTimeSource::new(1000);
        let limiter = GcraRateLimiter::with_time_source(1.0, 1, time.clone());
        (0..1000).for_each(|key| assert!(limiter.check(key)));

        time.advance(1000);
        assert!(limiter.check(u64::MAX));

        assert_eq!(limiter.store.storage.len(), 1);
    }

    #[test]
    fn it_does_not_give_the_burst_back_early_by_evicting_a_key() {
        let time = MockTimeSource::new(0);
        let limiter = GcraRateLimiter::with_time_source(0.01, 1, time.clone());
        assert!(limiter.check(1));

        // Past the default eviction period
        time.advance(61);
        assert!(!limiter.check(1));

        time.advance(39);
        assert!(limiter.check(1));
    }

    #[test]
    fn it_answers_the_same_with_and_without_eviction() {
        for rate_per_second in [0.05, 0.3, 7.0] {
            let time = MockTimeSource::new(0);
            let new = || GcraRateLimiter::with_time_source(rate_per_second, 5, time.clone());
            let (mut evicting, mut keeping) = (new(), new());
            evicting.set_eviction(Duration::ZERO);
            keeping.set_eviction(Duration::MAX);

            assert_same_answers(&time, 150, &evicting, &keeping);
        }
    }

    #[test]
    fn it_releases_a_key_once_its_burst_is_back() {
        let time = MockTimeSource::new(0);
        let limiter = GcraRateLimiter::with_time_source(0.01, 3, time.clone());
        limiter.check(1);

        time.advance(301);
        limiter.check(2);

        assert_eq!(limiter.store.storage.len(), 1);
    }
}
