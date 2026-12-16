// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! [`RetryPolicy`] configuration, exponential backoff, jitter, and
//! `Retry-After` spreading.

use std::time::Duration;

use super::budget::RetryBudget;
use crate::error::ClientError;

// ── RetryPolicy ──────────────────────────────────────────────────────────────

/// Configuration for automatic retry with exponential backoff.
///
/// # Defaults
///
/// | Field | Default |
/// |---|---|
/// | `max_retries` | 3 |
/// | `initial_backoff` | 500 ms |
/// | `max_backoff` | 30 s |
/// | `backoff_multiplier` | 2.0 |
///
/// # What a call can cost, which is not the request timeout
///
/// `ClientConfig::request_timeout` is per *attempt* — its own doc says
/// "per-request" — and a retrying call makes several. The wall-clock a caller
/// should budget for is:
///
/// ```text
/// (max_retries + 1) × request_timeout   +   the backoffs between them
/// ```
///
/// At the shipped defaults, with the default 30-second `request_timeout`:
/// four attempts of 30s plus backoffs of 0.5s, 1s and 2s — about **124
/// seconds** for one `send_request` on a client configured with "timeout: 30
/// seconds". A server sending `Retry-After` can lengthen each gap up to
/// `max_backoff`, so the same policy against a rate-limiting server is four
/// attempts plus up to 90 seconds of waiting. [`RetryPolicy::with_max_elapsed`]
/// bounds the waiting, and [`RetryPolicy::with_budget`] bounds how many calls
/// retry at all.
///
/// Nothing here is wrong — the two knobs mean what they say — but the product
/// of them is what a caller actually waits for, and multiplying it out is not
/// something anyone does while reading a builder. Wrap the call in
/// `tokio::time::timeout` if you need a real ceiling; this type does not
/// provide one.
///
/// (The push path states the same arithmetic through
/// `PushSender::max_delivery_duration`, which exists because the server needed
/// to *budget* against it. A client has no equivalent because nothing else in
/// the process needs the number — only the person calling does.)
///
/// `#[non_exhaustive]`: build it with [`Default`] and the `with_*` setters,
/// which cover every field; a struct literal is not available outside this
/// crate, so a field added later does not break callers.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct RetryPolicy {
    /// Maximum number of retry attempts (not counting the initial attempt).
    pub max_retries: u32,
    /// Initial backoff duration before the first retry.
    pub initial_backoff: Duration,
    /// Maximum backoff duration (caps exponential growth).
    pub max_backoff: Duration,
    /// Multiplier applied to the backoff after each retry.
    pub backoff_multiplier: f64,
    /// A bound on the retries as a fraction of the calls made, so that
    /// retries cannot multiply an overload (audit H6). `None`, the default,
    /// puts no bound but `max_retries`.
    pub budget: Option<RetryBudget>,
    /// The longest a call may spend between its first attempt and the start
    /// of its last retry, backoffs included. A retry that would start after
    /// it is not made, and the error that called for it is returned. An
    /// attempt in flight is bounded by the request timeout, not by this.
    /// `None`, the default, puts no bound but `max_retries`.
    pub max_elapsed: Option<Duration>,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self {
            max_retries: 3,
            initial_backoff: Duration::from_millis(500),
            max_backoff: Duration::from_secs(30),
            backoff_multiplier: 2.0,
            budget: None,
            max_elapsed: None,
        }
    }
}

impl RetryPolicy {
    /// Creates a retry policy with the given maximum number of retries.
    #[must_use]
    pub const fn with_max_retries(mut self, max_retries: u32) -> Self {
        self.max_retries = max_retries;
        self
    }

    /// Sets the initial backoff duration.
    #[must_use]
    pub const fn with_initial_backoff(mut self, backoff: Duration) -> Self {
        self.initial_backoff = backoff;
        self
    }

    /// Sets the maximum backoff duration.
    #[must_use]
    pub const fn with_max_backoff(mut self, max: Duration) -> Self {
        self.max_backoff = max;
        self
    }

    /// Sets the backoff multiplier.
    #[must_use]
    pub const fn with_backoff_multiplier(mut self, multiplier: f64) -> Self {
        self.backoff_multiplier = multiplier;
        self
    }

    /// Bounds the retries as a fraction of the calls made (see
    /// [`RetryBudget`]). A retry the budget cannot pay for is not made, and
    /// the error that called for it is returned.
    #[must_use]
    pub const fn with_budget(mut self, budget: RetryBudget) -> Self {
        self.budget = Some(budget);
        self
    }

    /// Bounds the time between a call's first attempt and the start of its
    /// last retry (see [`max_elapsed`](Self::max_elapsed)).
    #[must_use]
    pub const fn with_max_elapsed(mut self, max_elapsed: Duration) -> Self {
        self.max_elapsed = Some(max_elapsed);
        self
    }
}

/// Computes the delay before the next retry: the server's `Retry-After` (from
/// the previous error) spread by up to a quarter, clamped to `max_backoff`,
/// else the jittered backoff.
///
/// The server's delay is a floor, not a schedule. Followed to the letter,
/// every client refused in the same moment (a full server asks every one of
/// them for the same second) came back in the same moment, and was refused
/// again (audit NEW-h-designs-1). It is therefore never shortened, and
/// lengthened by a random fraction up to 25%.
pub(super) fn retry_delay(
    last_err: Option<&ClientError>,
    backoff: Duration,
    max_backoff: Duration,
) -> Duration {
    last_err
        .and_then(ClientError::retry_after)
        .map_or_else(|| jittered(backoff), |after| spread(after).min(max_backoff))
}

/// Maps a raw 64-bit random draw onto the factor `[1.0, 1.25]` that spreads a
/// server-directed delay.
#[allow(clippy::cast_precision_loss)] // Precision loss is acceptable for jitter
pub(super) fn spread_factor_from_bits(random_bits: u64) -> f64 {
    (random_bits as f64 / u64::MAX as f64).mul_add(0.25, 1.0)
}

/// A server-directed delay, lengthened by a random fraction up to 25%.
pub(super) fn spread(after: Duration) -> Duration {
    use std::hash::{BuildHasher, Hasher};
    let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
    hasher.write_u128(after.as_nanos());
    apply_jitter(after, spread_factor_from_bits(hasher.finish()))
}

/// Computes the next backoff duration, capped at `max`.
///
/// Handles overflow gracefully: if the multiplication produces infinity, NaN,
/// a negative value, or a finite value too large to fit in a `Duration`
/// (possible with extreme multipliers or near-`Duration::MAX` values), returns
/// `max` instead of panicking.
pub(super) fn cap_backoff(current: Duration, multiplier: f64, max: Duration) -> Duration {
    let next_secs = current.as_secs_f64() * multiplier;
    // `try_from_secs_f64` returns `Err` for NaN, infinity, negative, *and*
    // finite-but-out-of-range values — all of which must clamp to `max`. Plain
    // `from_secs_f64` would instead panic on the finite-overflow case (a value
    // above ~1.8e19 s, reachable from a near-`Duration::MAX` retry config).
    Duration::try_from_secs_f64(next_secs).map_or(max, |next| {
        // Using Ord::min instead of an `if` comparison removes the `>` operator:
        // when `next == max` both branches of an `if next > max` return
        // semantically-equal durations, making `>` → `>=` an equivalent mutation
        // that no test could distinguish.
        std::cmp::min(next, max)
    })
}

/// Maps a raw 64-bit random draw onto the jitter factor range `[0.5, 1.0)`.
///
/// Extracted so we can exercise the arithmetic with arbitrary inputs and
/// assert the output range — otherwise `RandomState`'s non-determinism makes
/// boundary mutations unobservable.
#[allow(clippy::cast_precision_loss)] // Precision loss is acceptable for jitter
pub(super) fn jitter_factor_from_bits(random_bits: u64) -> f64 {
    (random_bits as f64 / u64::MAX as f64).mul_add(0.5, 0.5)
}

/// Applies a pre-computed jitter `factor` to `backoff`.
///
/// Returns `backoff` unchanged if the multiplication produces a non-finite or
/// negative value (defensive against pathological factors such as NaN or ∞).
pub(super) fn apply_jitter(backoff: Duration, factor: f64) -> Duration {
    let jittered_secs = backoff.as_secs_f64() * factor;
    // `try_from_secs_f64` rejects NaN/∞/negative *and* finite-but-out-of-range
    // values (a near-`Duration::MAX` backoff scaled by a factor ≥ 1.0 can round
    // above `Duration::MAX`), all of which fall back to the unjittered backoff.
    // Plain `from_secs_f64` would panic on the finite-overflow case — the same
    // hazard `cap_backoff` documents.
    Duration::try_from_secs_f64(jittered_secs).unwrap_or(backoff)
}

/// Applies jitter to a backoff duration: returns a random duration in
/// `[backoff/2, backoff)`.
///
/// Uses `std::hash::RandomState` for cheap, no-dependency randomness. This
/// prevents thundering-herd retry storms where all clients experiencing the
/// same transient failure retry at identical intervals.
pub(crate) fn jittered(backoff: Duration) -> Duration {
    use std::hash::{BuildHasher, Hasher};
    let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
    // Mix in the backoff value for extra entropy.
    hasher.write_u128(backoff.as_nanos());
    let factor = jitter_factor_from_bits(hasher.finish());
    apply_jitter(backoff, factor)
}
