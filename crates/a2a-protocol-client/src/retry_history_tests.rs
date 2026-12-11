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
        let mut history = History::new("SendMessage", crate::RefusalTrust::PeerMarked);
        history.retrying_after(&earlier);
        let ended = history.ended(status(403, None));
        assert!(
            matches!(&ended, ClientError::AfterAmbiguousAttempt { error, .. }
                if matches!(**error, ClientError::UnexpectedStatus { status: 403, .. })),
            "after {earlier:?}: {ended:?}"
        );
    }
}

/// A send whose earlier attempt says it was refused before any work (a
/// `429` or a `503` carrying this SDK's mark) has nothing unknown to keep;
/// nor has a call of an idempotent method, whose errors are returned as they
/// were.
#[test]
fn nothing_is_kept_when_nothing_is_unknown() {
    let marked = |status| ClientError::UnexpectedStatus {
        status,
        body: serde_json::json!({ "error": {
            "details": [a2a_protocol_extensions::acceptance::not_accepted_detail()],
        } })
        .to_string(),
        retry_after: Some(std::time::Duration::from_secs(1)),
    };
    for earlier in [marked(429), marked(503)] {
        let mut history = History::new("SendMessage", crate::RefusalTrust::PeerMarked);
        history.retrying_after(&earlier);
        assert!(
            matches!(
                history.ended(status(403, None)),
                ClientError::UnexpectedStatus { status: 403, .. }
            ),
            "after {earlier:?}"
        );
    }
    let mut history = History::new("GetTask", crate::RefusalTrust::PeerMarked);
    history.retrying_after(&status(503, None));
    assert!(matches!(
        history.ended(status(404, None)),
        ClientError::UnexpectedStatus { status: 404, .. }
    ));
}

/// The first unknown attempt is the one kept.
#[test]
fn the_first_unknown_attempt_is_kept() {
    let mut history = History::new("SendStreamingMessage", crate::RefusalTrust::PeerMarked);
    history.retrying_after(&status(502, None));
    history.retrying_after(&status(504, None));
    assert!(matches!(
        history.ended(status(403, None)),
        ClientError::AfterAmbiguousAttempt { earlier, .. }
            if matches!(*earlier, ClientError::UnexpectedStatus { status: 502, .. })
    ));
}

/// A marked refusal: this SDK's mark of a refusal before any work.
fn marked(status: u16) -> ClientError {
    let body = serde_json::json!({ "error": {
        "details": [a2a_protocol_extensions::acceptance::not_accepted_detail()],
    } });
    ClientError::UnexpectedStatus {
        status,
        body: body.to_string(),
        retry_after: Some(std::time::Duration::from_millis(1)),
    }
}

/// R-012: a marked refusal on the last attempt does not hide an earlier
/// attempt whose outcome is unknown, and the call's error does not prove
/// the request was not accepted.
#[test]
fn a_marked_refusal_after_an_ambiguous_attempt_does_not_hide_it() {
    let mut history = History::new("SendMessage", crate::RefusalTrust::PeerMarked);
    history.retrying_after(&ClientError::Timeout("lost".into()));
    let ended = history.ended(marked(503));
    assert!(
        matches!(ended, ClientError::AfterAmbiguousAttempt { .. }),
        "{ended:?}"
    );
    assert!(!ended.proves_not_accepted());
}

/// R-012: under `RefusalTrust::LocalOnly` a marked refusal is itself an
/// attempt whose outcome is unknown, so it is the one the call keeps.
#[test]
fn under_local_only_a_marked_refusal_is_kept_as_ambiguous() {
    let mut history = History::new("SendMessage", crate::RefusalTrust::LocalOnly);
    history.retrying_after(&marked(503));
    assert!(matches!(
        history.ended(status(403, None)),
        ClientError::AfterAmbiguousAttempt { earlier, .. }
            if matches!(*earlier, ClientError::UnexpectedStatus { status: 503, .. })
    ));
    let mut history = History::new("SendMessage", crate::RefusalTrust::PeerMarked);
    history.retrying_after(&marked(503));
    assert!(matches!(
        history.ended(status(403, None)),
        ClientError::UnexpectedStatus { status: 403, .. }
    ));
}
