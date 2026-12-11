// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Overflow-safe monotonic deadline arithmetic (`AUD-P1-28`).
//!
//! Adding an operator- or peer-supplied [`Duration`] (for example
//! `Duration::MAX` or OAuth2 `expires_in: u64::MAX`) to `Instant::now()` with
//! `+` panics on clock overflow in both debug and release builds. Every
//! deadline in this crate goes through these helpers instead.

use std::time::Duration;

/// Safe upper-bound fallback when `now.checked_add(delay)` overflows the
/// platform's monotonic clock.
const MAX_DEADLINE_OFFSET: Duration = Duration::from_hours(365 * 24);

/// Returns `now + delay` on `std::time::Instant`, clamping to a safe future
/// instant instead of panicking on overflow.
#[must_use]
pub(crate) fn std_after(now: std::time::Instant, delay: Duration) -> std::time::Instant {
    now.checked_add(delay)
        .or_else(|| now.checked_add(MAX_DEADLINE_OFFSET))
        .or_else(|| now.checked_add(Duration::from_hours(1)))
        .unwrap_or(now)
}

/// Returns `std::time::Instant::now() + delay` without panicking.
#[must_use]
pub(crate) fn std_from_now(delay: Duration) -> std::time::Instant {
    std_after(std::time::Instant::now(), delay)
}

/// Returns `now + delay` on `tokio::time::Instant`, clamping to a safe future
/// instant instead of panicking on overflow.
#[must_use]
pub(crate) fn tokio_after(now: tokio::time::Instant, delay: Duration) -> tokio::time::Instant {
    now.checked_add(delay)
        .or_else(|| now.checked_add(MAX_DEADLINE_OFFSET))
        .or_else(|| now.checked_add(Duration::from_hours(1)))
        .unwrap_or(now)
}

/// Returns `tokio::time::Instant::now() + delay` without panicking.
#[must_use]
pub(crate) fn tokio_from_now(delay: Duration) -> tokio::time::Instant {
    tokio_after(tokio::time::Instant::now(), delay)
}
