// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! In-memory event queue backed by a `tokio::sync::broadcast` channel.
//!
//! The broadcast channel has a fixed capacity and is used for SSE fan-out.
//! When a slow SSE consumer falls behind it receives `Lagged(n)`. If the
//! reader has a catch-up hook, which the handler attaches whenever its task
//! store keeps an event log, the reader reads the events it missed from the
//! log and goes on (spec §3.5.2: each stream MUST receive the same events in
//! the same order). Otherwise, or when the log cannot supply all of them, the
//! stream **ends**: `InMemoryQueueReader::read` turns the lag into
//! `A2aError::stream_lagged`, which `streaming::sse` writes as an
//! `event: error` frame before closing.
//!
//! A lagging consumer never skips missed events silently: it receives a
//! contiguous prefix followed by an explicit `streamLagged` signal so it can
//! recover from the event log without silent gaps.
//!
//! For the background event processor (state persistence, push notifications),
//! a separate `tokio::sync::mpsc` channel can be created via
//! [`super::new_in_memory_queue_with_persistence`]. The mpsc channel is not
//! affected by SSE consumer backpressure, ensuring that every state transition
//! is persisted even when SSE consumers are slow.

mod reader;
mod reader_delivery;
mod writer;
mod writer_ops;

pub use reader::{
    CatchUpFn, CatchUpPage, ClosedEarlyFn, ClosedEarlyFuture, FinalSnapshotFn, FinalSnapshotFuture,
    InMemoryQueueReader, ReattachFn, Reattached, carries_terminal_state,
};
pub use writer::InMemoryQueueWriter;

pub(super) use writer::PersistenceTx;

#[cfg(test)]
use super::{EventQueueReader, EventQueueWriter};
#[cfg(test)]
use writer::CountingWriter;
#[cfg(test)]
use writer_ops::exact_event_json_size;

#[cfg(test)]
mod reader_tests;

#[cfg(test)]
mod writer_tests;
