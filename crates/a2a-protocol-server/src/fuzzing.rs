// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Entry points for the fuzz targets in `fuzz/`, compiled only for them.
//!
//! Three parsers read peer-controlled bytes and are private, so a fuzz
//! target — an external crate — cannot reach them: a bearer token's JWT,
//! the REST binding's `ListTasks` query string, and the `x-forwarded-for`
//! header the rate limiter trusts behind a proxy. This module forwards to
//! each unchanged. It exists under `cfg(fuzzing)`, which `cargo fuzz` sets,
//! and under `cfg(test)`, so the forwarding itself is tested; it is in no
//! build an adopter makes and in no published API. Audit escape class 8.
//! With `encryption`, the readers of what is sealed at rest as well, whose
//! input is whatever the store holds (`fuzzing_sealed.rs`).

use std::collections::HashMap;

// The readers of sealed values at rest; see that module's docs.
#[cfg(feature = "encryption")]
#[path = "fuzzing_sealed.rs"]
mod sealed;
#[cfg(feature = "encryption")]
pub use sealed::*;

/// The HS256 secret [`jwt_validate`] verifies against: 32 bytes, the
/// shortest `JwtValidator` accepts (RFC 7518 §3.2).
#[cfg(feature = "auth-jwt")]
const FUZZ_HS256_SECRET: &[u8; 32] = b"fuzz-hs256-secret-of-thirty-two!";

/// The JWT validator, fixed to accept HS256 under one secret and ES256 under
/// the RFC 7515 Appendix A.3 key, so both signature paths are reachable.
/// Returns whether the token was accepted.
#[cfg(feature = "auth-jwt")]
#[must_use]
pub fn jwt_validate(token: &str) -> bool {
    use crate::auth::jwt::{Jwks, JwtValidator};
    let Ok(jwks) = Jwks::from_json(br#"{"keys":[]}"#).and_then(|j| {
        j.with_ec_p256(
            "a3",
            "f83OJ3D2xF1Bg8vub9tLe1gHMzV76e8Tus9uPHvRVEU",
            "x_FEzRu9m36HLN_tue659LNpXW6pCyStikYjKIWI5a0",
        )
    }) else {
        return false;
    };
    JwtValidator::new()
        .allow_any_issuer()
        .allow_any_audience()
        .with_hs256_secret(FUZZ_HS256_SECRET.to_vec())
        .validate(token, &jwks)
        .is_ok()
}

/// The REST binding's routing of a request line: the tenant prefix split off
/// the path, then the `ListTasks` query parameters, as `dispatch_rest` reads
/// them.
///
/// The parameters are `None` when a value does not parse, which the binding
/// refuses.
#[must_use]
pub fn rest_route(
    path: &str,
    query: &str,
) -> (
    Option<String>,
    String,
    Option<a2a_protocol_types::params::ListTasksParams>,
) {
    let (tenant, rest) = crate::dispatch::rest::query::strip_tenant_prefix(path);
    let params = crate::dispatch::rest::query::parse_list_tasks_query(query, tenant).ok();
    (tenant.map(str::to_owned), rest.to_owned(), params)
}

/// Whether a push-notification webhook URL a client registers passes the
/// SSRF check (`validate_webhook_url`, without DNS).
#[must_use]
pub fn webhook_url_allowed(url: &str) -> bool {
    crate::push::sender::validate_webhook_url(url).is_ok()
}

/// The in-memory store's decoding of a client-supplied `ListTasks` page token.
#[must_use]
pub fn page_token(token: &str) -> Option<(i64, u64)> {
    crate::store::task_store::in_memory::decode_order_key(token)
}

/// The `A2A-Extensions` request header, split into extension URIs.
#[must_use]
pub fn extensions_header(value: &str) -> Vec<String> {
    let headers = HashMap::from([("a2a-extensions".to_owned(), value.to_owned())]);
    crate::handler::helpers::parse_extensions_header(&headers)
}

/// The rate limiter's caller key, from an `x-forwarded-for` value behind
/// `trusted_proxy_hops` proxies.
#[must_use]
pub fn caller_key_from_forwarded_for(xff: &str, trusted_proxy_hops: usize) -> String {
    let headers = HashMap::from([("x-forwarded-for".to_owned(), xff.to_owned())]);
    let ctx = crate::call_context::CallContext::new("fuzz").with_http_headers(headers);
    crate::rate_limit::identity::caller_key(
        &ctx,
        crate::rate_limit::identity::ProxyChain::new(trusted_proxy_hops, &[]),
    )
}

/// The rate limiter's caller key, from an RFC 7239 `forwarded` value behind
/// `trusted_proxy_hops` proxies.
#[must_use]
pub fn caller_key_from_rfc7239_forwarded(forwarded: &str, trusted_proxy_hops: usize) -> String {
    let headers = HashMap::from([("forwarded".to_owned(), forwarded.to_owned())]);
    let ctx = crate::call_context::CallContext::new("fuzz").with_http_headers(headers);
    crate::rate_limit::identity::caller_key(
        &ctx,
        crate::rate_limit::identity::ProxyChain::new(trusted_proxy_hops, &[])
            .with_header(crate::rate_limit::ForwardedHeader::Forwarded),
    )
}

/// Plaintext audit WAL line encode forwarder.
#[cfg(feature = "audit")]
#[must_use]
pub fn wal_encode_plain_line(
    record: &a2a_protocol_extensions::audit::AuditRecord,
    dead_letter: Option<(&str, u32)>,
) -> Option<Vec<u8>> {
    crate::audit::wal::codec::encode_plain_line(record, dead_letter).ok()
}

/// Plaintext audit WAL line decode forwarder.
#[cfg(feature = "audit")]
#[must_use]
pub fn wal_decode_plain_line(
    line: &[u8],
    line_idx: usize,
) -> Option<a2a_protocol_extensions::audit::AuditRecord> {
    crate::audit::wal::codec::decode_plain_line(line, line_idx)
}

/// Plaintext audit WAL dead-letter decode forwarder.
#[cfg(feature = "audit")]
#[must_use]
pub fn wal_decode_plain_dead_letter(line: &[u8]) -> Option<String> {
    crate::audit::wal::codec::decode_plain_dead_letter(line).map(|dl| dl.reason)
}

/// Server WebSocket best-effort JSON-RPC request ID extractor (64 KiB cap).
#[cfg(feature = "websocket")]
#[must_use]
pub fn websocket_best_effort_request_id(text: &str) -> Option<serde_json::Value> {
    crate::dispatch::websocket::best_effort_request_id(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forwards_the_request_line() {
        let (tenant, rest, p) = rest_route(
            "/acme/tasks",
            "contextId=c%201&pageSize=7&includeArtifacts=true",
        );
        assert_eq!(tenant.as_deref(), Some("acme"));
        assert_eq!(rest, "/tasks");
        let p = p.expect("every value parses");
        assert_eq!(p.tenant.as_deref(), Some("acme"));
        assert_eq!(p.context_id.as_deref(), Some("c 1"));
        assert_eq!(p.page_size, Some(7));
        assert_eq!(p.include_artifacts, Some(true));
        assert!(rest_route("/tasks", "pageSize=seven").2.is_none());
    }

    #[test]
    fn forwards_the_webhook_url() {
        assert!(webhook_url_allowed("https://example.com/hook"));
        assert!(!webhook_url_allowed("http://2852039166/"));
    }

    #[test]
    fn forwards_the_page_token() {
        assert_eq!(page_token("12:3"), Some((12, 3)));
        assert_eq!(page_token("12"), None);
    }

    #[test]
    fn forwards_the_extensions_header() {
        assert_eq!(extensions_header("urn:a, urn:b"), ["urn:a", "urn:b"]);
    }

    #[test]
    fn forwards_the_forwarded_for_header() {
        assert_eq!(
            caller_key_from_forwarded_for("198.51.100.1, ::ffff:203.0.113.7", 1),
            "ip:203.0.113.7"
        );
        assert_eq!(caller_key_from_forwarded_for("198.51.100.1", 2), "anon");
    }

    #[test]
    fn forwards_the_rfc7239_forwarded_header() {
        assert_eq!(
            caller_key_from_rfc7239_forwarded(r#"for="[::ffff:203.0.113.7]:80", for=10.0.0.1"#, 2),
            "ip:203.0.113.7"
        );
        assert_eq!(
            caller_key_from_rfc7239_forwarded("for=198.51.100.1", 2),
            "anon"
        );
    }

    #[cfg(feature = "auth-jwt")]
    #[test]
    fn forwards_the_token() {
        // HS256 over a header and claims (expiring in 2100) with the harness's
        // secret, computed with ring below rather than pasted, so it cannot rot.
        use base64::Engine;
        use base64::engine::general_purpose::URL_SAFE_NO_PAD;
        let input = format!(
            "{}.{}",
            URL_SAFE_NO_PAD.encode(br#"{"alg":"HS256"}"#),
            URL_SAFE_NO_PAD.encode(br#"{"sub":"s","exp":4102444800}"#)
        );
        let key = crate::crypto::hmac::Key::new(
            crate::crypto::hmac::HMAC_SHA256,
            super::FUZZ_HS256_SECRET,
        );
        let sig =
            URL_SAFE_NO_PAD.encode(crate::crypto::hmac::sign(&key, input.as_bytes()).as_ref());
        assert!(jwt_validate(&format!("{input}.{sig}")));
        assert!(!jwt_validate(&format!("{input}.{sig}x")));
        assert!(!jwt_validate("a.b"));
    }

    #[cfg(feature = "websocket")]
    #[test]
    fn forwards_websocket_best_effort_request_id() {
        assert_eq!(
            websocket_best_effort_request_id(r#"{"jsonrpc":"2.0","id":"r1"}"#),
            Some(serde_json::Value::String("r1".to_owned()))
        );
        let big = format!(r#"{{"id":"x","pad":"{}"}}"#, "a".repeat(70 * 1024));
        assert_eq!(websocket_best_effort_request_id(&big), None);
    }

    #[cfg(all(feature = "audit", feature = "encryption"))]
    #[test]
    fn forwards_audit_wal_codec() {
        let fx = audit_fixture().expect("fixture");
        let plain = wal_encode_plain_line(&fx.record, None).expect("plain encode");
        assert!(wal_decode_plain_line(plain.trim_ascii(), 0).is_some());
        let plain_dl = wal_encode_plain_line(&fx.record, Some(("err", 2))).expect("dl encode");
        assert_eq!(
            wal_decode_plain_dead_letter(plain_dl.trim_ascii()).as_deref(),
            Some("err")
        );

        let enc = wal_encode_encrypted_line(&fx.record, None).expect("enc encode");
        assert!(wal_decode_encrypted_line(enc.trim_ascii(), 0).is_some());
        let enc_dl =
            wal_encode_encrypted_line(&fx.record, Some(("secret-err", 3))).expect("enc dl");
        assert_eq!(
            wal_decode_encrypted_dead_letter(enc_dl.trim_ascii()).as_deref(),
            Some("secret-err")
        );
    }
}
