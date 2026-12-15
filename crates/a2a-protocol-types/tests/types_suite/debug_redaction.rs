// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Zero-data-retention `Debug` redaction regression tests for protocol payload
//! types (`PartContent`, `Part`, `Message`, `Artifact`, `Task`,
//! `TaskStatusUpdateEvent`, `TaskArtifactUpdateEvent`, and `StreamResponse`).

use a2a_protocol_types::artifact::{Artifact, ArtifactId};
use a2a_protocol_types::events::{StreamResponse, TaskArtifactUpdateEvent, TaskStatusUpdateEvent};
use a2a_protocol_types::message::{Message, MessageId, MessageRole, Part, PartContent};
use a2a_protocol_types::task::{ContextId, Task, TaskId, TaskState, TaskStatus};
use bytes::Bytes;
use serde_json::json;

const SENTINEL_PROMPT: &str = "SUPER_SECRET_USER_PROMPT_9911";
const SENTINEL_URL: &str =
    "https://vault.example.internal/docs/patient-ssn-4455?sig=secret_token_99";
const SENTINEL_DATA_KEY: &str = "patient_ssn_secret_key";
const SENTINEL_DATA_VAL: &str = "999-88-7777-CONFIDENTIAL";
const SENTINEL_META_KEY: &str = "pii_email_secret_key";
const SENTINEL_META_VAL: &str = "alice.secret@private.example";
const SENTINEL_FILENAME: &str = "alice-medical-record-2026.pdf";
const SENTINEL_ART_NAME: &str = "Confidential Diagnosis For Alice";
const SENTINEL_ART_DESC: &str = "Private oncology lab results";
const SENTINEL_RAW_ASCII: &[u8] = b"RAW_SECRET_PAYLOAD_BYTES_8822";

fn assert_no_secrets(rendered: &str, label: &str) {
    for sentinel in [
        SENTINEL_PROMPT,
        SENTINEL_URL,
        "patient-ssn-4455",
        "secret_token_99",
        SENTINEL_DATA_KEY,
        SENTINEL_DATA_VAL,
        SENTINEL_META_KEY,
        SENTINEL_META_VAL,
        SENTINEL_FILENAME,
        SENTINEL_ART_NAME,
        SENTINEL_ART_DESC,
        "RAW_SECRET_PAYLOAD",
    ] {
        assert!(
            !rendered.contains(sentinel),
            "{label} leaked sentinel {sentinel:?} in Debug output:\n{rendered}"
        );
    }
}

fn sensitive_parts() -> Vec<Part> {
    let mut text_part = Part::text(SENTINEL_PROMPT);
    text_part.metadata = Some(json!({ SENTINEL_META_KEY: SENTINEL_META_VAL }));
    text_part.media_type = Some("text/plain".to_owned());

    let mut raw_part = Part::raw(Bytes::from_static(SENTINEL_RAW_ASCII));
    raw_part.filename = Some(SENTINEL_FILENAME.to_owned());
    raw_part.media_type = Some("application/pdf".to_owned());
    raw_part.metadata = Some(json!({ SENTINEL_META_KEY: SENTINEL_META_VAL }));

    let mut url_part = Part::url(SENTINEL_URL);
    url_part.filename = Some(SENTINEL_FILENAME.to_owned());
    url_part.media_type = Some("application/octet-stream".to_owned());

    let data_part = Part::data(json!({ SENTINEL_DATA_KEY: SENTINEL_DATA_VAL }));

    vec![text_part, raw_part, url_part, data_part]
}

fn sensitive_message() -> Message {
    let mut msg = Message::new(
        MessageId::new("msg-42"),
        MessageRole::User,
        sensitive_parts(),
    );
    msg.context_id = Some(ContextId::new("ctx-7"));
    msg.task_id = Some(TaskId::new("task-9"));
    msg.metadata = Some(json!({ SENTINEL_META_KEY: SENTINEL_META_VAL }));
    msg
}

fn sensitive_artifact() -> Artifact {
    let mut art = Artifact::new(ArtifactId::new("art-3"), sensitive_parts());
    art.name = Some(SENTINEL_ART_NAME.to_owned());
    art.description = Some(SENTINEL_ART_DESC.to_owned());
    art.metadata = Some(json!({ SENTINEL_META_KEY: SENTINEL_META_VAL }));
    art
}

fn sensitive_task() -> Task {
    let mut status = TaskStatus::new(TaskState::Working);
    status.message = Some(sensitive_message());
    let mut task = Task::new(TaskId::new("task-9"), ContextId::new("ctx-7"), status);
    task.artifacts = Some(vec![sensitive_artifact()]);
    task.history = Some(vec![sensitive_message()]);
    task.metadata = Some(json!({ SENTINEL_META_KEY: SENTINEL_META_VAL }));
    task
}

#[test]
fn part_content_debug_redacts_all_variants() {
    let text = format!("{:?}", PartContent::Text(SENTINEL_PROMPT.to_owned()));
    assert_no_secrets(&text, "PartContent::Text");
    assert!(text.contains("<redacted"), "{text}");

    let raw = format!(
        "{:?}",
        PartContent::Raw(Bytes::from_static(SENTINEL_RAW_ASCII))
    );
    assert_no_secrets(&raw, "PartContent::Raw");
    assert!(raw.contains("<redacted"), "{raw}");

    let url = format!("{:?}", PartContent::Url(SENTINEL_URL.to_owned()));
    assert_no_secrets(&url, "PartContent::Url");
    assert!(url.contains("<redacted"), "{url}");

    let data = format!(
        "{:?}",
        PartContent::Data(json!({ SENTINEL_DATA_KEY: SENTINEL_DATA_VAL }))
    );
    assert_no_secrets(&data, "PartContent::Data");
    assert!(data.contains("<redacted"), "{data}");
}

#[test]
fn part_message_artifact_task_and_stream_response_redact_payloads() {
    for part in sensitive_parts() {
        let dbg = format!("{part:?}");
        assert_no_secrets(&dbg, "Part");
        assert!(dbg.contains("<redacted"), "{dbg}");
    }

    let msg = sensitive_message();
    let msg_dbg = format!("{msg:?}");
    assert_no_secrets(&msg_dbg, "Message");
    assert!(
        msg_dbg.contains("msg-42"),
        "structural id preserved: {msg_dbg}"
    );

    let art = sensitive_artifact();
    let art_dbg = format!("{art:?}");
    assert_no_secrets(&art_dbg, "Artifact");
    assert!(
        art_dbg.contains("art-3"),
        "structural id preserved: {art_dbg}"
    );

    let task = sensitive_task();
    let task_dbg = format!("{task:?}");
    assert_no_secrets(&task_dbg, "Task");
    assert!(
        task_dbg.contains("task-9"),
        "structural id preserved: {task_dbg}"
    );

    let status_ev = TaskStatusUpdateEvent::new("task-9", "ctx-7", task.status.clone())
        .with_metadata(json!({ SENTINEL_META_KEY: SENTINEL_META_VAL }));
    let status_dbg = format!("{:?}", StreamResponse::StatusUpdate(status_ev));
    assert_no_secrets(&status_dbg, "StreamResponse::StatusUpdate");
    assert!(status_dbg.contains("task-9"), "{status_dbg}");

    let art_ev = TaskArtifactUpdateEvent::new("task-9", "ctx-7", art)
        .with_append(false)
        .with_last_chunk(true)
        .with_metadata(json!({ SENTINEL_META_KEY: SENTINEL_META_VAL }));
    let art_ev_dbg = format!("{:?}", StreamResponse::ArtifactUpdate(art_ev));
    assert_no_secrets(&art_ev_dbg, "StreamResponse::ArtifactUpdate");
    assert!(art_ev_dbg.contains("art-3"), "{art_ev_dbg}");

    let task_resp_dbg = format!("{:?}", StreamResponse::Task(task));
    assert_no_secrets(&task_resp_dbg, "StreamResponse::Task");

    let msg_resp_dbg = format!("{:?}", StreamResponse::Message(msg));
    assert_no_secrets(&msg_resp_dbg, "StreamResponse::Message");
}
