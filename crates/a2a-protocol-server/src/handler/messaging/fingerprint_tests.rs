// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! What the fingerprint of a keyed send covers and leaves out (X4-13).

use a2a_protocol_types::message::{Message, Part};
use serde_json::json;

use super::*;

fn message(text: &str, metadata: Option<Value>) -> Message {
    let mut message = Message::user_text("m1", text);
    message.metadata = metadata;
    message
}

#[test]
fn the_same_request_has_the_same_fingerprint() {
    let one = message("hello", Some(json!({"a": 1})));
    assert_eq!(of_send("", &one, None), of_send("", &one.clone(), None));
}

#[test]
fn another_body_is_another_request() {
    assert_ne!(
        of_send("", &message("hello", None), None),
        of_send("", &message("goodbye", None), None)
    );
    let mut two_parts = message("hello", None);
    two_parts.parts.push(Part::text("again"));
    assert_ne!(
        of_send("", &message("hello", None), None),
        of_send("", &two_parts, None)
    );
}

/// Another tenant, or another caller, sending the same message under the
/// same key is another request (the authorization scope is bound).
#[test]
fn another_scope_is_another_request() {
    let plain = message("hello", None);
    assert_ne!(of_send("", &plain, None), of_send("acme", &plain, None));
    assert_ne!(
        of_send("acme\u{1f}alice", &plain, None),
        of_send("acme\u{1f}bob", &plain, None)
    );
}

#[test]
fn another_task_or_context_is_another_request() {
    let plain = message("hello", None);
    let mut tasked = plain.clone();
    tasked.task_id = Some(a2a_protocol_types::task::TaskId::new("t2"));
    let mut contexted = plain.clone();
    contexted.context_id = Some(a2a_protocol_types::task::ContextId::new("c2"));
    assert_ne!(of_send("", &plain, None), of_send("", &tasked, None));
    assert_ne!(of_send("", &plain, None), of_send("", &contexted, None));
    assert_ne!(of_send("", &tasked, None), of_send("", &contexted, None));
}

#[test]
fn what_the_configuration_asks_of_the_agent_counts() {
    let plain = message("hello", None);
    let text =
        SendMessageConfiguration::new().with_accepted_output_modes(vec!["text/plain".to_owned()]);
    let json = SendMessageConfiguration::new()
        .with_accepted_output_modes(vec!["application/json".to_owned()]);
    assert_ne!(of_send("", &plain, None), of_send("", &plain, Some(&text)));
    assert_ne!(
        of_send("", &plain, Some(&text)),
        of_send("", &plain, Some(&json))
    );
    let pushed = SendMessageConfiguration::new().with_task_push_notification_config(
        a2a_protocol_types::push::TaskPushNotificationConfig::new("", "https://example.com/hook"),
    );
    assert_ne!(
        of_send("", &plain, None),
        of_send("", &plain, Some(&pushed))
    );
}

/// `historyLength` and `returnImmediately` shape the response; a retry's own
/// shape its own.
#[test]
fn what_shapes_only_the_response_is_left_out() {
    let plain = message("hello", None);
    let asked = SendMessageConfiguration::new();
    let shaped = SendMessageConfiguration::new()
        .with_history_length(0)
        .with_return_immediately(true);
    assert_eq!(
        of_send("", &plain, Some(&asked)),
        of_send("", &plain, Some(&shaped))
    );
}

/// No configuration, an empty one, and one with no output modes are one
/// request, as the wire reads them; the builder's default asks for
/// `text/plain`, which is another.
#[test]
fn an_absent_configuration_is_an_empty_one() {
    let plain = message("hello", None);
    let empty: SendMessageConfiguration = serde_json::from_str("{}").expect("parses");
    let no_modes: SendMessageConfiguration =
        serde_json::from_str(r#"{"acceptedOutputModes": [], "historyLength": 3}"#).expect("parses");
    assert_eq!(of_send("", &plain, None), of_send("", &plain, Some(&empty)));
    assert_eq!(
        of_send("", &plain, None),
        of_send("", &plain, Some(&no_modes))
    );
    assert_ne!(
        of_send("", &plain, None),
        of_send("", &plain, Some(&SendMessageConfiguration::new()))
    );
}

/// The names left out are the names the configuration serializes: a rename
/// would otherwise make them count again, unnoticed.
#[test]
fn the_names_left_out_are_the_configurations_own() {
    let shaped = SendMessageConfiguration::new()
        .with_history_length(0)
        .with_return_immediately(true)
        .with_task_view(a2a_protocol_types::task::TaskView::Summary);
    let Value::Object(fields) = serde_json::to_value(shaped).expect("serializes") else {
        panic!("a configuration serializes as an object");
    };
    for key in RESPONSE_SHAPE {
        assert!(fields.contains_key(key), "{key} not in {fields:?}");
    }
}

#[test]
fn metadata_that_says_what_is_asked_is_covered() {
    assert_ne!(
        of_send("", &message("hello", Some(json!({"mode": "draft"}))), None),
        of_send("", &message("hello", Some(json!({"mode": "final"}))), None)
    );
    assert_ne!(
        of_send("", &message("hello", None), None),
        of_send("", &message("hello", Some(json!({"mode": "draft"}))), None)
    );
}

/// A resend carries less budget and a fresh lease; neither makes it another
/// request, and neither does the key itself.
#[test]
fn the_per_attempt_metadata_is_left_out() {
    let first = message(
        "hello",
        Some(json!({
            "mode": "draft",
            BUDGET_METADATA_KEY: {"remaining_ms": 5000},
            LEASE_METADATA_KEY: {"ttl_ms": 30000},
            IDEMPOTENCY_METADATA_KEY: "0123456789abcdef0123",
        })),
    );
    let retry = message(
        "hello",
        Some(json!({
            "mode": "draft",
            BUDGET_METADATA_KEY: {"remaining_ms": 4100},
            LEASE_METADATA_KEY: {"ttl_ms": 29000},
            IDEMPOTENCY_METADATA_KEY: "0123456789abcdef0123",
        })),
    );
    assert_eq!(of_send("", &first, None), of_send("", &retry, None));
    // Only those three: the rest of the metadata still counts.
    let plain = message("hello", Some(json!({"mode": "draft"})));
    assert_eq!(of_send("", &first, None), of_send("", &plain, None));
}

#[test]
fn the_order_of_an_objects_keys_does_not_count() {
    let ab: Value = serde_json::from_str(r#"{"a": {"x": 1, "y": 2}, "b": [ {"q": 1, "p": 2} ]}"#)
        .expect("json");
    let ba: Value = serde_json::from_str(r#"{"b": [ {"p": 2, "q": 1} ], "a": {"y": 2, "x": 1}}"#)
        .expect("json");
    assert_eq!(
        of_send("", &message("hello", Some(ab)), None),
        of_send("", &message("hello", Some(ba)), None)
    );
}

#[test]
fn the_order_of_an_arrays_items_counts() {
    assert_ne!(
        of_send("", &message("hello", Some(json!({"l": [1, 2]}))), None),
        of_send("", &message("hello", Some(json!({"l": [2, 1]}))), None)
    );
}

/// The digest is pinned: a change to the canonical form or the tag changes
/// what keys stored by an earlier build are compared with, and would answer
/// every in-flight retry across an upgrade `Changed`.
#[test]
fn the_form_is_pinned() {
    let fingerprint = of_send("", &message("hello", None), None);
    let hex = fingerprint
        .as_bytes()
        .iter()
        .fold(String::new(), |mut hex, b| {
            use std::fmt::Write as _;
            let _ = write!(hex, "{b:02x}");
            hex
        });
    assert_eq!(hex, PINNED);
}

const PINNED: &str = "2c7947d68fae2a0822a7cc3834966fb5ff5d8b122e448459de35de32c33e0eba";
