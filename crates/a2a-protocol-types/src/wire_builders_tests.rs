// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Spec-wire and validation invariants for the `#[non_exhaustive]` protocol
//! object builders.

use serde_json::json;

use super::*;
use crate::message::Part;

fn json_of<T: serde::Serialize>(value: &T) -> serde_json::Value {
    serde_json::to_value(value).expect("serializes")
}

/// `Artifact::new` refuses an empty artifact in a debug build; `unchecked`
/// is how a test builds the one `validate` is meant to refuse.
#[test]
fn an_artifact_with_no_parts_can_be_built_to_test_that_it_is_refused() {
    let artifact = Artifact::unchecked("a", vec![]);
    assert_eq!(artifact.parts, Vec::<Part>::new());
    assert!(artifact.validate().is_err());
    assert_eq!(artifact.id.to_string(), "a");
}

/// The same value a literal wrote, on the wire: `append: false` is written
/// out, not dropped, which is how a client tells replace from "not stated".
#[test]
fn a_built_event_serialises_as_its_literal_did() {
    let built = TaskArtifactUpdateEvent::new("t", "c", Artifact::new("a", vec![Part::text("x")]))
        .with_append(false);
    let literal = TaskArtifactUpdateEvent {
        task_id: "t".into(),
        context_id: "c".into(),
        artifact: Artifact::new("a", vec![Part::text("x")]),
        append: Some(false),
        last_chunk: None,
        metadata: None,
        generation: None,
    };
    assert_eq!(json_of(&built), json_of(&literal));
    assert_eq!(json_of(&built)["append"], json!(false));
}

/// A config with no task: the id the request will carry is not known yet.
#[test]
fn a_config_for_a_url_names_no_task() {
    let config = TaskPushNotificationConfig::for_url("https://hooks.example/x");
    assert_eq!(config.task_id, None);
    assert_eq!(config.url, "https://hooks.example/x");
    assert_eq!((config.id, config.token, config.tenant), (None, None, None));
}
