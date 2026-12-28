// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Unit tests for provisional snapshots, terminal-state tracking, lifecycle,
//! closed queues, and independent fan-out readers.

use std::sync::Arc;

use super::*;
use crate::streaming::event_queue::{
    DEFAULT_WRITE_TIMEOUT, new_in_memory_queue, new_in_memory_queue_with_options,
};
use a2a_protocol_types::events::{StreamResponse, TaskStatusUpdateEvent};
use a2a_protocol_types::task::{ContextId, TaskId, TaskState, TaskStatus};

/// Helper: create a minimal `StreamResponse::StatusUpdate` for testing.
pub(super) fn make_status_event(task_id: &str, state: TaskState) -> StreamResponse {
    StreamResponse::StatusUpdate(TaskStatusUpdateEvent::new(
        TaskId::new(task_id),
        ContextId::new("ctx-test"),
        TaskStatus::new(state),
    ))
}

// ── §3.1.2 provisional snapshot ──────────────────────────────────────
//
// The SSE writer races `read()` against its keep-alive timer and drops the
// loser, so the first `read` of a send stream is routinely dropped while
// it waits for the executor's first event. Neither the snapshot nor the
// decision may be lost when that happens.

fn reply() -> StreamResponse {
    StreamResponse::Message(a2a_protocol_types::message::Message::new(
        a2a_protocol_types::message::MessageId::new("reply"),
        a2a_protocol_types::message::MessageRole::Agent,
        vec![a2a_protocol_types::message::Part::text("hi")],
    ))
}

// The reader treats the snapshot as an opaque frame, so a `Submitted`
// status update stands in for the `Task` and keeps the assertions short.
async fn dropped_read(reader: &mut InMemoryQueueReader) {
    let waited = tokio::time::timeout(std::time::Duration::from_millis(20), reader.read()).await;
    assert!(
        waited.is_err(),
        "nothing was written yet, so the read must still be waiting"
    );
}

#[tokio::test]
async fn a_dropped_first_read_still_ends_a_message_only_stream() {
    let (writer, mut reader) = new_in_memory_queue();
    reader.set_provisional_task(make_status_event("t-p", TaskState::Submitted));
    dropped_read(&mut reader).await;

    writer.write(reply()).await.unwrap();
    let first = reader.read().await.unwrap().unwrap();
    assert!(matches!(first.event, StreamResponse::Message(_)));
    // The executor may write on; a message-only stream has already closed.
    writer
        .write(make_status_event("t-p", TaskState::Working))
        .await
        .unwrap();
    assert!(
        reader.read().await.is_none(),
        "exactly one Message, then close"
    );
}

#[tokio::test]
async fn a_dropped_first_read_still_leads_a_task_stream_with_the_snapshot() {
    let (writer, mut reader) = new_in_memory_queue();
    reader.set_provisional_task(make_status_event("t-p", TaskState::Submitted));
    dropped_read(&mut reader).await;

    writer
        .write(make_status_event("t-p", TaskState::Working))
        .await
        .unwrap();
    drop(writer);
    let mut seen = vec![];
    while let Some(event) = reader.read().await {
        match event.unwrap().event {
            StreamResponse::StatusUpdate(u) => seen.push(u.status.state),
            other => panic!("unexpected {other:?}"),
        }
    }
    assert_eq!(seen, vec![TaskState::Submitted, TaskState::Working]);
}

// ── terminal-state tracking (`saw_terminal`) ─────────────────────────
//
// `saw_terminal` is only observable through one behaviour: on channel
// close, a reader that has seen a terminal frame ends the stream outright,
// while one that has not consults the reattach hook. Asserting the hook is
// *not* consulted is therefore the only way to pin it — and it pins four
// mutants at once, since `|= carries_terminal_state(..)` staying false and
// `carries_terminal_state` losing a match arm are indistinguishable from
// the outside.

/// Records whether the reattach hook was consulted.
pub(super) fn counting_reattach(flag: &Arc<std::sync::atomic::AtomicBool>) -> ReattachFn {
    let flag = Arc::clone(flag);
    Arc::new(move |_| {
        let flag = Arc::clone(&flag);
        Box::pin(async move {
            flag.store(true, std::sync::atomic::Ordering::SeqCst);
            Reattached::End
        })
    })
}

/// Kills `replace |= with &=` on the broadcast path and
/// `delete match arm StreamResponse::StatusUpdate(u) in
/// carries_terminal_state`. Both leave `saw_terminal` false, which sends a
/// finished stream back through the reattach hook it should have skipped.
#[tokio::test]
async fn terminal_status_update_ends_the_stream_without_reattaching() {
    use std::sync::atomic::{AtomicBool, Ordering};

    let (writer, reader) = new_in_memory_queue();
    let called = Arc::new(AtomicBool::new(false));
    let mut reader = reader.with_reattach(counting_reattach(&called));

    writer
        .write(make_status_event("t-term", TaskState::Completed))
        .await
        .unwrap();
    drop(writer);

    assert!(reader.read().await.is_some(), "the terminal frame arrives");
    assert!(
        reader.read().await.is_none(),
        "a stream that delivered a terminal state ends at close"
    );
    assert!(
        !called.load(Ordering::SeqCst),
        "the reattach hook must not be consulted once a terminal state has been seen"
    );
}

/// Same property via the `pending_first` path and a `Task` frame, which
/// kills the other two: `replace |= with &=` on the snapshot branch and
/// `delete match arm StreamResponse::Task(t) in carries_terminal_state`.
#[tokio::test]
async fn terminal_task_snapshot_ends_the_stream_without_reattaching() {
    use a2a_protocol_types::task::Task;
    use std::sync::atomic::{AtomicBool, Ordering};

    let (writer, reader) = new_in_memory_queue();
    let called = Arc::new(AtomicBool::new(false));
    let mut reader = reader.with_reattach(counting_reattach(&called));
    reader.set_first_event(StreamResponse::Task(Task::new(
        TaskId::new("t-snap"),
        ContextId::new("ctx-test"),
        TaskStatus::new(TaskState::Completed),
    )));
    drop(writer);

    assert!(reader.read().await.is_some(), "the snapshot arrives first");
    assert!(
        reader.read().await.is_none(),
        "a terminal Task snapshot ends the stream at close"
    );
    assert!(
        !called.load(Ordering::SeqCst),
        "the reattach hook must not be consulted after a terminal Task snapshot"
    );
}

/// The negative control for both tests above: a NON-terminal frame must
/// leave `saw_terminal` false, so the hook *is* consulted. Without this,
/// a mutant that hardcoded `saw_terminal = true` would pass the two tests
/// above unnoticed.
#[tokio::test]
async fn non_terminal_event_still_consults_the_reattach_hook() {
    use std::sync::atomic::{AtomicBool, Ordering};

    let (writer, reader) = new_in_memory_queue();
    let called = Arc::new(AtomicBool::new(false));
    let mut reader = reader.with_reattach(counting_reattach(&called));

    writer
        .write(make_status_event("t-working", TaskState::Working))
        .await
        .unwrap();
    drop(writer);

    assert!(reader.read().await.is_some(), "the working frame arrives");
    assert!(reader.read().await.is_none(), "the hook here returns End");
    assert!(
        called.load(Ordering::SeqCst),
        "without a terminal state the reader must ask the hook whether the task is done"
    );
}

/// Kills `replace > with >=` on the `serialized_size > self.max_event_size`
/// check. That mutation differs only at exactly the cap, so the existing
/// pair of tests — one far under it, one far over — cannot see it. An
/// event whose serialized size *equals* the limit is within the limit and
/// must be accepted.
#[tokio::test]
async fn event_of_exactly_max_size_is_accepted() {
    // Already stamped: `write` stamps an empty status timestamp before it
    // measures (N35), so an unstamped event would grow past `exact` by
    // the stamp's length and the boundary would no longer be at `exact`.
    let stamped = || {
        let mut event = make_status_event("t-exact", TaskState::Working);
        if let StreamResponse::StatusUpdate(u) = &mut event {
            u.status.timestamp = Some("2026-01-02T03:04:05.000Z".into());
        }
        event
    };
    let event = stamped();
    let exact = serde_json::to_vec(&event).expect("serializes").len();

    let (writer, _reader) = new_in_memory_queue_with_options(16, exact, DEFAULT_WRITE_TIMEOUT);
    assert!(
        writer.write(event).await.is_ok(),
        "an event of exactly max_event_size ({exact} bytes) is within the \
         limit and must be accepted"
    );

    // And one byte under the size is still rejected, which pins the
    // boundary from the other side.
    let event = stamped();
    let (writer, _reader) = new_in_memory_queue_with_options(16, exact - 1, DEFAULT_WRITE_TIMEOUT);
    assert!(
        writer.write(event).await.is_err(),
        "one byte over the limit must still be rejected"
    );
}

#[test]
fn exact_event_json_size_matches_serde_for_all_variants_with_raw_parts() {
    use a2a_protocol_types::artifact::Artifact;
    use a2a_protocol_types::events::TaskArtifactUpdateEvent;
    use a2a_protocol_types::message::{Message, MessageId, MessageRole, Part};
    use a2a_protocol_types::task::Task;

    let make_msg = |id: &str| {
        Message::new(
            MessageId::new(id),
            MessageRole::Agent,
            vec![
                Part::raw(bytes::Bytes::new()),
                Part::raw(bytes::Bytes::from_static(b"a")),
                Part::raw(bytes::Bytes::from_static(b"ab")),
                Part::raw(bytes::Bytes::from_static(b"abc")),
                Part::raw(bytes::Bytes::from(vec![0xab_u8; 4097])),
                Part::text("sibling text"),
            ],
        )
    };

    let mut task = Task::new(
        TaskId::new("t-raw"),
        ContextId::new("c-raw"),
        TaskStatus::with_timestamp(TaskState::Completed).with_message(make_msg("m-status")),
    );
    task.history = Some(vec![make_msg("m-hist-1"), make_msg("m-hist-2")]);
    task.artifacts = Some(vec![Artifact::new(
        "a-1",
        vec![Part::raw(bytes::Bytes::from(vec![0xff_u8; 1025]))],
    )]);

    let events = vec![
        StreamResponse::Message(make_msg("m-only")),
        StreamResponse::StatusUpdate(TaskStatusUpdateEvent::new(
            TaskId::new("t-s"),
            ContextId::new("c-s"),
            TaskStatus::with_timestamp(TaskState::Working).with_message(make_msg("m-upd")),
        )),
        StreamResponse::ArtifactUpdate(TaskArtifactUpdateEvent::new(
            TaskId::new("t-a"),
            ContextId::new("c-a"),
            Artifact::new(
                "a-upd",
                vec![
                    Part::raw(bytes::Bytes::from(vec![0x00_u8; 65_536])),
                    Part::raw(bytes::Bytes::from_static(b"tail")),
                ],
            ),
        )),
        StreamResponse::Task(task),
    ];

    for mut ev in events {
        let expected = serde_json::to_vec(&ev).expect("serialize").len();
        let before = serde_json::to_vec(&ev).expect("serialize before");
        let measured = exact_event_json_size(&mut ev).expect("exact size");
        let after = serde_json::to_vec(&ev).expect("serialize after");
        assert_eq!(measured, expected, "exact_event_json_size drifted");
        assert_eq!(
            after, before,
            "exact_event_json_size must restore all raw bytes identically"
        );
    }
}

/// The writer's `Debug` is hand-written to elide the channel and report
/// the decision-carrying fields; a body of `Ok(Default::default())`
/// prints nothing, which the 2026-09-10 incremental sweep found unpinned.
#[tokio::test]
async fn writer_debug_reports_the_decision_carrying_fields() {
    let (writer, _reader) = new_in_memory_queue();
    let rendered = format!("{writer:?}");
    assert!(
        rendered.contains("InMemoryQueueWriter"),
        "the type name must appear: {rendered}"
    );
    assert!(
        rendered.contains("persistence: false"),
        "the persistence hand-off must be visible: {rendered}"
    );
    assert!(
        rendered.contains("metrics: false"),
        "the metrics hook must be visible: {rendered}"
    );
}

/// Kills the whole-method replacement of the reader's `Debug` impl. It
/// deliberately elides the channel and reports only the fields that carry
/// decisions, so a `Default` implementation would silently drop the
/// diagnostics this exists to provide.
#[tokio::test]
async fn reader_debug_reports_the_decision_carrying_fields() {
    let (_writer, mut reader) = new_in_memory_queue();
    reader.set_first_event(make_status_event("t-dbg", TaskState::Working));

    let rendered = format!("{reader:?}");
    assert!(
        rendered.contains("InMemoryQueueReader"),
        "the type name must appear: {rendered}"
    );
    assert!(
        rendered.contains("pending: 1"),
        "a pending snapshot must be visible: {rendered}"
    );
    assert!(
        rendered.contains("saw_terminal: false"),
        "terminal tracking must be visible: {rendered}"
    );
}

// ── write / read lifecycle ───────────────────────────────────────────

/// A streaming-mode write with zero live subscribers must succeed: the
/// event reaches the persistence channel, and the (only) SSE consumer
/// disconnecting is a transient condition that `tasks/resubscribe` is
/// designed to recover from. Before this guarantee, a client dropping
/// its stream failed the entire running task.
#[tokio::test]
async fn write_with_no_subscribers_succeeds_when_persistence_attached() {
    let (writer, reader, mut persistence_rx) =
        crate::streaming::event_queue::new_in_memory_queue_with_persistence(
            8,
            1024 * 1024,
            std::time::Duration::from_secs(1),
        );
    drop(reader); // the only SSE consumer disconnects

    writer
        .write(make_status_event("t1", TaskState::Working))
        .await
        .expect("write must succeed with persistence attached");

    let persisted = persistence_rx
        .recv()
        .await
        .expect("persistence channel should have the event")
        .expect("event should be Ok");
    match persisted.event {
        StreamResponse::StatusUpdate(evt) => {
            assert_eq!(evt.status.state, TaskState::Working);
        }
        other => panic!("expected StatusUpdate, got: {other:?}"),
    }
}

/// Without a persistence channel (sync mode) the sole receiver IS the
/// request — a closed channel means the work has nowhere to go, so the
/// write must fail.
#[tokio::test]
async fn write_with_no_subscribers_fails_without_persistence() {
    let (writer, reader) = new_in_memory_queue();
    drop(reader);

    let result = writer
        .write(make_status_event("t1", TaskState::Working))
        .await;
    assert!(
        result.is_err(),
        "sync-mode write with no receivers must fail"
    );
}

#[tokio::test]
async fn write_then_read_single_event() {
    let (writer, mut reader) = new_in_memory_queue();
    let event = make_status_event("t1", TaskState::Working);

    writer.write(event).await.expect("write should succeed");
    drop(writer);

    let received = reader.read().await;
    assert!(received.is_some(), "reader should return the written event");
    let result = received.unwrap();
    let event = result.expect("event should be Ok");
    match &event.event {
        StreamResponse::StatusUpdate(evt) => {
            assert_eq!(
                evt.status.state,
                TaskState::Working,
                "should be Working event"
            );
        }
        other => panic!("expected StatusUpdate, got: {other:?}"),
    }

    // After writer is dropped, reader should see EOF.
    let eof = reader.read().await;
    assert!(
        eof.is_none(),
        "reader should return None after writer is dropped"
    );
}

#[tokio::test]
async fn write_multiple_events_read_in_order() {
    let (writer, mut reader) = new_in_memory_queue();

    let e1 = make_status_event("t1", TaskState::Working);
    let e2 = make_status_event("t1", TaskState::Completed);

    writer.write(e1).await.expect("first write should succeed");
    writer.write(e2).await.expect("second write should succeed");
    drop(writer);

    // Read first event.
    let r1 = reader.read().await.expect("should read first event");
    let sr1 = r1.expect("first event should be Ok");
    match &sr1.event {
        StreamResponse::StatusUpdate(evt) => {
            assert_eq!(
                evt.status.state,
                TaskState::Working,
                "first event should be Working"
            );
        }
        other => panic!("expected StatusUpdate, got: {other:?}"),
    }

    // Read second event.
    let r2 = reader.read().await.expect("should read second event");
    let sr2 = r2.expect("second event should be Ok");
    match &sr2.event {
        StreamResponse::StatusUpdate(evt) => {
            assert_eq!(
                evt.status.state,
                TaskState::Completed,
                "second event should be Completed"
            );
        }
        other => panic!("expected StatusUpdate, got: {other:?}"),
    }

    // EOF.
    assert!(
        reader.read().await.is_none(),
        "should be EOF after all events"
    );
}

// ── closed queue behavior ────────────────────────────────────────────

#[tokio::test]
async fn read_returns_none_on_empty_closed_queue() {
    let (writer, mut reader) = new_in_memory_queue();
    drop(writer); // close immediately without writing

    let result = reader.read().await;
    assert!(
        result.is_none(),
        "reading from an empty closed queue should return None"
    );
}

#[tokio::test]
async fn write_after_all_readers_dropped_returns_error() {
    let (writer, reader) = new_in_memory_queue();
    drop(reader);

    let result = writer
        .write(make_status_event("t1", TaskState::Working))
        .await;
    assert!(
        result.is_err(),
        "writing with no active receivers should return an error"
    );
}

#[tokio::test]
async fn close_is_no_op_and_succeeds() {
    let (writer, mut reader) = new_in_memory_queue();
    let result = writer.close().await;
    assert!(result.is_ok(), "close() should succeed");

    // A no-op in fact, not just in name: the queue stays open until the
    // last writer drops. `CancelOnFirstWrite::close` in the conformance
    // harness is written as the same no-op on the strength of this.
    writer
        .write(make_status_event("t1", TaskState::Working))
        .await
        .expect("a write after close() still succeeds");
    assert!(
        reader.read().await.is_some(),
        "the event written after close() arrives"
    );
    drop(writer);
    assert!(reader.read().await.is_none(), "EOF once the writer drops");
}

// ── subscribe creates independent readers ────────────────────────────

#[tokio::test]
async fn subscribe_creates_independent_reader() {
    let (writer, mut reader1) = new_in_memory_queue();
    let mut reader2 = writer.subscribe();

    let event = make_status_event("t1", TaskState::Working);
    writer.write(event).await.expect("write should succeed");
    drop(writer);

    // Both readers should receive the event independently.
    let r1 = reader1.read().await;
    assert!(r1.is_some(), "reader1 should receive the event");

    let r2 = reader2.read().await;
    assert!(r2.is_some(), "reader2 should receive the event");

    // Both should see EOF.
    assert!(reader1.read().await.is_none(), "reader1 should see EOF");
    assert!(reader2.read().await.is_none(), "reader2 should see EOF");
}

#[tokio::test]
async fn subscriber_only_sees_events_after_subscribe() {
    let (writer, mut reader1) = new_in_memory_queue();

    // Write first event before subscribing.
    writer
        .write(make_status_event("t1", TaskState::Submitted))
        .await
        .expect("write should succeed");

    // Subscribe after the first event.
    let mut reader2 = writer.subscribe();

    // Write second event.
    writer
        .write(make_status_event("t1", TaskState::Working))
        .await
        .expect("write should succeed");
    drop(writer);

    // reader1 sees both events.
    let r1a = reader1
        .read()
        .await
        .expect("reader1 should see first event");
    let evt1a = r1a.expect("first event should be Ok");
    assert!(
        matches!(&evt1a.event, StreamResponse::StatusUpdate(e) if e.status.state == TaskState::Submitted),
        "reader1 first event should be Submitted"
    );
    let r1b = reader1
        .read()
        .await
        .expect("reader1 should see second event");
    let evt_1b = r1b.expect("second event should be Ok");
    assert!(
        matches!(&evt_1b.event, StreamResponse::StatusUpdate(e) if e.status.state == TaskState::Working),
        "reader1 second event should be Working"
    );
    assert!(reader1.read().await.is_none());

    // reader2 only sees the second event (subscribed after first).
    let r2a = reader2
        .read()
        .await
        .expect("reader2 should see second event");
    let evt2a = r2a.expect("event should be Ok");
    assert!(
        matches!(&evt2a.event, StreamResponse::StatusUpdate(e) if e.status.state == TaskState::Working),
        "reader2 should see Working event"
    );
    assert!(
        reader2.read().await.is_none(),
        "reader2 should see EOF after the one event it received"
    );
}
