// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! A blocking send carried over a stream, against a transport that scripts
//! the stream and the stored task.
//!
//! The scripted transport records every call it is handed, so the wire shape
//! is asserted exactly: which methods, in which order, with which `GetTask`
//! parameters. Time is paused, so the pauses between reads of the stored task
//! are asserted to the millisecond.

use super::*;

mod answers;
mod carry;
mod failures;
mod settle;
mod support;
