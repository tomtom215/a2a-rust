// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Unit tests for max event size enforcement, persistence `write_timeout`,
//! and backpressure behavior.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use super::reader_tests::{counting_reattach, make_status_event};
use super::*;
use crate::streaming::event_queue::{
    DEFAULT_MAX_EVENT_SIZE, DEFAULT_WRITE_TIMEOUT, new_in_memory_queue,
    new_in_memory_queue_with_options, new_in_memory_queue_with_persistence,
};
use a2a_protocol_types::events::StreamResponse;
use a2a_protocol_types::task::TaskState;

// ── max event size enforcement ───────────────────────────────────────

#[tokio::test]
async fn oversized_event_is_rejected() {
    // Use a very small max_event_size to trigger rejection.
    let (writer, _reader) = new_in_memory_queue_with_options(
        16,
        10, // 10 bytes max — any real StreamResponse will exceed this
        DEFAULT_WRITE_TIMEOUT,
    );

    let event = make_status_event("t1", TaskState::Working);
    let result = writer.write(event).await;
    assert!(
        result.is_err(),
        "event exceeding max_event_size should be rejected"
    );
    let err = result.unwrap_err();
    let msg = format!("{err}");
    assert!(
        msg.contains("exceeds maximum"),
        "error message should mention size limit, got: {msg}"
    );
}

/// Covers lines 28-30 (`CountingWriter::flush`).
#[test]
fn counting_writer_flush_is_noop() {
    use std::io::Write;
    let mut cw = super::CountingWriter(0);
    cw.write_all(b"hello").unwrap();
    assert_eq!(cw.0, 5);
    // flush should succeed as no-op
    cw.flush().unwrap();
    assert_eq!(cw.0, 5, "flush should not change the count");
}

#[tokio::test]
async fn event_within_size_limit_is_accepted() {
    // Use a generous max_event_size.
    let (writer, mut reader) =
        new_in_memory_queue_with_options(16, DEFAULT_MAX_EVENT_SIZE, DEFAULT_WRITE_TIMEOUT);

    let event = make_status_event("t1", TaskState::Working);
    writer
        .write(event)
        .await
        .expect("event within size limit should be accepted");
    drop(writer);

    let r = reader.read().await;
    assert!(r.is_some(), "reader should receive the event");
}

// ── write_timeout on the persistence channel ─────────────────────────
//
// Before 2026-08-19 the persistence send was a bare `send().await` on a
// bounded mpsc, and `write_timeout` — public, plumbed through four layers,
// printed in `EventQueueManager`'s `Debug` — was `#[allow(dead_code)]`.
// A stalled background processor therefore parked the executor forever:
// measured, `write` blocked after 1,024 events and was still blocked eight
// seconds later. These three tests pin the deadline, the error it produces,
// and the case that must stay non-fatal.

/// The receiver is held but never read, so the channel fills and stays
/// full. `write` must give up after `write_timeout` instead of parking.
#[tokio::test]
async fn a_full_persistence_channel_fails_the_write_within_the_timeout() {
    let timeout = std::time::Duration::from_millis(150);
    let (writer, _sse, _held_receiver) =
        new_in_memory_queue_with_persistence(1, DEFAULT_MAX_EVENT_SIZE, timeout);

    // Capacity is `max(1 * 16, 1024)`; fill it, then one more.
    //
    // Each write is wrapped in an outer timeout an order of magnitude past
    // the deadline. Without the fix this test does not fail, it *hangs* —
    // and a hang burns the whole CI job rather than naming the defect.
    let mut accepted = 0_usize;
    let start = std::time::Instant::now();
    loop {
        let attempt = tokio::time::timeout(
            timeout * 10,
            writer.write(make_status_event("t1", TaskState::Working)),
        )
        .await
        .expect("write parked past its own deadline: write_timeout is not being applied");
        match attempt {
            Ok(()) => accepted += 1,
            Err(e) => {
                assert!(
                    e.to_string().contains("persistence channel"),
                    "the error must name the channel that is full, got: {e}"
                );
                break;
            }
        }
        assert!(
            accepted <= 4096,
            "write never reported a full channel after {accepted} events"
        );
    }
    assert_eq!(
        accepted, 1024,
        "the persistence channel's capacity is max(capacity * 16, 1024)"
    );
    // Generous upper bound: the first 1,024 writes are near-instant and the
    // failing one waits out the deadline once.
    assert!(
        start.elapsed() < timeout * 10,
        "write should fail after roughly one timeout, took {:?}",
        start.elapsed()
    );
}

/// The same situation, timed directly: one write into an already-full
/// channel returns an error in about `write_timeout`, not never.
#[tokio::test]
async fn the_failing_write_waits_about_one_write_timeout() {
    let timeout = std::time::Duration::from_millis(200);
    let (writer, _sse, _held_receiver) =
        new_in_memory_queue_with_persistence(1, DEFAULT_MAX_EVENT_SIZE, timeout);
    for _ in 0..1024 {
        writer
            .write(make_status_event("t1", TaskState::Working))
            .await
            .expect("the channel has room until it is full");
    }

    let start = std::time::Instant::now();
    let err = tokio::time::timeout(
        timeout * 10,
        writer.write(make_status_event("t1", TaskState::Working)),
    )
    .await
    .expect("write parked past its own deadline: write_timeout is not being applied")
    .expect_err("the channel is full");
    let waited = start.elapsed();

    assert!(waited >= timeout, "returned early after {waited:?}");
    assert!(
        waited < timeout * 4,
        "waited far past the deadline: {waited:?}"
    );
    assert!(
        err.to_string().contains("not draining"),
        "the message must say what is wrong, got: {err}"
    );
}

/// A *closed* persistence channel is not a full one: the processor has
/// gone, live SSE subscribers can still be served, and the executor is not
/// producing state that is being silently dropped. This must stay `Ok`.
#[tokio::test]
async fn a_closed_persistence_channel_is_still_not_an_error() {
    let (writer, _sse, persistence_rx) = new_in_memory_queue_with_persistence(
        16,
        DEFAULT_MAX_EVENT_SIZE,
        std::time::Duration::from_millis(50),
    );
    drop(persistence_rx);

    let start = std::time::Instant::now();
    tokio::time::timeout(
        std::time::Duration::from_secs(5),
        writer.write(make_status_event("t1", TaskState::Working)),
    )
    .await
    .expect("a closed channel must be observed at once, never waited out")
    .expect("a closed persistence channel must not fail the write");
    assert!(
        start.elapsed() < std::time::Duration::from_millis(50),
        "a closed channel must be detected immediately, not waited out"
    );
}

/// A closed persistence channel is reported through `Metrics`, so the loss
/// is visible on a build with no non-default features. Kills the mutant
/// that deletes the report: the trace line beside it compiles to nothing
/// here, and nothing else about the write changes.
#[tokio::test]
async fn a_dropped_event_moves_the_persistence_error_counter() {
    #[derive(Default)]
    struct Seen(std::sync::Mutex<Vec<(String, String)>>);
    impl crate::metrics::Metrics for Seen {
        fn on_persistence_error(&self, operation: &str, error_kind: &str) {
            self.0
                .lock()
                .unwrap()
                .push((operation.to_owned(), error_kind.to_owned()));
        }
    }
    let seen = Arc::new(Seen::default());
    let (writer, _sse, persistence_rx) = new_in_memory_queue_with_persistence(
        16,
        DEFAULT_MAX_EVENT_SIZE,
        std::time::Duration::from_millis(50),
    );
    let writer = writer.with_metrics(Arc::clone(&seen) as Arc<dyn crate::metrics::Metrics>);

    writer
        .write(make_status_event("t1", TaskState::Working))
        .await
        .expect("an open channel takes the event");
    assert!(
        seen.0.lock().unwrap().is_empty(),
        "nothing is dropped while the processor is alive"
    );

    drop(persistence_rx);
    writer
        .write(make_status_event("t1", TaskState::Working))
        .await
        .expect("a closed channel still does not fail the write");
    assert_eq!(
        *seen.0.lock().unwrap(),
        vec![(
            crate::metrics::persistence_operation::QUEUE_HANDOFF.to_owned(),
            crate::metrics::queue_handoff_error::CHANNEL_CLOSED.to_owned()
        )],
        "the dropped event is counted, once, with the bounded labels"
    );
}

/// A write that completes at once still spends the task's cooperative
/// budget, so an executor writing in a tight loop yields to other tasks
/// on its thread. The fast path's `try_send` spends none; without the
/// explicit spend this loop ran to the end before the spawned task could
/// run, which starved stream forwarders on a current-thread runtime.
#[tokio::test]
async fn a_tight_write_loop_still_yields_to_other_tasks() {
    let (writer, _sse, _persisted) = new_in_memory_queue_with_persistence(
        64,
        DEFAULT_MAX_EVENT_SIZE,
        std::time::Duration::from_millis(50),
    );
    let ran = Arc::new(std::sync::atomic::AtomicBool::new(false));
    tokio::spawn({
        let ran = Arc::clone(&ran);
        async move { ran.store(true, std::sync::atomic::Ordering::SeqCst) }
    });
    let mut yielded_mid_loop = false;
    // 600 fits the 1,024-slot persistence channel, so every write takes
    // the fast path.
    for _ in 0..600 {
        writer
            .write(make_status_event("t1", TaskState::Working))
            .await
            .expect("write");
        if ran.load(std::sync::atomic::Ordering::SeqCst) {
            yielded_mid_loop = true;
            break;
        }
    }
    assert!(yielded_mid_loop, "the loop never let the spawned task run");
}

/// A collected writer's channel closing is the blocking send ending,
/// not a lost processor: no persistence error is counted, and with no
/// live subscriber the write fails as it did when the collector read the
/// broadcast channel, so the executor learns its output has nowhere to
/// go. With a subscriber, the subscriber takes it.
#[tokio::test]
async fn a_collected_writer_treats_its_collectors_end_as_the_sends_end() {
    #[derive(Default)]
    struct Seen(std::sync::Mutex<usize>);
    impl crate::metrics::Metrics for Seen {
        fn on_persistence_error(&self, _operation: &str, _error_kind: &str) {
            *self.0.lock().unwrap() += 1;
        }
    }
    let seen = Arc::new(Seen::default());
    let (writer, sse, collector) = new_in_memory_queue_with_persistence(
        16,
        DEFAULT_MAX_EVENT_SIZE,
        std::time::Duration::from_millis(50),
    );
    let writer = writer
        .collected()
        .with_metrics(Arc::clone(&seen) as Arc<dyn crate::metrics::Metrics>);
    drop(sse);

    writer
        .write(make_status_event("t1", TaskState::Working))
        .await
        .expect("the collector takes the event; no subscriber is needed");

    drop(collector);
    let subscriber = writer.raw_subscribe();
    writer
        .write(make_status_event("t1", TaskState::Working))
        .await
        .expect("a live subscriber still takes the event");
    drop(subscriber);
    let err = writer
        .write(make_status_event("t1", TaskState::Working))
        .await
        .expect_err("with neither collector nor subscriber the write has nowhere to go");
    assert!(err.message.contains("no active receivers"), "got {err:?}");
    assert_eq!(
        *seen.0.lock().unwrap(),
        0,
        "the send ending is not a persistence error"
    );
}

/// The defect this guards: a resubscribe attaches its broadcast receiver
/// *before* it reads the log, so a position written inside that window is
/// in both the replay and the live channel. The reader used to drain
/// `pending` and then the channel with no memory of what it had already
/// handed over, so the client saw the overlap twice and the wire `id:`
/// sequence went backwards — and an `ArtifactUpdate` with `append: true`
/// folded twice corrupts the artifact the log exists to make
/// reconstructible.
#[tokio::test]
async fn a_live_event_the_replay_already_delivered_is_not_delivered_again() {
    use crate::store::RecordedEvent;

    let (writer, reader) = new_in_memory_queue();
    let mut reader = reader;

    // Broadcast 1..=3. The receiver above is already attached, so these
    // are in the live channel.
    for _ in 0..3 {
        writer
            .write(make_status_event("t-dup", TaskState::Working))
            .await
            .unwrap();
    }

    // ...and the log read that follows returns the same three.
    reader.queue_replay((1..=3).map(|seq| RecordedEvent {
        seq,
        event: make_status_event("t-dup", TaskState::Working),
    }));

    // One more, written after the replay was queued: genuinely new.
    writer
        .write(make_status_event("t-dup", TaskState::Working))
        .await
        .unwrap();
    drop(writer);

    let mut positions = Vec::new();
    while let Some(item) = reader.read().await {
        positions.push(item.expect("no errors").seq);
    }

    assert_eq!(
        positions,
        vec![Some(1), Some(2), Some(3), Some(4)],
        "each position must be delivered exactly once, in order"
    );
}

/// Two lags in one stream (spec §3.5.2): the catch-up hook runs once per
/// lag, each time after the last position delivered, and the stream
/// carries every position once, in order.
#[tokio::test]
async fn each_lag_catches_up_after_the_last_position_delivered() {
    use crate::store::RecordedEvent;

    let (writer, reader) =
        new_in_memory_queue_with_options(2, DEFAULT_MAX_EVENT_SIZE, DEFAULT_WRITE_TIMEOUT);
    let asked: Arc<std::sync::Mutex<Vec<u64>>> = Arc::default();
    // The log holds positions 1 up to this.
    let logged = Arc::new(AtomicU64::new(0));
    let hook: CatchUpFn = {
        let (asked, logged) = (Arc::clone(&asked), Arc::clone(&logged));
        Arc::new(move |after| {
            asked.lock().unwrap().push(after);
            let until = logged.load(Ordering::SeqCst);
            Box::pin(async move {
                Some(
                    (after + 1..=until)
                        .map(|seq| RecordedEvent {
                            seq,
                            event: make_status_event("t-lag", TaskState::Working),
                        })
                        .collect(),
                )
            })
        })
    };
    let mut reader = reader.with_catch_up(Some(hook));

    let mut positions = Vec::new();
    for round in 1..=2_u64 {
        for _ in 0..5 {
            writer
                .write(make_status_event("t-lag", TaskState::Working))
                .await
                .unwrap();
        }
        logged.store(round * 5, Ordering::SeqCst);
        for _ in 0..5 {
            let item = reader.read().await.expect("a frame").expect("no lag error");
            positions.push(item.seq.expect("positioned"));
        }
    }
    drop(writer);
    assert!(
        reader.read().await.is_none(),
        "the stream ends with the queue"
    );

    assert_eq!(positions, (1..=10).collect::<Vec<_>>());
    assert_eq!(*asked.lock().unwrap(), [0, 5]);
}

/// A replay hook for the tests below: answers with the positions from
/// `after + 1` up to `until`, and records each `after` it was asked.
fn log_hook(until: u64, asked: &Arc<std::sync::Mutex<Vec<u64>>>) -> CatchUpFn {
    use crate::store::RecordedEvent;
    let asked = Arc::clone(asked);
    Arc::new(move |after| {
        asked.lock().unwrap().push(after);
        Box::pin(async move {
            Some(
                (after + 1..=until)
                    .map(|seq| RecordedEvent {
                        seq,
                        event: make_status_event("t-lag", TaskState::Working),
                    })
                    .collect(),
            )
        })
    })
}

/// The catch-up starts after the last position delivered live, not only
/// after the last one replayed.
#[tokio::test]
async fn a_catch_up_starts_after_the_last_live_position() {
    let (writer, reader) =
        new_in_memory_queue_with_options(2, DEFAULT_MAX_EVENT_SIZE, DEFAULT_WRITE_TIMEOUT);
    let asked = Arc::default();
    let mut reader = reader.with_catch_up(Some(log_hook(6, &asked)));
    let event = || make_status_event("t-lag", TaskState::Working);

    writer.write(event()).await.unwrap();
    let live = reader.read().await.unwrap().unwrap();
    assert_eq!(live.seq, Some(1), "delivered live");
    for _ in 0..5 {
        writer.write(event()).await.unwrap();
    }
    drop(writer);

    let mut positions = vec![1];
    while let Some(item) = reader.read().await {
        positions.push(item.expect("no lag error").seq.expect("positioned"));
    }
    assert_eq!(positions, (1..=6).collect::<Vec<_>>());
    assert_eq!(*asked.lock().unwrap(), [1]);
}

/// A replay that stops short of where the live channel resumes leaves a
/// gap, which the stream reports as a lag instead of skipping over it.
#[tokio::test]
async fn a_replay_that_leaves_a_gap_is_reported_as_a_lag() {
    let (writer, reader) =
        new_in_memory_queue_with_options(2, DEFAULT_MAX_EVENT_SIZE, DEFAULT_WRITE_TIMEOUT);
    let asked = Arc::default();
    // The log has only 1 and 2 of the 6 written.
    let mut reader = reader.with_catch_up(Some(log_hook(2, &asked)));
    for _ in 0..6 {
        writer
            .write(make_status_event("t-lag", TaskState::Working))
            .await
            .unwrap();
    }
    drop(writer);

    let mut items = Vec::new();
    while let Some(item) = reader.read().await {
        items.push(item);
    }
    let positions: Vec<_> = items
        .iter()
        .map(|i| i.as_ref().ok().and_then(|e| e.seq))
        .collect();
    assert_eq!(positions[..2], [Some(1), Some(2)], "the replay first");
    let lag = items[2].as_ref().expect_err("then the gap, reported");
    assert!(lag.is_stream_lagged(), "{lag:?}");
    assert_eq!(lag.dropped_event_count(), Some(2), "positions 3 and 4");
}

/// A live event that follows a catch-up's replay directly is delivered,
/// here after a second catch-up that found nothing new: the gap check
/// compares it with the position after the last one delivered.
#[tokio::test]
async fn a_live_event_right_after_a_catch_up_is_delivered() {
    let (writer, reader) =
        new_in_memory_queue_with_options(2, DEFAULT_MAX_EVENT_SIZE, DEFAULT_WRITE_TIMEOUT);
    let asked = Arc::default();
    let mut reader = reader.with_catch_up(Some(log_hook(5, &asked)));
    let event = || make_status_event("t-lag", TaskState::Working);

    for _ in 0..5 {
        writer.write(event()).await.unwrap();
    }
    let mut positions = Vec::new();
    for _ in 0..5 {
        let item = reader.read().await.expect("a frame").expect("no lag error");
        positions.push(item.seq.expect("positioned"));
    }
    writer.write(event()).await.unwrap();
    drop(writer);
    while let Some(item) = reader.read().await {
        let item = item.expect("position 6 follows the replay: no gap");
        positions.push(item.seq.expect("positioned"));
    }

    assert_eq!(positions, (1..=6).collect::<Vec<_>>());
    assert_eq!(*asked.lock().unwrap(), [0, 5]);
}

/// A terminal state delivered from a catch-up's replay ends the stream at
/// close, as one delivered live does: the reattach hook is not asked.
#[tokio::test]
async fn a_terminal_state_from_a_catch_up_ends_the_stream_without_reattaching() {
    use crate::store::RecordedEvent;
    use std::sync::atomic::{AtomicBool, Ordering};

    let (writer, reader) =
        new_in_memory_queue_with_options(2, DEFAULT_MAX_EVENT_SIZE, DEFAULT_WRITE_TIMEOUT);
    let called = Arc::new(AtomicBool::new(false));
    // The log's one event after position 2 is the terminal one.
    let hook: CatchUpFn = Arc::new(|after| {
        Box::pin(async move {
            Some(
                std::iter::once(RecordedEvent {
                    seq: after + 1,
                    event: make_status_event("t-term", TaskState::Completed),
                })
                .collect(),
            )
        })
    });
    let mut reader = reader
        .with_reattach(counting_reattach(&called))
        .with_catch_up(Some(hook));
    reader.starting_after(2);
    for state in [TaskState::Working, TaskState::Working, TaskState::Completed] {
        writer
            .write(make_status_event("t-term", state))
            .await
            .unwrap();
    }
    drop(writer);

    let terminal = reader.read().await.expect("a frame").expect("no lag error");
    assert_eq!(terminal.seq, Some(3), "the replayed terminal state");
    assert!(
        reader.read().await.is_none(),
        "a stream that delivered a terminal state ends at close"
    );
    assert!(
        !called.load(Ordering::SeqCst),
        "the reattach hook must not be consulted once a terminal state has been seen"
    );
}

/// The negative control: de-duplication must key on the position, not on
/// "anything after a replay". A server-synthesized frame carries no
/// position and was never in the log, so it is never suppressed.
#[tokio::test]
async fn an_unpositioned_frame_is_never_suppressed_by_the_replay_mark() {
    use crate::store::RecordedEvent;

    let (writer, reader) = new_in_memory_queue();
    let mut reader = reader;
    reader.queue_replay(std::iter::once(RecordedEvent {
        seq: 9,
        event: make_status_event("t-unpos", TaskState::Working),
    }));
    reader.set_first_event(make_status_event("t-unpos", TaskState::Submitted));
    drop(writer);

    let mut positions = Vec::new();
    while let Some(item) = reader.read().await {
        positions.push(item.expect("no errors").seq);
    }
    assert_eq!(
        positions,
        vec![None, Some(9)],
        "the snapshot leads, and carries no position"
    );
}

/// A provisional snapshot that is already terminal closes the stream once
/// the event read alongside it is delivered, with the writer still alive
/// (`replace |= with &=` on the provisional path leaves `saw_terminal`
/// false and the third read waits on the live channel instead).
#[tokio::test]
async fn a_terminal_provisional_snapshot_closes_the_stream() {
    let (writer, mut reader) = new_in_memory_queue();
    reader.set_provisional_task(make_status_event("t-p", TaskState::Completed));
    writer
        .write(make_status_event("t-p", TaskState::Working))
        .await
        .unwrap();

    let mut seen = vec![];
    for _ in 0..2 {
        match reader.read().await.unwrap().unwrap().event {
            StreamResponse::StatusUpdate(u) => seen.push(u.status.state),
            other => panic!("unexpected {other:?}"),
        }
    }
    assert_eq!(seen, vec![TaskState::Completed, TaskState::Working]);
    let end = tokio::time::timeout(std::time::Duration::from_secs(2), reader.read()).await;
    assert!(
        matches!(end, Ok(None)),
        "the stream ends at the terminal snapshot, not when the writer drops"
    );
    drop(writer);
}

/// Uncontended, a write is complete before its future is polled, as
/// `write`'s docs say: the future only spends the task's cooperative
/// budget. Kills a write that always waits for the order lock in an async
/// block, which allocates that block on every write.
#[tokio::test]
async fn an_uncontended_write_is_done_before_it_is_polled() {
    let (writer, mut reader) = new_in_memory_queue();
    drop(writer.write(make_status_event("t-f", TaskState::Working)));
    drop(writer);
    let frame = reader.read().await.expect("delivered").unwrap();
    assert_eq!(frame.seq, Some(1));
}

/// Clones of one writer writing at once, on several threads, reach the
/// reader and the persistence channel in position order, so no reader
/// skips one as already delivered (spec §3.5.2: events MUST NOT be
/// reordered). Kills a write that assigns its position, or broadcasts,
/// outside the order lock: the race is narrow, so a round is repeated
/// until one reorders, and a broken lock is caught in nearly every run.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_clones_deliver_every_position_in_order() {
    const ROUNDS: usize = 10;
    const CLONES: u64 = 4;
    const EACH: u64 = 2_000;
    let expected: Vec<_> = (1..=CLONES * EACH).map(Some).collect();
    for _ in 0..ROUNDS {
        let (writer, mut reader, mut persisted) = new_in_memory_queue_with_persistence(
            expected.len(),
            DEFAULT_MAX_EVENT_SIZE,
            DEFAULT_WRITE_TIMEOUT,
        );
        let drain = tokio::spawn(async move {
            let mut positions = vec![];
            while let Some(event) = persisted.recv().await {
                positions.push(event.unwrap().seq);
            }
            positions
        });
        let handles: Vec<_> = (0..CLONES)
            .map(|_| {
                let writer = writer.clone();
                tokio::spawn(async move {
                    for _ in 0..EACH {
                        writer
                            .write(make_status_event("t-o", TaskState::Working))
                            .await
                            .unwrap();
                    }
                })
            })
            .collect();
        for handle in handles {
            handle.await.unwrap();
        }
        drop(writer);

        let mut delivered = Vec::with_capacity(expected.len());
        while let Some(event) = reader.read().await {
            delivered.push(event.unwrap().seq);
        }
        assert_eq!(delivered.len(), expected.len(), "events were skipped");
        assert!(delivered == expected, "broadcast out of position order");
        assert!(
            drain.await.unwrap() == expected,
            "persisted out of position order"
        );
    }
}
