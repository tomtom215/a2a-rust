// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Wire-format and argument-ordering invariants for security-object builders.

use serde_json::{Value, json};

use super::*;

fn json_of<T: serde::Serialize>(value: &T) -> Value {
    serde_json::to_value(value).expect("serializes")
}

#[test]
fn agent_card_signature_takes_protected_then_signature() {
    assert_eq!(
        json_of(&AgentCardSignature::new("prot", "sig")),
        json!({"protected": "prot", "signature": "sig"})
    );
}

#[test]
fn api_key_scheme_takes_location_then_name_with_lowercase_location() {
    assert_eq!(
        json_of(&ApiKeySecurityScheme::new(ApiKeyLocation::Header, "X-Key")),
        json!({"location": "header", "name": "X-Key"})
    );
}

#[test]
fn oauth_flows_preserve_argument_order_and_explicit_pkce_false() {
    let auth_code = AuthorizationCodeFlow::new("https://idp.test/auth", "https://idp.test/token");
    assert_eq!(
        json_of(&auth_code),
        json!({
            "authorizationUrl": "https://idp.test/auth",
            "tokenUrl": "https://idp.test/token",
            "scopes": {}
        })
    );
    assert_eq!(
        auth_code.with_pkce_required(false).pkce_required,
        Some(false)
    );

    let device = DeviceCodeFlow::new("https://idp.test/device", "https://idp.test/token");
    assert_eq!(
        json_of(&device),
        json!({
            "deviceAuthorizationUrl": "https://idp.test/device",
            "tokenUrl": "https://idp.test/token",
            "scopes": {}
        })
    );
}
