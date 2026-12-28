// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! A2A protocol v1.0 — pure data types with serde support.
//!
//! This crate provides all wire types for the A2A protocol with zero I/O
//! dependencies. Add `a2a-protocol-client` or `a2a-protocol-server` for
//! transport support.
//!
//! # Module overview
//!
//! | Module | Contents |
//! |---|---|
//! | [`error`] | [`error::A2aError`], [`error::ErrorCode`], [`error::ValidationError`], [`error::A2aResult`] |
//! | [`task`] | [`task::Task`], [`task::TaskStatus`], [`task::TaskState`], ID newtypes |
//! | [`message`] | [`message::Message`], [`message::Part`], [`message::PartContent`] |
//! | [`method`] | [`method::Method`] — the eleven service methods, as one list |
//! | [`artifact`] | [`artifact::Artifact`], [`artifact::ArtifactId`] |
//! | [`agent_card`] | [`agent_card::AgentCard`], capabilities, skills |
//! | [`security`] | [`security::SecurityScheme`] variants, OAuth flows |
//! | [`events`] | [`events::StreamResponse`], status/artifact update events |
//! | [`jsonrpc`] | [`jsonrpc::JsonRpcRequest`], [`jsonrpc::JsonRpcResponse`] |
//! | [`params`] | Method parameter structs |
//! | [`push`] | [`push::TaskPushNotificationConfig`] |
//! | [`extensions`] | [`extensions::AgentExtension`], [`extensions::AgentCardSignature`] |
//! | [`responses`] | [`responses::SendMessageResponse`], [`responses::TaskListResponse`] |
//! | [`version`] | [`version::ProtocolVersion`], [`version::ParseProtocolVersionError`] |

#![deny(missing_docs)]
#![forbid(unsafe_code)]
// docs.rs builds with `--cfg docsrs` (each manifest's
// `[package.metadata.docs.rs]`): show which feature each item needs (release
// audit F27). Nightly-only, so stable builds never see it.
#![cfg_attr(docsrs, feature(doc_cfg))]
#![warn(clippy::all, clippy::pedantic)]
#![allow(clippy::module_name_repetitions)]
#![cfg_attr(test, allow(clippy::too_many_lines, clippy::unreachable))]

// The README is this crate's crates.io page. Compiling its examples as
// doctests keeps it true to the API: until 2026-09-23 nothing did, and it
// documented methods that did not exist (audit C5, T8; escape class 1).
#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct ReadmeDoctests;

// ── Protocol constants ────────────────────────────────────────────────────────

/// A2A protocol version string, in the `Major.Minor` wire form.
///
/// Spec §3.6: the protocol version is identified by `Major.Minor` only —
/// "Patch version numbers SHOULD NOT be used in requests, responses and
/// Agent Cards" — so this is `"1.0"`, not `"1.0.0"`.
pub const A2A_VERSION: &str = "1.0";

/// The registered A2A media type (spec §14.1.1).
///
/// Accepted on ingress by the HTTP bindings alongside [`JSON_CONTENT_TYPE`],
/// and the HTTP+JSON binding's response type (§11.1) unless the request's
/// `Accept` prefers `application/json` or asks only for `text/event-stream`.
pub const A2A_CONTENT_TYPE: &str = "application/a2a+json";

/// The A2A Agent Card media type (spec §8.3).
///
/// Returned by Agent Card discovery endpoints when the client's `Accept` header
/// requests or prefers `application/a2a-agent-card+json`, and used as the entry
/// `type` in AI Catalog documents (`/.well-known/ai-catalog.json`).
pub const A2A_AGENT_CARD_CONTENT_TYPE: &str = "application/a2a-agent-card+json";

/// The well-known path for AI Catalog discovery.
pub const AI_CATALOG_PATH: &str = "/.well-known/ai-catalog.json";

/// This project's identifier for its §12 WebSocket binding, as
/// [`AgentInterface::protocol_binding`](crate::agent_card::AgentInterface).
///
/// §5.8 says a custom binding **SHOULD** be identified by a URI, because a
/// bare name like `"WEBSOCKET"` is only unique by convention — two projects
/// can define incompatible bindings under it and a client cannot tell them
/// apart. A URI under a domain the binding's author controls can only mean
/// one thing.
///
/// The trailing `/v1` is load-bearing rather than decorative: §5.8 requires a
/// **new URI** when a breaking change is introduced to a binding, so the
/// version belongs in the identifier and not beside it. Changing this
/// binding's framing or envelope means publishing `/v2`, not editing what
/// `/v1` means.
///
/// This is an identifier, not a fetchable document: nothing is served at that
/// path and nothing needs to be. §5.8 asks for a URI so that the name is
/// globally unambiguous, which a URI under a domain its author controls is
/// whether or not it resolves.
///
/// The URI shape follows the A2A §5.8 custom-binding convention (e.g.
/// `https://a2a-protocol.org/bindings/experimental-slimrpc/v1`).
///
/// Servers advertising this binding should prefer this value. Clients reading
/// a card should accept the legacy `"WEBSOCKET"` spelling as well: it is what
/// this project emitted before 0.11.0 and what other implementations of the
/// same binding may still emit.
#[deprecated(
    since = "0.17.0",
    note = "proprietary WebSocket binding URI; prefer A2A v1.1 SendLiveMessage over standard bindings"
)]
pub const WEBSOCKET_BINDING_URI: &str = "https://a2a-rust.com/bindings/websocket/v1";

/// Content type emitted by the JSON-RPC binding, and by the HTTP+JSON binding
/// to a client whose `Accept` prefers it or asks only for
/// `text/event-stream`.
///
/// §9.1 specifies `application/json` for JSON-RPC. For HTTP+JSON, §11.1 says
/// `application/a2a+json` SHOULD be used; this SDK negotiates it: unless the
/// request's `Accept` prefers `application/json` (or asks only for
/// `text/event-stream`), the response is `application/a2a+json`. Released
/// a2a-go (v2.6.0) sends `Accept: application/json` and reads an error body
/// only under that type, so labelling every response the A2A way would cost a
/// Go client every error's identity (and the book's conformance history).
/// [`A2A_CONTENT_TYPE`] is accepted on ingress by both bindings.
pub const JSON_CONTENT_TYPE: &str = "application/json";

/// HTTP header name for the A2A protocol version.
pub const A2A_VERSION_HEADER: &str = "A2A-Version";

/// HTTP header name for extension activation (spec §14.2.2).
///
/// Carries a comma-separated list of extension URIs the client wants to use
/// for the request. Servers surface the parsed list to interceptors via
/// `CallContext::extensions` (in `a2a-protocol-server`); extension *data*
/// rides in-band in `Message::extensions` / metadata.
pub const A2A_EXTENSIONS_HEADER: &str = "A2A-Extensions";

/// Legacy A2A v0.2/v0.3 HTTP header name for extension activation.
pub const A2A_LEGACY_EXTENSIONS_HEADER: &str = "X-A2A-Extensions";

/// Formats a `serde_json::Value` for [`std::fmt::Debug`] without revealing any
/// keys, strings, or nested values.
pub(crate) struct RedactedJson<'a>(pub(crate) &'a serde_json::Value);

impl std::fmt::Debug for RedactedJson<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.0 {
            serde_json::Value::Null => f.write_str("<redacted, null>"),
            serde_json::Value::Bool(_) => f.write_str("<redacted, bool>"),
            serde_json::Value::Number(_) => f.write_str("<redacted, number>"),
            serde_json::Value::String(s) => write!(f, "<redacted, string({} bytes)>", s.len()),
            serde_json::Value::Array(a) => write!(f, "<redacted, array({} items)>", a.len()),
            serde_json::Value::Object(m) => write!(f, "<redacted, object({} keys)>", m.len()),
        }
    }
}

/// Formats a payload byte length for [`std::fmt::Debug`] without revealing
/// contents.
pub(crate) struct RedactedLen(pub(crate) usize);

impl std::fmt::Debug for RedactedLen {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "<redacted, {} bytes>", self.0)
    }
}

pub mod agent_card;
pub mod ai_catalog;
pub mod artifact;
pub mod auth_rejection;
pub mod cipher;
#[cfg(feature = "compat-v0")]
#[cfg_attr(docsrs, doc(cfg(feature = "compat-v0")))]
pub mod compat;
#[cfg(any(feature = "crypto-aws-lc-rs", feature = "crypto-ring"))]
#[allow(unused_imports)]
mod crypto;
pub mod error;
pub mod events;
pub mod extensions;
pub mod jsonrpc;
pub mod message;
pub mod method;
mod oneof;
pub mod params;
#[cfg(feature = "proto")]
pub mod proto;
pub mod push;
pub mod required;
pub mod responses;
pub mod security;
pub mod serde_helpers;
pub mod signature_policy;
#[cfg(any(feature = "signing", feature = "signing-ring"))]
pub mod signing;
pub mod task;
pub mod trace_context;
pub mod version;
mod wire_builders;
mod wire_builders_requests;
mod wire_builders_security;

#[cfg(kani)]
mod kani_proofs;

// ── Flat re-exports ───────────────────────────────────────────────────────────

pub use agent_card::{AgentCapabilities, AgentCard, AgentInterface, AgentProvider, AgentSkill};
pub use ai_catalog::{AI_CATALOG_SPEC_VERSION, AiCatalog, AiCatalogEntry, AiCatalogHost};
pub use artifact::{Artifact, ArtifactId};
pub use auth_rejection::{AuthRejection, AuthRejectionKind};
pub use bytes::Bytes;
pub use cipher::{AeadCipher, CipherFuture};
pub use error::{A2aError, A2aResult, ErrorCode, ValidationError};
pub use events::{
    StreamError, StreamResponse, TaskArtifactUpdateEvent, TaskMessageUpdateEvent,
    TaskStatusUpdateEvent,
};
pub use extensions::{AgentCardSignature, AgentExtension};
pub use jsonrpc::{
    JsonRpcError, JsonRpcErrorResponse, JsonRpcId, JsonRpcRequest, JsonRpcRequestId,
    JsonRpcResponse, JsonRpcSuccessResponse, JsonRpcVersion,
};
pub use message::{FileContent, Message, MessageId, MessageRole, Part, PartContent};
pub use params::{
    AcceptedFields, CancelTaskParams, DeletePushConfigParams, GetExtendedAgentCardParams,
    GetPushConfigParams, ListPushConfigsParams, ListTasksParams, MessageSendParams,
    SendMessageConfiguration, StreamRequest, StreamRequestPayload, TaskIdParams, TaskQueryParams,
};
pub use push::{AuthenticationInfo, TaskPushNotificationConfig};
pub use responses::{
    AuthenticatedExtendedCardResponse, ListPushConfigsResponse, SendMessageResponse,
    TaskListResponse,
};
pub use security::{
    ApiKeyLocation, ApiKeySecurityScheme, AuthorizationCodeFlow, ClientCredentialsFlow,
    DeviceCodeFlow, HttpAuthSecurityScheme, ImplicitFlow, MutualTlsSecurityScheme,
    NamedSecuritySchemes, OAuth2SecurityScheme, OAuthFlows, OpenIdConnectSecurityScheme,
    PasswordOAuthFlow, SecurityRequirement, SecurityScheme, StringList,
};
pub use serde_helpers::{SerBuffer, deser_from_slice, deser_from_str};
pub use signature_policy::{
    ALG_ML_DSA_44, ALG_ML_DSA_65, ALG_ML_DSA_87, SignaturePolicy, is_cnsa20_alg,
    is_post_quantum_alg,
};
pub use task::{
    ContextId, Task, TaskId, TaskState, TaskStatus, TaskVersion, TaskView, TimelineEntry,
    TimelineEntryContent,
};
pub use version::{ParseProtocolVersionError, ProtocolVersion};

// ── Utilities ─────────────────────────────────────────────────────────────

/// Returns the current UTC time as an ISO 8601 string with millisecond
/// precision (e.g. `"2026-03-15T12:00:00.123Z"`).
///
/// Spec §5.6.1 shows millisecond-precision timestamps; milliseconds also
/// make status-timestamp ordering (§3.1.4) deterministic for tasks updated
/// within the same second.
///
/// Uses [`std::time::SystemTime`] — no external dependency required.
#[must_use]
pub fn utc_now_iso8601() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let dur = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    #[allow(clippy::cast_possible_truncation)]
    unix_millis_to_iso8601(dur.as_millis() as i64)
}

/// Returns a UTC ISO 8601 timestamp guaranteed to be monotonic non-decreasing
/// relative to `previous` (if present and parseable), preserving sub-millisecond
/// precision when clamping against a future or same-millisecond timestamp.
///
/// If the wall clock moved backwards (e.g. NTP step) relative to `previous`,
/// this preserves `previous` (or rounds up by 1 ms if `previous` is not in
/// canonical UTC `'Z'` form and carries sub-millisecond digits) so
/// `Task.updated_at` never decreases across mutations even under nanosecond
/// comparison.
#[must_use]
pub fn monotonic_utc_now_iso8601(previous: Option<&str>) -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let dur = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    #[allow(clippy::cast_possible_truncation)]
    let now_ms = dur.as_millis() as i64;
    if let Some(prev) = previous
        && let Some(prev_ms) = parse_iso8601_to_unix_millis(prev)
    {
        let canonical_utc = prev.as_bytes().get(10) == Some(&b'T') && prev.ends_with('Z');
        let sub_ms = has_nonzero_sub_millis(prev);
        if now_ms < prev_ms || (now_ms == prev_ms && sub_ms) {
            return if canonical_utc {
                prev.to_owned()
            } else if sub_ms {
                unix_millis_to_iso8601(prev_ms.saturating_add(1))
            } else {
                unix_millis_to_iso8601(prev_ms)
            };
        }
    }
    unix_millis_to_iso8601(now_ms)
}

/// Returns `true` when an RFC 3339 timestamp carries non-zero fractional digits
/// finer than milliseconds (4th fractional digit onwards).
fn has_nonzero_sub_millis(s: &str) -> bool {
    let b = s.as_bytes();
    let Some(frac) = b.get(19..).and_then(|r| r.strip_prefix(b".")) else {
        return false;
    };
    frac.iter()
        .take_while(|c| c.is_ascii_digit())
        .skip(3)
        .any(|&d| d != b'0')
}

/// The first instant the canonical form can write, `0000-01-01T00:00:00Z`,
/// in milliseconds since the Unix epoch.
const MIN_MILLIS: i64 = days_from_civil(0, 1, 1) * 86_400_000;

/// The last instant the canonical form can write, the final millisecond of
/// `9999-12-31`, in milliseconds since the Unix epoch.
const MAX_MILLIS: i64 = days_from_civil(10_000, 1, 1) * 86_400_000 - 1;

/// Formats Unix-epoch milliseconds as an ISO 8601 UTC string with
/// millisecond precision (e.g. `"2026-03-15T12:00:00.123Z"`).
///
/// The inverse of [`parse_iso8601_to_unix_millis`]. An instant outside the
/// four-digit years RFC 3339 writes is clamped to `0000-01-01` or the end of
/// `9999-12-31`.
#[must_use]
pub fn unix_millis_to_iso8601(millis: i64) -> String {
    let (y, m, d, hh, mm, ss, ms) = utc_fields(millis.clamp(MIN_MILLIS, MAX_MILLIS));
    format!("{y:04}-{m:02}-{d:02}T{hh:02}:{mm:02}:{ss:02}.{ms:03}Z")
}

/// The UTC year, month, day, hour, minute, second and millisecond of
/// `millis`, which must be at or after [`MIN_MILLIS`].
///
/// [`secs_to_ymd_hms`] counts forward from the epoch, so the instant is
/// moved five 400-year Gregorian cycles forward, which repeat exactly and
/// take [`MIN_MILLIS`] past the epoch, and its year back by the same 2000.
const fn utc_fields(millis: i64) -> (u64, u64, u64, u64, u64, u64, u64) {
    const FIVE_CYCLES: i64 = 5 * 146_097 * 86_400_000;
    let millis = (millis + FIVE_CYCLES).unsigned_abs();
    let (y, m, d, hh, mm, ss) = secs_to_ymd_hms(millis / 1000);
    (y - 2000, m, d, hh, mm, ss, millis % 1000)
}

/// Minimum valid `google.protobuf.Timestamp.seconds`: `0001-01-01T00:00:00Z`.
pub(crate) const MIN_PROTO_TIMESTAMP_SECONDS: i64 = days_from_civil(1, 1, 1) * 86_400;

/// Maximum valid `google.protobuf.Timestamp.seconds`: `9999-12-31T23:59:59Z`.
pub(crate) const MAX_PROTO_TIMESTAMP_SECONDS: i64 = days_from_civil(10_000, 1, 1) * 86_400 - 1;

/// Formats `(seconds, nanos)` as a canonical `ProtoJSON`
/// `google.protobuf.Timestamp` RFC 3339 UTC string using `0`, `3`, `6`, or `9`
/// fractional digits (e.g. `"2026-03-15T12:00:00Z"`,
/// `"2026-03-15T12:00:00.530Z"`, `"2026-03-15T12:00:00.530100Z"`,
/// `"2026-03-15T12:00:00.530100020Z"`).
///
/// `secs` must fall within `0001-01-01T00:00:00Z..=9999-12-31T23:59:59Z` and
/// `nanos` within `0..1_000_000_000`.
#[must_use]
pub(crate) fn format_proto_rfc3339(secs: i64, nanos: u32) -> String {
    use std::fmt::Write as _;
    let clamped_secs = secs.clamp(MIN_PROTO_TIMESTAMP_SECONDS, MAX_PROTO_TIMESTAMP_SECONDS);
    let (y, m, d, hh, mm, ss, _) = utc_fields(clamped_secs * 1000);
    let nanos = nanos.min(999_999_999);
    let mut out = format!("{y:04}-{m:02}-{d:02}T{hh:02}:{mm:02}:{ss:02}");
    if nanos != 0 {
        if nanos.is_multiple_of(1_000_000) {
            let _ = write!(out, ".{:03}", nanos / 1_000_000);
        } else if nanos.is_multiple_of(1_000) {
            let _ = write!(out, ".{:06}", nanos / 1_000);
        } else {
            let _ = write!(out, ".{nanos:09}");
        }
    }
    out.push('Z');
    out
}

/// Canonicalizes an RFC 3339 timestamp string to the `ProtoJSON`
/// `google.protobuf.Timestamp` UTC representation (`Z` suffix with `0`, `3`,
/// `6`, or `9` fractional digits), preserving sub-millisecond precision up to
/// nanoseconds.
///
/// Any string returned by this function is a strict fixed point of protobuf
/// `Timestamp` round-trip conversion, so content signatures (such as artifact
/// provenance) computed over JSON-RPC or REST verify identically after gRPC
/// conversion.
///
/// Returns `None` if `s` is not a valid RFC 3339 timestamp within the
/// `google.protobuf.Timestamp` range (`0001-01-01T00:00:00Z..=9999-12-31T23:59:59.999999999Z`).
#[must_use]
pub fn canonicalize_proto_rfc3339(s: &str) -> Option<String> {
    let (secs, nanos) = parse_iso8601_to_unix_secs_nanos(s)?;
    if !(MIN_PROTO_TIMESTAMP_SECONDS..=MAX_PROTO_TIMESTAMP_SECONDS).contains(&secs) {
        return None;
    }
    Some(format_proto_rfc3339(secs, nanos))
}

/// Parses an RFC 3339 date-time (spec §5.6.1: ISO 8601, which RFC 3339
/// profiles) into milliseconds since the Unix epoch.
///
/// Reads exactly what the gRPC binding's conversion reads (the `time`
/// crate's RFC 3339 parser): `YYYY-MM-DDTHH:MM:SS`, a fraction of one or
/// more digits (truncated to milliseconds), and `Z` or a `±HH:MM` offset,
/// with a real calendar date. `T` and `Z` may be lower case (RFC 3339
/// §5.6). Second 60 is read only as a month's last second in UTC, as the
/// preceding millisecond. Spec §5.6.1 forbids non-`Z` offsets on the wire,
/// but a stored task may carry a timestamp written by other software.
///
/// Returns `None` for anything else, and for an instant outside years
/// 0000–9999 UTC. Rejects unpadded fields, invalid calendar dates (such as
/// `02-30`), and offsets without minutes so JSON and gRPC bindings agree
/// strictly on valid RFC 3339 timestamps.
#[must_use]
pub fn parse_iso8601_to_unix_millis(s: &str) -> Option<i64> {
    let (secs, nanos) = parse_iso8601_to_unix_secs_nanos(s)?;
    Some(secs * 1000 + i64::from(nanos / 1_000_000))
}

/// Parses an RFC 3339 date-time into `(unix_seconds, subsec_nanos)`.
#[allow(clippy::many_single_char_names)] // y/m/d/hh/mm/ss are the clearest names here.
fn parse_iso8601_to_unix_secs_nanos(s: &str) -> Option<(i64, u32)> {
    let b = s.as_bytes();
    let num = |at: usize, len: usize| -> Option<i64> {
        let digits = b.get(at..at + len)?;
        digits.iter().try_fold(0_i64, |n, d| {
            d.is_ascii_digit().then(|| n * 10 + i64::from(d - b'0'))
        })
    };
    let at = |i: usize, c: u8| b.get(i) == Some(&c);
    let (y, m, d) = (num(0, 4)?, num(5, 2)?, num(8, 2)?);
    let (hh, mm, ss) = (num(11, 2)?, num(14, 2)?, num(17, 2)?);
    let separators = at(4, b'-')
        && at(7, b'-')
        && matches!(b.get(10), Some(b'T' | b't'))
        && at(13, b':')
        && at(16, b':');
    if !separators
        || !(1..=12).contains(&m)
        || !(1..=days_in_month(y, m)).contains(&d)
        || hh > 23
        || mm > 59
        || ss > 60
    {
        return None;
    }

    let (nanos, rest) = fraction_nanos(&b[19..])?;
    let offset_minutes = offset_minutes(rest)?;

    // A leap second is read as the millisecond before the next minute.
    let leap = ss == 60;
    let (ss, nanos) = if leap { (59, 999_999_999) } else { (ss, nanos) };
    let local = days_from_civil(y, m, d) * 86_400 + hh * 3600 + mm * 60 + ss;
    let secs = local - offset_minutes * 60;
    let total_millis = secs * 1000 + i64::from(nanos / 1_000_000);
    if !(MIN_MILLIS..=MAX_MILLIS).contains(&total_millis) {
        return None;
    }
    if leap {
        // Valid only where the next millisecond starts a month, in UTC.
        let (_, _, d, hh, mm, ss, ms) = utc_fields(total_millis + 1);
        if (d, hh, mm, ss, ms) != (1, 0, 0, 0, 0) {
            return None;
        }
    }
    Some((secs, nanos))
}

/// `time-secfrac = "." 1*DIGIT`, if `rest` starts with one: its first nine
/// digits as nanoseconds, and what follows it.
fn fraction_nanos(rest: &[u8]) -> Option<(u32, &[u8])> {
    let Some(frac) = rest.strip_prefix(b".") else {
        return Some((0, rest));
    };
    let len = frac.iter().take_while(|c| c.is_ascii_digit()).count();
    if len == 0 {
        return None;
    }
    let scales = [
        100_000_000_u32,
        10_000_000,
        1_000_000,
        100_000,
        10_000,
        1_000,
        100,
        10,
        1,
    ];
    let nanos = frac
        .iter()
        .zip(scales)
        .take(len)
        .map(|(digit, scale)| u32::from(digit - b'0') * scale)
        .sum();
    Some((nanos, &frac[len..]))
}

/// `time-offset = "Z" / ("+" / "-") time-hour ":" time-minute`, the whole of
/// `rest`, in minutes east of UTC.
fn offset_minutes(rest: &[u8]) -> Option<i64> {
    let two = |a: u8, b: u8| {
        (a.is_ascii_digit() && b.is_ascii_digit())
            .then(|| i64::from(a - b'0') * 10 + i64::from(b - b'0'))
    };
    match *rest {
        [b'Z' | b'z'] => Some(0),
        [sign @ (b'+' | b'-'), h1, h2, b':', m1, m2] => {
            let (hours, minutes) = (two(h1, h2)?, two(m1, m2)?);
            if hours > 23 || minutes > 59 {
                return None;
            }
            let offset = hours * 60 + minutes;
            Some(if sign == b'-' { -offset } else { offset })
        }
        _ => None,
    }
}

/// The days in month `m` of year `y`, in the proleptic Gregorian calendar.
const fn days_in_month(y: i64, m: i64) -> i64 {
    match m {
        2 if y % 4 == 0 && (y % 100 != 0 || y % 400 == 0) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// Converts a civil date to days since 1970-01-01 (Howard Hinnant's
/// `days_from_civil`, the inverse of [`secs_to_ymd_hms`]'s date step).
// `doy` / `doe` are the algorithm's own names (day of year, day of era);
// clippy 0.1.88 flags them as similar, later versions do not.
#[allow(clippy::similar_names)]
const fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = if m > 2 { m - 3 } else { m + 9 };
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Converts UNIX epoch seconds to (year, month, day, hour, minute, second).
#[allow(clippy::similar_names)] // `doy` / `doe`, as in `days_from_civil`
const fn secs_to_ymd_hms(epoch: u64) -> (u64, u64, u64, u64, u64, u64) {
    let secs_per_day = 86400_u64;
    let mut days = epoch / secs_per_day;
    let time_of_day = epoch % secs_per_day;
    let hh = time_of_day / 3600;
    let mm = (time_of_day % 3600) / 60;
    let ss = time_of_day % 60;

    // Civil date from day count (days since 1970-01-01).
    // Algorithm from Howard Hinnant.
    days += 719_468;
    let era = days / 146_097;
    let doe = days - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    (y, m, d, hh, mm, ss)
}

#[cfg(test)]
mod tests {
    use super::secs_to_ymd_hms;

    // Verify known epoch → date conversions to kill arithmetic mutants.
    // Each case is chosen to break a specific class of mutations.

    // Unix epoch itself
    #[test]
    fn epoch_zero() {
        assert_eq!(secs_to_ymd_hms(0), (1970, 1, 1, 0, 0, 0));
    }

    // Time-of-day decomposition: exercises % secs_per_day, /3600, %3600, /60, %60
    #[test]
    fn time_of_day_decomposition() {
        // 1970-01-01 01:02:03 = 3723 seconds
        assert_eq!(secs_to_ymd_hms(3723), (1970, 1, 1, 1, 2, 3));
        // 1970-01-01 23:59:59 = 86399 seconds
        assert_eq!(secs_to_ymd_hms(86399), (1970, 1, 1, 23, 59, 59));
    }

    // Day boundary: exercises epoch / secs_per_day
    #[test]
    fn day_boundary() {
        // 1970-01-02 00:00:00 = 86400 seconds
        assert_eq!(secs_to_ymd_hms(86400), (1970, 1, 2, 0, 0, 0));
    }

    // Well-known dates that exercise the civil date algorithm
    #[test]
    fn known_date_2000_01_01() {
        // 2000-01-01 00:00:00 = 946684800
        assert_eq!(secs_to_ymd_hms(946_684_800), (2000, 1, 1, 0, 0, 0));
    }

    #[test]
    fn known_date_leap_day_2000() {
        // 2000-02-29 00:00:00 = 951782400 (century leap year)
        assert_eq!(secs_to_ymd_hms(951_782_400), (2000, 2, 29, 0, 0, 0));
    }

    #[test]
    fn known_date_2024_02_29() {
        // 2024-02-29 00:00:00 = 1709164800 (regular leap year)
        assert_eq!(secs_to_ymd_hms(1_709_164_800), (2024, 2, 29, 0, 0, 0));
    }

    #[test]
    fn known_date_2024_03_01() {
        // 2024-03-01 00:00:00 = 1709251200 (day after leap day)
        assert_eq!(secs_to_ymd_hms(1_709_251_200), (2024, 3, 1, 0, 0, 0));
    }

    // Exercises the m <= 2 branch (January/February → year+1 adjustment)
    #[test]
    fn january_february_year_adjustment() {
        // 2026-01-01 00:00:00 = 1767225600
        assert_eq!(secs_to_ymd_hms(1_767_225_600), (2026, 1, 1, 0, 0, 0));
        // 2026-02-28 00:00:00 = 1772236800
        assert_eq!(secs_to_ymd_hms(1_772_236_800), (2026, 2, 28, 0, 0, 0));
    }

    // Exercises the mp < 10 branch boundary (March is mp=0 → month=3)
    #[test]
    fn march_mp_boundary() {
        // 2026-03-01 00:00:00 = 1772323200
        assert_eq!(secs_to_ymd_hms(1_772_323_200), (2026, 3, 1, 0, 0, 0));
        // 2025-12-31 23:59:59 = 1767225599
        assert_eq!(secs_to_ymd_hms(1_767_225_599), (2025, 12, 31, 23, 59, 59));
    }

    // Era boundary: exercises era/doe calculations
    #[test]
    fn era_boundary_1600() {
        // Test dates across different eras for era * 400 and doe calculations
        // 2001-01-01 00:00:00 = 978307200
        assert_eq!(secs_to_ymd_hms(978_307_200), (2001, 1, 1, 0, 0, 0));
    }

    // Non-leap century year: exercises doe/1460 and doe/36524
    #[test]
    fn non_leap_century() {
        // 1970-03-01 = 5097600 (exercises yoe/4 and yoe/100 paths)
        assert_eq!(secs_to_ymd_hms(5_097_600), (1970, 3, 1, 0, 0, 0));
    }

    // Full timestamp with all non-zero components
    #[test]
    fn full_timestamp_2026_03_15() {
        // 2026-03-15 14:30:45 = 1773585045
        assert_eq!(secs_to_ymd_hms(1_773_585_045), (2026, 3, 15, 14, 30, 45));
    }

    // Edge: end of year
    #[test]
    fn end_of_year() {
        // 2025-12-31 00:00:00 = 1767139200
        assert_eq!(secs_to_ymd_hms(1_767_139_200), (2025, 12, 31, 0, 0, 0));
    }

    // Sanity: mid-year date
    #[test]
    fn mid_year_date() {
        // 2023-06-15 12:00:00 = 1686830400
        assert_eq!(secs_to_ymd_hms(1_686_830_400), (2023, 6, 15, 12, 0, 0));
    }

    // ── utc_now_iso8601 / parse_iso8601_to_unix_millis ────────────────────

    use super::{parse_iso8601_to_unix_millis, utc_now_iso8601};

    #[test]
    fn utc_now_has_millisecond_precision_and_z_suffix() {
        let ts = utc_now_iso8601();
        // Shape: YYYY-MM-DDTHH:MM:SS.mmmZ (24 chars).
        assert_eq!(ts.len(), 24, "unexpected timestamp shape: {ts}");
        assert_eq!(&ts[10..11], "T");
        assert_eq!(&ts[19..20], ".");
        assert!(ts.ends_with('Z'), "timestamp must be UTC 'Z': {ts}");
        assert!(
            ts[20..23].bytes().all(|b| b.is_ascii_digit()),
            "fractional part must be three digits: {ts}"
        );
    }

    #[test]
    fn utc_now_roundtrips_through_parser() {
        let ts = utc_now_iso8601();
        let millis = parse_iso8601_to_unix_millis(&ts).expect("own output must parse");
        #[allow(clippy::cast_possible_truncation)]
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as i64;
        assert!(
            (now - millis).abs() < 10_000,
            "parsed value {millis} too far from now {now}"
        );
    }

    #[test]
    fn parse_epoch_and_known_instants() {
        assert_eq!(
            parse_iso8601_to_unix_millis("1970-01-01T00:00:00Z"),
            Some(0)
        );
        assert_eq!(
            parse_iso8601_to_unix_millis("1970-01-01T00:00:00.001Z"),
            Some(1)
        );
        // 2026-03-15 14:30:45 = 1773585045 (inverse of secs_to_ymd_hms case).
        assert_eq!(
            parse_iso8601_to_unix_millis("2026-03-15T14:30:45Z"),
            Some(1_773_585_045_000)
        );
        assert_eq!(
            parse_iso8601_to_unix_millis("2026-03-15T14:30:45.123Z"),
            Some(1_773_585_045_123)
        );
    }

    #[test]
    fn canonicalize_proto_rfc3339_normalizes_fractions_and_offsets() {
        for (raw, want) in [
            ("2026-03-15T14:30:45Z", "2026-03-15T14:30:45Z"),
            ("2026-03-15T14:30:45.000Z", "2026-03-15T14:30:45Z"),
            ("2026-03-15T14:30:45.000000000Z", "2026-03-15T14:30:45Z"),
            ("2026-03-15T14:30:45.5Z", "2026-03-15T14:30:45.500Z"),
            ("2026-03-15T14:30:45.53Z", "2026-03-15T14:30:45.530Z"),
            ("2026-03-15T14:30:45.530Z", "2026-03-15T14:30:45.530Z"),
            ("2026-03-15T14:30:45.530000Z", "2026-03-15T14:30:45.530Z"),
            ("2026-03-15T14:30:45.5301Z", "2026-03-15T14:30:45.530100Z"),
            ("2026-03-15T14:30:45.530100Z", "2026-03-15T14:30:45.530100Z"),
            (
                "2026-03-15T14:30:45.53010002Z",
                "2026-03-15T14:30:45.530100020Z",
            ),
            (
                "2026-03-15T16:30:45.530100+02:00",
                "2026-03-15T14:30:45.530100Z",
            ),
            ("2026-03-15t14:30:45.500z", "2026-03-15T14:30:45.500Z"),
        ] {
            assert_eq!(
                super::canonicalize_proto_rfc3339(raw).as_deref(),
                Some(want),
                "raw={raw}"
            );
        }
        assert_eq!(super::canonicalize_proto_rfc3339("not-a-timestamp"), None);
    }

    #[test]
    fn canonicalize_proto_rfc3339_enforces_proto_timestamp_year_bounds_and_edges() {
        // Pre-epoch, leap-day, non-UTC minute offsets, and >9 fractional digits.
        for (raw, want) in [
            ("1969-12-31T23:59:59.500Z", "1969-12-31T23:59:59.500Z"),
            ("1969-12-31T23:59:59.000Z", "1969-12-31T23:59:59Z"),
            ("1969-12-31T23:59:59.53Z", "1969-12-31T23:59:59.530Z"),
            ("0001-01-01T00:00:00.000Z", "0001-01-01T00:00:00Z"),
            ("0001-01-01T00:00:00.001Z", "0001-01-01T00:00:00.001Z"),
            (
                "9999-12-31T23:59:59.999999999Z",
                "9999-12-31T23:59:59.999999999Z",
            ),
            ("2000-02-29T12:00:00.5Z", "2000-02-29T12:00:00.500Z"),
            ("2026-03-15T05:30:00.500+05:30", "2026-03-15T00:00:00.500Z"),
            (
                "2026-03-15T12:00:00.1234567899Z",
                "2026-03-15T12:00:00.123456789Z",
            ),
        ] {
            assert_eq!(
                super::canonicalize_proto_rfc3339(raw).as_deref(),
                Some(want),
                "raw={raw}"
            );
        }

        // Year 0000 and offsets shifting outside 0001..=9999 UTC are illegal in
        // google.protobuf.Timestamp and must return None so every Some output is
        // guaranteed to round-trip protobuf Timestamp conversion.
        for rejected in [
            "0000-01-01T00:00:00Z",
            "0000-06-15T12:00:00Z",
            "0000-12-31T23:59:59.999999999Z",
            "0001-01-01T00:00:00+02:00",
            "9999-12-31T23:00:00-02:00",
            "2100-02-29T12:00:00Z",
        ] {
            assert_eq!(
                super::canonicalize_proto_rfc3339(rejected),
                None,
                "must reject out-of-range proto timestamp {rejected}"
            );
        }
    }

    #[test]
    fn parse_fractional_precision_truncated_to_millis() {
        // Microseconds and nanoseconds truncate, short fractions right-pad.
        assert_eq!(
            parse_iso8601_to_unix_millis("1970-01-01T00:00:00.123456Z"),
            Some(123)
        );
        assert_eq!(
            parse_iso8601_to_unix_millis("1970-01-01T00:00:00.5Z"),
            Some(500)
        );
    }

    #[test]
    fn parse_accepts_explicit_offsets() {
        // +02:00 means the instant is two hours EARLIER in UTC.
        assert_eq!(
            parse_iso8601_to_unix_millis("1970-01-01T02:00:00+02:00"),
            Some(0)
        );
        assert_eq!(
            parse_iso8601_to_unix_millis("1969-12-31T22:00:00-02:00"),
            Some(0)
        );
    }

    #[test]
    fn parse_accepts_offsets_with_a_minute_component() {
        // Every offset case above is a whole number of hours, so the offset
        // total `oh * 60 + om` is computed with `om == 0` — and `+ 0` and
        // `- 0` are the same number. A mutation sweep found exactly that: the
        // `+` could become `-` with nothing turning red. India (+05:30) and
        // Nepal (+05:45) are the ordinary cases that distinguish them.
        assert_eq!(
            parse_iso8601_to_unix_millis("2026-03-01T05:30:00+05:30"),
            parse_iso8601_to_unix_millis("2026-03-01T00:00:00Z"),
            "+05:30 must resolve to the same instant as its UTC equivalent"
        );
        assert_eq!(
            parse_iso8601_to_unix_millis("2026-03-01T05:45:00+05:45"),
            parse_iso8601_to_unix_millis("2026-03-01T00:00:00Z")
        );
        // Absolute values too, not just equality between two parses — both
        // sides of the comparisons above route through the same arithmetic.
        assert_eq!(
            parse_iso8601_to_unix_millis("2026-03-01T05:30:00+05:30"),
            Some(1_772_323_200_000)
        );
        // And a negative offset carrying minutes (Newfoundland, -03:30).
        assert_eq!(
            parse_iso8601_to_unix_millis("2026-02-28T08:30:00-03:30"),
            Some(1_772_280_000_000)
        );
    }

    /// Pre-epoch instants are valid ISO 8601 and round-trip. Until
    /// 2026-10-13 they were refused, so `statusTimestampAfter` set to a date
    /// before 1970 was `InvalidParams`.
    #[test]
    fn parse_accepts_pre_epoch_dates_back_to_year_0() {
        use super::unix_millis_to_iso8601;
        for (input, canonical) in [
            ("1969-12-31T23:59:59Z", "1969-12-31T23:59:59.000Z"),
            ("1969-07-20T20:17:00Z", "1969-07-20T20:17:00.000Z"),
            ("0001-01-01T00:00:00Z", "0001-01-01T00:00:00.000Z"),
            ("0000-01-01T00:00:00Z", "0000-01-01T00:00:00.000Z"),
            ("0000-02-29T12:00:00Z", "0000-02-29T12:00:00.000Z"),
            ("1970-01-01T00:00:00+05:30", "1969-12-31T18:30:00.000Z"),
        ] {
            let millis = parse_iso8601_to_unix_millis(input).expect(input);
            assert!(millis < 0, "{input}");
            assert_eq!(unix_millis_to_iso8601(millis), canonical, "{input}");
        }
        assert_eq!(
            parse_iso8601_to_unix_millis("1969-12-31T22:00:00-02:00"),
            Some(0)
        );
        // An offset that moves the instant out of years 0000-9999 is refused:
        // the canonical form could not write it back.
        for outside in ["0000-01-01T00:00:00+00:01", "9999-12-31T23:59:59-00:01"] {
            assert_eq!(parse_iso8601_to_unix_millis(outside), None, "{outside}");
        }
    }

    /// RFC 3339's grammar, as the gRPC conversion reads it: fixed-width
    /// fields, a real date, an offset with minutes, a fraction with digits.
    /// Each of these was accepted until 2026-10-13.
    #[test]
    fn parse_refuses_what_rfc_3339_does_not_allow() {
        for bad in [
            " 2026-01-02T03:04:05Z",     // surrounding whitespace
            "2026-01-02T03:04:05Z ",     //
            "2026-1-2T3:4:5Z",           // unpadded fields
            "+026-01-02T03:04:05Z",      // a signed field
            "2026-02-30T00:00:00Z",      // a date that does not exist
            "2026-02-29T00:00:00Z",      // not a leap year
            "1900-02-29T00:00:00Z",      // a century that is not one
            "2026-04-31T00:00:00Z",      //
            "2026-01-02T03:04:05+02",    // an offset without minutes
            "2026-01-02T03:04:05+0200",  // or its colon
            "2026-01-02T03:04:05.Z",     // a fraction without digits
            "2026-01-02 03:04:05Z",      // a separator other than T
            "2026/01-02T03:04:05Z",      // or than -
            "2026-01/02T03:04:05Z",      //
            "2026-01-02T03-04:05Z",      // or than :
            "2026-01-02T03:04-05Z",      //
            "2026-01-02T03:04:61Z",      // second 61
            "2026-01-02T03:04:05+05:60", // offset minute 60
            "2026-01-02T03:04:05+05:0:", // a non-digit in the offset,
            "2026-01-02T03:04:05+0::30", // which `:` - `0` would read as 10
            "2026-01-02T03:04:05+05:3/", // or below `0`
            "2026-06-15T23:59:60Z",      // a leap second mid-month
            "2026-06-30T12:00:60Z",      // or mid-day
        ] {
            assert_eq!(parse_iso8601_to_unix_millis(bad), None, "{bad:?}");
        }
        // What it does allow beyond the canonical form.
        let at = |s| parse_iso8601_to_unix_millis(s);
        assert_eq!(at("2026-01-02t03:04:05z"), at("2026-01-02T03:04:05Z"));
        // A leap second is the month's last millisecond, in UTC.
        assert_eq!(at("2026-06-30T23:59:60Z"), at("2026-06-30T23:59:59.999Z"));
        assert_eq!(
            at("2026-06-30T19:59:60-04:00"),
            at("2026-06-30T23:59:59.999Z")
        );
        assert!(at("2026-06-30T23:59:59Z").is_some());
    }

    #[test]
    fn parse_rejects_garbage() {
        for bad in [
            "",
            "not a timestamp",
            "2026-03-15",                  // date only
            "2026-03-15T14:30:45",         // missing Z/offset
            "2026-13-15T14:30:45Z",        // month 13
            "2026-03-32T14:30:45Z",        // day 32
            "2026-03-15T24:30:45Z",        // hour 24
            "2026-03-15T14:60:45Z",        // minute 60
            "2026-03-15T14:30:45.abcZ",    // non-digit fraction
            "2026-03-15T14:30:45+25:00",   // offset hour out of range
            "2026-03-15T14:30:45Z extra ", // trailing garbage past suffix
            "10000-01-01T00:00:00Z",       // year > 9999 (RFC 3339 is 4-digit)
            // Negative numeric components must be rejected, not overflow the
            // unchecked arithmetic. `iso8601` fuzz-target regressions:
            "2-4-5t-5115111111111111110:5:0-2", // huge-negative hour
            "2026-03-15T-1:30:45Z",             // negative hour
            "2026-03-15T14:-1:45Z",             // negative minute
        ] {
            assert_eq!(
                parse_iso8601_to_unix_millis(bad),
                None,
                "should reject {bad:?}"
            );
        }
    }

    #[test]
    fn unix_millis_to_iso8601_roundtrips_and_clamps() {
        use super::unix_millis_to_iso8601;
        for millis in [0_i64, 1, 999, 1_000, 1_773_585_045_123, 4_102_444_800_000] {
            let s = unix_millis_to_iso8601(millis);
            assert_eq!(
                parse_iso8601_to_unix_millis(&s),
                Some(millis),
                "round-trip failed for {millis} ({s})"
            );
        }
        assert_eq!(
            unix_millis_to_iso8601(1_773_585_045_123),
            "2026-03-15T14:30:45.123Z"
        );
        // Pre-epoch instants are written as they are; only those outside
        // years 0000-9999 are clamped.
        assert_eq!(unix_millis_to_iso8601(-5), "1969-12-31T23:59:59.995Z");
        assert_eq!(unix_millis_to_iso8601(i64::MIN), "0000-01-01T00:00:00.000Z");
        assert_eq!(unix_millis_to_iso8601(i64::MAX), "9999-12-31T23:59:59.999Z");
    }

    #[test]
    fn parse_leap_day_and_century_rules() {
        // 2024-02-29 is valid (leap year): 1709164800.
        assert_eq!(
            parse_iso8601_to_unix_millis("2024-02-29T00:00:00Z"),
            Some(1_709_164_800_000)
        );
        // 2000-02-29 valid (divisible by 400): 951782400.
        assert_eq!(
            parse_iso8601_to_unix_millis("2000-02-29T00:00:00Z"),
            Some(951_782_400_000)
        );
    }

    /// Kills the two survivors at `days_from_civil`'s `y - 399`: `replace -
    /// with +` and `replace - with /`.
    ///
    /// They survived while that branch was unreachable through the public
    /// parser. `y` only goes negative for year 0 (January and February take
    /// the `m <= 2` adjustment to `y = -1`), and the parser refused every
    /// pre-epoch instant until 2026-10-13; `0000-01-01T00:00:00Z` reaches it
    /// now (`parse_accepts_pre_epoch_dates_back_to_year_0`). Calling the
    /// arithmetic directly keeps the mutants visible either way.
    #[test]
    fn days_from_civil_handles_the_negative_year_branch() {
        use super::days_from_civil;

        // Anchors on the `y >= 0` path, so a break here is unambiguous.
        assert_eq!(days_from_civil(1970, 1, 1), 0, "the epoch is day zero");
        assert_eq!(days_from_civil(2000, 3, 1), 11_017);

        // The only route into `y - 399`.
        assert_eq!(days_from_civil(0, 1, 1), -719_528);

        // Independent of the constant above, and the assertion that actually
        // bites: year 0 is a leap year in the proleptic Gregorian calendar,
        // so 0000-01-01 and 0001-01-01 are 366 days apart. 0001-01-01 takes
        // the `y >= 0` branch and is therefore unmutated, so both mutants
        // shift only the first term — each yields 365 and fails here.
        assert_eq!(
            days_from_civil(1, 1, 1) - days_from_civil(0, 1, 1),
            366,
            "year 0 is a leap year, so the gap to year 1 is 366 days"
        );
    }

    #[test]
    fn monotonic_utc_now_preserves_sub_millisecond_floor_on_clock_step() {
        use super::monotonic_utc_now_iso8601;

        // Canonical UTC timestamp in the far future with microsecond precision:
        // clamping must not truncate `.123999Z` down to `.123Z`.
        let future_canonical = "2099-04-01T10:00:00.123999Z";
        assert_eq!(
            monotonic_utc_now_iso8601(Some(future_canonical)),
            future_canonical
        );

        // Non-canonical offset timestamp in the far future with sub-millisecond
        // digits must round up to at least the next millisecond in UTC.
        let future_offset = "2099-04-01T12:00:00.123999+02:00";
        let clamped = monotonic_utc_now_iso8601(Some(future_offset));
        assert_eq!(clamped, "2099-04-01T10:00:00.124Z");
    }
}
