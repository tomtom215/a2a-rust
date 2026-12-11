// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! `ClientError::AfterAmbiguousAttempt` answers for the error it wraps: a
//! halt stays final (X2-6), a lagged stream stays a lag, and the cause chain
//! starts at the last attempt's error.

use std::error::Error as _;

use a2a_protocol_types::{A2aError, ErrorCode};

use super::ClientError;

fn after(error: ClientError) -> ClientError {
    ClientError::AfterAmbiguousAttempt {
        error: Box::new(error),
        earlier: Box::new(ClientError::Timeout("lost".into())),
    }
}

#[test]
fn a_halt_after_an_ambiguous_attempt_is_still_a_halt() {
    let halted = ClientError::Protocol(A2aError::with_data(
        ErrorCode::InternalError,
        "halted: oncall",
        a2a_protocol_extensions::halt::halted_detail(),
    ));
    assert!(after(halted).is_halted());
    assert!(!after(ClientError::Protocol(A2aError::internal("no"))).is_halted());
}

#[test]
fn a_lag_after_an_ambiguous_attempt_is_still_a_lag() {
    assert!(after(ClientError::Protocol(A2aError::stream_lagged(3))).is_stream_lagged());
    assert!(!after(ClientError::Protocol(A2aError::internal("no"))).is_stream_lagged());
}

#[test]
fn the_cause_is_the_last_attempts_error() {
    let wrapped = after(ClientError::Protocol(A2aError::internal("refused")));
    let source = wrapped.source().expect("a source");
    assert!(
        source.to_string().contains("refused"),
        "the last attempt's error: {source}"
    );
}
