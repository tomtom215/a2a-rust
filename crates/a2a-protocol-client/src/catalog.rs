// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Pluggable agent registry / catalog discovery seam with origin-pinned `jku`
//! key resolution.
//!
//! [`AgentCatalog`] provides a vendor-neutral discovery interface for agent
//! registries (such as Google Agent Registry / ARD, LF AI Agent Catalogs, or
//! internal enterprise directories). [`InMemoryAgentCatalog`] provides a
//! thread-safe in-memory implementation with skill, tag, capability, media-mode,
//! and free-text search plus deterministic pagination.
//!
//! For signed cards, [`JkuOriginPolicy`] enforces strict origin pinning before
//! any JWK Set URL (`jku`) extracted from a card's protected JWS header is
//! fetched, preventing attacker-controlled `jku` headers from redirecting key
//! verification to an untrusted host. Under the `signing` feature,
//! `OriginPinnedJkuResolver` caches fetched JWK Sets with single-flight
//! deduplication and verifies classical and post-quantum (RFC 9964 ML-DSA) card
//! signatures, and `VerifiedAgentCatalog` wraps any [`AgentCatalog`] so only
//! signature-verified entries are returned.

use std::collections::HashMap;
use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, RwLock};

use a2a_protocol_types::AgentCard;

use crate::error::{ClientError, ClientResult};

/// Boxed future returned by [`AgentCatalog`] methods.
pub type CatalogFuture<'a, T> = Pin<Box<dyn Future<Output = ClientResult<T>> + Send + 'a>>;

/// Default page size used by [`InMemoryAgentCatalog::search_agents`].
pub const DEFAULT_CATALOG_PAGE_SIZE: usize = 50;

/// Maximum page size accepted by [`InMemoryAgentCatalog::search_agents`].
pub const MAX_CATALOG_PAGE_SIZE: usize = 500;

/// Query parameters for searching an [`AgentCatalog`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct AgentQuery {
    /// Filter by an exact declared `AgentSkill::id`.
    pub skill_id: Option<String>,
    /// Filter by a skill tag (case-insensitive match against `AgentSkill::tags`).
    pub tag: Option<String>,
    /// Filter by an input MIME mode declared on the card or any skill.
    pub input_mode: Option<String>,
    /// Filter by an output MIME mode declared on the card or any skill.
    pub output_mode: Option<String>,
    /// Require streaming capability (`capabilities.streaming == Some(true)`).
    pub require_streaming: bool,
    /// Require push-notification capability (`capabilities.push_notifications == Some(true)`).
    pub require_push_notifications: bool,
    /// Require a declared extension URI.
    pub extension_uri: Option<String>,
    /// Case-insensitive substring search across agent name, description, and skills.
    pub query: Option<String>,
    /// Maximum number of entries to return per page.
    pub page_size: Option<usize>,
    /// Opaque pagination token returned by a prior [`AgentCatalogPage::next_page_token`].
    pub page_token: Option<String>,
}

impl AgentQuery {
    /// Creates an empty query matching all agents.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Filters by exact skill identifier.
    #[must_use]
    pub fn with_skill_id(mut self, skill_id: impl Into<String>) -> Self {
        self.skill_id = Some(skill_id.into());
        self
    }

    /// Filters by skill tag.
    #[must_use]
    pub fn with_tag(mut self, tag: impl Into<String>) -> Self {
        self.tag = Some(tag.into());
        self
    }

    /// Filters by accepted input MIME type.
    #[must_use]
    pub fn with_input_mode(mut self, mode: impl Into<String>) -> Self {
        self.input_mode = Some(mode.into());
        self
    }

    /// Filters by supported output MIME type.
    #[must_use]
    pub fn with_output_mode(mut self, mode: impl Into<String>) -> Self {
        self.output_mode = Some(mode.into());
        self
    }

    /// Requires streaming capability.
    #[must_use]
    pub const fn requiring_streaming(mut self) -> Self {
        self.require_streaming = true;
        self
    }

    /// Requires push-notification capability.
    #[must_use]
    pub const fn requiring_push_notifications(mut self) -> Self {
        self.require_push_notifications = true;
        self
    }

    /// Filters by declared A2A extension URI.
    #[must_use]
    pub fn with_extension_uri(mut self, uri: impl Into<String>) -> Self {
        self.extension_uri = Some(uri.into());
        self
    }

    /// Filters by free-text substring across name, description, and skills.
    #[must_use]
    pub fn with_query(mut self, text: impl Into<String>) -> Self {
        self.query = Some(text.into());
        self
    }

    /// Limits results per page.
    #[must_use]
    pub const fn with_page_size(mut self, page_size: usize) -> Self {
        self.page_size = Some(page_size);
        self
    }

    /// Resumes pagination from `token`.
    #[must_use]
    pub fn with_page_token(mut self, token: impl Into<String>) -> Self {
        self.page_token = Some(token.into());
        self
    }

    /// Returns `true` when `card` matches every predicate in this query.
    #[must_use]
    pub fn matches(&self, card: &AgentCard) -> bool {
        if self.require_streaming && card.capabilities.streaming != Some(true) {
            return false;
        }
        if self.require_push_notifications && card.capabilities.push_notifications != Some(true) {
            return false;
        }
        if let Some(ext_uri) = &self.extension_uri {
            let has_ext = card
                .capabilities
                .extensions
                .as_ref()
                .is_some_and(|exts| exts.iter().any(|e| e.uri == *ext_uri));
            if !has_ext {
                return false;
            }
        }
        if let Some(skill_id) = &self.skill_id
            && !card.skills.iter().any(|s| s.id == *skill_id)
        {
            return false;
        }
        if let Some(tag) = &self.tag {
            let needle = tag.to_ascii_lowercase();
            let has_tag = card
                .skills
                .iter()
                .any(|s| s.tags.iter().any(|t| t.to_ascii_lowercase() == needle));
            if !has_tag {
                return false;
            }
        }
        if let Some(mode) = &self.input_mode {
            let has_mode = card.default_input_modes.iter().any(|m| m == mode)
                || card.skills.iter().any(|s| {
                    s.input_modes
                        .as_ref()
                        .is_some_and(|ms| ms.iter().any(|m| m == mode))
                });
            if !has_mode {
                return false;
            }
        }
        if let Some(mode) = &self.output_mode {
            let has_mode = card.default_output_modes.iter().any(|m| m == mode)
                || card.skills.iter().any(|s| {
                    s.output_modes
                        .as_ref()
                        .is_some_and(|ms| ms.iter().any(|m| m == mode))
                });
            if !has_mode {
                return false;
            }
        }
        if let Some(q) = &self.query {
            let needle = q.to_ascii_lowercase();
            let in_card = card.name.to_ascii_lowercase().contains(&needle)
                || card.description.to_ascii_lowercase().contains(&needle);
            let in_skill = card.skills.iter().any(|s| {
                s.name.to_ascii_lowercase().contains(&needle)
                    || s.description.to_ascii_lowercase().contains(&needle)
                    || s.id.to_ascii_lowercase().contains(&needle)
                    || s.tags
                        .iter()
                        .any(|t| t.to_ascii_lowercase().contains(&needle))
            });
            if !(in_card || in_skill) {
                return false;
            }
        }
        true
    }
}

/// One agent record stored in or returned by an [`AgentCatalog`].
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct AgentCatalogEntry {
    /// Stable catalog identifier for this agent.
    pub id: String,
    /// The agent's A2A [`AgentCard`].
    pub card: AgentCard,
    /// Authoritative origin (`scheme://host[:port]`) that served or registered
    /// this card, used for same-origin `jku` pinning.
    pub source_origin: Option<String>,
    /// Optional `ETag` / revision marker from the catalog backend.
    pub etag: Option<String>,
    /// Whether the card's signature has been cryptographically verified.
    pub verified: bool,
    /// Additional backend-specific attributes.
    pub metadata: HashMap<String, serde_json::Value>,
}

impl AgentCatalogEntry {
    /// Creates a new unverified catalog entry.
    #[must_use]
    pub fn new(id: impl Into<String>, card: AgentCard) -> Self {
        Self {
            id: id.into(),
            card,
            source_origin: None,
            etag: None,
            verified: false,
            metadata: HashMap::new(),
        }
    }

    /// Sets the authoritative origin used for same-origin `jku` pinning.
    #[must_use]
    pub fn with_source_origin(mut self, origin: impl Into<String>) -> Self {
        self.source_origin = Some(origin.into());
        self
    }

    /// Sets an opaque revision / `ETag` marker.
    #[must_use]
    pub fn with_etag(mut self, etag: impl Into<String>) -> Self {
        self.etag = Some(etag.into());
        self
    }

    /// Attaches one metadata entry.
    #[must_use]
    pub fn with_metadata(mut self, key: impl Into<String>, value: serde_json::Value) -> Self {
        self.metadata.insert(key.into(), value);
        self
    }

    /// Returns the explicit `source_origin` or falls back to the first declared
    /// interface URL on `card`.
    #[must_use]
    pub fn effective_origin(&self) -> Option<&str> {
        self.source_origin.as_deref().or_else(|| {
            self.card
                .supported_interfaces
                .first()
                .map(|iface| iface.url.as_str())
        })
    }
}

/// Paginated response returned by [`AgentCatalog::search_agents`].
#[derive(Debug, Clone, Default)]
#[non_exhaustive]
pub struct AgentCatalogPage {
    /// Entries matching the query on this page.
    pub entries: Vec<AgentCatalogEntry>,
    /// Opaque token to fetch the next page, or `None` on the final page.
    pub next_page_token: Option<String>,
}

/// Object-safe agent registry / discovery catalog trait.
pub trait AgentCatalog: Send + Sync {
    /// Looks up a single agent by catalog identifier.
    fn get_agent<'a>(&'a self, id: &'a str) -> CatalogFuture<'a, Option<AgentCatalogEntry>>;

    /// Searches agents matching `query`.
    fn search_agents<'a>(&'a self, query: &'a AgentQuery) -> CatalogFuture<'a, AgentCatalogPage>;

    /// Registers or replaces an agent entry in the catalog.
    ///
    /// Read-only catalogs leave this default implementation, which returns
    /// [`ClientError::Config`].
    fn register_agent(&self, _entry: AgentCatalogEntry) -> CatalogFuture<'_, ()> {
        Box::pin(async {
            Err(ClientError::Config(
                "this AgentCatalog implementation is read-only".to_owned(),
            ))
        })
    }

    /// Removes an agent entry by identifier, returning `true` if it existed.
    fn unregister_agent<'a>(&'a self, _id: &'a str) -> CatalogFuture<'a, bool> {
        Box::pin(async {
            Err(ClientError::Config(
                "this AgentCatalog implementation is read-only".to_owned(),
            ))
        })
    }
}

/// Thread-safe in-memory [`AgentCatalog`] with deterministic pagination.
#[derive(Clone, Default)]
pub struct InMemoryAgentCatalog {
    entries: Arc<RwLock<HashMap<String, AgentCatalogEntry>>>,
}

impl fmt::Debug for InMemoryAgentCatalog {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let len = self
            .entries
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len();
        f.debug_struct("InMemoryAgentCatalog")
            .field("entry_count", &len)
            .finish()
    }
}

impl InMemoryAgentCatalog {
    /// Creates an empty in-memory catalog.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Inserts or replaces `entry` synchronously.
    pub fn insert(&self, entry: AgentCatalogEntry) -> Option<AgentCatalogEntry> {
        self.entries
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(entry.id.clone(), entry)
    }

    /// Removes an entry synchronously.
    pub fn remove(&self, id: &str) -> Option<AgentCatalogEntry> {
        self.entries
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(id)
    }

    /// Number of registered agents.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len()
    }

    /// Returns `true` if no agents are registered.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl AgentCatalog for InMemoryAgentCatalog {
    fn get_agent<'a>(&'a self, id: &'a str) -> CatalogFuture<'a, Option<AgentCatalogEntry>> {
        let found = self
            .entries
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(id)
            .cloned();
        Box::pin(async move { Ok(found) })
    }

    fn search_agents<'a>(&'a self, query: &'a AgentQuery) -> CatalogFuture<'a, AgentCatalogPage> {
        let mut matched: Vec<AgentCatalogEntry> = self
            .entries
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .values()
            .filter(|e| query.matches(&e.card))
            .cloned()
            .collect();
        matched.sort_by(|a, b| a.id.cmp(&b.id));

        let offset = match &query.page_token {
            Some(tok) => match tok.parse::<usize>() {
                Ok(n) => n,
                Err(_) => {
                    return Box::pin(async {
                        Err(ClientError::Config(
                            "invalid AgentCatalog page_token".to_owned(),
                        ))
                    });
                }
            },
            None => 0,
        };
        let page_size = query
            .page_size
            .unwrap_or(DEFAULT_CATALOG_PAGE_SIZE)
            .clamp(1, MAX_CATALOG_PAGE_SIZE);
        let page_entries: Vec<AgentCatalogEntry> = matched
            .into_iter()
            .skip(offset)
            .take(page_size.saturating_add(1))
            .collect();
        let has_more = page_entries.len() > page_size;
        let entries: Vec<AgentCatalogEntry> = page_entries.into_iter().take(page_size).collect();
        let next_page_token = has_more.then(|| offset.saturating_add(page_size).to_string());

        Box::pin(async move {
            Ok(AgentCatalogPage {
                entries,
                next_page_token,
            })
        })
    }

    fn register_agent(&self, entry: AgentCatalogEntry) -> CatalogFuture<'_, ()> {
        self.insert(entry);
        Box::pin(async { Ok(()) })
    }

    fn unregister_agent<'a>(&'a self, id: &'a str) -> CatalogFuture<'a, bool> {
        let existed = self.remove(id).is_some();
        Box::pin(async move { Ok(existed) })
    }
}

// ── Origin-pinned `jku` policy ────────────────────────────────────────────────

/// Maximum number of JWS signatures inspected on a single [`AgentCard`] by
/// [`extract_card_jkus`] or `OriginPinnedJkuResolver::verify_card`.
pub const MAX_CARD_SIGNATURES: usize = 16;

/// Maximum number of distinct `jku` URLs resolved for a single [`AgentCard`].
pub const MAX_CARD_JKUS: usize = 4;

/// Normalized `(scheme, host, port)` web origin for strict `jku` pinning.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct OriginKey {
    scheme: String,
    host: String,
    port: u16,
}

impl OriginKey {
    /// Parses a URL string into its canonical `(scheme, lowercase host, port)`
    /// origin, rejecting userinfo, missing hosts, IPv6 zone IDs, obfuscated
    /// numeric IPv4 literals, or non-HTTP(S) schemes.
    ///
    /// Canonicalizes IPv6 literals (stored bracketed, e.g. `[::1]`) and strips
    /// at most one DNS root trailing dot so equivalent spellings pin to the
    /// same origin.
    ///
    /// # Errors
    ///
    /// Returns [`ClientError::InvalidEndpoint`] if the URL is malformed,
    /// contains userinfo (`user:pass@host`), uses an obfuscated numeric IPv4
    /// literal, or is not `http://` / `https://`.
    pub fn parse(url: &str) -> ClientResult<Self> {
        if url.bytes().any(|b| b.is_ascii_control()) || url.contains('#') {
            return Err(ClientError::InvalidEndpoint(format!(
                "origin URL {url:?} contains forbidden control characters or fragment"
            )));
        }
        let parsed = a2a_protocol_net::ssrf::parse_http_url(url).map_err(|reason| {
            ClientError::InvalidEndpoint(format!("invalid origin URL {url:?}: {reason}"))
        })?;
        let host = match parsed.host_kind {
            a2a_protocol_net::ssrf::HostKind::Ip(std::net::IpAddr::V6(v6)) => format!("[{v6}]"),
            a2a_protocol_net::ssrf::HostKind::Ip(std::net::IpAddr::V4(v4)) => v4.to_string(),
            a2a_protocol_net::ssrf::HostKind::Domain(d) => d,
            a2a_protocol_net::ssrf::HostKind::NumericIpv4(_) => {
                return Err(ClientError::InvalidEndpoint(format!(
                    "origin URL {url:?} must not use an obfuscated numeric IPv4 host"
                )));
            }
        };
        let scheme = if parsed.is_https { "https" } else { "http" }.to_owned();
        Ok(Self {
            scheme,
            host,
            port: parsed.port,
        })
    }

    /// Returns `true` if this origin uses `https`.
    #[must_use]
    pub fn is_https(&self) -> bool {
        self.scheme == "https"
    }

    /// Returns `true` if this origin points to a loopback host (`localhost`,
    /// `127.0.0.1`, `[::1]`).
    #[must_use]
    pub fn is_loopback(&self) -> bool {
        matches!(self.host.as_str(), "localhost" | "127.0.0.1" | "[::1]")
    }
}

/// Policy governing which `jku` (JWK Set URL) locations may be fetched to
/// verify an agent card's JWS signature.
///
/// Always fails closed:
/// - rejects userinfo (`https://trusted@evil/...`), fragments, and control bytes,
/// - rejects non-HTTPS URLs (unless loopback HTTP is explicitly enabled for
///   local development/testing),
/// - rejects loopback targets under [`Self::same_origin`] unless explicitly
///   opted in via [`Self::with_loopback`] or [`Self::with_http_loopback`],
/// - rejects SSRF-prohibited hosts via `a2a_protocol_net::ssrf::check_jwks_url`,
/// - rejects raw, percent-encoded, and double-encoded path-traversal segments
///   and enforces any configured path prefix, and
/// - enforces exact `(scheme, host, port)` origin pinning (no subdomain
///   wildcarding or scheme downgrade).
#[derive(Debug, Clone)]
pub struct JkuOriginPolicy {
    mode: JkuOriginMode,
    allow_loopback: bool,
    allow_http_loopback: bool,
    required_path_prefix: Option<String>,
}

#[derive(Debug, Clone)]
enum JkuOriginMode {
    /// `jku` MUST match the exact origin of the agent card's authoritative source.
    SameOrigin,
    /// `jku` MUST match one of these explicitly trusted key-authority origins.
    AllowListedOrigins(Vec<OriginKey>),
}

impl Default for JkuOriginPolicy {
    fn default() -> Self {
        Self::same_origin()
    }
}

impl JkuOriginPolicy {
    /// Requires every card's `jku` to share the exact `(scheme, host, port)`
    /// origin of the card's authoritative source URL (public HTTPS only by
    /// default; loopback hosts require [`Self::with_loopback`] or
    /// [`Self::with_http_loopback`]).
    #[must_use]
    pub const fn same_origin() -> Self {
        Self {
            mode: JkuOriginMode::SameOrigin,
            allow_loopback: false,
            allow_http_loopback: false,
            required_path_prefix: None,
        }
    }

    /// Restricts `jku` fetches to an explicit allow-list of trusted authority
    /// origins (e.g., a central enterprise registry or Google ARD key server).
    ///
    /// # Errors
    ///
    /// Returns [`ClientError::InvalidEndpoint`] if `origins` is empty or any
    /// origin fails to parse.
    pub fn allow_listed_origins<I, S>(origins: I) -> ClientResult<Self>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let mut parsed = Vec::new();
        for o in origins {
            parsed.push(OriginKey::parse(o.as_ref())?);
        }
        if parsed.is_empty() {
            return Err(ClientError::InvalidEndpoint(
                "JkuOriginPolicy::allow_listed_origins requires at least one origin".to_owned(),
            ));
        }
        Ok(Self {
            mode: JkuOriginMode::AllowListedOrigins(parsed),
            allow_loopback: false,
            allow_http_loopback: false,
            required_path_prefix: None,
        })
    }

    /// Permits `https://` loopback origins (`localhost`, `127.0.0.1`, `[::1]`)
    /// under [`Self::same_origin`] for local testing. Default: `false` (all
    /// loopback targets rejected unless explicitly enabled or allow-listed).
    #[must_use]
    pub const fn with_loopback(mut self, allow: bool) -> Self {
        self.allow_loopback = allow;
        self
    }

    /// Permits `http://` (and `https://`) for loopback hosts (`localhost`,
    /// `127.0.0.1`, `[::1]`) during local testing. Default: `false` (public
    /// HTTPS strictly required).
    #[must_use]
    pub const fn with_http_loopback(mut self, allow: bool) -> Self {
        self.allow_http_loopback = allow;
        self
    }

    /// Requires every `jku` path to begin with `prefix` (for example
    /// `"/.well-known/"`).
    #[must_use]
    pub fn with_required_path_prefix(mut self, prefix: impl Into<String>) -> Self {
        self.required_path_prefix = Some(prefix.into());
        self
    }

    /// Validates `jku_url` against this policy and the card's authoritative
    /// `card_origin` (required under [`Self::same_origin`]).
    ///
    /// # Errors
    ///
    /// Returns [`ClientError::InvalidEndpoint`] when `jku_url` violates scheme,
    /// SSRF, path-prefix, or origin-pinning rules.
    pub fn validate(&self, jku_url: &str, card_origin: Option<&str>) -> ClientResult<()> {
        let jku_origin = OriginKey::parse(jku_url)?;
        if !(jku_origin.is_https() || self.allow_http_loopback && jku_origin.is_loopback()) {
            return Err(ClientError::InvalidEndpoint(format!(
                "refusing non-HTTPS jku URL {jku_url:?}"
            )));
        }

        let parsed = a2a_protocol_net::ssrf::check_jwks_url(jku_url, true).map_err(|reason| {
            ClientError::InvalidEndpoint(format!(
                "jku URL {jku_url:?} rejected by SSRF guard: {reason}"
            ))
        })?;

        let uri: hyper::Uri = jku_url.parse().map_err(|e| {
            ClientError::InvalidEndpoint(format!("invalid jku URL {jku_url:?}: {e}"))
        })?;
        let path = uri.path();
        let path_lower = path.to_ascii_lowercase();
        if path.split('/').any(|seg| seg == ".." || seg == ".")
            || path.contains('\\')
            || path.contains("//")
            || path_lower.contains("%00")
            || path_lower.contains("%2e")
            || path_lower.contains("%2f")
            || path_lower.contains("%5c")
            || path_lower.contains("%252e")
            || path_lower.contains("%252f")
            || path_lower.contains("%255c")
        {
            return Err(ClientError::InvalidEndpoint(format!(
                "jku URL {jku_url:?} contains forbidden path traversal"
            )));
        }
        if let Some(prefix) = &self.required_path_prefix
            && !path.starts_with(prefix)
        {
            return Err(ClientError::InvalidEndpoint(format!(
                "jku URL {jku_url:?} path {path:?} does not match required prefix {prefix:?}"
            )));
        }

        match &self.mode {
            JkuOriginMode::SameOrigin => {
                if parsed.targets_loopback() && !(self.allow_loopback || self.allow_http_loopback) {
                    return Err(ClientError::InvalidEndpoint(format!(
                        "jku URL {jku_url:?} targets loopback, which is refused by default under same-origin pinning"
                    )));
                }
                let expected_raw = card_origin.ok_or_else(|| {
                    ClientError::InvalidEndpoint(
                        "same-origin jku verification requires an authoritative card source origin"
                            .to_owned(),
                    )
                })?;
                let expected = OriginKey::parse(expected_raw)?;
                if jku_origin != expected {
                    return Err(ClientError::InvalidEndpoint(format!(
                        "jku origin {}://{}:{} does not match pinned card origin {}://{}:{}",
                        jku_origin.scheme,
                        jku_origin.host,
                        jku_origin.port,
                        expected.scheme,
                        expected.host,
                        expected.port,
                    )));
                }
            }
            JkuOriginMode::AllowListedOrigins(allowed) => {
                if !allowed.contains(&jku_origin) {
                    return Err(ClientError::InvalidEndpoint(format!(
                        "jku origin {}://{}:{} is not in the allow-listed key origins",
                        jku_origin.scheme, jku_origin.host, jku_origin.port,
                    )));
                }
            }
        }
        Ok(())
    }
}

/// Decodes the protected JWS header of one signature and returns its optional
/// `jku` string, failing closed on malformed headers or non-string `jku`.
fn extract_signature_jku(protected: &str) -> ClientResult<Option<String>> {
    use base64::Engine as _;
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;

    let raw = URL_SAFE_NO_PAD.decode(protected).map_err(|e| {
        ClientError::InvalidEndpoint(format!("invalid base64url JWS protected header: {e}"))
    })?;
    let header: serde_json::Value = serde_json::from_slice(&raw).map_err(|e| {
        ClientError::InvalidEndpoint(format!("invalid JSON JWS protected header: {e}"))
    })?;
    let obj = header.as_object().ok_or_else(|| {
        ClientError::InvalidEndpoint("JWS protected header must be a JSON object".to_owned())
    })?;
    match obj.get("jku") {
        None => Ok(None),
        Some(jku_val) => {
            let jku = jku_val.as_str().ok_or_else(|| {
                ClientError::InvalidEndpoint(
                    "JWS protected header `jku` must be a string".to_owned(),
                )
            })?;
            Ok(Some(jku.to_owned()))
        }
    }
}

/// Extracts all unique `jku` header values declared in `card.signatures`
/// protected JWS headers without performing any network I/O.
///
/// Malformed base64url or non-JSON protected headers, or cards carrying more
/// than [`MAX_CARD_SIGNATURES`] signatures, fail closed with an error.
///
/// # Errors
///
/// Returns [`ClientError::InvalidEndpoint`] if a signature's protected header
/// cannot be decoded, declares a non-string `jku`, or exceeds
/// [`MAX_CARD_SIGNATURES`].
pub fn extract_card_jkus(card: &AgentCard) -> ClientResult<Vec<String>> {
    let Some(sigs) = &card.signatures else {
        return Ok(Vec::new());
    };
    if sigs.len() > MAX_CARD_SIGNATURES {
        return Err(ClientError::InvalidEndpoint(format!(
            "agent card carries {} signatures, exceeding maximum of {MAX_CARD_SIGNATURES}",
            sigs.len()
        )));
    }
    let mut jkus = Vec::new();
    for sig in sigs {
        if let Some(jku) = extract_signature_jku(&sig.protected)?
            && !jkus.iter().any(|existing| existing == &jku)
        {
            jkus.push(jku);
        }
    }
    Ok(jkus)
}

// ── Signing-enabled resolver & VerifiedAgentCatalog ──────────────────────────

#[cfg(feature = "signing")]
mod verified {
    use std::collections::HashMap;
    use std::fmt;
    use std::sync::{Arc, RwLock};
    use std::time::{Duration, Instant};

    use a2a_protocol_types::AgentCard;
    use a2a_protocol_types::extensions::AgentCardSignature;
    use a2a_protocol_types::signing::{Jwks, SignaturePolicy, verify_card_with_jwks_and_policy};

    use super::{
        AgentCatalog, AgentCatalogEntry, AgentCatalogPage, AgentQuery, CatalogFuture,
        JkuOriginPolicy, MAX_CARD_JKUS, MAX_CARD_SIGNATURES, OriginKey, extract_signature_jku,
    };
    use crate::discovery::CardFetchOptions;
    use crate::error::{ClientError, ClientResult};
    use crate::jwks::fetch_jwks;
    use crate::single_flight::SingleFlight;

    /// Default TTL for cached JWK Sets resolved via [`OriginPinnedJkuResolver`].
    pub const DEFAULT_JWKS_CACHE_TTL: Duration = Duration::from_secs(300);

    /// Maximum cached JWK Set entries held in [`OriginPinnedJkuResolver`].
    pub const DEFAULT_JWKS_CACHE_CAPACITY: usize = 256;

    struct CachedJwks {
        jwks: Jwks,
        expires_at: Instant,
    }

    /// Canonicalizes a validated `jku` URL into a deterministic cache/flight key
    /// so equivalent origin spellings (case, explicit default port, trailing
    /// root dot, IPv6 compression) coalesce onto one cache & single-flight slot.
    fn canonical_cache_key(jku_url: &str) -> ClientResult<String> {
        let origin = OriginKey::parse(jku_url)?;
        let uri: hyper::Uri = jku_url.parse().map_err(|e| {
            ClientError::InvalidEndpoint(format!("invalid jku URL {jku_url:?}: {e}"))
        })?;
        let pq = uri.path_and_query().map_or("/", |p| p.as_str());
        Ok(format!(
            "{}://{}:{}{pq}",
            origin.scheme, origin.host, origin.port
        ))
    }

    struct FlightGuard<'a> {
        flights: &'a RwLock<HashMap<String, Arc<SingleFlight<Jwks>>>>,
        key: &'a str,
        flight: Option<Arc<SingleFlight<Jwks>>>,
    }

    impl Drop for FlightGuard<'_> {
        fn drop(&mut self) {
            // Drop our Arc handle first so strong_count drops to 1 if
            // no other callers share this in-flight slot.
            self.flight = None;
            let mut guard = self
                .flights
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if guard
                .get(self.key)
                .is_some_and(|v| Arc::strong_count(v) == 1)
            {
                guard.remove(self.key);
            }
        }
    }

    /// Resolves and caches JWK Sets from card `jku` headers strictly within a
    /// [`JkuOriginPolicy`], then verifies agent card signatures under a
    /// [`SignaturePolicy`].
    pub struct OriginPinnedJkuResolver {
        policy: JkuOriginPolicy,
        signature_policy: SignaturePolicy,
        fetch_options: CardFetchOptions,
        ttl: Duration,
        max_entries: usize,
        cache: Arc<RwLock<HashMap<String, CachedJwks>>>,
        flights: Arc<RwLock<HashMap<String, Arc<SingleFlight<Jwks>>>>>,
    }

    impl fmt::Debug for OriginPinnedJkuResolver {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.debug_struct("OriginPinnedJkuResolver")
                .field("policy", &self.policy)
                .field("signature_policy", &self.signature_policy)
                .field("ttl", &self.ttl)
                .field("max_entries", &self.max_entries)
                .finish_non_exhaustive()
        }
    }

    impl OriginPinnedJkuResolver {
        /// Creates a resolver enforcing `policy` with default cache TTL (5 min)
        /// and [`SignaturePolicy::HybridOrClassical`].
        #[must_use]
        pub fn new(policy: JkuOriginPolicy) -> Self {
            Self {
                policy,
                signature_policy: SignaturePolicy::HybridOrClassical,
                fetch_options: CardFetchOptions::default(),
                ttl: DEFAULT_JWKS_CACHE_TTL,
                max_entries: DEFAULT_JWKS_CACHE_CAPACITY,
                cache: Arc::new(RwLock::new(HashMap::new())),
                flights: Arc::new(RwLock::new(HashMap::new())),
            }
        }

        /// Sets the cryptographic signature policy (classical, post-quantum-only,
        /// or CNSA 2.0) enforced on verified cards.
        #[must_use]
        pub const fn with_signature_policy(mut self, policy: SignaturePolicy) -> Self {
            self.signature_policy = policy;
            self
        }

        /// Configures timeout and `jwks_headers` used when fetching JWK Sets.
        #[must_use]
        pub fn with_fetch_options(mut self, options: CardFetchOptions) -> Self {
            self.fetch_options = options;
            self
        }

        /// Overrides the JWKS cache time-to-live.
        #[must_use]
        pub const fn with_cache_ttl(mut self, ttl: Duration) -> Self {
            self.ttl = ttl;
            self
        }

        /// Fetches (or serves from cache) the JWK Set at `jku_url` after
        /// enforcing [`JkuOriginPolicy::validate`].
        ///
        /// # Errors
        ///
        /// Fails closed before any network call if `jku_url` fails origin
        /// pinning or SSRF checks, or returns the underlying fetch/parse error.
        pub async fn resolve_jwks(
            &self,
            jku_url: &str,
            card_origin: Option<&str>,
        ) -> ClientResult<Jwks> {
            self.policy.validate(jku_url, card_origin)?;
            let cache_key = canonical_cache_key(jku_url)?;
            let now = Instant::now();
            if !self.ttl.is_zero()
                && let Some(hit) = self
                    .cache
                    .read()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .get(&cache_key)
                    .filter(|c| c.expires_at > now)
                    .map(|c| c.jwks.clone())
            {
                return Ok(hit);
            }

            let flight = {
                let mut flights = self
                    .flights
                    .write()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if flights.len() >= self.max_entries.saturating_mul(2) {
                    flights.retain(|_, v| Arc::strong_count(v) > 1);
                }
                Arc::clone(
                    flights
                        .entry(cache_key.clone())
                        .or_insert_with(|| Arc::new(SingleFlight::default())),
                )
            };

            let flight_guard = FlightGuard {
                flights: &self.flights,
                key: &cache_key,
                flight: Some(flight),
            };
            let url_owned = jku_url.to_owned();
            let options = self.fetch_options.clone();
            let jwks = match &flight_guard.flight {
                Some(f) => {
                    f.run(|| {
                        let url_owned = url_owned.clone();
                        let options = options.clone();
                        async move { fetch_jwks(&url_owned, &options).await }
                    })
                    .await?
                }
                None => return Err(ClientError::Transport("missing flight slot".to_owned())),
            };
            drop(flight_guard);

            if !self.ttl.is_zero() {
                let stored_at = Instant::now();
                let mut guard = self
                    .cache
                    .write()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if guard.len() >= self.max_entries {
                    guard.retain(|_, v| v.expires_at > stored_at);
                    if guard.len() >= self.max_entries
                        && let Some(oldest_key) = guard
                            .iter()
                            .min_by_key(|(_, v)| v.expires_at)
                            .map(|(k, _)| k.clone())
                    {
                        guard.remove(&oldest_key);
                    }
                }
                guard.insert(
                    cache_key,
                    CachedJwks {
                        jwks: jwks.clone(),
                        expires_at: stored_at + self.ttl,
                    },
                );
            }
            Ok(jwks)
        }

        /// Verifies `card` by extracting its pinned `jku` header(s), fetching
        /// each corresponding JWK Set, and verifying every signature strictly
        /// against the JWK Set from its own declared `jku` under
        /// [`SignaturePolicy`].
        ///
        /// Signatures without a `jku` are never verified against keys loaded
        /// for another signature's `jku`, and every declared `jku` on the card
        /// is validated against [`JkuOriginPolicy`] before any network request
        /// is issued.
        ///
        /// # Errors
        ///
        /// Fails closed if `card` carries no signatures, exceeds
        /// [`MAX_CARD_SIGNATURES`] or [`MAX_CARD_JKUS`], carries no pinned
        /// `jku`, points any signature to an unpinned or SSRF-prohibited
        /// origin, or fails cryptographic verification.
        pub async fn verify_card(
            &self,
            card: &AgentCard,
            card_origin: Option<&str>,
        ) -> ClientResult<()> {
            let sigs = card.signatures.as_deref().unwrap_or_default();
            if sigs.is_empty() {
                return Err(ClientError::InvalidEndpoint(
                    "signed agent card declares no signatures".to_owned(),
                ));
            }
            if sigs.len() > MAX_CARD_SIGNATURES {
                return Err(ClientError::InvalidEndpoint(format!(
                    "agent card carries {} signatures, exceeding maximum of {MAX_CARD_SIGNATURES}",
                    sigs.len()
                )));
            }

            // Parse every protected header and validate EVERY declared `jku`
            // against the origin policy BEFORE making any network call.
            let mut groups: Vec<(String, Vec<AgentCardSignature>)> = Vec::new();
            for sig in sigs {
                if let Some(jku) = extract_signature_jku(&sig.protected)? {
                    self.policy.validate(&jku, card_origin)?;
                    if let Some((_, bucket)) = groups.iter_mut().find(|(u, _)| u == &jku) {
                        bucket.push(sig.clone());
                    } else {
                        if groups.len() >= MAX_CARD_JKUS {
                            return Err(ClientError::InvalidEndpoint(format!(
                                "agent card declares more than {MAX_CARD_JKUS} distinct `jku` key URLs"
                            )));
                        }
                        groups.push((jku, vec![sig.clone()]));
                    }
                }
            }

            if groups.is_empty() {
                return Err(ClientError::InvalidEndpoint(
                    "signed agent card declares no pinned `jku` key URL".to_owned(),
                ));
            }

            // Verify each `jku` group strictly against its own JWK Set so a
            // signature claiming `jku B` (or no `jku`) can never verify under
            // keys fetched from `jku A`.
            let mut last_err: Option<ClientError> = None;
            for (jku, group_sigs) in groups {
                let jwks = self.resolve_jwks(&jku, card_origin).await?;
                let mut scoped = card.clone();
                scoped.signatures = Some(group_sigs);
                match verify_card_with_jwks_and_policy(&scoped, &jwks, self.signature_policy) {
                    Ok(_) => return Ok(()),
                    Err(e) => {
                        last_err = Some(ClientError::InvalidEndpoint(format!(
                            "agent card signature verification failed: {e}"
                        )));
                    }
                }
            }

            Err(last_err.unwrap_or_else(|| {
                ClientError::InvalidEndpoint("agent card signature verification failed".to_owned())
            }))
        }
    }

    /// Wraps any [`AgentCatalog`] and verifies every returned entry using an
    /// [`OriginPinnedJkuResolver`] before exposing it to callers.
    ///
    /// On `get_agent`, verification failure returns an error (fail closed). On
    /// `search_agents`, invalid entries are either rejected (default, fail
    /// closed) or filtered out when configured with
    /// [`skip_unverified_in_search`](Self::skip_unverified_in_search).
    #[derive(Debug)]
    pub struct VerifiedAgentCatalog<C> {
        inner: C,
        resolver: Arc<OriginPinnedJkuResolver>,
        skip_unverified_in_search: bool,
    }

    impl<C> VerifiedAgentCatalog<C> {
        /// Wraps `inner` with strict fail-closed card verification.
        #[must_use]
        pub fn new(inner: C, resolver: OriginPinnedJkuResolver) -> Self {
            Self {
                inner,
                resolver: Arc::new(resolver),
                skip_unverified_in_search: false,
            }
        }

        /// When `true`, `search_agents` omits entries whose signatures fail
        /// verification instead of failing the whole page. `get_agent` always
        /// fails closed.
        #[must_use]
        pub const fn skip_unverified_in_search(mut self, skip: bool) -> Self {
            self.skip_unverified_in_search = skip;
            self
        }
    }

    impl<C: AgentCatalog> AgentCatalog for VerifiedAgentCatalog<C> {
        fn get_agent<'a>(&'a self, id: &'a str) -> CatalogFuture<'a, Option<AgentCatalogEntry>> {
            Box::pin(async move {
                let Some(mut entry) = self.inner.get_agent(id).await? else {
                    return Ok(None);
                };
                self.resolver
                    .verify_card(&entry.card, entry.effective_origin())
                    .await?;
                entry.verified = true;
                Ok(Some(entry))
            })
        }

        fn search_agents<'a>(
            &'a self,
            query: &'a AgentQuery,
        ) -> CatalogFuture<'a, AgentCatalogPage> {
            Box::pin(async move {
                let page = self.inner.search_agents(query).await?;
                let mut verified_entries = Vec::with_capacity(page.entries.len());
                for mut entry in page.entries {
                    match self
                        .resolver
                        .verify_card(&entry.card, entry.effective_origin())
                        .await
                    {
                        Ok(()) => {
                            entry.verified = true;
                            verified_entries.push(entry);
                        }
                        Err(_) if self.skip_unverified_in_search => {}
                        Err(e) => return Err(e),
                    }
                }
                Ok(AgentCatalogPage {
                    entries: verified_entries,
                    next_page_token: page.next_page_token,
                })
            })
        }

        fn register_agent(&self, entry: AgentCatalogEntry) -> CatalogFuture<'_, ()> {
            Box::pin(async move {
                self.resolver
                    .verify_card(&entry.card, entry.effective_origin())
                    .await?;
                self.inner.register_agent(entry).await
            })
        }

        fn unregister_agent<'a>(&'a self, id: &'a str) -> CatalogFuture<'a, bool> {
            self.inner.unregister_agent(id)
        }
    }
}

#[cfg(feature = "signing")]
pub use verified::{
    DEFAULT_JWKS_CACHE_CAPACITY, DEFAULT_JWKS_CACHE_TTL, OriginPinnedJkuResolver,
    VerifiedAgentCatalog,
};
