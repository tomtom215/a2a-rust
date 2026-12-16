// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! RFC 9111 caching agent card resolver with single-flight coalescing,
//! RFC 5861 `stale-if-error` fallback, and refresh jitter.

use std::sync::Arc;
use std::time::Duration;

use a2a_protocol_types::AgentCard;
use tokio::sync::RwLock;
use tokio::time::Instant;

#[cfg(doc)]
use super::CardCache;
#[cfg(feature = "compat-v0")]
use super::LEGACY_AGENT_CARD_PATH;
#[cfg(feature = "tracing")]
use super::card_span;
use super::fetch::{build_card_url, fetch_card_with_metadata};
use super::freshness::{self, Freshness};
use super::options::{CardFetchOptions, http_client};
use super::{AGENT_CARD_PATH, stale};
use crate::error::{ClientError, ClientResult};
use crate::single_flight::SingleFlight;
use crate::transport::HttpClient;

// ── Cached Discovery ─────────────────────────────────────────────────────────

/// Cached entry for an agent card: the card, its validators, and how long
/// it stays fresh.
#[derive(Debug, Clone)]
pub(super) struct CachedCard {
    pub(super) card: AgentCard,
    pub(super) etag: Option<String>,
    pub(super) last_modified: Option<String>,
    pub(super) freshness: Freshness,
    /// The share of its lifetime this card's freshness is shortened by,
    /// drawn when it was stored; see
    /// [`with_refresh_jitter`](CachingCardResolver::with_refresh_jitter).
    pub(super) jitter: f64,
}

/// A caching agent card resolver: a private HTTP cache (RFC 9111) of one
/// agent card (spec §8.6.2: clients SHOULD honor RFC 9111 when fetching
/// Agent Cards).
///
/// [`resolve`](Self::resolve) returns the stored card without a request
/// while it is fresh: for its `Cache-Control: max-age`, or else its
/// `Expires`, less the age it arrived with (`Age`, `Date`). A stale card is
/// revalidated with `If-None-Match` / `If-Modified-Since`, and a card marked
/// `no-cache` or `Vary: *` is revalidated on every resolve. A `no-store`
/// card is not stored. Directives for shared caches (`s-maxage`,
/// `proxy-revalidate`) do not apply to it.
///
/// A card with no `max-age` and no `Expires` is revalidated on every
/// resolve unless [`with_default_freshness`](Self::with_default_freshness)
/// gives it a lifetime (with no `ETag` or `Last-Modified` either, that is a
/// full fetch each time, and the card is kept only to be served stale, below),
/// and
/// [`with_always_revalidate`](Self::with_always_revalidate) revalidates
/// even a fresh card, so a card the agent changes is seen at once.
///
/// # At fleet scale (ADR 0051)
///
/// - A resolver builds its HTTP client once, so a revalidation reuses the
///   connection of the fetch before it; [`with_pool`](Self::with_pool) uses
///   an [`HttpPool`](crate::HttpPool)'s connections instead.
/// - While a fetch is running, other `resolve` calls on the resolver and its
///   clones wait for it and share its outcome: N callers holding a stale
///   card make one request.
/// - A revalidation that fails because the agent cannot be reached, timed
///   out, or answered `500`/`502`/`503`/`504` returns the stored card if it
///   went stale no longer ago than the stale-if-error window (RFC 5861):
///   the larger of [`with_stale_if_error`](Self::with_stale_if_error) and
///   the card's own `Cache-Control: stale-if-error`. A card marked
///   `must-revalidate` or `no-cache` is never returned stale. A card with
///   no lifetime is stale from the moment it arrives, so the window counts
///   from then, and it is kept (when it has no validator either) only if a
///   window can apply to it.
/// - [`with_refresh_jitter`](Self::with_refresh_jitter) spreads the
///   revalidations of processes that fetched together.
///
/// A [`CardCache`] holds one resolver per URL for many peers.
///
/// Clones share one cache. A resolver fetches the public card only, with
/// the same request headers every time; [`with_options`](Self::with_options)
/// starts a new cache, so a card stored under one credential is never
/// returned for another.
#[derive(Debug, Clone)]
pub struct CachingCardResolver {
    pub(super) url: String,
    /// Legacy `/.well-known/agent.json` fallback URL (set only when constructed
    /// with the standard `/.well-known/agent-card.json` path under `compat-v0`).
    #[cfg(feature = "compat-v0")]
    legacy_fallback_url: Option<String>,
    /// What each fetch sends and checks; see [`with_options`](Self::with_options).
    pub(super) options: CardFetchOptions,
    /// The client every fetch of this resolver and its clones uses.
    client: HttpClient,
    /// Whether [`with_pool`](Self::with_pool) supplied `client`.
    #[cfg(feature = "tls-rustls")]
    pooled: bool,
    /// See [`with_always_revalidate`](Self::with_always_revalidate).
    pub(super) always_revalidate: bool,
    /// See [`with_default_freshness`](Self::with_default_freshness).
    pub(super) default_freshness: Option<Duration>,
    /// See [`with_stale_if_error`](Self::with_stale_if_error).
    pub(super) stale_if_error: Option<Duration>,
    /// See [`with_refresh_jitter`](Self::with_refresh_jitter).
    pub(super) jitter: f64,
    /// A uniform 64-bit draw for the jitter; a parameter so a test can fix it.
    draw: fn() -> u64,
    pub(super) cache: Arc<RwLock<Option<CachedCard>>>,
    /// The fetch in flight, shared by the clones.
    pub(super) flight: Arc<SingleFlight<AgentCard>>,
    /// The extended card for an authenticated session; see
    /// [`install_extended_card`](Self::install_extended_card).
    extended: Arc<RwLock<Option<AgentCard>>>,
}

impl CachingCardResolver {
    /// Creates a new resolver for the given agent card URL.
    ///
    /// # Errors
    ///
    /// Returns [`ClientError::InvalidEndpoint`] if `base_url` is malformed
    /// (empty, missing scheme, etc.).
    pub fn new(base_url: &str) -> ClientResult<Self> {
        #[cfg_attr(not(feature = "compat-v0"), allow(unused_mut))]
        let mut resolver = Self::with_path(base_url, AGENT_CARD_PATH)?;
        #[cfg(feature = "compat-v0")]
        {
            resolver.legacy_fallback_url = Some(build_card_url(base_url, LEGACY_AGENT_CARD_PATH)?);
        }
        Ok(resolver)
    }

    /// Creates a new resolver with a custom path.
    ///
    /// # Errors
    ///
    /// Returns [`ClientError::InvalidEndpoint`] if `base_url` is malformed.
    pub fn with_path(base_url: &str, path: &str) -> ClientResult<Self> {
        let url = build_card_url(base_url, path)?;
        let options = CardFetchOptions::default();
        Ok(Self {
            url,
            #[cfg(feature = "compat-v0")]
            legacy_fallback_url: None,
            client: http_client(&options),
            options,
            #[cfg(feature = "tls-rustls")]
            pooled: false,
            always_revalidate: false,
            default_freshness: None,
            stale_if_error: None,
            jitter: 0.0,
            draw: stale::random_bits,
            cache: Arc::new(RwLock::new(None)),
            flight: Arc::new(SingleFlight::default()),
            extended: Arc::new(RwLock::new(None)),
        })
    }

    /// Fetches with `options`: their headers and budget, and, with
    /// `signing`, their signature keys, so a card that does not verify is
    /// never cached or returned (spec §14: clients SHOULD verify signatures
    /// when present). Default: [`CardFetchOptions::default`].
    ///
    /// Starts a new, empty cache, with no extended card installed. A card
    /// stored for other request headers, another credential's, is not a
    /// response to this resolver's requests (RFC 9111 §4.1), and the cache
    /// it would otherwise keep is shared with every clone.
    #[must_use]
    pub fn with_options(mut self, options: CardFetchOptions) -> Self {
        #[cfg(feature = "tls-rustls")]
        if !self.pooled {
            self.client = http_client(&options);
        }
        #[cfg(not(feature = "tls-rustls"))]
        {
            self.client = http_client(&options);
        }
        self.options = options;
        self.cache = Arc::new(RwLock::new(None));
        self.flight = Arc::new(SingleFlight::default());
        self.extended = Arc::new(RwLock::new(None));
        self
    }

    /// Fetches through `pool`'s connections (ADR 0032 decision 6), shared
    /// with every client and resolver given the same pool. The cache is
    /// kept: the connection a response arrived on does not change it.
    ///
    /// A pool has one TLS configuration, so options that carry their own
    /// ([`CardFetchOptions::with_tls_config`]) conflict with it: every
    /// resolve then fails with [`ClientError::Config`] naming both, rather
    /// than ignoring one.
    #[cfg(feature = "tls-rustls")]
    #[must_use]
    pub fn with_pool(mut self, pool: &crate::HttpPool) -> Self {
        self.client = pool.client();
        self.pooled = true;
        self
    }

    /// Whether every [`resolve`](Self::resolve) revalidates the stored card,
    /// however long the server said it stays fresh. Default: `false`.
    ///
    /// `true` is how the resolver behaved before 0.15: a request on every
    /// resolve, a `304` when the card is unchanged. It suits an agent whose
    /// card changes without notice (a hot-reloaded card served with a long
    /// `max-age`), at a round trip per resolve. RFC 9111 allows a cache to
    /// validate a fresh response at any time.
    #[must_use]
    pub const fn with_always_revalidate(mut self, always: bool) -> Self {
        self.always_revalidate = always;
        self
    }

    /// How long a card stays fresh when its response says nothing about it:
    /// no `max-age` and no `Expires` (spec §8.6.2: when the server does not
    /// include caching headers, clients MAY apply an implementation-specific
    /// default cache duration). Default: none, so such a card is
    /// revalidated on every resolve.
    ///
    /// The lifetime counts from when the card arrived, less any `Age` it
    /// arrived with, and is capped at 2^31 seconds (RFC 9111 §1.2.2). It is
    /// never applied to a card marked `no-cache` or `no-store`.
    #[must_use]
    pub const fn with_default_freshness(mut self, lifetime: Duration) -> Self {
        self.default_freshness = Some(lifetime);
        self
    }

    /// How long after it went stale the stored card may still be returned
    /// when its revalidation fails because the agent could not be reached,
    /// timed out, or answered `500`, `502`, `503` or `504` (RFC 5861 §4).
    /// Default: none, so only the card's own `stale-if-error` directive
    /// allows it.
    ///
    /// The window used is the larger of this and that directive. A card
    /// marked `must-revalidate` or `no-cache` is never returned stale, and a
    /// failure of another kind (a `404`, a card that does not parse or
    /// verify) is returned as the error it is.
    #[must_use]
    pub const fn with_stale_if_error(mut self, window: Duration) -> Self {
        self.stale_if_error = Some(window);
        self
    }

    /// Shortens each stored card's freshness by a random share of up to
    /// `fraction` of its lifetime, drawn when the card is stored, so that
    /// processes which fetched a card together revalidate it apart. Never
    /// lengthens it. `fraction` is clamped to `0.0..=0.5`; not a number is
    /// `0.0`. Default: `0.0` (a [`CardCache`] uses `0.1`).
    #[must_use]
    pub const fn with_refresh_jitter(mut self, fraction: f64) -> Self {
        self.jitter = stale::clamp_jitter(fraction);
        self
    }

    /// Resolves the agent card, using the stored one while it is fresh.
    ///
    /// Returns the stored card without a request while it is fresh. Otherwise
    /// fetches, with conditional request headers when a card is stored: on
    /// `304`, returns the stored card, now as fresh as the `304` says; on
    /// `200`, stores and returns the new card. Concurrent calls share one
    /// fetch, and a fetch that fails for want of the agent may return the
    /// stored card (see [`with_stale_if_error`](Self::with_stale_if_error)).
    ///
    /// # Errors
    ///
    /// Same conditions as [`resolve_agent_card`](super::resolve_agent_card), and
    /// [`ClientError::Config`] when [`with_pool`](Self::with_pool) and
    /// options with their own TLS configuration were both given.
    pub async fn resolve(&self) -> ClientResult<AgentCard> {
        let extended = self.extended.read().await.clone();
        if let Some(card) = extended {
            return Ok(card);
        }
        if let Some(card) = self.fresh().await {
            return Ok(card);
        }
        self.flight.run(|| self.refresh()).await
    }

    /// The stored card, when it is fresh (RFC 9111 §4.2: used without
    /// contacting the server).
    async fn fresh(&self) -> Option<AgentCard> {
        let cache = self.cache.read().await;
        let fresh = cache
            .as_ref()
            .filter(|cached| freshness::is_fresh(self.fresh_until(cached), Instant::now()))
            .map(|cached| cached.card.clone());
        drop(cache);
        if fresh.is_some() {
            trace_debug!(url = %card_span::loggable(&self.url), "agent card fresh in cache");
        }
        fresh
    }

    /// One fetch, run by the single-flight leader.
    pub(super) async fn refresh(&self) -> ClientResult<AgentCard> {
        // A fetch that ended between this caller's look at the cache and
        // its taking the lead stored a card that may be fresh.
        if let Some(card) = self.fresh().await {
            return Ok(card);
        }
        #[cfg(feature = "tls-rustls")]
        if self.pooled && self.options.tls.is_some() {
            return Err(ClientError::Config(
                "CachingCardResolver::with_pool and CardFetchOptions::with_tls_config were \
                 both given, but a pool has one TLS configuration: set it with \
                 HttpPool::builder().with_tls_config(..), or drop one of the two"
                    .into(),
            ));
        }
        trace_info!(url = %card_span::loggable(&self.url), "resolving agent card (cached)");
        let cached = self.cache.read().await.clone();
        #[cfg(feature = "compat-v0")]
        let fetched = {
            let deadline = crate::deadline::tokio_from_now(self.options.timeout);
            match fetch_card_with_metadata(&self.client, &self.url, cached.as_ref(), &self.options)
                .await
            {
                Err(err @ ClientError::UnexpectedStatus { status: 404, .. }) => {
                    if let Some(ref legacy_url) = self.legacy_fallback_url {
                        let remaining = deadline.saturating_duration_since(Instant::now());
                        if remaining.is_zero() {
                            Err(ClientError::Transport(stale::FETCH_TIMED_OUT.into()))
                        } else {
                            let attempt_opts = self.options.clone().with_timeout(remaining);
                            fetch_card_with_metadata(
                                &self.client,
                                legacy_url,
                                cached.as_ref(),
                                &attempt_opts,
                            )
                            .await
                        }
                    } else {
                        Err(err)
                    }
                }
                other => other,
            }
        };
        #[cfg(not(feature = "compat-v0"))]
        let fetched =
            fetch_card_with_metadata(&self.client, &self.url, cached.as_ref(), &self.options).await;
        let (card, etag, last_modified, freshness) = match fetched {
            Ok(fetched) => fetched,
            Err(e) => return self.stale_or(cached, e),
        };

        // Kept when something can use it: a validator to revalidate it by, a
        // time it stays fresh for, or a window to serve it stale in when the
        // agent cannot be reached (RFC 5861 §4; the window is the card's own
        // `stale-if-error` or the one configured, which RFC 9111 §4.2.4
        // permits as "configuration in accordance with an out-of-band
        // contract"). A card with none of these would never be used. A card
        // with no validator and no lifetime is stale as it arrives, so it is
        // revalidated by a full fetch on every resolve, and kept only for the
        // window. A `no-store` response is not kept (RFC 9111 §5.2.2.5: a
        // cache MUST NOT store it), and replaces what was.
        let useful = etag.is_some()
            || last_modified.is_some()
            || !self.always_revalidate && freshness.fresh_until(self.default_freshness).is_some()
            || freshness.stale_window(self.stale_if_error).is_some();
        let stored = (!freshness.no_store && useful).then(|| CachedCard {
            card: card.clone(),
            etag,
            last_modified,
            freshness,
            jitter: stale::jitter_share(self.jitter, (self.draw)()),
        });
        *self.cache.write().await = stored;
        Ok(card)
    }

    /// The stored card in place of `error`, when RFC 5861 allows it.
    fn stale_or(&self, cached: Option<CachedCard>, error: ClientError) -> ClientResult<AgentCard> {
        let usable = cached.filter(|cached| {
            stale::unavailable(&error)
                && cached
                    .freshness
                    .stale_window(self.stale_if_error)
                    .is_some_and(|window| {
                        let since = cached
                            .freshness
                            .fresh_until(self.default_freshness)
                            .unwrap_or_else(|| cached.freshness.received());
                        stale::within(since, window, Instant::now())
                    })
        });
        match usable {
            Some(cached) => {
                trace_warn!(
                    url = %card_span::loggable(&self.url),
                    error = %error,
                    "agent card revalidation failed; using the stored card (stale-if-error)"
                );
                Ok(cached.card)
            }
            None => Err(error),
        }
    }

    /// Until when a stored card is fresh for this resolver, or `None` when
    /// it must be revalidated before every use.
    pub(super) fn fresh_until(&self, cached: &CachedCard) -> Option<Instant> {
        if self.always_revalidate {
            return None;
        }
        let until = cached.freshness.fresh_until(self.default_freshness)?;
        Some(cached.freshness.shortened(until, cached.jitter))
    }

    /// Clears the internal cache, the extended card included.
    pub async fn invalidate(&self) {
        *self.cache.write().await = None;
        *self.extended.write().await = None;
    }

    /// Uses `card`, the extended card from `GetExtendedAgentCard`, in place
    /// of the public one until [`clear_extended_card`](Self::clear_extended_card)
    /// (spec §13.3: clients SHOULD replace their cached public card with the
    /// extended version for the duration of their authenticated session).
    /// While it is installed, [`resolve`](Self::resolve) returns it without
    /// fetching.
    pub async fn install_extended_card(&self, card: AgentCard) {
        *self.extended.write().await = Some(card);
    }

    /// Ends the authenticated session's view: [`resolve`](Self::resolve)
    /// goes back to the public card.
    pub async fn clear_extended_card(&self) {
        *self.extended.write().await = None;
    }

    /// The card URL this resolver fetches.
    #[must_use]
    pub fn url(&self) -> &str {
        &self.url
    }

    /// Whether `self` and `other` share one cache (one is a clone of the
    /// other, or both came from one [`CardCache`] for one URL).
    #[must_use]
    pub fn shares_cache_with(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.cache, &other.cache)
    }

    /// Fixes the jitter's random draw, for a test.
    #[cfg(test)]
    pub(crate) fn with_draw(mut self, draw: fn() -> u64) -> Self {
        self.draw = draw;
        self
    }
}
