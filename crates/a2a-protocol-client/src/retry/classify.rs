// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Error retryability and idempotency classification for [`RetryTransport`](super::RetryTransport).

use a2a_protocol_extensions::idempotency::{IDEMPOTENCY_METADATA_KEY, validate_key};

use crate::error::ClientError;

// ── is_retryable ─────────────────────────────────────────────────────────────

impl ClientError {
    /// Returns `true` if this error is transient and the request should be retried.
    ///
    /// Retryable errors include:
    /// - Connection failures and dropped connections (`Http`, `HttpClient`); not
    ///   `Transport`, which reports a configuration or a permanent transport fault
    /// - Timeouts
    /// - Server errors (HTTP 502, 503, 504, 429)
    /// - The client's own in-flight cap (`TooManyPendingRequests`), which
    ///   clears as responses arrive
    /// - An open circuit (`CircuitOpen`), which closes when its probe succeeds
    /// - A stream that ended before its final event (`IncompleteStream`),
    ///   which a resubscribe resumes
    /// - A protocol error that asks to be retried later: a rate limit refused
    ///   over JSON-RPC or WebSocket carries a `RetryInfo` detail, where HTTP+JSON
    ///   and gRPC answer `429` and `RESOURCE_EXHAUSTED`
    #[must_use]
    pub const fn is_retryable(&self) -> bool {
        match self {
            Self::Http(_)
            | Self::HttpClient(_)
            | Self::Timeout(_)
            | Self::IncompleteStream { .. }
            | Self::TooManyPendingRequests { .. }
            | Self::CircuitOpen { .. } => true,
            Self::UnexpectedStatus { status, .. } => {
                matches!(status, 429 | 502 | 503 | 504)
            }
            Self::Protocol(e) => e.retry_after().is_some(),
            // Non-retryable: serialization, other protocol errors, config,
            // auth, and a call the card does not declare the capability for
            Self::Serialization(_)
            | Self::Transport(_)
            | Self::Config(_)
            | Self::InvalidEndpoint(_)
            | Self::AuthRequired { .. }
            | Self::CapabilityNotDeclared { .. }
            | Self::ProtocolBindingMismatch(_)
            | Self::InvalidAuthScheme(_)
            | Self::InsecureWebhook(_)
            | Self::InsecureTransport(_)
            | Self::ContentNotVerified(_)
            | Self::InvalidAgentResponse(_)
            | Self::UnrecognizedValue(_)
            | Self::AfterAmbiguousAttempt { .. } => false,
        }
    }
}

// ── Idempotency classification ───────────────────────────────────────────────

/// Returns `true` if re-sending `method` after an ambiguous failure is safe —
/// i.e. the method is read-only or naturally idempotent, so a duplicate
/// delivery has no additional side effect.
///
/// Non-idempotent methods (`SendMessage`, `SendStreamingMessage`,
/// `CreateTaskPushNotificationConfig`) create or advance server-side state, and
/// the A2A spec does not mandate server-side deduplication, so a blind re-send
/// can double-execute real work. Any unrecognized method is treated as
/// non-idempotent (fail safe).
///
/// This is a property of the *method* alone. A send can still be idempotent
/// for a reason this cannot see — see [`carries_idempotency_key`], which is
/// what makes a keyed `SendMessage` retryable.
pub(crate) fn is_idempotent_method(method: &str) -> bool {
    matches!(
        method,
        "GetTask"
            | "ListTasks"
            | "CancelTask"
            | "SubscribeToTask"
            | "GetExtendedAgentCard"
            | "GetTaskPushNotificationConfig"
            | "ListTaskPushNotificationConfigs"
            | "DeleteTaskPushNotificationConfig"
    )
}

/// Returns `true` if `params` carries a client-supplied idempotency key **and**
/// this peer is known to honour it, which together make the send safe to
/// re-send.
///
/// The server dedupes on the key: a retry returns the task the first attempt
/// created rather than starting a second, so the ambiguous failure this module
/// otherwise refuses to retry — a connection dropped after the bytes went out
/// — stops being ambiguous.
///
/// # Why the peer has to be known
///
/// This said the property held "even against a server that does not implement
/// the extension, because such a server refuses a keyed send outright". That
/// is true of *this* SDK's server, which refuses a keyed send when its store
/// cannot honour one — and of nothing else. The key travels in
/// `Message.metadata`, which A2A defines as free-form, and the extension is
/// explicitly not part of A2A v1.0. A conformant Python, Java, Go or
/// JavaScript server has never heard of the URI, ignores the metadata, and
/// runs the send. Retrying against one duplicates the task — the exact
/// double-execution [`is_idempotent_method`] refuses to risk, re-introduced by
/// the feature meant to make it safe.
///
/// There is no handshake that would let a client infer this: A2A's
/// `A2A-Extensions` header is the server reporting what it activated, not a
/// demand the server must reject. So the evidence has to come from the agent
/// card, which advertises the extension exactly when the configured store can
/// honour a key — see `ClientBuilder::from_card`, which sets this — or from
/// the caller asserting it with
/// [`ClientBuilder::with_peer_honouring_idempotency`](crate::builder::ClientBuilder::with_peer_honouring_idempotency).
///
/// The key is validated rather than merely found, so this answers "this send
/// will be deduplicated" and not "something is present under that name".
/// Returns `true` when `method` is `SendMessage`/`SendStreamingMessage` and
/// `params` carries a syntactically valid idempotency key.
pub(crate) fn has_valid_idempotency_key(method: &str, params: &serde_json::Value) -> bool {
    if !matches!(method, "SendMessage" | "SendStreamingMessage") {
        return false;
    }
    params
        .get("message")
        .and_then(|message| message.get("metadata"))
        .and_then(|metadata| metadata.get(IDEMPOTENCY_METADATA_KEY))
        .and_then(serde_json::Value::as_str)
        .is_some_and(|key| validate_key(key).is_ok())
}

pub(crate) fn carries_idempotency_key(
    method: &str,
    params: &serde_json::Value,
    peer_honours_idempotency: bool,
) -> bool {
    peer_honours_idempotency && has_valid_idempotency_key(method, params)
}

/// Logs a one-shot warning when a caller attaches an idempotency key to a
/// `SendMessage` / `SendStreamingMessage` call while `peer_honours_idempotency`
/// is `false` (typically because the client was built with `ClientBuilder::new`
/// instead of `ClientBuilder::connect` / `from_card`).
pub(crate) fn warn_if_unhonoured_idempotency_key(
    method: &str,
    params: &serde_json::Value,
    peer_honours_idempotency: bool,
    warned: &std::sync::atomic::AtomicBool,
) {
    if !peer_honours_idempotency
        && has_valid_idempotency_key(method, params)
        && !warned.swap(true, std::sync::atomic::Ordering::Relaxed)
    {
        trace_warn!(
            method,
            "idempotency key is present on send, but peer_honours_idempotency is false so \
             ambiguous retries/hedges are disabled; construct the client via \
             ClientBuilder::connect(url) / from_card(&card) or call \
             with_peer_honouring_idempotency()"
        );
    }
}

pub(crate) fn warn_if_unhonoured_idempotency_key_typed(
    request: &crate::transport::TypedRequest,
    peer_honours_idempotency: bool,
    warned: &std::sync::atomic::AtomicBool,
) {
    if !peer_honours_idempotency
        && request.has_valid_idempotency_key()
        && !warned.swap(true, std::sync::atomic::Ordering::Relaxed)
    {
        let _method = request.method_name();
        trace_warn!(
            method = _method,
            "idempotency key is present on send, but peer_honours_idempotency is false so \
             ambiguous retries/hedges are disabled; construct the client via \
             ClientBuilder::connect(url) / from_card(&card) or call \
             with_peer_honouring_idempotency()"
        );
    }
}

/// Returns `true` if a retryable `error` is safe to retry even for a
/// **non-idempotent** method: the error proves the request was not accepted,
/// so re-sending cannot duplicate work ([`ClientError::proves_not_accepted`],
/// decision D-1). A refusal carrying this SDK's mark of a refusal before any
/// work, an open circuit and a full connection qualify; a retry hint alone
/// (`429`, a `503` with `Retry-After`, a `RetryInfo` delay) says "try later",
/// not "nothing was done", and is ambiguous (2026-11-28 review), as are a
/// bare 503 (2026-11-26), `Timeout`, connection errors, and `502`/`504` (a
/// gateway may already have forwarded the request to a backend that
/// processed it). A halt is never retried at all ([`ClientError::is_halted`]).
///
/// Under [`RefusalTrust::LocalOnly`](crate::RefusalTrust::LocalOnly) a
/// peer's marked refusal does not qualify (R-012).
pub(super) fn safe_to_retry_non_idempotent(
    error: &ClientError,
    trust: crate::RefusalTrust,
) -> bool {
    error.proves_not_accepted_under(trust)
}
