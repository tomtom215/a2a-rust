// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! The time a lease is measured in: this process's clock, in milliseconds
//! since the Unix epoch, and when a deadline has passed.

/// Milliseconds since the Unix epoch, now.
#[must_use]
pub fn now_unix_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

/// Whether a lease ending at `deadline_ms` has lapsed at `now_ms`: it holds
/// through its deadline's millisecond, so a renewal that lands on it is not
/// too late.
#[must_use]
pub const fn deadline_lapsed(deadline_ms: i64, now_ms: i64) -> bool {
    now_ms > deadline_ms
}
