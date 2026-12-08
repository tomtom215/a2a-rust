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
//! `ErrorInfo` may come from any proxy.
//!
//! Nor is a retry hint (2026-11-28 review). A `429`, a `503` with
//! `Retry-After` and a `RetryInfo` detail each say "try later", not "nothing
//! was done": a gateway answers `503` when its upstream reset after it
//! forwarded the request, and a peer's executor may raise a rate-limit error
//! after the task was stored. What is left are refusals the client made
//! itself before sending, and refusals that say on the wire that they were
//! made before any work: this SDK's mark
//! ([`a2a_protocol_extensions::acceptance`], on its server's overload, rate-limit,
//! throttle and shutdown refusals) and its typed refusals of idempotency
//! keys and of a halted job or tenant.
//!
//! Those wire refusals are a peer's assertion, trusted under the peer
//! contract the maintainer approved on 2026-11-28: a peer of this SDK makes
//! them before any work. The client cannot check that, so an application
//! that must not duplicate work at any peer, or must not refund a budget on
//! another party's word, takes [`RefusalTrust::LocalOnly`]
//! (`ClientBuilder::with_refusal_trust`, R-012): only a refusal this client
//! made before sending is then proof, for the retry layer's resend of a
//! non-idempotent call, a delegation's refund and journal settlement, and a
//! delegation's unkeyed resend after a refusal of its key.

use a2a_protocol_extensions::{acceptance, halt, idempotency};

use super::ClientError;

/// Which refusals prove that a request was not accepted (R-012).
///
/// `#[non_exhaustive]`: a level added later does not break a `match`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum RefusalTrust {
    /// A refusal this client made before sending, and a peer's refusal that
    /// says on the wire it was made before any work (this SDK's mark, its
    /// typed refusals of idempotency keys and of a halted job or tenant).
    /// The default, and the behaviour before this setting existed.
    #[default]
    PeerMarked,
    /// Only a refusal this client made before sending. A peer's marked
    /// refusal is as ambiguous as any other error: a non-idempotent call is
    /// not resent after it, a delegation keeps its reservation, and a
    /// delegation does not resend unkeyed after a refusal of its key.
    LocalOnly,
}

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
    /// refusal that says it was made before any work: one carrying this
    /// SDK's `NOT_ACCEPTED` mark ([`a2a_protocol_extensions::acceptance`]), in an
    /// error's details or in the body of an HTTP status, and this SDK's typed
    /// refusals of idempotency keys and of a halted job or tenant (an
    /// `ErrorInfo` in this SDK's domain, which its server raises before it
    /// stores anything). `false` for everything else, which may have followed
    /// accepted work: every HTTP status without the mark, `429` and a `503`
    /// naming a delay included, every A2A error code, a `RetryInfo` delay
    /// alone, a timeout, a lost connection, and an error after an ambiguous
    /// attempt. Decision D-1 (`docs/decisions.md`) says why. The wire
    /// refusals are trusted as the peer's assertion;
    /// [`proves_not_accepted_under`](Self::proves_not_accepted_under) with
    /// [`RefusalTrust::LocalOnly`] does not trust them.
    #[must_use]
    pub fn proves_not_accepted(&self) -> bool {
        self.refused_locally() || self.refused_by_peer_before_work()
    }

    /// [`proves_not_accepted`](Self::proves_not_accepted), with the peer's
    /// wire refusals counted only when `trust` is
    /// [`RefusalTrust::PeerMarked`].
    #[must_use]
    pub fn proves_not_accepted_under(&self, trust: RefusalTrust) -> bool {
        match trust {
            RefusalTrust::PeerMarked => self.proves_not_accepted(),
            RefusalTrust::LocalOnly => self.refused_locally(),
        }
    }

    /// Refused by this client before anything was sent.
    const fn refused_locally(&self) -> bool {
        matches!(
            self,
            Self::Config(_)
                | Self::InvalidEndpoint(_)
                | Self::CapabilityNotDeclared { .. }
                | Self::InvalidAuthScheme(_)
                | Self::InsecureWebhook(_)
                | Self::InsecureTransport(_)
                | Self::CircuitOpen { .. }
                | Self::TooManyPendingRequests { .. }
        )
    }

    /// A peer's refusal that says on the wire it was made before any work.
    fn refused_by_peer_before_work(&self) -> bool {
        match self {
            Self::UnexpectedStatus { body, .. } => acceptance::body_says_not_accepted(body),
            Self::Protocol(e) => {
                acceptance::is_not_accepted(e) || idempotency::refuses_keys(e) || halt::is_halted(e)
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

    /// A status whose body carries this SDK's mark, as its server's HTTP+JSON
    /// binding sends an overload or a rate limit.
    fn marked_status(status: u16) -> ClientError {
        let body = serde_json::json!({ "error": {
            "code": status,
            "details": [a2a_protocol_extensions::acceptance::not_accepted_detail()],
        } });
        ClientError::UnexpectedStatus {
            status,
            body: body.to_string(),
            retry_after: Some(Duration::from_secs(1)),
        }
    }

    /// A halt refusal as this SDK's server sends it: an `ErrorInfo` in its
    /// domain.
    fn halted() -> ClientError {
        let mut e = A2aError::internal("halted");
        e.data = Some(serde_json::Value::Array(vec![
            a2a_protocol_extensions::halt::halted_detail(),
        ]));
        assert!(a2a_protocol_extensions::halt::is_halted(&e));
        ClientError::Protocol(e)
    }

    /// Each answer, both ways. The ambiguous column is the D-1 revision:
    /// every row in it but the transport failures was a refusal before, and
    /// its first four rows were proof until the 2026-11-28 review.
    #[test]
    fn only_a_refusal_before_sending_or_before_processing_proves_it() {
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
            marked_status(429),
            marked_status(503),
            a2a_protocol_extensions::acceptance::refused_before_work(A2aError::rate_limited(
                "slow",
                Duration::from_secs(1),
            ))
            .into(),
            a2a_protocol_extensions::acceptance::refused_before_work(A2aError::internal("busy"))
                .into(),
            halted(),
            a2a_protocol_extensions::idempotency::keys_unsupported("no keys").into(),
        ];
        for e in &proven {
            assert!(e.proves_not_accepted(), "{e:?}");
        }
    }

    /// R-012: `LocalOnly` keeps the client's own refusals and drops every
    /// peer's; `PeerMarked` is `proves_not_accepted`.
    #[test]
    fn local_only_trusts_only_the_clients_own_refusals() {
        use super::RefusalTrust::{LocalOnly, PeerMarked};
        let local = [
            ClientError::Config("no".into()),
            ClientError::CircuitOpen {
                origin: "http://x".into(),
                retry_after: None,
            },
            ClientError::TooManyPendingRequests { limit: 1 },
        ];
        let peer = [
            marked_status(503),
            a2a_protocol_extensions::acceptance::refused_before_work(A2aError::internal("busy"))
                .into(),
            halted(),
            a2a_protocol_extensions::idempotency::keys_unsupported("no keys").into(),
        ];
        for e in &local {
            assert!(e.proves_not_accepted_under(LocalOnly), "{e:?}");
            assert!(e.proves_not_accepted_under(PeerMarked), "{e:?}");
        }
        for e in &peer {
            assert!(!e.proves_not_accepted_under(LocalOnly), "{e:?}");
            assert!(e.proves_not_accepted_under(PeerMarked), "{e:?}");
        }
        assert_eq!(super::RefusalTrust::default(), PeerMarked);
    }

    /// The other column: what may have followed accepted work.
    #[test]
    fn everything_else_is_ambiguous() {
        let second = Some(Duration::from_secs(1));
        let ambiguous = [
            status(429, None),
            status(429, second),
            status(503, second),
            A2aError::rate_limited("slow", Duration::from_secs(1)).into(),
            ClientError::UnexpectedStatus {
                status: 503,
                body: "{\"error\":{\"details\":[".into(),
                retry_after: second,
            },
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
