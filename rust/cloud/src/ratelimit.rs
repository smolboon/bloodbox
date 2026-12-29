//! Thread-safe in-memory per-organization token-bucket rate limiter.
//!
//! Enforces per-plan request-per-minute (RPM) quotas by default, with optional operator
//! override via `CloudState::with_rate_limit_rpm` / `--rate-limit-rpm` /
//! `SMORTBOX_CLOUD_RATE_LIMIT_RPM`.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use crate::billing::Plan;
use crate::crypto::now_unix;

/// Default Free plan rate limit (requests per minute).
pub const FREE_PLAN_RPM: u32 = 120;
/// Default Pro plan rate limit (requests per minute).
pub const PRO_PLAN_RPM: u32 = 600;
/// Default Builder plan rate limit (requests per minute).
pub const BUILDER_PLAN_RPM: u32 = 2_400;
/// Default Team plan rate limit (requests per minute).
pub const TEAM_PLAN_RPM: u32 = 6_000;
/// Default Enterprise plan rate limit (requests per minute).
pub const ENTERPRISE_PLAN_RPM: u32 = 20_000;

/// Maximum bucket table size before evicting idle buckets to bound memory usage.
const MAX_TRACKED_BUCKETS: usize = 4_096;
/// Idle age after which a fully refilled bucket may be evicted during table cleanup.
const STALE_BUCKET_TTL: Duration = Duration::from_secs(300);

/// Returns the default per-organization request-per-minute (RPM) allowance for `plan`.
#[must_use]
pub const fn plan_rate_limit_rpm(plan: Plan) -> u32 {
    match plan {
        Plan::Free => FREE_PLAN_RPM,
        Plan::Pro => PRO_PLAN_RPM,
        Plan::Builder => BUILDER_PLAN_RPM,
        Plan::Team => TEAM_PLAN_RPM,
        Plan::Enterprise => ENTERPRISE_PLAN_RPM,
    }
}

/// Outcome of evaluating a single request against a token bucket.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RateLimitDecision {
    /// `true` when the request consumed a token and may proceed; `false` when throttled (`429`).
    pub allowed: bool,
    /// Configured requests-per-minute cap (`X-RateLimit-Limit`).
    pub limit: u32,
    /// Whole tokens remaining after this request (`X-RateLimit-Remaining`).
    pub remaining: u32,
    /// Unix epoch timestamp (seconds) when the bucket resets or next token becomes available (`X-RateLimit-Reset`).
    pub reset_unix: i64,
    /// Seconds the client should wait before retrying when `allowed == false` (`Retry-After`).
    pub retry_after_secs: u64,
}

#[derive(Debug, Clone)]
struct Bucket {
    tokens: f64,
    capacity: f64,
    last_refill: Instant,
}

/// Thread-safe in-memory per-organization token-bucket rate limiter.
#[derive(Clone, Debug)]
pub struct RateLimiter {
    buckets: Arc<Mutex<HashMap<String, Bucket>>>,
    override_rpm: Option<u32>,
}

impl Default for RateLimiter {
    fn default() -> Self {
        Self::new(None)
    }
}

impl RateLimiter {
    /// Creates a new [`RateLimiter`] with an optional fixed RPM override across all organizations.
    ///
    /// When `override_rpm` is `None`, each organization receives its [`Plan`]'s default RPM from
    /// [`plan_rate_limit_rpm`]. When `Some(rpm)`, the per-org cap is fixed to `rpm.max(1)`.
    #[must_use]
    pub fn new(override_rpm: Option<u32>) -> Self {
        Self {
            buckets: Arc::new(Mutex::new(HashMap::new())),
            override_rpm,
        }
    }

    /// Returns the configured global RPM override, if any.
    #[must_use]
    pub const fn override_rpm(&self) -> Option<u32> {
        self.override_rpm
    }

    /// Computes the effective RPM limit for an organization on `plan`.
    #[must_use]
    pub fn effective_rpm(&self, plan: Plan) -> u32 {
        self.override_rpm
            .map_or_else(|| plan_rate_limit_rpm(plan), |rpm| rpm.max(1))
    }

    /// Checks and consumes one token for `org_id` using its `plan` (or global override).
    #[must_use]
    pub fn check_org(&self, org_id: &str, plan: Plan) -> RateLimitDecision {
        let limit = self.effective_rpm(plan);
        self.check_key(org_id, limit)
    }

    /// Checks and consumes one token for an arbitrary rate-limit bucket `key` capped at `limit_rpm`.
    #[must_use]
    pub fn check_key(&self, key: &str, limit_rpm: u32) -> RateLimitDecision {
        self.check_key_at(key, limit_rpm, Instant::now(), now_unix())
    }

    /// Deterministic-clock variant of [`RateLimiter::check_key`] for precise unit tests.
    #[must_use]
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    pub fn check_key_at(
        &self,
        key: &str,
        limit_rpm: u32,
        now_instant: Instant,
        now_epoch: i64,
    ) -> RateLimitDecision {
        let effective_limit = limit_rpm.max(1);
        let capacity = f64::from(effective_limit);
        let refill_per_sec = capacity / 60.0;

        let mut map = self.buckets.lock().unwrap_or_else(PoisonError::into_inner);
        if map.len() >= MAX_TRACKED_BUCKETS && !map.contains_key(key) {
            map.retain(|_, b| now_instant.saturating_duration_since(b.last_refill) < STALE_BUCKET_TTL);
        }

        let bucket = map.entry(key.to_owned()).or_insert_with(|| Bucket {
            tokens: capacity,
            capacity,
            last_refill: now_instant,
        });

        // Refill accrued tokens based on elapsed monotonic time.
        let elapsed = now_instant
            .saturating_duration_since(bucket.last_refill)
            .as_secs_f64();
        if (bucket.capacity - capacity).abs() > f64::EPSILON {
            bucket.capacity = capacity;
            bucket.tokens = bucket.tokens.min(capacity);
        }
        bucket.tokens = (bucket.tokens + elapsed * refill_per_sec).min(capacity);
        bucket.last_refill = now_instant;

        if bucket.tokens >= 1.0 {
            bucket.tokens -= 1.0;
            let remaining = bucket.tokens.floor().clamp(0.0, capacity) as u32;
            let secs_to_full = ((capacity - bucket.tokens) / refill_per_sec)
                .ceil()
                .clamp(0.0, 60.0) as i64;
            let reset_unix = now_epoch.saturating_add(secs_to_full.max(1));
            RateLimitDecision {
                allowed: true,
                limit: effective_limit,
                remaining,
                reset_unix,
                retry_after_secs: 0,
            }
        } else {
            let deficit = (1.0 - bucket.tokens).max(0.0);
            let retry_after_secs = (deficit / refill_per_sec).ceil().clamp(1.0, 60.0) as u64;
            let retry_i64 = i64::try_from(retry_after_secs).unwrap_or(60);
            let reset_unix = now_epoch.saturating_add(retry_i64);
            RateLimitDecision {
                allowed: false,
                limit: effective_limit,
                remaining: 0,
                reset_unix,
                retry_after_secs,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plan_rpm_defaults_match_tiers() {
        assert_eq!(plan_rate_limit_rpm(Plan::Free), 120);
        assert_eq!(plan_rate_limit_rpm(Plan::Pro), 600);
        assert_eq!(plan_rate_limit_rpm(Plan::Builder), 2_400);
        assert_eq!(plan_rate_limit_rpm(Plan::Team), 6_000);
        assert_eq!(plan_rate_limit_rpm(Plan::Enterprise), 20_000);
    }

    #[test]
    fn token_bucket_enforces_burst_refills_and_isolates_orgs() {
        let limiter = RateLimiter::new(Some(3));
        let start = Instant::now();
        let epoch = 1_700_000_000;

        let d1 = limiter.check_key_at("org_a", 3, start, epoch);
        assert!(d1.allowed);
        assert_eq!(d1.limit, 3);
        assert_eq!(d1.remaining, 2);

        let d2 = limiter.check_key_at("org_a", 3, start, epoch);
        assert!(d2.allowed);
        assert_eq!(d2.remaining, 1);

        let d3 = limiter.check_key_at("org_a", 3, start, epoch);
        assert!(d3.allowed);
        assert_eq!(d3.remaining, 0);

        let d4 = limiter.check_key_at("org_a", 3, start, epoch);
        assert!(!d4.allowed);
        assert_eq!(d4.remaining, 0);
        assert_eq!(d4.retry_after_secs, 20);
        assert_eq!(d4.reset_unix, epoch + 20);

        // Separate org is completely unaffected.
        let other = limiter.check_key_at("org_b", 3, start, epoch);
        assert!(other.allowed);
        assert_eq!(other.remaining, 2);

        // After 20 seconds (1 token refilled for 3 RPM), org_a is allowed again.
        let after_refill =
            limiter.check_key_at("org_a", 3, start + Duration::from_secs(20), epoch + 20);
        assert!(after_refill.allowed);
        assert_eq!(after_refill.remaining, 0);
    }
}
