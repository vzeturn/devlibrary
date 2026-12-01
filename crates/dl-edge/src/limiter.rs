//! Token-bucket rate limiting with a bounded number of remembered keys.

use std::collections::HashMap;
use std::hash::Hash;
use std::sync::Mutex;
use std::time::Instant;

use crate::RateLimit;

/// Longest `Retry-After` the limiter ever suggests (seconds).
const MAX_RETRY_AFTER: u64 = 3600;

struct Bucket {
    tokens: f64,
    last: Instant,
}

/// A token bucket per key. The table never holds more than `max_keys` entries: full
/// (idle) buckets are dropped first, then the least recently used one.
pub(crate) struct Limiter<K> {
    limit: RateLimit,
    max_keys: usize,
    buckets: Mutex<HashMap<K, Bucket>>,
}

impl<K: Hash + Eq + Clone> Limiter<K> {
    pub(crate) fn new(limit: RateLimit, max_keys: usize) -> Limiter<K> {
        Limiter {
            limit,
            max_keys,
            buckets: Mutex::new(HashMap::new()),
        }
    }

    /// Takes one token for `key`; `Err(seconds)` is the `Retry-After` when the bucket is empty.
    pub(crate) fn check(&self, key: &K, now: Instant) -> Result<(), u64> {
        // A poisoned lock only means another connection thread panicked; the table itself
        // is always in a consistent state, so keep serving.
        let mut map = self.buckets.lock().unwrap_or_else(|e| e.into_inner());
        if !map.contains_key(key) && map.len() >= self.max_keys {
            self.make_room(&mut map, now);
        }
        let burst = f64::from(self.limit.burst);
        let bucket = map.entry(key.clone()).or_insert(Bucket {
            tokens: burst,
            last: now,
        });
        let elapsed = now.saturating_duration_since(bucket.last).as_secs_f64();
        bucket.tokens = (bucket.tokens + elapsed * self.limit.per_second).min(burst);
        bucket.last = now;
        if bucket.tokens >= 1.0 {
            bucket.tokens -= 1.0;
            return Ok(());
        }
        Err(self.retry_after(1.0 - bucket.tokens))
    }

    fn retry_after(&self, missing: f64) -> u64 {
        if self.limit.per_second <= 0.0 {
            return MAX_RETRY_AFTER;
        }
        let secs = (missing / self.limit.per_second).ceil();
        if secs.is_finite() {
            (secs as u64).clamp(1, MAX_RETRY_AFTER)
        } else {
            MAX_RETRY_AFTER
        }
    }

    fn make_room(&self, map: &mut HashMap<K, Bucket>, now: Instant) {
        let burst = f64::from(self.limit.burst);
        let rate = self.limit.per_second;
        map.retain(|_, b| {
            let elapsed = now.saturating_duration_since(b.last).as_secs_f64();
            b.tokens + elapsed * rate < burst
        });
        if map.len() >= self.max_keys {
            let oldest = map
                .iter()
                .min_by_key(|(_, b)| b.last)
                .map(|(k, _)| k.clone());
            if let Some(k) = oldest {
                map.remove(&k);
            }
        }
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.buckets.lock().unwrap_or_else(|e| e.into_inner()).len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn at(t0: Instant, ms: u64) -> Instant {
        t0 + Duration::from_millis(ms)
    }

    #[test]
    fn burst_then_refill() {
        // 3 tokens, 2 per second: the textbook token bucket.
        let l = Limiter::new(RateLimit::new(3, 2.0), 10);
        let t0 = Instant::now();
        for _ in 0..3 {
            assert!(l.check(&"a", t0).is_ok());
        }
        assert_eq!(l.check(&"a", t0), Err(1)); // 0.5 s would do; whole seconds, at least 1
        assert!(l.check(&"b", t0).is_ok()); // other keys are independent
        assert!(l.check(&"a", at(t0, 400)).is_err()); // 0.8 tokens
        assert!(l.check(&"a", at(t0, 600)).is_ok()); // 1.2 tokens
        assert!(l.check(&"a", at(t0, 600)).is_err());
        // Never more than the burst, however long it was idle.
        let later = at(t0, 3_600_000);
        for _ in 0..3 {
            assert!(l.check(&"a", later).is_ok());
        }
        assert!(l.check(&"a", later).is_err());
    }

    #[test]
    fn retry_after_values() {
        let l = Limiter::new(RateLimit::new(1, 0.1), 10); // one token per 10 s
        let t0 = Instant::now();
        assert!(l.check(&1u8, t0).is_ok());
        assert_eq!(l.check(&1u8, t0), Err(10));
        assert_eq!(l.check(&1u8, at(t0, 5_000)), Err(5));
        let never = Limiter::new(RateLimit::new(1, 0.0), 10);
        assert!(never.check(&1u8, t0).is_ok());
        assert_eq!(never.check(&1u8, at(t0, 1_000_000)), Err(3600));
    }

    #[test]
    fn table_is_bounded() {
        let l = Limiter::new(RateLimit::new(2, 0.0), 4);
        let t0 = Instant::now();
        for k in 0..100u32 {
            let _ = l.check(&k, at(t0, u64::from(k)));
            assert!(l.len() <= 4);
        }
        // The most recent keys survive, the oldest were evicted.
        assert!(l.check(&99, at(t0, 200)).is_ok()); // its second token
        assert!(l.check(&99, at(t0, 201)).is_err());
    }
}
