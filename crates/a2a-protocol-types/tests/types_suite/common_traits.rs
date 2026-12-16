// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Compile-time trait assertions and ergonomic contract tests for all public
//! protocol types, ID newtypes, `ValidationError`, constructors, and unified
//! validation in `a2a-protocol-types`.

use std::collections::{BTreeSet, HashMap};
use std::error::Error as StdError;
use std::fmt::{Debug, Display};
use std::hash::Hash;

use a2a_protocol_types::agent_card::{
    AgentCapabilities, AgentCard, AgentInterface, AgentProvider, AgentSkill,
};
use a2a_protocol_types::ai_catalog::{AiCatalog, AiCatalogEntry, AiCatalogHost};
use a2a_protocol_types::artifact::{Artifact, ArtifactId};
use a2a_protocol_types::auth_rejection::{AuthRejection, AuthRejectionKind};
use a2a_protocol_types::error::{A2aError, ErrorCode, ValidationError};
use a2a_protocol_types::events::{
    StreamError, StreamResponse, TaskArtifactUpdateEvent, TaskMessageUpdateEvent,
    TaskStatusUpdateEvent,
};
use a2a_protocol_types::extensions::{AgentCardSignature, AgentExtension};
use a2a_protocol_types::jsonrpc::{
    JsonRpcError, JsonRpcErrorResponse, JsonRpcRequest, JsonRpcRequestId, JsonRpcResponse,
    JsonRpcSuccessResponse, JsonRpcVersion,
};
use a2a_protocol_types::message::{
    FileContent, Message, MessageId, MessageRole, Part, PartContent,
};
use a2a_protocol_types::method::Method;
use a2a_protocol_types::params::{
    CancelTaskParams, DeletePushConfigParams, GetExtendedAgentCardParams, GetPushConfigParams,
    ListPushConfigsParams, ListTasksParams, MessageSendParams, SendMessageConfiguration,
    StreamRequest, StreamRequestPayload, TaskIdParams, TaskQueryParams,
};
use a2a_protocol_types::push::{AuthenticationInfo, TaskPushNotificationConfig};
use a2a_protocol_types::responses::{
    ListPushConfigsResponse, SendMessageResponse, TaskListResponse,
};
use a2a_protocol_types::security::{
    ApiKeyLocation, ApiKeySecurityScheme, AuthorizationCodeFlow, ClientCredentialsFlow,
    DeviceCodeFlow, HttpAuthSecurityScheme, ImplicitFlow, MutualTlsSecurityScheme,
    OAuth2SecurityScheme, OAuthFlows, OpenIdConnectSecurityScheme, PasswordOAuthFlow,
    SecurityRequirement, SecurityScheme, StringList,
};
use a2a_protocol_types::serde_helpers::SerBuffer;
use a2a_protocol_types::signature_policy::SignaturePolicy;
use a2a_protocol_types::task::{
    ContextId, Task, TaskId, TaskState, TaskStatus, TaskVersion, TaskView, TimelineEntry,
    TimelineEntryContent,
};
use a2a_protocol_types::trace_context::baggage::{BaggagePolicy, Member, Propagators};
use a2a_protocol_types::trace_context::{TraceContext, TraceContextError};
use a2a_protocol_types::version::{ParseProtocolVersionError, ProtocolVersion};

const fn assert_partial_eq_and_eq<T: Debug + Clone + PartialEq + Eq>() {}
const fn assert_ord_id<T: Debug + Clone + PartialEq + Eq + PartialOrd + Ord + Hash + Display>() {}
const fn assert_std_error<T: StdError + Debug + Display + Clone + PartialEq + Eq + Send + Sync>() {}

#[test]
fn all_public_protocol_types_implement_partial_eq_and_eq() {
    // Error and auth rejection types
    assert_partial_eq_and_eq::<ErrorCode>();
    assert_partial_eq_and_eq::<A2aError>();
    assert_partial_eq_and_eq::<ValidationError>();
    assert_partial_eq_and_eq::<AuthRejectionKind>();
    assert_partial_eq_and_eq::<AuthRejection>();

    // JSON-RPC envelope family
    assert_partial_eq_and_eq::<JsonRpcVersion>();
    assert_partial_eq_and_eq::<JsonRpcRequestId>();
    assert_partial_eq_and_eq::<JsonRpcRequest>();
    assert_partial_eq_and_eq::<JsonRpcResponse<Task>>();
    assert_partial_eq_and_eq::<JsonRpcSuccessResponse<Task>>();
    assert_partial_eq_and_eq::<JsonRpcErrorResponse>();
    assert_partial_eq_and_eq::<JsonRpcError>();

    // Agent card family
    assert_partial_eq_and_eq::<AgentInterface>();
    assert_partial_eq_and_eq::<AgentCard>();
    assert_partial_eq_and_eq::<AgentProvider>();
    assert_partial_eq_and_eq::<AgentCapabilities>();
    assert_partial_eq_and_eq::<AgentSkill>();
    assert_partial_eq_and_eq::<AgentExtension>();
    assert_partial_eq_and_eq::<AgentCardSignature>();

    // AI Catalog family
    assert_partial_eq_and_eq::<AiCatalog>();
    assert_partial_eq_and_eq::<AiCatalogHost>();
    assert_partial_eq_and_eq::<AiCatalogEntry>();

    // Task, message, artifact families
    assert_partial_eq_and_eq::<TaskId>();
    assert_partial_eq_and_eq::<ContextId>();
    assert_partial_eq_and_eq::<TaskVersion>();
    assert_partial_eq_and_eq::<TaskState>();
    assert_partial_eq_and_eq::<TaskView>();
    assert_partial_eq_and_eq::<Task>();
    assert_partial_eq_and_eq::<TaskStatus>();
    assert_partial_eq_and_eq::<TimelineEntry>();
    assert_partial_eq_and_eq::<TimelineEntryContent>();
    assert_partial_eq_and_eq::<MessageId>();
    assert_partial_eq_and_eq::<MessageRole>();
    assert_partial_eq_and_eq::<Part>();
    assert_partial_eq_and_eq::<PartContent>();
    assert_partial_eq_and_eq::<Message>();
    assert_partial_eq_and_eq::<FileContent>();
    assert_partial_eq_and_eq::<ArtifactId>();
    assert_partial_eq_and_eq::<Artifact>();

    // Events and responses
    assert_partial_eq_and_eq::<TaskMessageUpdateEvent>();
    assert_partial_eq_and_eq::<TaskStatusUpdateEvent>();
    assert_partial_eq_and_eq::<TaskArtifactUpdateEvent>();
    assert_partial_eq_and_eq::<StreamResponse>();
    assert_partial_eq_and_eq::<StreamError>();
    assert_partial_eq_and_eq::<TaskListResponse>();
    assert_partial_eq_and_eq::<SendMessageResponse>();
    assert_partial_eq_and_eq::<ListPushConfigsResponse>();

    // Request parameter types
    assert_partial_eq_and_eq::<SendMessageConfiguration>();
    assert_partial_eq_and_eq::<MessageSendParams>();
    assert_partial_eq_and_eq::<StreamRequest>();
    assert_partial_eq_and_eq::<StreamRequestPayload>();
    assert_partial_eq_and_eq::<TaskQueryParams>();
    assert_partial_eq_and_eq::<ListTasksParams>();
    assert_partial_eq_and_eq::<CancelTaskParams>();
    assert_partial_eq_and_eq::<GetPushConfigParams>();
    assert_partial_eq_and_eq::<DeletePushConfigParams>();
    assert_partial_eq_and_eq::<TaskIdParams>();
    assert_partial_eq_and_eq::<ListPushConfigsParams>();
    assert_partial_eq_and_eq::<GetExtendedAgentCardParams>();

    // Push config types
    assert_partial_eq_and_eq::<AuthenticationInfo>();
    assert_partial_eq_and_eq::<TaskPushNotificationConfig>();

    // Security types
    assert_partial_eq_and_eq::<StringList>();
    assert_partial_eq_and_eq::<SecurityRequirement>();
    assert_partial_eq_and_eq::<SecurityScheme>();
    assert_partial_eq_and_eq::<ApiKeyLocation>();
    assert_partial_eq_and_eq::<ApiKeySecurityScheme>();
    assert_partial_eq_and_eq::<HttpAuthSecurityScheme>();
    assert_partial_eq_and_eq::<OAuth2SecurityScheme>();
    assert_partial_eq_and_eq::<OpenIdConnectSecurityScheme>();
    assert_partial_eq_and_eq::<MutualTlsSecurityScheme>();
    assert_partial_eq_and_eq::<OAuthFlows>();
    assert_partial_eq_and_eq::<AuthorizationCodeFlow>();
    assert_partial_eq_and_eq::<ClientCredentialsFlow>();
    assert_partial_eq_and_eq::<ImplicitFlow>();
    assert_partial_eq_and_eq::<PasswordOAuthFlow>();
    assert_partial_eq_and_eq::<DeviceCodeFlow>();

    // Utilities, metadata, version, trace context
    assert_partial_eq_and_eq::<Method>();
    assert_partial_eq_and_eq::<ProtocolVersion>();
    assert_partial_eq_and_eq::<ParseProtocolVersionError>();
    assert_partial_eq_and_eq::<SignaturePolicy>();
    assert_partial_eq_and_eq::<TraceContext>();
    assert_partial_eq_and_eq::<TraceContextError>();
    assert_partial_eq_and_eq::<BaggagePolicy>();
    assert_partial_eq_and_eq::<Member>();
    assert_partial_eq_and_eq::<Propagators>();
    assert_partial_eq_and_eq::<SerBuffer>();

    #[cfg(feature = "compat-v0")]
    {
        assert_partial_eq_and_eq::<a2a_protocol_types::compat::CompatError>();
        assert_partial_eq_and_eq::<a2a_protocol_types::compat::v03::DualCardSecurityFormat>();
    }
    #[cfg(feature = "proto")]
    {
        assert_partial_eq_and_eq::<a2a_protocol_types::proto::convert::ConvertError>();
    }
    #[cfg(any(feature = "signing", feature = "signing-ring"))]
    {
        assert_partial_eq_and_eq::<a2a_protocol_types::signing::SignatureHeader>();
        assert_partial_eq_and_eq::<a2a_protocol_types::signing::VerificationOutcome>();
        assert_partial_eq_and_eq::<a2a_protocol_types::signing::VerifyingKey>();
        assert_partial_eq_and_eq::<a2a_protocol_types::signing::Jwk>();
        assert_partial_eq_and_eq::<a2a_protocol_types::signing::Jwks>();
    }
}

#[test]
fn id_newtypes_have_uniform_ord_and_try_new() {
    assert_ord_id::<TaskId>();
    assert_ord_id::<ContextId>();
    assert_ord_id::<MessageId>();
    assert_ord_id::<ArtifactId>();
    assert_std_error::<ValidationError>();

    // Ordering works uniformly in ordered collections.
    let tasks: BTreeSet<TaskId> = [TaskId::new("b"), TaskId::new("a")].into_iter().collect();
    assert_eq!(tasks.first(), Some(&TaskId::new("a")));

    let ctxs: BTreeSet<ContextId> = [ContextId::new("b"), ContextId::new("a")]
        .into_iter()
        .collect();
    assert_eq!(ctxs.first(), Some(&ContextId::new("a")));

    let msgs: BTreeSet<MessageId> = [MessageId::new("b"), MessageId::new("a")]
        .into_iter()
        .collect();
    assert_eq!(msgs.first(), Some(&MessageId::new("a")));

    let arts: BTreeSet<ArtifactId> = [ArtifactId::new("b"), ArtifactId::new("a")]
        .into_iter()
        .collect();
    assert_eq!(arts.first(), Some(&ArtifactId::new("a")));

    // Uniform try_new validation across all 4 ID types.
    for bad in ["", " ", "\t\n\r "] {
        assert_eq!(TaskId::try_new(bad).unwrap_err().field(), "task_id");
        assert_eq!(ContextId::try_new(bad).unwrap_err().field(), "context_id");
        assert_eq!(MessageId::try_new(bad).unwrap_err().field(), "message_id");
        assert_eq!(ArtifactId::try_new(bad).unwrap_err().field(), "artifact_id");
    }

    assert_eq!(TaskId::try_new("t-1").unwrap(), TaskId::new("t-1"));
    assert_eq!(ContextId::try_new("c-1").unwrap(), ContextId::new("c-1"));
    assert_eq!(MessageId::try_new("m-1").unwrap(), MessageId::new("m-1"));
    assert_eq!(ArtifactId::try_new("a-1").unwrap(), ArtifactId::new("a-1"));
}

#[test]
fn validation_error_converts_into_a2a_invalid_params() {
    let err = ValidationError::new("field_x", "must not be empty");
    assert_eq!(err.field(), "field_x");
    assert_eq!(err.reason(), "must not be empty");
    assert_eq!(err.to_string(), "field_x: must not be empty");

    let a2a: A2aError = err.into();
    assert_eq!(a2a.code, ErrorCode::InvalidParams);
    assert_eq!(a2a.message, "field_x: must not be empty");

    let task_view_err: ValidationError = "BAD_VIEW".parse::<TaskView>().unwrap_err();
    assert_eq!(task_view_err.field(), "view");
    assert!(task_view_err.reason().contains("BAD_VIEW"));
}

#[test]
fn unified_agent_card_validate_checks_security_schemes_and_requirements() {
    // Spec-valid immediately out of AgentCard::new
    let base = AgentCard::new(
        "assistant",
        "1.0.0",
        AgentInterface::jsonrpc("https://agent.example.com/rpc"),
    );
    assert!(base.validate().is_ok());

    // Undeclared card-level security requirement is rejected.
    let bad_card_req = base
        .clone()
        .with_security_requirements(vec![SecurityRequirement::new(HashMap::from([(
            "missing_scheme".to_owned(),
            StringList::new(vec![]),
        )]))]);
    let err = bad_card_req.validate().unwrap_err();
    assert_eq!(err.field(), "security_requirements[0]");
    assert!(
        err.reason().contains("missing_scheme"),
        "expected scheme name in reason: {err}"
    );

    // Undeclared skill-level security requirement is rejected.
    let bad_skill_req = base.clone().with_skill(
        AgentSkill::new("s", "S", "desc").with_security_requirements(vec![
            SecurityRequirement::new(HashMap::from([(
                "ghost".to_owned(),
                StringList::new(vec![]),
            )])),
        ]),
    );
    let err = bad_skill_req.validate().unwrap_err();
    assert_eq!(err.field(), "skills[0].security_requirements[0]");
    assert!(err.reason().contains("ghost"), "got: {err}");

    // Empty `{}` requirement (anonymous alternative) is valid even with no schemes.
    let anon_ok = base
        .clone()
        .with_security_requirements(vec![SecurityRequirement::new(HashMap::new())]);
    assert!(anon_ok.validate().is_ok());

    // Declared scheme + matching requirement validates cleanly.
    let authed = base
        .clone()
        .with_security_schemes(HashMap::from([(
            "api".to_owned(),
            SecurityScheme::ApiKey(ApiKeySecurityScheme::new(
                ApiKeyLocation::Header,
                "X-Api-Key",
            )),
        )]))
        .with_security_requirements(vec![SecurityRequirement::new(HashMap::from([(
            "api".to_owned(),
            StringList::new(vec![]),
        )]))]);
    assert!(authed.validate().is_ok());

    // Invalid security scheme inside security_schemes fails unified validate().
    let bad_scheme = base.clone().with_security_schemes(HashMap::from([(
        "broken".to_owned(),
        SecurityScheme::Http(HttpAuthSecurityScheme::new("")),
    )]));
    let err = bad_scheme.validate().unwrap_err();
    assert_eq!(err.field(), "security_schemes.broken.scheme");
    assert!(err.reason().contains("httpAuthSecurityScheme"));

    // Empty scheme key in `security_schemes` is rejected.
    let empty_scheme_key = base.clone().with_security_schemes(HashMap::from([(
        String::new(),
        SecurityScheme::Http(HttpAuthSecurityScheme::new("Bearer")),
    )]));
    assert_eq!(
        empty_scheme_key.validate().unwrap_err().field(),
        "security_schemes"
    );

    // Empty scheme name inside `security_requirements` is rejected.
    let empty_req_key = base
        .clone()
        .with_security_requirements(vec![SecurityRequirement::new(HashMap::from([(
            String::new(),
            StringList::new(vec![]),
        )]))]);
    assert_eq!(
        empty_req_key.validate().unwrap_err().field(),
        "security_requirements[0]"
    );

    // Mixed anonymous `{}` + declared scheme requirement validates cleanly.
    let mixed_anon = base
        .clone()
        .with_security_schemes(HashMap::from([(
            "api".to_owned(),
            SecurityScheme::ApiKey(ApiKeySecurityScheme::new(
                ApiKeyLocation::Header,
                "X-Api-Key",
            )),
        )]))
        .with_security_requirements(vec![
            SecurityRequirement::new(HashMap::new()),
            SecurityRequirement::new(HashMap::from([("api".to_owned(), StringList::new(vec![]))])),
        ]);
    assert!(mixed_anon.validate().is_ok());

    // Deserialized card with invalid nested OAuthFlows fails unified validate().
    let mut json_card = serde_json::to_value(&base).unwrap();
    json_card["securitySchemes"] = serde_json::json!({
        "oauth": {
            "oauth2SecurityScheme": {
                "flows": {
                    "clientCredentials": {
                        "tokenUrl": "not-a-url"
                    }
                }
            }
        }
    });
    let deserialized_bad_oauth: AgentCard = serde_json::from_value(json_card).unwrap();
    let err = deserialized_bad_oauth.validate().unwrap_err();
    assert_eq!(
        err.field(),
        "security_schemes.oauth.flows.client_credentials"
    );
    assert!(err.reason().contains("URL"), "got: {err}");
}

#[test]
fn artifact_try_new_rejects_empty_id_or_parts_and_unchecked_allows_validation_testing() {
    // Artifact::unchecked does not panic and lets Artifact::validate catch empty parts.
    let empty_parts = Artifact::unchecked("art-empty", vec![]);
    assert!(empty_parts.parts.is_empty());
    assert!(empty_parts.validate().is_err());

    // Artifact::try_new rejects empty/whitespace IDs and empty parts consistently.
    assert_eq!(
        Artifact::try_new("", vec![Part::text("ok")])
            .unwrap_err()
            .field(),
        "artifact_id"
    );
    assert_eq!(
        Artifact::try_new("   ", vec![Part::text("ok")])
            .unwrap_err()
            .field(),
        "artifact_id"
    );
    assert_eq!(
        Artifact::try_new("art-1", vec![]).unwrap_err().field(),
        "parts"
    );

    let ok = Artifact::try_new("art-1", vec![Part::text("hello")]).unwrap();
    assert_eq!(ok.id, ArtifactId::new("art-1"));
    assert_eq!(ok.text(), Some("hello"));
}

#[test]
#[should_panic(expected = "Artifact parts must not be empty")]
fn artifact_new_panics_on_empty_parts_in_all_profiles() {
    let _ = Artifact::new("art-empty", vec![]);
}

#[test]
fn agent_interface_helpers_and_equality() {
    let ws = AgentInterface::websocket("wss://agent.example/ws").with_protocol_version("1.1");
    assert_eq!(
        ws.protocol_binding,
        "https://a2a-rust.com/bindings/websocket/v1"
    );
    assert_eq!(ws.protocol_version, "1.1");
    assert_eq!(ws, ws.clone());

    let err_a = A2aError::task_not_found("t-1");
    let err_b = A2aError::task_not_found("t-1");
    let err_c = A2aError::task_not_found("t-2");
    assert_eq!(err_a, err_b);
    assert_ne!(err_a, err_c);

    // Non-wire metadata fields participate in `A2aError` equality.
    assert_ne!(A2aError::unavailable("busy"), A2aError::internal("busy"));
    assert_ne!(
        A2aError::rate_limited("slow down", std::time::Duration::from_secs(5)),
        A2aError::internal("slow down")
    );
    assert_ne!(
        A2aError::permission_denied("denied"),
        A2aError::new(ErrorCode::InvalidRequest, "denied")
    );
}
