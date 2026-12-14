// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! What a typed event costs on its way through
//! `EventStream::from_event_channel` (R-006): heap allocations and bytes
//! allocated per event, counted by this binary's global allocator, and wall
//! time per event. A measurement, not a test of a bound: it is `#[ignore]`d
//! and prints its numbers.
//!
//! ```sh
//! cargo test --release -p a2a-protocol-client --test event_channel_cost -- --ignored --nocapture
//! ```

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unreachable
)]

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use a2a_protocol_client::EventStream;
use a2a_protocol_types::{
    ContextId, StreamResponse, TaskId, TaskState, TaskStatus, TaskStatusUpdateEvent,
};

struct Counting;

static ALLOCS: AtomicU64 = AtomicU64::new(0);
static BYTES: AtomicU64 = AtomicU64::new(0);

// SAFETY: every method forwards to `System` with the caller's arguments
// unchanged, so `System`'s contract is the caller's; the counters are
// atomics and allocate nothing.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOCS.fetch_add(1, Ordering::Relaxed);
        BYTES.fetch_add(layout.size() as u64, Ordering::Relaxed);
        // SAFETY: the caller upholds `GlobalAlloc::alloc`'s contract for `layout`.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: `ptr` was returned by `alloc`/`realloc` above, i.e. by `System`, with `layout`.
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        ALLOCS.fetch_add(1, Ordering::Relaxed);
        BYTES.fetch_add(new_size as u64, Ordering::Relaxed);
        // SAFETY: as for `dealloc`; `new_size` is the caller's, per `GlobalAlloc::realloc`.
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static GLOBAL: Counting = Counting;

const EVENTS: u64 = 20_000;
const RUNS: usize = 7;

fn working() -> StreamResponse {
    StreamResponse::StatusUpdate(TaskStatusUpdateEvent::new(
        TaskId::new("task-1"),
        ContextId::new("ctx-1"),
        TaskStatus::new(TaskState::Working),
    ))
}

/// One run: `EVENTS` events sent and read on a current-thread runtime.
/// Returns (allocations, bytes allocated, nanoseconds), per event.
fn run() -> (f64, f64, f64) {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let event = working();
    rt.block_on(async {
        let (tx, rx) = tokio::sync::mpsc::channel(64);
        let mut stream = EventStream::from_event_channel(rx);
        let producer = tokio::spawn(async move {
            for _ in 0..EVENTS {
                if tx.send(Ok(event.clone())).await.is_err() {
                    break;
                }
            }
        });
        let (a0, b0, t0) = (
            ALLOCS.load(Ordering::Relaxed),
            BYTES.load(Ordering::Relaxed),
            Instant::now(),
        );
        let mut seen = 0u64;
        while seen < EVENTS {
            match stream.next().await {
                Some(Ok(_)) => seen += 1,
                other => panic!("event {seen}: {other:?}"),
            }
        }
        let elapsed = t0.elapsed().as_nanos() as f64;
        let allocs = (ALLOCS.load(Ordering::Relaxed) - a0) as f64;
        let bytes = (BYTES.load(Ordering::Relaxed) - b0) as f64;
        producer.await.unwrap();
        let n = EVENTS as f64;
        (allocs / n, bytes / n, elapsed / n)
    })
}

#[test]
#[ignore = "a measurement; run it with --ignored --nocapture"]
fn typed_event_cost() {
    let mut runs: Vec<_> = (0..RUNS).map(|_| run()).collect();
    runs.sort_by(|a, b| a.2.total_cmp(&b.2));
    let (allocs, bytes, _) = runs[RUNS / 2];
    let ns: Vec<f64> = runs.iter().map(|r| r.2).collect();
    println!(
        "from_event_channel, {EVENTS} events x {RUNS} runs: {allocs:.1} allocations and \
         {bytes:.0} bytes allocated per event (median run); ns/event median {:.0}, \
         min {:.0}, max {:.0} (the producer's clone of each event included)",
        ns[RUNS / 2],
        ns[0],
        ns[RUNS - 1]
    );
}
