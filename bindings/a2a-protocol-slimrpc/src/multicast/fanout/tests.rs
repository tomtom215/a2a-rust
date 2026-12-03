// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! The multicast fan-out's backpressure contract, decided without a
//! scheduler (FUP-07).
//!
//! `tests/multicast_backpressure.rs` drives a real group through SLIM, and
//! whether a consumer that reads promptly keeps up there depends on how the
//! runtime schedules it against the fan-out task: at a depth of 64 one such
//! test failed 2 runs of 6. These drive [`Router`] one frame at a time
//! against channels read by hand, so each outcome is a function of the frames
//! routed and of what each consumer had read, and nothing else. Every
//! contract test runs at depths 1, 2 and [`MEMBER_STREAM_CAPACITY`], so none
//! rests on the depth.

use std::collections::HashMap;
use std::time::Duration;

use a2a_protocol_client::{ClientError, ClientResult};
use a2a_protocol_types::StreamResponse;
use a2a_protocol_types::events::TaskStatusUpdateEvent;
use a2a_protocol_types::task::{ContextId, TaskId, TaskState, TaskStatus};
use tokio::sync::mpsc::{Receiver, channel};

use super::{LAG_REPORT_FLUSH, MEMBER_STREAM_CAPACITY, Router, lag_report};

const DEPTHS: [usize; 3] = [1, 2, MEMBER_STREAM_CAPACITY];

/// The `n`th event an agent sends, told apart by its task id.
fn nth(n: usize) -> StreamResponse {
    StreamResponse::StatusUpdate(TaskStatusUpdateEvent::new(
        TaskId::new(n.to_string()),
        ContextId::new("c"),
        TaskStatus::new(TaskState::Working),
    ))
}

/// What a consumer took from its channel.
#[derive(Debug, PartialEq, Eq)]
enum Got {
    Event(usize),
    Lagged(u64),
    Error(String),
}

fn take(rx: &mut Receiver<ClientResult<StreamResponse>>) -> Option<Got> {
    let item = rx.try_recv().ok()?;
    Some(match item {
        Ok(StreamResponse::StatusUpdate(e)) => Got::Event(e.task_id.0.parse().unwrap()),
        Ok(other) => panic!("unexpected event {other:?}"),
        Err(e) if e.is_stream_lagged() => Got::Lagged(e.dropped_event_count().unwrap()),
        Err(e) => Got::Error(e.to_string()),
    })
}

fn take_all(rx: &mut Receiver<ClientResult<StreamResponse>>) -> Vec<Got> {
    std::iter::from_fn(|| take(rx)).collect()
}

/// A router to members `a` and `b`, each with a channel `depth` deep.
#[allow(clippy::type_complexity)]
fn pair(
    depth: usize,
) -> (
    Router,
    Receiver<ClientResult<StreamResponse>>,
    Receiver<ClientResult<StreamResponse>>,
) {
    let (a, ra) = channel(depth);
    let (b, rb) = channel(depth);
    let senders = HashMap::from([("a".to_owned(), a), ("b".to_owned(), b)]);
    (Router::new(senders), ra, rb)
}

/// Checks one member's whole take against the contract: the events arrive
/// in the order routed, each gap is reported, with its size, before the next
/// event after it or at the end, and events plus reported gaps make up all
/// `sent`.
fn accounts_for_every_event(got: &[Got], sent: usize) {
    let mut next = 0usize;
    let mut owed = 0u64;
    for item in got {
        match item {
            Got::Event(n) => {
                assert!(*n >= next, "out of order: {got:?}");
                assert_eq!((*n - next) as u64, owed, "a gap not reported: {got:?}");
                next = n + 1;
                owed = 0;
            }
            Got::Lagged(missed) => owed += missed,
            Got::Error(e) => panic!("unexpected error {e}: {got:?}"),
        }
    }
    assert_eq!((sent - next) as u64, owed, "a tail not reported: {got:?}");
}

/// A consumer whose unread events never fill its channel loses nothing and
/// is never told it lagged, at every depth, including one.
#[test]
fn a_consumer_that_keeps_its_backlog_inside_its_channel_gets_everything() {
    for depth in DEPTHS {
        let (mut router, mut a, _b) = pair(depth);
        let sent = 3 * depth + 5;
        let mut got = Vec::new();
        for n in 0..sent {
            router.event("a", Ok(nth(n)));
            // Read one in `depth`: the backlog reaches the depth, never past.
            if n % depth == depth - 1 {
                got.extend(take_all(&mut a));
            }
        }
        got.extend(take_all(&mut a));
        assert_eq!(
            got,
            (0..sent).map(Got::Event).collect::<Vec<_>>(),
            "depth {depth}"
        );
    }
}

/// The boundary, exactly: a backlog of `depth` is kept whole; one more is a
/// gap of one, reported before the next event delivered, in a slot of the
/// channel like any event.
#[test]
fn a_gap_is_exactly_what_overran_the_channel_and_is_reported_first() {
    for depth in DEPTHS {
        let (mut router, mut a, _b) = pair(depth);
        for n in 0..=depth {
            router.event("a", Ok(nth(n)));
        }
        let first: Vec<_> = take_all(&mut a);
        assert_eq!(first, (0..depth).map(Got::Event).collect::<Vec<_>>());
        router.event("a", Ok(nth(depth + 1)));
        if depth == 1 {
            // The report takes the one slot, so the event after it is a new
            // gap of one, owed to the next report.
            assert_eq!(take_all(&mut a), vec![Got::Lagged(1)]);
            assert_eq!(router.lagged.get("a"), Some(&1));
        } else {
            assert_eq!(
                take_all(&mut a),
                vec![Got::Lagged(1), Got::Event(depth + 1)],
                "depth {depth}"
            );
        }
    }
}

/// Every schedule of reads a consumer can make, at small depths, kept to the
/// contract: after each event routed, the consumer reads any number of what
/// is waiting, from none to all of it. Exhaustive, so no interleaving of
/// routing and reading is left to chance.
#[tokio::test]
async fn every_read_schedule_delivers_or_reports_every_event_in_order() {
    const SENT: u32 = 6;
    for depth in 1..=3usize {
        let choices = depth + 2; // reads of 0..=depth, and "all that is there"
        for schedule in 0..choices.pow(SENT) {
            let (mut router, mut a, _b) = pair(depth);
            let mut got = Vec::new();
            let mut s = schedule;
            for n in 0..SENT as usize {
                router.event("a", Ok(nth(n)));
                let reads = s % choices;
                s /= choices;
                for _ in 0..reads {
                    got.extend(take(&mut a));
                }
            }
            got.extend(take_all(&mut a));
            router.finish().await;
            got.extend(take_all(&mut a));
            accounts_for_every_event(&got, SENT as usize);
        }
    }
}

/// Isolation: what `b` receives is the same whether `a`'s consumer reads
/// everything or nothing.
#[test]
fn one_members_consumer_does_not_change_what_another_receives() {
    for depth in DEPTHS {
        let sent = 2 * depth + 3;
        let mut takes = Vec::new();
        for a_reads in [false, true] {
            let (mut router, mut a, mut b) = pair(depth);
            let mut b_got = Vec::new();
            for n in 0..sent {
                router.event("a", Ok(nth(n)));
                router.event("b", Ok(nth(n)));
                if a_reads {
                    take_all(&mut a);
                }
                b_got.extend(take_all(&mut b));
            }
            takes.push(b_got);
        }
        assert_eq!(takes[0], (0..sent).map(Got::Event).collect::<Vec<_>>());
        assert_eq!(takes[0], takes[1], "depth {depth}");
    }
}

/// Saturation: a consumer that never reads holds its channel full, every
/// later event and every report it is owed is counted, never sent, and the
/// fan-out never waits for it before it finishes.
#[tokio::test(start_paused = true)]
async fn a_consumer_that_never_reads_costs_its_channel_and_one_bounded_wait() {
    for depth in DEPTHS {
        let (mut router, mut a, mut b) = pair(depth);
        let sent = 4 * depth;
        for n in 0..sent {
            router.event("a", Ok(nth(n)));
            router.event("b", Ok(nth(n)));
            take_all(&mut b);
        }
        assert_eq!(router.lagged.get("a"), Some(&((sent - depth) as u64)));
        assert_eq!(router.lagged.get("b"), None);
        let started = tokio::time::Instant::now();
        router.finish().await;
        // Paused time advances only when everything waits, so this is the
        // flush bound itself, not a measurement of it.
        assert_eq!(started.elapsed(), LAG_REPORT_FLUSH, "depth {depth}");
        assert_eq!(
            take_all(&mut a),
            (0..depth).map(Got::Event).collect::<Vec<_>>()
        );
    }
}

/// A consumer that falls behind on the last events is told at the end, as
/// soon as it reads, not after the flush bound.
#[tokio::test(start_paused = true)]
async fn a_tail_gap_is_reported_as_soon_as_the_consumer_reads() {
    let (mut router, mut a, _b) = pair(1);
    router.event("a", Ok(nth(0)));
    router.event("a", Ok(nth(1)));
    let started = tokio::time::Instant::now();
    let finish = tokio::spawn(router.finish());
    assert_eq!(take(&mut a), Some(Got::Event(0)));
    finish.await.unwrap();
    assert!(started.elapsed() < Duration::from_millis(1));
    assert_eq!(take_all(&mut a), vec![Got::Lagged(1)]);
}

/// A member's own error reaches that member only, ahead of a gap report it
/// is owed: a stream ends at its first error, and the agent's is the one to
/// keep.
#[test]
fn a_members_error_goes_to_it_alone_and_ahead_of_its_gap() {
    let (mut router, mut a, mut b) = pair(1);
    router.event("a", Ok(nth(0)));
    router.event("a", Ok(nth(1)));
    assert_eq!(take(&mut a), Some(Got::Event(0)));
    router.member_error("a", ClientError::Transport("agent a failed".into()));
    assert_eq!(
        take_all(&mut a),
        vec![Got::Error("transport error: agent a failed".into())]
    );
    assert_eq!(take_all(&mut b), vec![]);
}

/// A stranger's frame and a dropped consumer change nothing for anyone.
#[test]
fn a_stranger_and_a_dropped_consumer_cost_nothing() {
    let (mut router, a, mut b) = pair(1);
    drop(a);
    for n in 0..3 {
        router.event("stranger", Ok(nth(n)));
        router.event("a", Ok(nth(n)));
        router.event("b", Ok(nth(n)));
        assert_eq!(take_all(&mut b), vec![Got::Event(n)]);
    }
    assert!(router.lagged.is_empty(), "{:?}", router.lagged);
}

#[test]
fn a_lag_report_is_the_typed_stream_lagged_signal() {
    let err = lag_report(7);
    assert!(err.is_stream_lagged(), "{err:?}");
    assert_eq!(err.dropped_event_count(), Some(7));
}
