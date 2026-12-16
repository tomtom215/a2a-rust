// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! What a keyed send asked for, as the [`RequestFingerprint`] its key is
//! bound to (X4-13).
//!
//! # What it covers
//!
//! The message, whole: its role, parts, task and context ids, reference
//! task ids, extensions and metadata; and what the send's configuration asks
//! of the agent and of the server: the accepted output modes and the inline
//! push config. A resend under the same key and message id that changes any
//! of these is a different request, answered `Changed`, not with the first
//! send's task.
//!
//! # What it leaves out, and why
//!
//! * The message metadata's budget ([`BUDGET_METADATA_KEY`]) and lease
//!   ([`LEASE_METADATA_KEY`]). Both are recomputed for every attempt of one
//!   request: a client's resend carries the time that is left, which is less
//!   (`a_continuation_sent_again_gets_no_new_time_or_grant`), and a lease
//!   carries a fresh time to live. A replay executes nothing, so the budget
//!   or lease a retry carries grants nothing either: the task keeps what its
//!   first send gave it.
//! * The key itself ([`IDEMPOTENCY_METADATA_KEY`]): it is the same by
//!   definition.
//! * The configuration's `historyLength` and `returnImmediately`: they shape
//!   this call's response, not what runs. A retry's response is shaped by
//!   the retry's own (`a_streaming_retry_of_a_running_send_trims_its_first_event`),
//!   so a client may resend blocking what it first sent non-blocking.
//! * The request's own metadata (`MessageSendParams::metadata`): it is about
//!   the call, not what the call asks for.
//!
//! # The authorization scope
//!
//! The partition the send is made in (its tenant, and its caller when the
//! handler isolates callers) is part of the fingerprint. A tenant-aware store
//! keeps keys per partition already, so there the same key in another scope
//! is another key; a store with one key space (`SqliteTaskStore`,
//! `PostgresTaskStore`, the in-memory store) would otherwise answer a second
//! caller's send under the first caller's key and message id with the first
//! caller's task. It is answered `Changed` instead.
//!
//! # Canonical form
//!
//! Objects are written with their keys sorted at every depth, so a client
//! that reorders a map's keys on a resend still sends the same request.
//! The digest is SHA-256 over a version tag and that JSON.

use a2a_protocol_extensions::budget::BUDGET_METADATA_KEY;
use a2a_protocol_extensions::idempotency::IDEMPOTENCY_METADATA_KEY;
use a2a_protocol_extensions::lease::LEASE_METADATA_KEY;
use a2a_protocol_types::message::Message;
use a2a_protocol_types::params::SendMessageConfiguration;
use serde_json::{Map, Value};
use sha2::{Digest as _, Sha256};

use crate::store::RequestFingerprint;

/// The metadata keys a retry may change (see the module docs).
const PER_ATTEMPT: [&str; 3] = [
    BUDGET_METADATA_KEY,
    LEASE_METADATA_KEY,
    IDEMPOTENCY_METADATA_KEY,
];

/// The configuration's fields that shape only this call's response, as the
/// configuration serializes them (see the module docs).
const RESPONSE_SHAPE: [&str; 3] = ["historyLength", "returnImmediately", "taskView"];

/// The configuration's accepted output modes, as it serializes them: empty
/// is absent.
const OUTPUT_MODES: &str = "acceptedOutputModes";

/// Separates this digest from any other SHA-256 of the same bytes, and
/// names the form, so a later form cannot be mistaken for this one.
const TAG: &[u8] = b"a2a-rust idempotency request fingerprint v1\0";

/// `value` with every object's keys sorted, at every depth.
///
/// Without `serde_json`'s `preserve_order` feature, which this workspace does
/// not enable, a `Map` is a `BTreeMap` and is sorted already. A downstream
/// build can enable it through feature unification, and then a `Map` keeps
/// the order a client sent; this keeps the digest the same either way.
fn canonical(value: Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut entries: Vec<(String, Value)> = map.into_iter().collect();
            entries.sort_by(|a, b| a.0.cmp(&b.0));
            let mut sorted = Map::new();
            for (key, value) in entries {
                sorted.insert(key, canonical(value));
            }
            Value::Object(sorted)
        }
        Value::Array(items) => Value::Array(items.into_iter().map(canonical).collect()),
        other => other,
    }
}

/// The fingerprint of a send of `message` with `configuration`, made in the
/// authorization scope `scope` (the tenant, and the caller when the handler
/// isolates callers: `TenantContext::partition`).
pub(super) fn of_send(
    scope: &str,
    message: &Message,
    configuration: Option<&SendMessageConfiguration>,
) -> RequestFingerprint {
    // Serializing these types cannot fail: they hold no map with non-string
    // keys and no type whose `Serialize` can refuse. `Null` would still be a
    // fingerprint, of nothing, so a failure could not pass for a retry of
    // something else unnoticed: both sides of such a comparison are equal
    // only if both failed.
    let mut message = serde_json::to_value(message).unwrap_or(Value::Null);
    if let Some(Value::Object(metadata)) = message.get_mut("metadata") {
        for key in PER_ATTEMPT {
            metadata.remove(key);
        }
    }
    // No configuration is one with no fields set, as on the wire (not the
    // builder's `SendMessageConfiguration::new()`, which asks for
    // `text/plain`), and an empty `acceptedOutputModes` is an absent one, as
    // the type's docs say. What is left out is named, so a field added to the
    // configuration later counts until it is decided here: a retry refused as
    // changed is a visible error, a changed request answered as a retry is not.
    let mut configuration = configuration.map_or_else(
        || Value::Object(Map::new()),
        |c| serde_json::to_value(c).unwrap_or(Value::Null),
    );
    if let Value::Object(fields) = &mut configuration {
        for key in RESPONSE_SHAPE {
            fields.remove(key);
        }
        if fields
            .get(OUTPUT_MODES)
            .is_some_and(|m| m.as_array().is_some_and(Vec::is_empty))
        {
            fields.remove(OUTPUT_MODES);
        }
    }
    let mut whole = Map::new();
    whole.insert("configuration".to_owned(), configuration);
    whole.insert("message".to_owned(), message);
    whole.insert("scope".to_owned(), Value::String(scope.to_owned()));
    let bytes = serde_json::to_vec(&canonical(Value::Object(whole))).unwrap_or_default();
    let mut digest = Sha256::new();
    digest.update(TAG);
    digest.update(&bytes);
    RequestFingerprint::from_bytes(digest.finalize().into())
}

#[cfg(test)]
#[path = "fingerprint_tests.rs"]
mod tests;
