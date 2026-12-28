// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Thin A2A `v0.2.x` client compatibility shim.
//!
//! A2A `v0.2.6` shares the `v0.3.0` JSON-RPC method names (`message/send`,
//! `message/stream`, `tasks/*`, `tasks/pushNotificationConfig/*`) and `"kind"`
//! discriminators, while serving Agent Cards at `/.well-known/agent.json`,
//! advertising `protocolVersion: "0.2.x"`, and omitting
//! `agent/getAuthenticatedExtendedCard` (added in `v0.3.0`).
//!
//! This shim reuses the `v0.3.0` wire translators while:
//! - refusing `GetExtendedAgentCard` cleanly before sending (unsupported in v0.2),
//! - tagging legacy `AgentCard` JSON without an explicit `protocolVersion` as `0.2`,
//! - tolerating early `v0.2.x` responses that still emit `sessionId` or `Part.type`.

use serde_json::Value;

use crate::ProtocolVersion;
use crate::agent_card::AgentCard;
use crate::compat::v03;
use crate::compat::{CompatError, CompatResult};

const V02: ProtocolVersion = ProtocolVersion::V0_2;

/// Well-known Agent Card path used by A2A `v0.1.0` and `v0.2.x` agents.
pub const LEGACY_AGENT_CARD_PATH: &str = "/.well-known/agent.json";

/// Maps a canonical v1.0 method name to its A2A `v0.2.x` JSON-RPC method name.
///
/// Returns `None` for methods that did not exist in `v0.2.x` (`ListTasks`,
/// `GetExtendedAgentCard`).
#[must_use]
pub fn v1_method_to_v02(method: &str) -> Option<&'static str> {
    match method {
        "GetExtendedAgentCard" | "ListTasks" => None,
        other => v03::v1_method_to_v03(other),
    }
}

/// Parses an A2A `v0.2.x` JSON Agent Card into a canonical v1.0 [`AgentCard`].
///
/// # Errors
///
/// Returns [`CompatError`] if the JSON cannot be normalized into a valid
/// [`AgentCard`].
pub fn agent_card_from_v02_json(value: &Value) -> CompatResult<AgentCard> {
    let mut upgraded = value.clone();
    v03::card::upgrade_v03_card_value(&mut upgraded, V02);
    serde_json::from_value(upgraded).map_err(|e| CompatError::new(V02, "agentCard", e.to_string()))
}

/// Translates an outbound v1.0 JSON-RPC request `(method, params)` into its
/// A2A `v0.2.x` wire `(method, params)`.
///
/// # Errors
///
/// Returns [`CompatError`] if the method is unsupported in `v0.2.x` or `params`
/// cannot be translated.
pub fn encode_jsonrpc_request(
    v1_method: &str,
    v1_params: &Value,
) -> CompatResult<(&'static str, Value)> {
    let method = v1_method_to_v02(v1_method).ok_or_else(|| {
        CompatError::new(
            V02,
            "method",
            format!("method {v1_method:?} is not supported in A2A v0.2 JSON-RPC"),
        )
    })?;
    let (_, params) = v03::encode_jsonrpc_request(v1_method, v1_params)
        .map_err(|e| CompatError::new(V02, e.field, e.reason))?;
    Ok((method, params))
}

/// Translates an inbound A2A `v0.2.x` JSON-RPC `result` payload into canonical
/// v1.0 JSON.
///
/// # Errors
///
/// Returns [`CompatError`] if the payload is malformed.
pub fn decode_jsonrpc_response(v1_method: &str, v02_result: &Value) -> CompatResult<Value> {
    v03::decode_jsonrpc_response(v1_method, v02_result)
        .map_err(|e| CompatError::new(V02, e.field, e.reason))
}

/// Translates an inbound A2A `v0.2.x` SSE event payload into a canonical v1.0
/// [`StreamResponse`](crate::events::StreamResponse) JSON value.
///
/// # Errors
///
/// Returns [`CompatError`] if the event is malformed.
pub fn decode_jsonrpc_stream_event(v02_event: &Value) -> CompatResult<Value> {
    v03::decode_jsonrpc_stream_event(v02_event)
        .map_err(|e| CompatError::new(V02, e.field, e.reason))
}
