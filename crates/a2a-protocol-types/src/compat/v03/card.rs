// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! A2A v0.3.0 and dual-version [`AgentCard`] serialization and parsing.

use serde_json::{Map, Value, json};

use crate::ProtocolVersion;
use crate::agent_card::AgentCard;
use crate::compat::{CompatError, CompatResult};
use crate::security::{OAuthFlows, SecurityRequirement, SecurityScheme};

/// Canonical `protocolVersion` string emitted in v0.3.0 Agent Cards.
pub const V03_CARD_PROTOCOL_VERSION: &str = "0.3.0";

/// Controls how `securitySchemes` is serialized in [`agent_card_to_dual_json`]
/// when the card defines one or more security schemes.
///
/// A2A v1.0 uses `ProtoJSON` externally tagged `securitySchemes`
/// (`{"httpAuthSecurityScheme": {...}}`), whereas v0.3.0 uses `OpenAPI`
/// internally tagged `securitySchemes` (`{"type": "http", ...}`) under the same
/// JSON key.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum DualCardSecurityFormat {
    /// Emit `securitySchemes` in A2A v1.0 `ProtoJSON` tagged format (default).
    #[default]
    V1,
    /// Emit `securitySchemes` in A2A v0.3.0 `OpenAPI` `"type"`-tagged format.
    ///
    /// Note that `a2a-protocol-types::AgentCard` accepts both formats on input.
    V03,
}

/// Converts a single [`SecurityScheme`] into its A2A v0.3.0 OpenAPI-style JSON
/// object (`{"type": "apiKey"|"http"|"oauth2"|"openIdConnect"|"mutualTLS", ...}`).
#[must_use]
#[allow(deprecated)]
pub fn security_scheme_to_v03_json(scheme: &SecurityScheme) -> Value {
    match scheme {
        SecurityScheme::ApiKey(k) => {
            let mut m = Map::new();
            m.insert("type".into(), Value::String("apiKey".into()));
            m.insert(
                "in".into(),
                serde_json::to_value(k.location).unwrap_or(Value::String("header".into())),
            );
            m.insert("name".into(), Value::String(k.name.clone()));
            if let Some(ref desc) = k.description {
                m.insert("description".into(), Value::String(desc.clone()));
            }
            Value::Object(m)
        }
        SecurityScheme::Http(h) => {
            let mut m = Map::new();
            m.insert("type".into(), Value::String("http".into()));
            m.insert("scheme".into(), Value::String(h.scheme.clone()));
            if let Some(ref bf) = h.bearer_format {
                m.insert("bearerFormat".into(), Value::String(bf.clone()));
            }
            if let Some(ref desc) = h.description {
                m.insert("description".into(), Value::String(desc.clone()));
            }
            Value::Object(m)
        }
        SecurityScheme::OAuth2(o) => {
            let mut m = Map::new();
            m.insert("type".into(), Value::String("oauth2".into()));
            let flows = oauth_flows_to_v03_json(&o.flows);
            m.insert("flows".into(), flows);
            if let Some(ref url) = o.oauth2_metadata_url {
                m.insert("oauth2MetadataUrl".into(), Value::String(url.clone()));
            }
            if let Some(ref desc) = o.description {
                m.insert("description".into(), Value::String(desc.clone()));
            }
            Value::Object(m)
        }
        SecurityScheme::OpenIdConnect(oidc) => {
            let mut m = Map::new();
            m.insert("type".into(), Value::String("openIdConnect".into()));
            m.insert(
                "openIdConnectUrl".into(),
                Value::String(oidc.open_id_connect_url.clone()),
            );
            if let Some(ref desc) = oidc.description {
                m.insert("description".into(), Value::String(desc.clone()));
            }
            Value::Object(m)
        }
        SecurityScheme::MutualTls(mtls) => {
            let mut m = Map::new();
            m.insert("type".into(), Value::String("mutualTLS".into()));
            if let Some(ref desc) = mtls.description {
                m.insert("description".into(), Value::String(desc.clone()));
            }
            Value::Object(m)
        }
    }
}

#[allow(deprecated)]
fn oauth_flows_to_v03_json(flows: &OAuthFlows) -> Value {
    let mut m = Map::new();
    match flows {
        OAuthFlows::AuthorizationCode(f) => {
            let mut obj = Map::new();
            obj.insert(
                "authorizationUrl".into(),
                Value::String(f.authorization_url.clone()),
            );
            obj.insert("tokenUrl".into(), Value::String(f.token_url.clone()));
            if let Some(ref r) = f.refresh_url {
                obj.insert("refreshUrl".into(), Value::String(r.clone()));
            }
            obj.insert(
                "scopes".into(),
                serde_json::to_value(&f.scopes).unwrap_or_else(|_| json!({})),
            );
            m.insert("authorizationCode".into(), Value::Object(obj));
        }
        OAuthFlows::ClientCredentials(f) => {
            let mut obj = Map::new();
            obj.insert("tokenUrl".into(), Value::String(f.token_url.clone()));
            if let Some(ref r) = f.refresh_url {
                obj.insert("refreshUrl".into(), Value::String(r.clone()));
            }
            obj.insert(
                "scopes".into(),
                serde_json::to_value(&f.scopes).unwrap_or_else(|_| json!({})),
            );
            m.insert("clientCredentials".into(), Value::Object(obj));
        }
        OAuthFlows::Implicit(f) => {
            let mut obj = Map::new();
            obj.insert(
                "authorizationUrl".into(),
                Value::String(f.authorization_url.clone()),
            );
            if let Some(ref r) = f.refresh_url {
                obj.insert("refreshUrl".into(), Value::String(r.clone()));
            }
            obj.insert(
                "scopes".into(),
                serde_json::to_value(&f.scopes).unwrap_or_else(|_| json!({})),
            );
            m.insert("implicit".into(), Value::Object(obj));
        }
        OAuthFlows::Password(f) => {
            let mut obj = Map::new();
            obj.insert("tokenUrl".into(), Value::String(f.token_url.clone()));
            if let Some(ref r) = f.refresh_url {
                obj.insert("refreshUrl".into(), Value::String(r.clone()));
            }
            obj.insert(
                "scopes".into(),
                serde_json::to_value(&f.scopes).unwrap_or_else(|_| json!({})),
            );
            m.insert("password".into(), Value::Object(obj));
        }
        OAuthFlows::DeviceCode(f) => {
            // DeviceCode was added in v1.0; degrade gracefully into empty OAuthFlows
            // object (valid per v0.3 schema where all OAuthFlows properties are optional).
            let _ = f;
        }
    }
    Value::Object(m)
}

/// Converts v1.0 [`SecurityRequirement`] list to v0.3.0 `OpenAPI` `security` array
/// (`[{"oauth2": ["read"]}]`).
#[must_use]
pub fn security_requirements_to_v03_json(reqs: &[SecurityRequirement]) -> Value {
    let entries: Vec<Value> = reqs
        .iter()
        .map(|req| {
            let mut entry = Map::with_capacity(req.schemes.len());
            for (name, scopes) in &req.schemes {
                entry.insert(
                    name.clone(),
                    Value::Array(scopes.list.iter().cloned().map(Value::String).collect()),
                );
            }
            Value::Object(entry)
        })
        .collect();
    Value::Array(entries)
}

/// Picks the primary and additional v0.3 `(url, transport)` tuples from a v1.0
/// [`AgentCard`], filtering exclusively to transports defined by A2A v0.3.0
/// (`JSONRPC`, `GRPC`, `HTTP+JSON`, with `REST` normalized to `HTTP+JSON`).
///
/// Prefers interfaces whose `protocol_version` parses as `0.3` if any exist;
/// otherwise falls back to the first supported v0.3 transport interface (or
/// legacy `card.url`).
pub(crate) fn v03_interface_tuples(card: &AgentCard) -> (String, String, Vec<(String, String)>) {
    let is_supported =
        |i: &&crate::agent_card::AgentInterface| is_v03_transport(&i.protocol_binding);
    let primary = card
        .supported_interfaces
        .iter()
        .filter(is_supported)
        .find(|i| ProtocolVersion::parse(&i.protocol_version) == Some(ProtocolVersion::V0_3))
        .or_else(|| card.supported_interfaces.iter().find(is_supported));

    let (primary_url, primary_transport) = match primary {
        Some(iface) => (
            iface.url.clone(),
            normalize_v03_transport(&iface.protocol_binding),
        ),
        None => (card.url.clone().unwrap_or_default(), "JSONRPC".to_owned()),
    };

    let mut additional: Vec<(String, String)> = Vec::new();
    let has_explicit_v03 = card
        .supported_interfaces
        .iter()
        .filter(is_supported)
        .any(|i| ProtocolVersion::parse(&i.protocol_version) == Some(ProtocolVersion::V0_3));

    for iface in &card.supported_interfaces {
        if !is_v03_transport(&iface.protocol_binding) {
            continue;
        }
        if has_explicit_v03
            && ProtocolVersion::parse(&iface.protocol_version) != Some(ProtocolVersion::V0_3)
        {
            continue;
        }
        let entry = (
            iface.url.clone(),
            normalize_v03_transport(&iface.protocol_binding),
        );
        if !additional.contains(&entry) {
            additional.push(entry);
        }
    }

    (primary_url, primary_transport, additional)
}

fn v03_interfaces(card: &AgentCard) -> (String, String, Vec<Value>) {
    let (primary_url, primary_transport, tuples) = v03_interface_tuples(card);
    let additional = tuples
        .into_iter()
        .map(|(url, transport)| {
            json!({
                "url": url,
                "transport": transport,
            })
        })
        .collect();
    (primary_url, primary_transport, additional)
}

fn is_v03_transport(binding: &str) -> bool {
    binding.eq_ignore_ascii_case("JSONRPC")
        || binding.eq_ignore_ascii_case("GRPC")
        || binding.eq_ignore_ascii_case("HTTP+JSON")
        || binding.eq_ignore_ascii_case("REST")
}

fn normalize_v03_transport(binding: &str) -> String {
    if binding.eq_ignore_ascii_case("JSONRPC") {
        "JSONRPC".to_owned()
    } else if binding.eq_ignore_ascii_case("GRPC") {
        "GRPC".to_owned()
    } else if binding.eq_ignore_ascii_case("HTTP+JSON") || binding.eq_ignore_ascii_case("REST") {
        "HTTP+JSON".to_owned()
    } else {
        binding.to_owned()
    }
}

fn skill_to_v03_json(skill: &crate::agent_card::AgentSkill) -> Value {
    let mut sm = Map::new();
    sm.insert("id".into(), Value::String(skill.id.clone()));
    sm.insert("name".into(), Value::String(skill.name.clone()));
    sm.insert(
        "description".into(),
        Value::String(skill.description.clone()),
    );
    sm.insert(
        "tags".into(),
        Value::Array(skill.tags.iter().cloned().map(Value::String).collect()),
    );
    if let Some(ref examples) = skill.examples {
        sm.insert(
            "examples".into(),
            Value::Array(examples.iter().cloned().map(Value::String).collect()),
        );
    }
    if let Some(ref input_modes) = skill.input_modes {
        sm.insert(
            "inputModes".into(),
            Value::Array(input_modes.iter().cloned().map(Value::String).collect()),
        );
    }
    if let Some(ref output_modes) = skill.output_modes {
        sm.insert(
            "outputModes".into(),
            Value::Array(output_modes.iter().cloned().map(Value::String).collect()),
        );
    }
    if let Some(ref reqs) = skill.security_requirements {
        sm.insert("security".into(), security_requirements_to_v03_json(reqs));
    }
    Value::Object(sm)
}

/// Serializes an [`AgentCard`] into a strict A2A `v0.3.0` JSON object
/// conforming to upstream `v0.3.0/specification/json/a2a.json`.
#[must_use]
pub fn agent_card_to_v03_json(card: &AgentCard) -> Value {
    let (url, preferred_transport, additional) = v03_interfaces(card);

    let mut obj = Map::new();
    obj.insert(
        "protocolVersion".into(),
        Value::String(V03_CARD_PROTOCOL_VERSION.into()),
    );
    obj.insert("name".into(), Value::String(card.name.clone()));
    obj.insert(
        "description".into(),
        Value::String(card.description.clone()),
    );
    obj.insert("url".into(), Value::String(url));
    obj.insert(
        "preferredTransport".into(),
        Value::String(preferred_transport),
    );
    if !additional.is_empty() {
        obj.insert("additionalInterfaces".into(), Value::Array(additional));
    }
    if let Some(ref provider) = card.provider {
        obj.insert(
            "provider".into(),
            json!({
                "organization": provider.organization,
                "url": provider.url,
            }),
        );
    }
    obj.insert("version".into(), Value::String(card.version.clone()));
    if let Some(ref doc) = card.documentation_url {
        obj.insert("documentationUrl".into(), Value::String(doc.clone()));
    }
    if let Some(ref icon) = card.icon_url {
        obj.insert("iconUrl".into(), Value::String(icon.clone()));
    }

    // Capabilities (v0.3 omits `extendedAgentCard`, placing it at top-level
    // `supportsAuthenticatedExtendedCard` instead).
    let mut caps = Map::new();
    if let Some(s) = card.capabilities.streaming {
        caps.insert("streaming".into(), Value::Bool(s));
    }
    if let Some(p) = card.capabilities.push_notifications {
        caps.insert("pushNotifications".into(), Value::Bool(p));
    }
    if let Some(ref exts) = card.capabilities.extensions
        && !exts.is_empty()
    {
        caps.insert(
            "extensions".into(),
            serde_json::to_value(exts).unwrap_or_else(|_| Value::Array(Vec::new())),
        );
    }
    obj.insert("capabilities".into(), Value::Object(caps));

    if let Some(ext) = card.capabilities.extended_agent_card {
        obj.insert("supportsAuthenticatedExtendedCard".into(), Value::Bool(ext));
    }

    if let Some(ref schemes) = card.security_schemes
        && !schemes.is_empty()
    {
        let mut s_map = Map::with_capacity(schemes.len());
        for (k, v) in schemes {
            s_map.insert(k.clone(), security_scheme_to_v03_json(v));
        }
        obj.insert("securitySchemes".into(), Value::Object(s_map));
    }
    if let Some(ref reqs) = card.security_requirements {
        obj.insert("security".into(), security_requirements_to_v03_json(reqs));
    }

    obj.insert(
        "defaultInputModes".into(),
        Value::Array(
            card.default_input_modes
                .iter()
                .cloned()
                .map(Value::String)
                .collect(),
        ),
    );
    obj.insert(
        "defaultOutputModes".into(),
        Value::Array(
            card.default_output_modes
                .iter()
                .cloned()
                .map(Value::String)
                .collect(),
        ),
    );

    let skills: Vec<Value> = card.skills.iter().map(skill_to_v03_json).collect();
    obj.insert("skills".into(), Value::Array(skills));

    if let Some(ref sigs) = card.signatures
        && !sigs.is_empty()
    {
        obj.insert(
            "signatures".into(),
            serde_json::to_value(sigs).unwrap_or_else(|_| Value::Array(Vec::new())),
        );
    }

    Value::Object(obj)
}

/// Serializes an [`AgentCard`] into a dual-version JSON document containing
/// both A2A v1.0 fields (`supportedInterfaces`, `capabilities.extendedAgentCard`,
/// `securityRequirements`) and A2A v0.3.0 fields (`protocolVersion`, `url`,
/// `preferredTransport`, `additionalInterfaces`,
/// `supportsAuthenticatedExtendedCard`, `security`).
///
/// The resulting document deserializes cleanly into v1.0 [`AgentCard`] and
/// validates against the v0.3.0 JSON Schema (with `security_format` choosing
/// the `securitySchemes` wire shape when security schemes are present).
#[must_use]
pub fn agent_card_to_dual_json(card: &AgentCard, security_format: DualCardSecurityFormat) -> Value {
    let mut base = serde_json::to_value(card).unwrap_or_else(|_| json!({}));
    let v03 = agent_card_to_v03_json(card);

    if let (Some(dst), Some(src)) = (base.as_object_mut(), v03.as_object()) {
        for key in [
            "protocolVersion",
            "url",
            "preferredTransport",
            "additionalInterfaces",
            "supportsAuthenticatedExtendedCard",
            "security",
        ] {
            if let Some(val) = src.get(key) {
                dst.insert(key.to_owned(), val.clone());
            }
        }
        if security_format == DualCardSecurityFormat::V03
            && let Some(schemes) = src.get("securitySchemes")
        {
            dst.insert("securitySchemes".to_owned(), schemes.clone());
        }
        // Mirror OpenAPI `security` on skills alongside `securityRequirements`.
        if let (Some(dst_skills), Some(src_skills)) = (
            dst.get_mut("skills").and_then(Value::as_array_mut),
            src.get("skills").and_then(Value::as_array),
        ) {
            for (d, s) in dst_skills.iter_mut().zip(src_skills.iter()) {
                if let (Some(d_obj), Some(sec)) = (d.as_object_mut(), s.get("security")) {
                    d_obj.insert("security".to_owned(), sec.clone());
                }
            }
        }
        // Mirror `0.3` entries in `supportedInterfaces` if none exist yet so
        // v0.3-only clients negotiating against a dual-version card discover a
        // compatible interface while v1.0 clients continue preferring `1.0`.
        if let Some(ifaces) = dst
            .get_mut("supportedInterfaces")
            .and_then(Value::as_array_mut)
        {
            let has_v03 = ifaces.iter().any(|item| {
                item.get("protocolVersion")
                    .and_then(Value::as_str)
                    .and_then(ProtocolVersion::parse)
                    == Some(ProtocolVersion::V0_3)
            });
            if !has_v03 {
                let extra: Vec<Value> = ifaces
                    .iter()
                    .filter_map(|item| {
                        let binding = item.get("protocolBinding").and_then(Value::as_str)?;
                        if !is_v03_transport(binding) {
                            return None;
                        }
                        let mut cloned = item.as_object()?.clone();
                        cloned.insert(
                            "protocolBinding".to_owned(),
                            Value::String(normalize_v03_transport(binding)),
                        );
                        cloned.insert(
                            "protocolVersion".to_owned(),
                            Value::String(V03_CARD_PROTOCOL_VERSION.to_owned()),
                        );
                        Some(Value::Object(cloned))
                    })
                    .collect();
                ifaces.extend(extra);
            }
        }
    }

    base
}

/// Parses an A2A v0.3.0 (or dual-version) JSON Agent Card into a canonical v1.0
/// [`AgentCard`].
///
/// # Errors
///
/// Returns [`CompatError`] if the JSON cannot be normalized into a valid
/// [`AgentCard`].
pub fn agent_card_from_v03_json(value: &Value) -> CompatResult<AgentCard> {
    let mut upgraded = value.clone();
    upgrade_v03_card_value(&mut upgraded, ProtocolVersion::V0_3);
    serde_json::from_value(upgraded)
        .map_err(|e| CompatError::new(ProtocolVersion::V0_3, "agentCard", e.to_string()))
}

/// Normalizes v0.3/v0.2 legacy Agent Card JSON fields in place into v1.0 shape.
pub(crate) fn upgrade_v03_card_value(card: &mut Value, default_version: ProtocolVersion) {
    let Some(obj) = card.as_object_mut() else {
        return;
    };

    // Fold `url`, `preferredTransport`, `additionalInterfaces` into `supportedInterfaces`.
    let has_interfaces = obj
        .get("supportedInterfaces")
        .and_then(Value::as_array)
        .is_some_and(|list| !list.is_empty());
    if !has_interfaces && let Some(url) = obj.get("url").and_then(Value::as_str).map(str::to_owned)
    {
        let version = obj
            .get("protocolVersion")
            .and_then(Value::as_str)
            .filter(|v| !v.trim().is_empty())
            .map_or_else(|| default_version.as_str().to_owned(), str::to_owned);
        let preferred = obj
            .get("preferredTransport")
            .and_then(Value::as_str)
            .filter(|t| !t.trim().is_empty())
            .unwrap_or("JSONRPC")
            .to_owned();
        let mut interfaces = vec![json!({
            "url": url,
            "protocolBinding": preferred,
            "protocolVersion": version,
        })];
        if let Some(extras) = obj.get("additionalInterfaces").and_then(Value::as_array) {
            for extra in extras {
                let Some(e_url) = extra.get("url").and_then(Value::as_str) else {
                    continue;
                };
                let Some(e_transport) = extra
                    .get("transport")
                    .or_else(|| extra.get("protocolBinding"))
                    .and_then(Value::as_str)
                else {
                    continue;
                };
                if e_url == url && e_transport.eq_ignore_ascii_case(&preferred) {
                    continue;
                }
                interfaces.push(json!({
                    "url": e_url,
                    "protocolBinding": e_transport,
                    "protocolVersion": version,
                }));
            }
        }
        obj.insert("supportedInterfaces".into(), Value::Array(interfaces));
    }

    // Fold `supportsAuthenticatedExtendedCard` / `supportsExtendedAgentCard`.
    for legacy in [
        "supportsAuthenticatedExtendedCard",
        "supportsExtendedAgentCard",
    ] {
        if let Some(declared) = obj.get(legacy).and_then(Value::as_bool)
            && let Some(caps) = obj
                .entry("capabilities")
                .or_insert_with(|| json!({}))
                .as_object_mut()
        {
            caps.entry("extendedAgentCard")
                .or_insert(Value::Bool(declared));
        }
    }

    // Fold OpenAPI `security` into `securityRequirements` on card and skills.
    fold_security_on_object(obj);
    if let Some(skills) = obj.get_mut("skills").and_then(Value::as_array_mut) {
        for skill in skills {
            if let Some(skill_obj) = skill.as_object_mut() {
                fold_security_on_object(skill_obj);
            }
        }
    }
}

fn fold_security_on_object(obj: &mut Map<String, Value>) {
    let has_v1 = obj
        .get("securityRequirements")
        .and_then(Value::as_array)
        .is_some_and(|list| !list.is_empty());
    if has_v1 {
        return;
    }
    let Some(legacy) = obj.get("security").and_then(Value::as_array) else {
        return;
    };
    let mut converted = Vec::with_capacity(legacy.len());
    for entry in legacy {
        let Some(map) = entry.as_object() else {
            continue;
        };
        let mut schemes = Map::with_capacity(map.len());
        let mut valid = true;
        for (scheme_name, scopes_val) in map {
            let list = match scopes_val {
                Value::Array(items) if items.iter().all(Value::is_string) => {
                    Value::Array(items.clone())
                }
                Value::Null => Value::Array(Vec::new()),
                _ => {
                    valid = false;
                    break;
                }
            };
            schemes.insert(scheme_name.clone(), json!({ "list": list }));
        }
        if valid {
            converted.push(json!({ "schemes": Value::Object(schemes) }));
        }
    }
    obj.insert("securityRequirements".into(), Value::Array(converted));
}
