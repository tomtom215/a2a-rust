// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Streaming infrastructure for SSE responses and event queues.

pub mod event_queue;
pub mod sse;
pub(crate) mod subscribers;

pub use event_queue::{
    DEFAULT_MAX_EVENT_SIZE, DEFAULT_QUEUE_CAPACITY, EventQueueManager, EventQueueReader,
    EventQueueWriter, InMemoryQueueReader, InMemoryQueueWriter, StreamEvent,
};
pub(crate) use event_queue::{QueueConsumer, QueueLease};
pub(crate) use event_queue::{ReattachFn, Reattached};
pub use sse::{SseBodyWriter, build_sse_response};
pub use subscribers::Subscriber;
