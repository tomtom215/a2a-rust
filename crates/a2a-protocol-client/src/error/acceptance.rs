// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Whether an error proves that the request was not accepted (decision D-1,
//! revised 2026-11-28).
//!
//! Four questions about a failed call are kept apart, because each has its
//! own evidence:
//!
//! * **May it be sent again?** [`ClientError::is_retryable`] says whether the
//!   failure is transient; the retry layer resends a non-idempotent call only
//!   after an attempt [`proves_not_accepted`](ClientError::proves_not_accepted).
//! * **Would a second send be deduplicated?** Only when the call carries an
//!   idempotency key the peer is known to honour (`retry::carries_idempotency_key`).
//! * **Was the work accepted?** Unknown, unless this module's answer is yes.
//! * **May a budget reservation be returned?** Only when the work was
//!   provably not accepted by any attempt: a delegation returns its grant on
//!   such an error alone, and an [`AfterAmbiguousAttempt`](ClientError::AfterAmbiguousAttempt)
//!   never proves it.
//!
//! No A2A error code is such proof. A peer may answer with any code after it
//! has stored the task or started its executor: this crate's server returns
//! `InvalidParams`, `UnsupportedOperation`, `TaskNotFound` and
//! `InternalError` from points after the task row is saved (the blocking
//! collector, an inline push config the store refuses), and the Python
//! `a2a-sdk` (1.3.1, `server/routes/jsonrpc_dispatcher.py`) maps whatever
//! `A2AError` its executor raises, after the task was saved, to that error's
//! code. Nor is a bare HTTP status: a `400` or `403` may come from a gateway
//! that forwarded the request first, and over gRPC a status without the A2A
//! `ErrorInfo` may come from any proxy. What is left are refusals the client
//! made itself before sending, and refusals that by their protocol meaning
//! are made before the request is processed, which the retry layer already
//! relies on to resend a call that is not idempotent.

use a2a_protocol_types::{halt, idempotency};

use super::ClientError;

impl ClientError {
    /// Whether this error shows that the request was not accepted, so that
    /// nothing it asked for was done by any peer it reached.
    ///
    /// `true` for a call this client refused before sending it
    /// ([`Config`](Self::Config), [`InvalidEndpoint`](Self::InvalidEndpoint),
    /// [`CapabilityNotDeclared`](Self::CapabilityNotDeclared),
    /// [`InvalidAuthScheme`](Self::InvalidAuthScheme),
    /// [`InsecureWebhook`](Self::InsecureWebhook),
    /// [`InsecureTransport`](Self::InsecureTransport),
    /// [`CircuitOpen`](Self::CircuitOpen),
    /// [`TooManyPendingRequests`](Self::TooManyPendingRequests)), and for a
    /// refusal made before processing: `429`, a `503` naming a delay
    /// (`Retry-After`), an error carrying a `RetryInfo` delay, and this SDK's
    /// typed refusals of idempotency keys and of a halted job or tenant (an
    /// `ErrorInfo` in this SDK's domain, which its server raises before it
    /// stores anything). `false` for everything else, which
    /// may have followed accepted work: every other HTTP status, every other
    /// A2A error code, a timeout, a lost connection, and an error after an
    /// ambiguous attempt. See the [module documentation](self) for why.
    #[must_use]
    pub fn proves_not_accepted(&self) -> bool {
        match self {
            Self::Config(_)
            | Self::InvalidEndpoint(_)
            | Self::CapabilityNotDeclared { .. }
            | Self::InvalidAuthScheme(_)
            | Self::InsecureWebhook(_)
            | Self::InsecureTransport(_)
            | Self::CircuitOpen { .. }
            | Self::TooManyPendingRequests { .. }
            | Self::UnexpectedStatus { status: 429, .. }
            | Self::UnexpectedStatus {
                status: 503,
                retry_after: Some(_),
                ..
            } => true,
            Self::Protocol(e) => {
                e.retry_after().is_some() || idempotency::refuses_keys(e) || halt::is_halted(e)
            }
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use a2a_protocol_types::A2aError;

    use super::ClientError;

    fn status(status: u16, retry_after: Option<Duration>) -> ClientError {
        ClientError::UnexpectedStatus {
            status,
            body: String::new(),
            retry_after,
        }
    }

    /// A halt refusal as this SDK's server sends it: an `ErrorInfo` in its
    /// domain.
    fn halted() -> ClientError {
        let mut e = A2aError::internal("halted");
        e.data = Some(serde_json::Value::Array(vec![
            a2a_protocol_types::halt::halted_detail(),
        ]));
        assert!(a2a_protocol_types::halt::is_halted(&e));
        ClientError::Protocol(e)
    }

    /// Each answer, both ways. The ambiguous column is the D-1 revision:
    /// every row in it but the transport failures was a refusal before.
    #[test]
    fn only_a_refusal_before_sending_or_before_processing_proves_it() {
        let second = Some(Duration::from_secs(1));
        let proven = [
            ClientError::Config("no".into()),
            ClientError::InvalidEndpoint("no".into()),
            ClientError::CapabilityNotDeclared {
                method: "SendStreamingMessage".into(),
                capability: "streaming",
            },
            ClientError::InvalidAuthScheme("no".into()),
            ClientError::InsecureWebhook("http://x".into()),
            ClientError::InsecureTransport("http://x".into()),
            ClientError::CircuitOpen {
                origin: "http://x".into(),
                retry_after: None,
            },
            ClientError::TooManyPendingRequests { limit: 1 },
            status(429, None),
            status(503, second),
            A2aError::rate_limited("slow", Duration::from_secs(1)).into(),
            halted(),
            a2a_protocol_types::idempotency::keys_unsupported("no keys").into(),
        ];
        for e in &proven {
            assert!(e.proves_not_accepted(), "{e:?}");
        }
        let ambiguous = [
            status(400, None),
            status(401, None),
            status(403, None),
            status(404, None),
            status(409, None),
            status(503, None),
            status(500, second),
            status(502, None),
            A2aError::invalid_params("x").into(),
            A2aError::unsupported_operation("x").into(),
            A2aError::task_not_found("t").into(),
            A2aError::internal("x").into(),
            ClientError::Timeout("x".into()),
            ClientError::Transport("x".into()),
            ClientError::HttpClient("x".into()),
            ClientError::InvalidAgentResponse("x".into()),
            ClientError::ContentNotVerified("x".into()),
            ClientError::ProtocolBindingMismatch("x".into()),
            ClientError::AfterAmbiguousAttempt {
                error: Box::new(status(429, None)),
                earlier: Box::new(ClientError::Timeout("x".into())),
            },
        ];
        for e in &ambiguous {
            assert!(!e.proves_not_accepted(), "{e:?}");
        }
    }
}
