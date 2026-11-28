// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! [`History`]: which call's error keeps the attempt whose outcome is
//! unknown, and which is returned as it was (R6, 2026-11-27 review).

use super::{ClientError, History};

fn status(status: u16, retry_after: Option<std::time::Duration>) -> ClientError {
    ClientError::UnexpectedStatus {
        status,
        body: String::new(),
        retry_after,
    }
}

/// A keyed send retried after a bare `503`, a timeout or a gateway's `502`
/// ends in an error that keeps that attempt, whatever the last one said.
#[test]
fn a_send_after_an_ambiguous_attempt_keeps_it() {
    for earlier in [
        status(503, None),
        status(502, None),
        status(504, None),
        ClientError::Timeout("lost".into()),
    ] {
        let mut history = History::new("SendMessage");
        history.retrying_after(&earlier);
        let ended = history.ended(status(403, None));
        assert!(
            matches!(&ended, ClientError::AfterAmbiguousAttempt { error, .. }
                if matches!(**error, ClientError::UnexpectedStatus { status: 403, .. })),
            "after {earlier:?}: {ended:?}"
        );
    }
}

/// A send whose earlier attempt was refused before it was processed (a
/// `429`, or a `503` naming a delay) has nothing unknown to keep; nor has a
/// call of an idempotent method, whose errors are returned as they were.
#[test]
fn nothing_is_kept_when_nothing_is_unknown() {
    for earlier in [
        status(429, None),
        status(503, Some(std::time::Duration::from_secs(1))),
    ] {
        let mut history = History::new("SendMessage");
        history.retrying_after(&earlier);
        assert!(
            matches!(
                history.ended(status(403, None)),
                ClientError::UnexpectedStatus { status: 403, .. }
            ),
            "after {earlier:?}"
        );
    }
    let mut history = History::new("GetTask");
    history.retrying_after(&status(503, None));
    assert!(matches!(
        history.ended(status(404, None)),
        ClientError::UnexpectedStatus { status: 404, .. }
    ));
}

/// The first unknown attempt is the one kept.
#[test]
fn the_first_unknown_attempt_is_kept() {
    let mut history = History::new("SendStreamingMessage");
    history.retrying_after(&status(502, None));
    history.retrying_after(&status(504, None));
    assert!(matches!(
        history.ended(status(403, None)),
        ClientError::AfterAmbiguousAttempt { earlier, .. }
            if matches!(*earlier, ClientError::UnexpectedStatus { status: 502, .. })
    ));
}
