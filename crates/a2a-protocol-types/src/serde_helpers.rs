// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Serialization helpers for reducing allocation overhead.
//!
//! # Reusable serialization buffers
//!
//! [`SerBuffer`] provides a thread-local reusable `Vec<u8>` for
//! `serde_json::to_writer`, in place of the working buffer that
//! `serde_json::to_vec` builds up on every call. The effect is measurable only
//! on small payloads; the book's benchmark page has the current figures.
//!
//! ```
//! use a2a_protocol_types::serde_helpers::SerBuffer;
//! use a2a_protocol_types::message::Part;
//!
//! let part = Part::text("hello");
//! let bytes = SerBuffer::serialize(&part).expect("serialize");
//! assert!(bytes.starts_with(b"{"));
//! ```
//!
//! # Borrowed deserialization
//!
//! [`deser_from_str`] wraps `serde_json::from_str`. The A2A types own all
//! their data, so nothing is borrowed from the input; what `&str` input buys is
//! `serde_json`'s internal parsing path (no UTF-8 re-validation), as the
//! function's documentation says.

use std::cell::RefCell;

/// Thread-local reusable serialization buffer.
///
/// Serializes into one reusable working buffer instead of the one
/// `serde_json::to_vec()` builds up on every call. The buffer is cleared (but
/// not deallocated) between uses. [`serialize`](Self::serialize) still returns
/// a new `Vec<u8>`, a copy of the buffer's contents;
/// [`serialize_into`](Self::serialize_into) writes to a writer you own and
/// makes no copy.
///
/// ## Performance impact
///
/// - **Small payloads (<256B)**: measurably faster than `to_vec` (see the
///   book's benchmark page for the current figures).
/// - **Large payloads (>1KB)**: no measurable difference — the payload
///   dominates.
///
/// ## Thread safety
///
/// Each thread gets its own buffer via `thread_local!`. There is no
/// cross-thread contention. The buffer is never shared.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SerBuffer;

thread_local! {
    static BUFFER: RefCell<Vec<u8>> = RefCell::new(Vec::with_capacity(1024));
}

impl SerBuffer {
    /// Serializes `value` into a reusable thread-local buffer and returns
    /// the bytes as a new `Vec<u8>`.
    ///
    /// The thread-local buffer is reused across calls: it is allocated once per
    /// thread, grows as needed and is never deallocated between calls. The
    /// returned `Vec<u8>` is a copy of its contents.
    ///
    /// # Errors
    ///
    /// Returns a `serde_json::Error` if serialization fails.
    pub fn serialize<T: serde::Serialize>(value: &T) -> Result<Vec<u8>, serde_json::Error> {
        BUFFER.with(|buf| {
            let mut buf = buf.borrow_mut();
            buf.clear();
            serde_json::to_writer(&mut *buf, value)?;
            Ok(buf.clone())
        })
    }

    /// Serializes `value` directly into the provided writer, avoiding all
    /// intermediate buffer allocations.
    ///
    /// Prefer this over [`serialize`](Self::serialize) when you have a writer
    /// (e.g. a `Vec<u8>` you own, a `TcpStream`, etc.) and don't need the
    /// intermediate copy.
    ///
    /// # Errors
    ///
    /// Returns a `serde_json::Error` if serialization fails.
    pub fn serialize_into<T: serde::Serialize, W: std::io::Write>(
        writer: W,
        value: &T,
    ) -> Result<(), serde_json::Error> {
        serde_json::to_writer(writer, value)
    }
}

/// Deserializes a value from a `&str` using `serde_json`'s borrowed-data path.
///
/// When deserializing from `&str` (vs `&[u8]`), `serde_json` can use
/// `visit_borrowed_str` for string fields, borrowing directly from the input
/// instead of allocating new `String` objects. This is most effective for types
/// with many string fields (like `Task` with deep history).
///
/// For types that own all their data (no `Cow<'a, str>` fields), the benefit
/// comes from `serde_json`'s internal parsing optimizations for `&str` input
/// (no UTF-8 re-validation, fewer intermediate copies).
///
/// # Errors
///
/// Returns a `serde_json::Error` if deserialization fails.
pub fn deser_from_str<'a, T: serde::Deserialize<'a>>(s: &'a str) -> Result<T, serde_json::Error> {
    serde_json::from_str(s)
}

/// Deserializes a value from a byte slice, first converting to `&str` to
/// enable `serde_json`'s borrowed-data optimizations.
///
/// Falls back to `serde_json::from_slice` if the input is not valid UTF-8.
///
/// # Errors
///
/// Returns a `serde_json::Error` if deserialization fails.
pub fn deser_from_slice<'a, T: serde::Deserialize<'a>>(
    bytes: &'a [u8],
) -> Result<T, serde_json::Error> {
    std::str::from_utf8(bytes).map_or_else(|_| serde_json::from_slice(bytes), serde_json::from_str)
}

/// Serializes a `ProtoJSON` `int64` value as a canonical decimal JSON string
/// (`"42"`), per the Protobuf JSON Mapping specification (A2A ADR-001).
///
/// # Errors
///
/// Returns a serialization error if the underlying serializer fails.
pub fn serialize_proto_i64<S>(value: &i64, serializer: S) -> Result<S::Ok, S::Error>
where
    S: serde::Serializer,
{
    serializer.collect_str(value)
}

/// Serializes an optional `ProtoJSON` `int64` value as a canonical decimal JSON
/// string (`"42"`) or `null`, per the Protobuf JSON Mapping specification (A2A
/// ADR-001).
///
/// # Errors
///
/// Returns a serialization error if the underlying serializer fails.
pub fn serialize_opt_proto_i64<S>(value: &Option<i64>, serializer: S) -> Result<S::Ok, S::Error>
where
    S: serde::Serializer,
{
    match value {
        Some(v) => serializer.collect_str(v),
        None => serializer.serialize_none(),
    }
}

/// Deserializes a `ProtoJSON` `int64` value, accepting both JSON integers
/// (`42`) and decimal-encoded JSON strings (`"42"`), per the Protobuf JSON
/// Mapping specification.
///
/// Rejects floats, booleans, non-decimal strings, and values outside
/// `i64::MIN..=i64::MAX`.
///
/// # Errors
///
/// Returns a deserialization error if the input is not a valid 64-bit signed
/// integer or decimal integer string.
pub fn deserialize_proto_i64<'de, D>(deserializer: D) -> Result<i64, D::Error>
where
    D: serde::Deserializer<'de>,
{
    struct ProtoI64Visitor;

    impl serde::de::Visitor<'_> for ProtoI64Visitor {
        type Value = i64;

        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("a 64-bit signed integer or decimal integer string")
        }

        fn visit_i64<E: serde::de::Error>(self, v: i64) -> Result<Self::Value, E> {
            Ok(v)
        }

        fn visit_u64<E: serde::de::Error>(self, v: u64) -> Result<Self::Value, E> {
            i64::try_from(v).map_err(|_| E::custom(format!("integer {v} overflows i64")))
        }

        fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<Self::Value, E> {
            v.parse::<i64>()
                .map_err(|e| E::custom(format!("invalid int64 string {v:?}: {e}")))
        }
    }

    deserializer.deserialize_any(ProtoI64Visitor)
}

/// Deserializes an optional `ProtoJSON` `int64` value, accepting `null`, JSON
/// integers (`42`), and decimal-encoded JSON strings (`"42"`).
///
/// # Errors
///
/// Returns a deserialization error if a non-null value is not a valid 64-bit
/// signed integer or decimal integer string.
pub fn deserialize_opt_proto_i64<'de, D>(deserializer: D) -> Result<Option<i64>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    struct OptProtoI64Visitor;

    impl<'de> serde::de::Visitor<'de> for OptProtoI64Visitor {
        type Value = Option<i64>;

        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("null, a 64-bit signed integer, or a decimal integer string")
        }

        fn visit_none<E: serde::de::Error>(self) -> Result<Self::Value, E> {
            Ok(None)
        }

        fn visit_unit<E: serde::de::Error>(self) -> Result<Self::Value, E> {
            Ok(None)
        }

        fn visit_some<D2: serde::Deserializer<'de>>(
            self,
            deserializer: D2,
        ) -> Result<Self::Value, D2::Error> {
            deserialize_proto_i64(deserializer).map(Some)
        }

        fn visit_i64<E: serde::de::Error>(self, v: i64) -> Result<Self::Value, E> {
            Ok(Some(v))
        }

        fn visit_u64<E: serde::de::Error>(self, v: u64) -> Result<Self::Value, E> {
            i64::try_from(v)
                .map(Some)
                .map_err(|_| E::custom(format!("integer {v} overflows i64")))
        }

        fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<Self::Value, E> {
            v.parse::<i64>()
                .map(Some)
                .map_err(|e| E::custom(format!("invalid int64 string {v:?}: {e}")))
        }
    }

    deserializer.deserialize_any(OptProtoI64Visitor)
}

/// Deserializes an optional `SendMessageRequest.artifactUpdates` list where
/// `taskId` and `contextId` may be omitted on task-creating requests.
///
/// Standalone [`crate::events::TaskArtifactUpdateEvent`] deserialization
/// continues to require `taskId` and `contextId` on server-emitted stream
/// events; only client-submitted `artifactUpdates` allow omitting them so the
/// server can populate the newly created task's identifiers.
///
/// # Errors
///
/// Returns a deserialization error if an entry is malformed or missing its
/// `artifact` payload.
pub fn deserialize_opt_send_artifact_updates<'de, D>(
    deserializer: D,
) -> Result<Option<Vec<crate::events::TaskArtifactUpdateEvent>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct ClientArtifactUpdate {
        #[serde(default, alias = "task_id")]
        task_id: Option<crate::task::TaskId>,
        #[serde(default, alias = "context_id")]
        context_id: Option<crate::task::ContextId>,
        artifact: crate::artifact::Artifact,
        #[serde(default)]
        append: Option<bool>,
        #[serde(default, alias = "last_chunk")]
        last_chunk: Option<bool>,
        #[serde(default)]
        metadata: Option<serde_json::Value>,
        #[serde(default, deserialize_with = "deserialize_opt_proto_i64")]
        generation: Option<i64>,
    }

    let raw: Option<Vec<ClientArtifactUpdate>> = serde::Deserialize::deserialize(deserializer)?;
    Ok(raw.map(|items| {
        items
            .into_iter()
            .map(|u| crate::events::TaskArtifactUpdateEvent {
                task_id: u.task_id.unwrap_or_else(|| crate::task::TaskId::new("")),
                context_id: u
                    .context_id
                    .unwrap_or_else(|| crate::task::ContextId::new("")),
                artifact: u.artifact,
                append: u.append,
                last_chunk: u.last_chunk,
                metadata: u.metadata,
                generation: u.generation,
            })
            .collect()
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::message::Part;
    use crate::task::{Task, TaskId, TaskState, TaskStatus};

    #[test]
    fn ser_buffer_roundtrip() {
        let part = Part::text("hello world");
        let bytes = SerBuffer::serialize(&part).expect("serialize");
        let json = std::str::from_utf8(&bytes).expect("utf8");
        assert!(json.contains("\"text\":\"hello world\""));
    }

    #[test]
    fn ser_buffer_reuses_allocation() {
        // First serialization allocates
        let part1 = Part::text("first");
        let _ = SerBuffer::serialize(&part1).expect("first");

        // Second serialization reuses the same buffer
        let part2 = Part::text("second");
        let bytes = SerBuffer::serialize(&part2).expect("second");
        let json = std::str::from_utf8(&bytes).expect("utf8");
        assert!(json.contains("\"text\":\"second\""));
    }

    #[test]
    fn deser_from_str_works() {
        let json = r#"{"text":"hello"}"#;
        let part: Part = deser_from_str(json).expect("deser");
        assert_eq!(part.text_content(), Some("hello"));
    }

    #[test]
    fn deser_from_slice_works() {
        let json = br#"{"text":"hello"}"#;
        let part: Part = deser_from_slice(json).expect("deser");
        assert_eq!(part.text_content(), Some("hello"));
    }

    #[test]
    fn deser_from_str_task() {
        let task = Task::new("t1", "c1", TaskStatus::new(TaskState::Working));
        let json = serde_json::to_string(&task).expect("ser");
        let back: Task = deser_from_str(&json).expect("deser");
        assert_eq!(back.id, TaskId::new("t1"));
    }

    #[test]
    fn serialize_into_writer() {
        let part = Part::text("direct");
        let mut buf = Vec::new();
        SerBuffer::serialize_into(&mut buf, &part).expect("serialize_into");
        let json = std::str::from_utf8(&buf).expect("utf8");
        assert!(json.contains("\"text\":\"direct\""));
    }

    #[test]
    fn proto_i64_fields_serialize_as_canonical_protojson_strings_and_parse_both() {
        use crate::artifact::Artifact;
        use crate::events::{
            TaskArtifactUpdateEvent, TaskMessageUpdateEvent, TaskStatusUpdateEvent,
        };
        use crate::message::Message;
        use crate::params::{SendMessageConfiguration, TaskIdParams, TaskQueryParams};
        use crate::task::{ContextId, TimelineEntry};

        let large = i64::MAX; // 9_223_372_036_854_775_807 (> 2^53)
        let large_s = large.to_string();

        // 1. Task.generation
        let mut task = Task::new("t1", "c1", TaskStatus::new(TaskState::Working));
        task.generation = Some(large);
        let tv = serde_json::to_value(&task).unwrap();
        assert_eq!(tv["generation"], serde_json::json!(large_s));
        assert_eq!(
            serde_json::from_value::<Task>(tv).unwrap().generation,
            Some(large)
        );

        // 2-3. Artifact.startGeneration / endGeneration
        let mut art = Artifact::new("a1", vec![Part::text("x")]);
        art.start_generation = Some(1);
        art.end_generation = Some(large);
        let av = serde_json::to_value(&art).unwrap();
        assert_eq!(av["startGeneration"], serde_json::json!("1"));
        assert_eq!(av["endGeneration"], serde_json::json!(large_s));
        let art_back: Artifact = serde_json::from_value(av).unwrap();
        assert_eq!(art_back.start_generation, Some(1));
        assert_eq!(art_back.end_generation, Some(large));

        // 4. TimelineEntry.generation
        let entry = TimelineEntry::status(
            TaskStatus::new(TaskState::Working),
            7,
            "2026-01-01T00:00:00Z",
        );
        let ev = serde_json::to_value(&entry).unwrap();
        assert_eq!(ev["generation"], serde_json::json!("7"));
        assert_eq!(
            serde_json::from_value::<TimelineEntry>(ev)
                .unwrap()
                .generation,
            Some(7)
        );

        // 5-7. TaskStatusUpdateEvent / TaskArtifactUpdateEvent / TaskMessageUpdateEvent generation
        let mut status_ev = TaskStatusUpdateEvent::new(
            TaskId::new("t1"),
            ContextId::new("c1"),
            TaskStatus::new(TaskState::Working),
        );
        status_ev.generation = Some(2);
        let status_json = serde_json::to_value(&status_ev).unwrap();
        assert_eq!(status_json["generation"], serde_json::json!("2"));

        let mut artifact_ev =
            TaskArtifactUpdateEvent::new(TaskId::new("t1"), ContextId::new("c1"), art.clone());
        artifact_ev.generation = Some(3);
        let artifact_json = serde_json::to_value(&artifact_ev).unwrap();
        assert_eq!(artifact_json["generation"], serde_json::json!("3"));

        let mut message_ev = TaskMessageUpdateEvent::new(
            TaskId::new("t1"),
            ContextId::new("c1"),
            Message::user_text("m1", "hi"),
        );
        message_ev.generation = Some(4);
        let message_json = serde_json::to_value(&message_ev).unwrap();
        assert_eq!(message_json["generation"], serde_json::json!("4"));

        // 8-10. Request params: ifGenerationMatch, currentGeneration, lastSeenGeneration
        let cfg = SendMessageConfiguration::default().with_if_generation_match(5);
        let cfg_json = serde_json::to_value(&cfg).unwrap();
        assert_eq!(cfg_json["ifGenerationMatch"], serde_json::json!("5"));

        let get_params = TaskQueryParams::new("t1").with_current_generation(6);
        let get_json = serde_json::to_value(&get_params).unwrap();
        assert_eq!(get_json["currentGeneration"], serde_json::json!("6"));

        let sub_params = TaskIdParams::new("t1").with_last_seen_generation(8);
        let sub_json = serde_json::to_value(&sub_params).unwrap();
        assert_eq!(sub_json["lastSeenGeneration"], serde_json::json!("8"));

        // Backward-compatible deserialization of bare JSON integers still works.
        let int_task: Task = serde_json::from_value(serde_json::json!({
            "id": "t1",
            "contextId": "c1",
            "status": {"state": "TASK_STATE_WORKING"},
            "generation": 42
        }))
        .unwrap();
        assert_eq!(int_task.generation, Some(42));

        // Boundary values (0, -1, i64::MIN, i64::MAX) round-trip as canonical strings,
        // and null deserializes to None.
        for edge in [0_i64, -1, i64::MIN, i64::MAX] {
            let mut t = Task::new("t1", "c1", TaskStatus::new(TaskState::Working));
            t.generation = Some(edge);
            let v = serde_json::to_value(&t).unwrap();
            assert_eq!(v["generation"], serde_json::json!(edge.to_string()));
            assert_eq!(
                serde_json::from_value::<Task>(v).unwrap().generation,
                Some(edge)
            );
        }
        let null_task: Task = serde_json::from_value(serde_json::json!({
            "id": "t1",
            "contextId": "c1",
            "status": {"state": "TASK_STATE_WORKING"},
            "generation": null
        }))
        .unwrap();
        assert_eq!(null_task.generation, None);

        // Floats, non-decimal strings, and i64 overflows are rejected.
        for bad in [
            serde_json::json!(1.5),
            serde_json::json!("9223372036854775808"),
            serde_json::json!("-9223372036854775809"),
            serde_json::json!(" 42"),
            serde_json::json!(""),
            serde_json::json!(true),
        ] {
            assert!(
                serde_json::from_value::<Task>(serde_json::json!({
                    "id": "t1",
                    "contextId": "c1",
                    "status": {"state": "TASK_STATE_WORKING"},
                    "generation": bad
                }))
                .is_err(),
                "invalid generation {bad} must fail deserialization"
            );
        }
    }
}
