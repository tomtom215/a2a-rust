// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Unit tests for [`WebhookReceiver`] secret redaction, registration cap, O(1)
//! replacement, and `a2a-delivery-id` deduplication (`AUD-P0-08`).

use a2a_protocol_types::events::{StreamResponse, TaskStatusUpdateEvent};
use a2a_protocol_types::push::{AuthenticationInfo, TaskPushNotificationConfig};
use a2a_protocol_types::task::{ContextId, TaskId, TaskState, TaskStatus};

use super::*;

fn cfg(task: &str, id: &str, tok: &str, cred: Option<&str>) -> TaskPushNotificationConfig {
    let mut c = TaskPushNotificationConfig::new(task, "https://hooks.example.com/a2a");
    c.id = Some(id.to_owned());
    c.token = Some(tok.to_owned());
    if let Some(secret) = cred {
        c.authentication = Some(AuthenticationInfo::new("Bearer").with_credentials(secret));
    }
    c
}

fn working_body(task: &str) -> Vec<u8> {
    serde_json::to_vec(&StreamResponse::StatusUpdate(TaskStatusUpdateEvent::new(
        TaskId::new(task),
        ContextId::new("ctx-1"),
        TaskStatus::new(TaskState::Working),
    )))
    .unwrap()
}

#[test]
fn debug_redacts_webhook_token_and_credentials() {
    let secret_tok = "tok-super-secret-value-999";
    let secret_cred = "cred-super-secret-bearer-888";
    let r = WebhookReceiver::new();
    r.register(&cfg("t-1", "c-1", secret_tok, Some(secret_cred)))
        .unwrap();

    let dbg = format!("{r:?}");
    assert!(!dbg.contains(secret_tok), "token leaked in Debug: {dbg}");
    assert!(
        !dbg.contains(secret_cred),
        "credentials leaked in Debug: {dbg}"
    );

    let state = r.lock();
    let state_dbg = format!("{state:?}");
    assert!(
        !state_dbg.contains(secret_tok) && !state_dbg.contains(secret_cred),
        "secrets leaked in State Debug: {state_dbg}"
    );
    for reg in state.by_token.values() {
        let reg_dbg = format!("{reg:?}");
        assert!(!reg_dbg.contains(secret_tok), "token leaked: {reg_dbg}");
        assert!(
            !reg_dbg.contains(secret_cred),
            "credentials leaked: {reg_dbg}"
        );
        assert!(reg_dbg.contains("[REDACTED]"));
    }
}

#[test]
fn max_registrations_enforced_while_in_place_replacement_and_unregister_work() {
    let r = WebhookReceiver::new().with_max_registrations(2);
    r.register(&cfg("t-1", "c-1", "tok-1", None)).unwrap();
    r.register(&cfg("t-2", "c-2", "tok-2", None)).unwrap();
    // Third distinct config is refused.
    assert_eq!(
        r.register(&cfg("t-3", "c-3", "tok-3", None)),
        Err(WebhookError::CapacityExceeded)
    );
    // Replacing an existing config at capacity succeeds (token rotation) and retires old token.
    r.register(&cfg("t-1", "c-1", "tok-1-rotated", None))
        .unwrap();
    assert_eq!(r.lock().by_token.len(), 2);
    assert_eq!(r.lock().by_config.len(), 2);
    // Old token is freed and unregistering opens a slot.
    assert!(r.unregister("t-2", Some("c-2")));
    r.register(&cfg("t-3", "c-3", "tok-1", None)).unwrap();
}

#[test]
fn dedup_uses_delivery_id_when_present_and_falls_back_to_body_when_absent() {
    let r = WebhookReceiver::new();
    r.register(&cfg("t-1", "c-1", "tok-1", None)).unwrap();
    let body = working_body("t-1");

    // Two identical-body events with distinct `a2a-delivery-id` headers are both accepted.
    let mut h1 = hyper::HeaderMap::new();
    h1.insert(token::NOTIFICATION_TOKEN_HEADER, "tok-1".parse().unwrap());
    h1.insert(token::DELIVERY_ID_HEADER, "deliv-1".parse().unwrap());
    assert!(matches!(
        r.receive(&h1, &body),
        WebhookOutcome::Accepted { .. }
    ));

    // Retry with the same `a2a-delivery-id` is deduplicated.
    assert!(matches!(
        r.receive(&h1, &body),
        WebhookOutcome::Duplicate { .. }
    ));

    // Identical body with a new `a2a-delivery-id` is accepted as a distinct event.
    let mut h2 = hyper::HeaderMap::new();
    h2.insert(token::NOTIFICATION_TOKEN_HEADER, "tok-1".parse().unwrap());
    h2.insert(token::DELIVERY_ID_HEADER, "deliv-2".parse().unwrap());
    assert!(matches!(
        r.receive(&h2, &body),
        WebhookOutcome::Accepted { .. }
    ));

    // Without `a2a-delivery-id`, identical body falls back to body-hash deduplication.
    let mut h_no_id = hyper::HeaderMap::new();
    h_no_id.insert(token::NOTIFICATION_TOKEN_HEADER, "tok-1".parse().unwrap());
    assert!(matches!(
        r.receive(&h_no_id, &body),
        WebhookOutcome::Accepted { .. }
    ));
    assert!(matches!(
        r.receive(&h_no_id, &body),
        WebhookOutcome::Duplicate { .. }
    ));
}
