// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Protocol version negotiation (spec §3.6): which `A2A-Version` a request
//! asks for, and whether this server serves it. Every built-in binding checks
//! through [`negotiate_version_header`]; a binding outside this crate checks
//! through [`negotiate_version_metadata`] / [`validate_version_metadata`].

use std::collections::HashMap;

use a2a_protocol_types::ProtocolVersion;
use a2a_protocol_types::error::A2aError;

/// The headers-map key under which a dispatcher records the strictly parsed
/// [`ProtocolVersion`] negotiated for a call (`F-019`).
///
/// Uses a leading colon (like `":path"` and `":peer-addr"`), which is illegal
/// in HTTP field names and gRPC metadata keys, so a peer cannot spoof it.
const PROTOCOL_VERSION_KEY: &str = ":protocol-version";

/// Default supported protocol versions: strict A2A v1.0 conformance until
/// upstream tags final A2A `v1.1.0`.
pub const DEFAULT_SUPPORTED_VERSIONS: &[ProtocolVersion] = &[ProtocolVersion::V1_0];

/// The service parameter naming the A2A protocol version, spelled the way a
/// non-HTTP binding carries it.
///
/// A2A §3.6.2 defines the parameter and §10.2 says each binding transmits it in
/// whatever its own metadata mechanism is: an `A2A-Version` HTTP header for
/// JSON-RPC and REST, a gRPC metadata entry, SLIMRPC session metadata. HTTP
/// header names are case-insensitive and gRPC requires lowercase, so this is
/// the lowercase spelling and [`validate_version_metadata`] matches keys
/// without regard to case.
pub const A2A_VERSION_METADATA_KEY: &str = "a2a-version";

/// Validates the A2A version carried in a binding's request metadata.
///
/// The counterpart of this crate's private header validator, for bindings that
/// carry service parameters in a string map rather than in HTTP headers, and
/// the supported way for a binding **outside this crate** to enforce §3.6.2 —
/// which the built-in bindings do through private helpers this makes public.
/// Without it an out-of-tree binding can send a version but cannot check one,
/// and would have to reimplement the comparison and hope it stays in step.
///
/// Key lookup is case-insensitive. Only this server's `Major.Minor`
/// ([`A2A_VERSION`](a2a_protocol_types::A2A_VERSION), `1.0`) is accepted, as
/// §3.6.2 requires; a patch segment is ignored, per §3.6. The map is generic over its hasher so a binding that
/// keeps metadata in something other than the default `RandomState` — most
/// transport crates do — can pass it without rebuilding the map.
///
/// `require` decides what an absent or empty value means, and the two answers
/// are both defensible, which is why it is the caller's to make. §3.6.2 says a
/// missing value MUST be read as protocol 0.3 — a version this server does not
/// implement — so `true` rejects it, matching the reference Python SDK and this
/// crate's own HTTP and gRPC defaults (`GrpcConfig::default()` sets
/// `require_version_header = true`). `false` is opt-in for clients predating
/// the parameter.
///
/// # Errors
///
/// [`A2aError::version_not_supported`] when the version is one this server does
/// not implement, or is absent while `require` is set.
///
/// # Example
///
/// ```rust
/// use a2a_protocol_server::dispatch::validate_version_metadata;
/// use std::collections::HashMap;
///
/// let mut metadata = HashMap::new();
/// metadata.insert("A2A-Version".to_string(), "1.0".to_string());
/// assert!(validate_version_metadata(&metadata, true).is_ok());
///
/// // Absent, and the caller requires it: rejected as 0.3 per §3.6.2.
/// assert!(validate_version_metadata(&HashMap::new(), true).is_err());
/// ```
///
/// [`A2aError::version_not_supported`]: a2a_protocol_types::error::A2aError::version_not_supported
pub fn validate_version_metadata<S: std::hash::BuildHasher>(
    metadata: &HashMap<String, String, S>,
    require: bool,
) -> Result<(), A2aError> {
    let value = metadata
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(A2A_VERSION_METADATA_KEY))
        .map(|(_, v)| v.as_str());
    validate_version_header(value, require)
}

/// Validates an `A2A-Version` header value against the default v1.0 server
/// version (`DEFAULT_SUPPORTED_VERSIONS`) per spec §3.6.2.
///
/// Built-in dispatchers call [`negotiate_version_header`] with their configured
/// `supported_versions` set; this wrapper enforces the strict v1.0 default.
///
/// # Errors
///
/// [`A2aError::version_not_supported`] when the version is malformed,
/// unsupported, or absent/empty while `require` is `true`.
pub fn validate_version_header(value: Option<&str>, require: bool) -> Result<(), A2aError> {
    negotiate_version_header(value, require, DEFAULT_SUPPORTED_VERSIONS).map(|_| ())
}

/// Validates and parses the `A2A-Version` parameter from binding request
/// metadata against `supported`, returning the strictly parsed
/// [`ProtocolVersion`] (`F-019`).
///
/// Key lookup is case-insensitive. An empty `supported` slice defaults to
/// `[ProtocolVersion::V1_0]`. When the version key is absent or empty and
/// `require` is `false`, returns the first version in `supported`.
///
/// # Errors
///
/// [`A2aError::version_not_supported`] when the version is malformed, not in
/// `supported`, or absent while `require` is `true`.
pub fn negotiate_version_metadata<S: std::hash::BuildHasher>(
    metadata: &HashMap<String, String, S>,
    require: bool,
    supported: &[ProtocolVersion],
) -> Result<ProtocolVersion, A2aError> {
    let value = metadata
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(A2A_VERSION_METADATA_KEY))
        .map(|(_, v)| v.as_str());
    negotiate_version_header(value, require, supported)
}

/// The `A2A-Version` a request asks for: its header, or else the
/// `A2A-Version` request parameter.
///
/// Spec §3.6.1: "Clients MAY provide the `A2A-Version` as a request parameter
/// instead of a header", with `GET /tasks/task-123?A2A-Version=1.0` as the
/// example. Until 2026-10-10 only the header was read, so a client doing
/// exactly what the example shows was taken to be speaking 0.3 and refused.
/// A non-empty header wins over the parameter; an empty or absent one falls
/// back to it.
pub fn requested_version(headers: &hyper::HeaderMap, uri: &hyper::Uri) -> Option<String> {
    let header = headers
        .get(a2a_protocol_types::A2A_VERSION_HEADER)
        .and_then(|v| v.to_str().ok())
        .filter(|v| !v.trim().is_empty());
    if let Some(v) = header {
        return Some(v.to_owned());
    }
    uri.query().and_then(|q| {
        super::rest::query::parse_query_param(q, a2a_protocol_types::A2A_VERSION_HEADER)
    })
}

/// Validates and parses an `A2A-Version` header value against `supported` per
/// spec §3.6.2, returning the negotiated [`ProtocolVersion`] (`F-019`).
///
/// `value` is the raw header value (`None` when the header is absent).
/// Absent or empty MUST be interpreted as protocol 0.3; when `require` is
/// set (the strict default) that yields the same `VersionNotSupported`
/// rejection the reference Python SDK produces. An empty `supported` slice
/// defaults to `[ProtocolVersion::V1_0]`.
///
/// # Errors
///
/// [`A2aError::version_not_supported`] when the version is malformed, not in
/// `supported`, or absent/empty while `require` is `true`.
pub fn negotiate_version_header(
    value: Option<&str>,
    require: bool,
    supported: &[ProtocolVersion],
) -> Result<ProtocolVersion, A2aError> {
    let supported = if supported.is_empty() {
        DEFAULT_SUPPORTED_VERSIONS
    } else {
        supported
    };
    let v = value.unwrap_or("").trim();
    if v.is_empty() {
        // Spec §3.6.2: an absent or empty `A2A-Version` MUST be interpreted as
        // protocol version `0.3`. When `compat-v0` is enabled and this server
        // serves `0.3`, honor that directly.
        #[cfg(feature = "compat-v0")]
        if supported.contains(&ProtocolVersion::V0_3) {
            return Ok(ProtocolVersion::V0_3);
        }
        if require {
            if supported == DEFAULT_SUPPORTED_VERSIONS {
                return Err(A2aError::version_not_supported(
                    "A2A version '0.3' is not supported by this server; expected '1.0' (send the A2A-Version header)",
                ));
            }
            let allowed = format_supported_versions(supported);
            return Err(A2aError::version_not_supported(format!(
                "A2A version '0.3' is not supported by this server; expected one of {allowed} (send the A2A-Version header)"
            )));
        }
        return Ok(supported
            .iter()
            .copied()
            .find(|v| is_server_implementable(*v))
            .unwrap_or(ProtocolVersion::V1_0));
    }
    if let Some(parsed) = is_served_version(v, supported) {
        return Ok(parsed);
    }
    let allowed = format_supported_versions(supported);
    Err(A2aError::version_not_supported(format!(
        "unsupported A2A version: {v}; this server supports {allowed}"
    )))
}

/// Formats `supported` as a comma-separated list of wire version strings.
fn format_supported_versions(supported: &[ProtocolVersion]) -> String {
    supported
        .iter()
        .copied()
        .map(ProtocolVersion::as_str)
        .collect::<Vec<_>>()
        .join(", ")
}

/// Returns whether the server implements wire translation for `version` under
/// the active Cargo feature set (`v0.1` and `v0.2` are client-shim-only;
/// `v0.3` requires `compat-v0`).
const fn is_server_implementable(version: ProtocolVersion) -> bool {
    #[cfg(feature = "compat-v0")]
    {
        !matches!(version, ProtocolVersion::V0_1 | ProtocolVersion::V0_2)
    }
    #[cfg(not(feature = "compat-v0"))]
    {
        !version.is_v0()
    }
}

/// Returns the parsed [`ProtocolVersion`] if `version` matches one of the
/// `Major.Minor` versions in `supported` (spec §3.6: optional numeric patch
/// segments are ignored).
fn is_served_version(version: &str, supported: &[ProtocolVersion]) -> Option<ProtocolVersion> {
    let parsed = ProtocolVersion::parse(version)?;
    if !is_server_implementable(parsed) {
        return None;
    }
    supported.contains(&parsed).then_some(parsed)
}

/// Records the dispatcher-negotiated [`ProtocolVersion`] in `headers` under
/// [`PROTOCOL_VERSION_KEY`].
pub fn record_protocol_version(headers: &mut HashMap<String, String>, version: ProtocolVersion) {
    let value = version.as_str().to_owned();
    headers.insert(PROTOCOL_VERSION_KEY.to_owned(), value);
}

/// Updates an existing `A2A-Version` response header to echo the negotiated
/// [`ProtocolVersion`] (`F-019`).
pub fn stamp_response_version(headers: &mut hyper::HeaderMap, version: ProtocolVersion) {
    if headers.contains_key(a2a_protocol_types::A2A_VERSION_HEADER) {
        headers.insert(
            a2a_protocol_types::A2A_VERSION_HEADER,
            hyper::header::HeaderValue::from_static(version.as_str()),
        );
    }
}

/// Resolves the [`ProtocolVersion`] for a call from its headers map.
///
/// Prefers the unspoofable [`PROTOCOL_VERSION_KEY`] stamped by a dispatcher,
/// falling back to `"a2a-version"` for direct handler calls and custom
/// bindings, and defaulting to [`ProtocolVersion::V1_0`].
#[must_use]
pub fn protocol_version_from_headers(headers: Option<&HashMap<String, String>>) -> ProtocolVersion {
    let Some(h) = headers else {
        return ProtocolVersion::V1_0;
    };
    if let Some(v) = h
        .get(PROTOCOL_VERSION_KEY)
        .and_then(|raw| ProtocolVersion::parse(raw))
    {
        return v;
    }
    h.get(A2A_VERSION_METADATA_KEY)
        .or_else(|| {
            h.iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(A2A_VERSION_METADATA_KEY))
                .map(|(_, v)| v)
        })
        .and_then(|raw| ProtocolVersion::parse(raw))
        .unwrap_or(ProtocolVersion::V1_0)
}

/// Deduplicates `versions` while preserving order and filtering out versions
/// this server build does not implement; returns `[V1_0]` if empty.
pub fn normalize_supported_versions(
    versions: impl IntoIterator<Item = ProtocolVersion>,
) -> Vec<ProtocolVersion> {
    let mut out = Vec::new();
    for version in versions {
        if is_server_implementable(version) && !out.contains(&version) {
            out.push(version);
        }
    }
    if out.is_empty() {
        out.push(ProtocolVersion::V1_0);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_metadata_matches_key_case_insensitively() {
        // Bindings spell this differently — HTTP headers arrive in whatever
        // case the peer sent, gRPC lowercases, SLIMRPC passes through what the
        // caller set. All four spellings are the same parameter.
        for key in ["a2a-version", "A2A-Version", "A2A-VERSION", "a2a-Version"] {
            let mut md = std::collections::HashMap::new();
            md.insert(key.to_string(), "1.0".to_string());
            assert!(
                validate_version_metadata(&md, true).is_ok(),
                "key spelling {key} should be recognised"
            );
        }
    }

    #[test]
    fn version_metadata_rejects_unsupported_version() {
        let mut md = std::collections::HashMap::new();
        md.insert("a2a-version".to_string(), "0.3".to_string());
        let err = validate_version_metadata(&md, true).expect_err("0.3 is not supported");
        assert!(
            err.message.contains("0.3"),
            "the error should name the version it rejected, got: {}",
            err.message
        );
    }

    #[test]
    fn version_metadata_accepts_this_major_minor_with_any_patch() {
        for v in ["1.0", "1.0.2", "1.00", " 1.0 "] {
            let mut md = std::collections::HashMap::new();
            md.insert("a2a-version".to_string(), v.to_string());
            assert!(
                validate_version_metadata(&md, true).is_ok(),
                "{v} names 1.0 and should be accepted"
            );
        }
    }

    /// §3.6.2: a request is processed with the semantics of the requested
    /// `Major.Minor`, and this server has only 1.0's, so another minor is
    /// refused with an error naming what it does support. Not-a-version
    /// spellings are refused too.
    #[test]
    fn version_metadata_refuses_another_minor_or_no_minor() {
        for v in [
            "1.1",
            "1.4",
            "1",
            "1.",
            "v1.0",
            "+1.0",
            "1.0-rc",
            "1.+0",
            "0.0",
            "2.0",
            "1.0.",
            "1.0.garbage",
            "1.0.2-rc",
            "1.0.+2",
            "1.0..2",
            "1.0.2.3",
        ] {
            let mut md = std::collections::HashMap::new();
            md.insert("a2a-version".to_string(), v.to_string());
            let err = validate_version_metadata(&md, true)
                .expect_err(&format!("{v:?} is not 1.0 and must be refused"));
            assert_eq!(
                err.code,
                a2a_protocol_types::error::ErrorCode::VersionNotSupported
            );
            assert!(err.message.contains("supports 1.0"), "{}", err.message);
        }
    }

    #[test]
    fn version_metadata_absent_follows_the_require_flag() {
        let empty = std::collections::HashMap::new();
        assert!(
            validate_version_metadata(&empty, false).is_ok(),
            "require=false is opt-in for legacy clients: absent is accepted"
        );
        assert!(
            validate_version_metadata(&empty, true).is_err(),
            "require=true is the strict HTTP/gRPC default: absent means 0.3 per §3.6.2, reject it"
        );
    }

    #[test]
    fn version_metadata_treats_empty_value_as_absent() {
        // A binding that sets the key but leaves it blank has told us nothing,
        // and 3.6.2 reads "no value" as 0.3 regardless of how it got that way.
        let mut md = std::collections::HashMap::new();
        md.insert("a2a-version".to_string(), "   ".to_string());
        assert!(validate_version_metadata(&md, true).is_err());
        assert!(validate_version_metadata(&md, false).is_ok());
    }

    #[test]
    fn version_metadata_ignores_unrelated_keys() {
        let mut md = std::collections::HashMap::new();
        md.insert("authorization".to_string(), "Bearer x".to_string());
        md.insert("x-tenant-id".to_string(), "acme".to_string());
        assert!(
            validate_version_metadata(&md, false).is_ok(),
            "no version key present, and require=false accepts that"
        );
    }

    #[test]
    fn negotiate_supports_dual_version_when_opted_in() {
        let dual = [ProtocolVersion::V1_0, ProtocolVersion::V1_1];
        assert_eq!(
            negotiate_version_header(Some("1.0"), true, &dual).unwrap(),
            ProtocolVersion::V1_0
        );
        assert_eq!(
            negotiate_version_header(Some("1.0.9"), true, &dual).unwrap(),
            ProtocolVersion::V1_0
        );
        assert_eq!(
            negotiate_version_header(Some("1.1"), true, &dual).unwrap(),
            ProtocolVersion::V1_1
        );
        assert_eq!(
            negotiate_version_header(Some("1.1.3"), true, &dual).unwrap(),
            ProtocolVersion::V1_1
        );
        let err = negotiate_version_header(Some("2.0"), true, &dual).unwrap_err();
        assert_eq!(
            err.code,
            a2a_protocol_types::error::ErrorCode::VersionNotSupported
        );
        assert!(err.message.contains("supports 1.0, 1.1"), "{}", err.message);
        let absent = negotiate_version_header(None, true, &dual).unwrap_err();
        assert!(
            absent.message.contains("1.0, 1.1"),
            "missing header error on dual-version server should name supported versions: {}",
            absent.message
        );
    }

    #[test]
    fn protocol_version_from_headers_prefers_recorded_key() {
        let mut headers = HashMap::new();
        headers.insert("A2A-Version".to_owned(), "1.1".to_owned());
        assert_eq!(
            protocol_version_from_headers(Some(&headers)),
            ProtocolVersion::V1_1
        );
        record_protocol_version(&mut headers, ProtocolVersion::V1_0);
        assert_eq!(
            protocol_version_from_headers(Some(&headers)),
            ProtocolVersion::V1_0
        );
        assert_eq!(protocol_version_from_headers(None), ProtocolVersion::V1_0);
    }
}
