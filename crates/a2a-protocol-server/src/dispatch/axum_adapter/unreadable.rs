// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! A request this router could not read, answered after admission, as
//! `RestDispatcher` answers one (`dispatch/rest/params.rs`).
//!
//! Malformed request bodies and unparseable query parameters are admitted
//! through the interceptor chain before returning `400`, so unauthenticated
//! callers receive `401` rather than field-validation errors. The body size
//! cap, read timeout (`TimedBody`), media-type check, and version check
//! (`validate`) still run first because they reject well-formed requests
//! identically.

use std::collections::HashMap;

use super::{A2aState, hyper_to_axum};
use crate::dispatch::rest::Unreadable;

/// The answer to a `method` call whose request could not be read: the
/// interceptor chain's refusal when it does not admit the caller, and the
/// `400` (or the query error's own status) when it does.
pub(super) async fn refuse_unreadable(
    state: &A2aState,
    method: &str,
    hdrs: &HashMap<String, String>,
    unreadable: impl Into<Unreadable>,
) -> axum::response::Response {
    hyper_to_axum(unreadable.into().answer(&state.handler, method, hdrs).await)
}

/// The method a send is: `SendStreamingMessage` or `SendMessage`.
pub(super) const fn send_method(streaming: bool) -> &'static str {
    if streaming {
        "SendStreamingMessage"
    } else {
        "SendMessage"
    }
}
