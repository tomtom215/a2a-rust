// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! The turn-claim timing `build()` accepts: a time to live of at least
//! `MIN_TURN_CLAIM_TTL` and a renewal more than zero and at most a third of
//! it, refused with a configuration error, never a panic, however large the
//! values (ENG-11, 2026-11-27 packet).

use std::time::Duration;

use super::RequestHandlerBuilder;
use crate::error::ServerError;
use crate::store::claim::InMemoryTurnClaims;
use crate::{EventEmitter, agent_executor};

struct Idle;
agent_executor!(Idle, |ctx, queue| async {
    EventEmitter::new(ctx, queue)
        .status(a2a_protocol_types::task::TaskState::Completed)
        .await
});

fn build(ttl: Duration, renewal: Duration) -> Result<(), String> {
    RequestHandlerBuilder::new(Idle)
        .without_agent_card()
        .with_turn_claims(InMemoryTurnClaims::new())
        .with_turn_claim_timing(ttl, renewal)
        .build()
        .map(drop)
        .map_err(|e| match e {
            ServerError::Config(why) => why,
            other => panic!("not a configuration error: {other:?}"),
        })
}

/// A renewal of a third exactly is accepted, one nanosecond more is not;
/// zero is not.
#[test]
fn a_renewal_of_a_third_is_the_limit() {
    let ttl = Duration::from_secs(3);
    assert!(build(ttl, Duration::from_secs(1)).is_ok());
    assert!(build(ttl, Duration::from_secs(1) + Duration::from_nanos(1)).is_err());
    assert!(build(ttl, Duration::ZERO).is_err());
}

/// Values at the end of `Duration`'s range: three times the renewal does not
/// fit, and `build()` refuses rather than overflowing. Before, `renewal * 3`
/// panicked ("overflow when multiplying duration by scalar").
#[test]
fn extreme_timing_is_refused_not_a_panic() {
    assert!(build(Duration::MAX, Duration::MAX).is_err());
    assert!(build(Duration::MAX, Duration::MAX / 2).is_err());
    assert!(build(Duration::MAX, Duration::MAX / 3).is_ok());
}
