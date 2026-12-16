// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! One-shot agent card fetching, well-known URL assembly, body-size bounds,
//! and signature verification.

use std::time::SystemTime;

use a2a_protocol_types::AgentCard;
use http_body_util::{BodyExt, Full, LengthLimitError, Limited};
use hyper::body::Bytes;
use hyper::header;
use tokio::time::Instant;

#[cfg(feature = "compat-v0")]
use super::LEGACY_AGENT_CARD_PATH;
#[cfg(feature = "tracing")]
use super::card_span;
use super::freshness::Freshness;
use super::options::{CardFetchOptions, http_client};
use super::resolver::CachedCard;
#[cfg(doc)]
use super::resolver::CachingCardResolver;
use super::{AGENT_CARD_PATH, MAX_CARD_BODY_SIZE, exceeds_card_body_size, stale};
use crate::error::{ClientError, ClientResult};
use crate::transport::HttpClient;

/// Fetches the [`AgentCard`] from the standard well-known path.
///
/// Appends `/.well-known/agent-card.json` to `base_url` and performs an
/// HTTP GET with no headers and a 30-second budget;
/// [`resolve_agent_card_with_options`] takes both.
///
/// Every call fetches: this and the other free functions here are one-shot
/// and keep nothing between calls, so they have no cache to honour the
/// card's `Cache-Control` with. A caller that fetches the same card again
/// should hold a [`CachingCardResolver`], which reuses the card while the
/// server says it is fresh and revalidates it after (spec §8.6.2).
///
/// # Errors
///
/// - [`ClientError::InvalidEndpoint`] — `base_url` is malformed.
/// - [`ClientError::HttpClient`] — connection error.
/// - [`ClientError::UnexpectedStatus`] — server returned a non-200 status.
/// - [`ClientError::Serialization`] — response body is not a valid
///   [`AgentCard`].
pub async fn resolve_agent_card(base_url: &str) -> ClientResult<AgentCard> {
    resolve_agent_card_with_options(base_url, &CardFetchOptions::default()).await
}

/// [`resolve_agent_card`] with the headers and budget in `options`.
///
/// # Errors
///
/// Same conditions as [`resolve_agent_card`], plus [`ClientError::Transport`]
/// when the budget elapses or a header in `options` is not a valid HTTP
/// header.
pub async fn resolve_agent_card_with_options(
    base_url: &str,
    options: &CardFetchOptions,
) -> ClientResult<AgentCard> {
    // The URL as the fetch's span records it: a card URL behind a gateway may
    // carry a key in its query or a login in its userinfo (audit N-C-1).
    trace_info!(url = %card_span::loggable(base_url), "resolving agent card");
    let url = build_card_url(base_url, AGENT_CARD_PATH)?;
    #[cfg(feature = "compat-v0")]
    {
        let deadline = crate::deadline::tokio_from_now(options.timeout);
        match fetch_card(&url, None, options).await {
            Ok(card) => Ok(card),
            Err(ClientError::UnexpectedStatus { status: 404, .. }) => {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    return Err(ClientError::Transport(stale::FETCH_TIMED_OUT.into()));
                }
                let legacy_url = build_card_url(base_url, LEGACY_AGENT_CARD_PATH)?;
                let attempt_opts = options.clone().with_timeout(remaining);
                fetch_card(&legacy_url, None, &attempt_opts).await
            }
            Err(err) => Err(err),
        }
    }
    #[cfg(not(feature = "compat-v0"))]
    {
        fetch_card(&url, None, options).await
    }
}

/// Fetches the [`AgentCard`] from a custom path.
///
/// Unlike [`resolve_agent_card`], this function appends `path` (not the
/// standard well-known path) to `base_url`.
///
/// # Errors
///
/// Same conditions as [`resolve_agent_card`].
pub async fn resolve_agent_card_with_path(base_url: &str, path: &str) -> ClientResult<AgentCard> {
    let url = build_card_url(base_url, path)?;
    fetch_card(&url, None, &CardFetchOptions::default()).await
}

/// Fetches the [`AgentCard`] from an absolute URL.
///
/// The URL must be a complete `http://` or `https://` URL pointing directly
/// at the agent card JSON resource. No headers, 30-second budget;
/// [`fetch_card_from_url_with_options`] takes both.
///
/// Uncached, like [`resolve_agent_card`]: every call fetches. For repeated
/// use, a [`CachingCardResolver`] caches the card;
/// [`with_path`](CachingCardResolver::with_path) takes a card that is not at
/// the well-known path.
///
/// # Errors
///
/// Same conditions as [`resolve_agent_card`].
pub async fn fetch_card_from_url(url: &str) -> ClientResult<AgentCard> {
    fetch_card_from_url_with_options(url, &CardFetchOptions::default()).await
}

/// [`fetch_card_from_url`] with the headers and budget in `options`.
///
/// # Errors
///
/// Same conditions as [`resolve_agent_card_with_options`].
pub async fn fetch_card_from_url_with_options(
    url: &str,
    options: &CardFetchOptions,
) -> ClientResult<AgentCard> {
    fetch_card(url, None, options).await
}

/// Fetches the first valid [`AgentCard`] from `urls`, reusing a single HTTP
/// client and sharing `options.timeout()` as one overall deadline across all
/// attempts.
///
/// # Errors
///
/// - [`ClientError::InvalidEndpoint`] when `urls` is empty.
/// - [`ClientError::Transport`] when the overall deadline expires before any
///   URL succeeds.
/// - Otherwise, the last URL's error.
pub async fn fetch_first_card_from_urls_with_options(
    urls: &[String],
    options: &CardFetchOptions,
) -> ClientResult<AgentCard> {
    if urls.is_empty() {
        return Err(ClientError::InvalidEndpoint(
            "no candidate agent card URLs provided".into(),
        ));
    }
    let client = http_client(options);
    let deadline = crate::deadline::tokio_from_now(options.timeout);
    let mut last = ClientError::Transport(stale::FETCH_TIMED_OUT.into());
    for url in urls {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(ClientError::Transport(stale::FETCH_TIMED_OUT.into()));
        }
        let attempt_options = options.clone().with_timeout(remaining);
        match fetch_card_with_metadata(&client, url, None, &attempt_options).await {
            Ok((card, ..)) => return Ok(card),
            Err(e) => last = e,
        }
    }
    Err(last)
}

// ── internals ─────────────────────────────────────────────────────────────────

pub(super) fn build_card_url(base_url: &str, path: &str) -> ClientResult<String> {
    if base_url.is_empty() {
        return Err(ClientError::InvalidEndpoint(
            "base URL must not be empty".into(),
        ));
    }
    let valid_scheme = base_url.split_once("://").is_some_and(|(scheme, _)| {
        scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https")
    });
    if !valid_scheme {
        return Err(ClientError::InvalidEndpoint(format!(
            "base URL must start with http:// or https://: {base_url}"
        )));
    }
    let base = base_url.trim_end_matches('/');
    let path = if path.starts_with('/') {
        path.to_owned()
    } else {
        format!("/{path}")
    };
    Ok(format!("{base}{path}"))
}

/// A one-shot fetch: the free functions keep nothing between calls, the
/// client included (ADR 0051).
async fn fetch_card(
    url: &str,
    cached: Option<&CachedCard>,
    options: &CardFetchOptions,
) -> ClientResult<AgentCard> {
    let client = http_client(options);
    let (card, ..) = fetch_card_with_metadata(&client, url, cached, options).await?;
    Ok(card)
}

/// The validators and freshness a fetch returns with the card.
pub(super) type Fetched = (AgentCard, Option<String>, Option<String>, Freshness);

/// [`fetch_inner`] in the HTTP conventions' `CLIENT` span for the `GET`
/// (`card_span.rs`).
pub(super) async fn fetch_card_with_metadata(
    client: &HttpClient,
    url: &str,
    cached: Option<&CachedCard>,
    options: &CardFetchOptions,
) -> ClientResult<Fetched> {
    #[cfg(feature = "tracing")]
    {
        let span = card_span::open(url);
        let result = tracing::Instrument::instrument(
            fetch_inner(client, url, cached, options),
            span.clone(),
        )
        .await;
        card_span::ended(&span, result.as_ref().err());
        result
    }
    #[cfg(not(feature = "tracing"))]
    fetch_inner(client, url, cached, options).await
}

/// Fetches the card, conditionally when `cached` holds validators, and
/// returns it with the validators and freshness of the response (a `304`'s
/// validators fall back to the stored ones).
#[allow(clippy::too_many_lines)]
async fn fetch_inner(
    client: &HttpClient,
    url: &str,
    cached: Option<&CachedCard>,
    options: &CardFetchOptions,
) -> ClientResult<Fetched> {
    crate::plaintext::check_headers_for_endpoint(
        url,
        &options.headers,
        options.allow_plaintext_credentials,
    )?;
    let mut builder = hyper::Request::builder()
        .method(hyper::Method::GET)
        .uri(crate::redact::without_userinfo(url));
    if !options
        .headers
        .keys()
        .any(|k| k.eq_ignore_ascii_case(header::ACCEPT.as_str()))
    {
        builder = builder.header(
            header::ACCEPT,
            format!(
                "{}, {};q=0.9",
                a2a_protocol_types::A2A_AGENT_CARD_CONTENT_TYPE,
                a2a_protocol_types::JSON_CONTENT_TYPE
            ),
        );
    }
    // §3.6.1: "Clients MUST send the `A2A-Version` header with each
    // request", the card's fetch among them; until 2026-10-13 it went
    // without. A caller that sets the header sends its own value instead.
    if !options
        .headers
        .keys()
        .any(|k| k.eq_ignore_ascii_case(a2a_protocol_types::A2A_VERSION_HEADER))
    {
        builder = builder.header(
            a2a_protocol_types::A2A_VERSION_HEADER,
            a2a_protocol_types::A2A_VERSION,
        );
    }

    // The caller's headers — an `Authorization` for a card behind auth. An
    // invalid name or value poisons the builder and surfaces from `body()`.
    for (name, value) in &options.headers {
        builder = builder.header(name.as_str(), value.as_str());
    }

    // Add conditional request headers if we have cached data.
    if let Some(cached) = cached {
        if let Some(ref etag) = cached.etag {
            builder = builder.header("if-none-match", etag.as_str());
        }
        if let Some(ref lm) = cached.last_modified {
            builder = builder.header("if-modified-since", lm.as_str());
        }
    }

    let req = builder
        .body(Full::new(Bytes::new()))
        .map_err(|e| ClientError::Transport(e.to_string()))?;

    // One deadline for the whole fetch. See CARD_FETCH_BUDGET, whose value
    // `options.timeout` is unless the caller chose otherwise.
    let requested = Instant::now();
    let deadline = crate::deadline::tokio_after(requested, options.timeout);

    let resp = tokio::time::timeout_at(deadline, client.request(req))
        .await
        .map_err(|_| ClientError::Transport(stale::FETCH_TIMED_OUT.into()))?
        .map_err(|e| ClientError::HttpClient(crate::error::chain(&e)))?;

    let status = resp.status();
    #[cfg(feature = "tracing")]
    tracing::Span::current().record("http.response.status_code", status.as_u16());
    let retry_after = crate::error::parse_retry_after(resp.headers());

    // Extract caching headers before consuming the response body. A `304`
    // freshens the stored response's fields (RFC 9111 §4.3.4), it does not
    // replace them.
    let freshness =
        match cached {
            Some(cached) if status == hyper::StatusCode::NOT_MODIFIED => cached
                .freshness
                .after_304(resp.headers(), requested, Instant::now(), SystemTime::now()),
            _ => Freshness::of(resp.headers(), requested, Instant::now(), SystemTime::now()),
        };
    let etag = resp
        .headers()
        .get("etag")
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let last_modified = resp
        .headers()
        .get("last-modified")
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);

    // 304 Not Modified: the cached card, its stored validators replaced by
    // those the 304 carries (RFC 9111 §4.3.4). Until 2026-10-13 the stored
    // ones were kept, so the next revalidation sent an ETag or date the
    // server had already replaced. Its freshness is the stored one freshened
    // by the 304's fields (above), and a `no-store` on the 304 counts; see the
    // `freshness` module.
    if status == hyper::StatusCode::NOT_MODIFIED
        && let Some(cached) = cached
    {
        return Ok((
            cached.card.clone(),
            etag.or_else(|| cached.etag.clone()),
            last_modified.or_else(|| cached.last_modified.clone()),
            freshness,
        ));
    }
    // No cached card but got 304 — shouldn't happen, fall through to error.

    // FIX(H8): Check Content-Length before reading the body to prevent OOM
    // from a compromised card endpoint sending an arbitrarily large response.
    // 2 MiB — generous for agent cards
    let max_card_body_size: u64 = MAX_CARD_BODY_SIZE;
    if let Some(cl) = resp.headers().get(header::CONTENT_LENGTH)
        && let Ok(len) = cl.to_str().unwrap_or("0").parse::<u64>()
        && exceeds_card_body_size(len, max_card_body_size)
    {
        return Err(ClientError::Transport(format!(
            "agent card response too large: {len} bytes exceeds {max_card_body_size} byte limit"
        )));
    }

    // Enforce the card size cap *during* streaming, not just after collection.
    // The Content-Length fast-path above only fires for honest responses; a
    // compromised card endpoint that omits Content-Length (chunked or
    // close-delimited) would otherwise stream an unbounded body into memory
    // before any size check. `Limited` aborts the read the moment the cap is
    // exceeded, bounding memory regardless of framing.
    let cap = usize::try_from(max_card_body_size).unwrap_or(usize::MAX);
    // Whatever is left of the same budget — not a second one.
    let body_bytes = match tokio::time::timeout_at(
        deadline,
        Limited::new(resp.into_body(), cap).collect(),
    )
    .await
    {
        Err(_) => {
            return Err(ClientError::Transport(stale::BODY_TIMED_OUT.into()));
        }
        Ok(Ok(collected)) => collected.to_bytes(),
        Ok(Err(err)) => {
            return Err(if err.downcast_ref::<LengthLimitError>().is_some() {
                ClientError::Transport(format!(
                    "agent card response too large: exceeds {max_card_body_size} byte limit"
                ))
            } else {
                ClientError::Transport(format!("agent card body read failed: {err}"))
            });
        }
    };

    if !status.is_success() {
        let body_str = String::from_utf8_lossy(&body_bytes).into_owned();
        return Err(ClientError::UnexpectedStatus {
            status: status.as_u16(),
            body: body_str,
            retry_after,
        });
    }

    #[cfg(feature = "signing")]
    if options.signature_keys.is_some() {
        let received: serde_json::Value =
            serde_json::from_slice(&body_bytes).map_err(ClientError::Serialization)?;
        verify_card_signatures(&received, options)?;
    }
    let mut card: serde_json::Value =
        serde_json::from_slice(&body_bytes).map_err(ClientError::Serialization)?;
    crate::legacy_card::read_as_current(&mut card);
    let card = serde_json::from_value::<AgentCard>(card).map_err(ClientError::Serialization)?;
    crate::received::card(url, &card)?;
    Ok((card, etag, last_modified, freshness))
}

/// Spec §14: verify a card's signatures when the caller supplied keys. One
/// valid signature suffices (JWS allows several signers); none valid, or no
/// matching key, fails the fetch, and so does no signature at all unless the
/// caller turned `require_signature` off.
///
/// Verified as received, before it is read into an [`AgentCard`]: the signer
/// signed every field it serves, and the typed card drops any this SDK does
/// not model. Until 2026-10-14 the typed card was verified, so a correctly
/// signed card from a peer on a later version was refused.
#[cfg(feature = "signing")]
pub(crate) fn verify_card_signatures(
    card: &serde_json::Value,
    options: &CardFetchOptions,
) -> ClientResult<()> {
    let Some(keys) = &options.signature_keys else {
        return Ok(());
    };
    let signed = card
        .get("signatures")
        .and_then(serde_json::Value::as_array)
        .is_some_and(|signatures| !signatures.is_empty());
    if !signed {
        if options.require_signature {
            return Err(ClientError::Protocol(
                a2a_protocol_types::error::A2aError::invalid_params(
                    "agent card is not signed, and signature keys were supplied \
                     (CardFetchOptions::with_require_signature(false) accepts it)",
                ),
            ));
        }
        return Ok(());
    }
    let outcome = a2a_protocol_types::signing::verify_card_json_with_jwks_and_policy(
        card,
        keys,
        options.signature_policy,
    )
    .map_err(|e| {
        ClientError::Protocol(a2a_protocol_types::error::A2aError::invalid_params(
            format!(
                "agent card signature did not verify against the supplied keys: {}",
                e.message
            ),
        ))
    })?;
    if !outcome.is_post_quantum {
        trace_warn!(
            alg = %outcome.alg,
            kid = ?outcome.kid,
            "agent card verified using a classical-only signature algorithm"
        );
    }
    Ok(())
}
