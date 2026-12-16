// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! SSE client-side streaming support.
//!
//! [`SseParser`] transforms raw bytes into [`SseFrame`]s.
//! [`EventStream`] wraps the parser and deserializes each frame as a
//! [`a2a_protocol_types::StreamResponse`].

pub mod event_stream;
pub mod generation;
pub mod live;
pub mod sse_parser;

pub use event_stream::EventStream;
pub use generation::{GenerationObservation, GenerationTracker};
pub use live::{LiveSession, LiveUplink, LiveUplinkHandle};
pub use sse_parser::{DEFAULT_MAX_EVENT_SIZE, SseFrame, SseParseError, SseParser};
