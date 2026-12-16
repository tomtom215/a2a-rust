// SPDX-License-Identifier: Apache-2.0
// Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215)

//! Unit & edge-case tests for A2A `v0.3.0` / `v0.2.x` / `v0.1.0` compatibility
//! translators (`compat-v0` feature).

#![cfg(feature = "compat-v0")]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::HashMap;

use a2a_protocol_types::ProtocolVersion;
use a2a_protocol_types::agent_card::{
    AgentCapabilities, AgentCard, AgentInterface, AgentProvider, AgentSkill,
};
use a2a_protocol_types::artifact::{Artifact, ArtifactId};
use a2a_protocol_types::compat::is_v0_final_state;
use a2a_protocol_types::compat::v01;
use a2a_protocol_types::compat::v02;
use a2a_protocol_types::compat::v03;
use a2a_protocol_types::compat::v03::card::{
    DualCardSecurityFormat, agent_card_from_v03_json, agent_card_to_dual_json,
    agent_card_to_v03_json,
};
use a2a_protocol_types::compat::v03::rest;
use a2a_protocol_types::events::{StreamResponse, TaskArtifactUpdateEvent, TaskStatusUpdateEvent};
use a2a_protocol_types::extensions::AgentExtension;
use a2a_protocol_types::message::{Message, MessageId, MessageRole, Part, PartContent};
#[cfg(feature = "proto")]
use a2a_protocol_types::params::{
    CancelTaskParams, DeletePushConfigParams, GetPushConfigParams, ListPushConfigsParams,
    TaskIdParams, TaskQueryParams,
};
use a2a_protocol_types::params::{MessageSendParams, SendMessageConfiguration};
use a2a_protocol_types::push::{AuthenticationInfo, TaskPushNotificationConfig};
use a2a_protocol_types::responses::{ListPushConfigsResponse, SendMessageResponse};
use a2a_protocol_types::security::{SecurityRequirement, SecurityScheme};
use a2a_protocol_types::task::{ContextId, Task, TaskId, TaskState, TaskStatus};
use serde_json::json;

fn rich_card() -> AgentCard {
    let schemes: HashMap<String, SecurityScheme> = serde_json::from_value(json!({
        "bearer": {
            "httpAuthSecurityScheme": {
                "scheme": "bearer",
                "bearerFormat": "JWT",
                "description": "Bearer token"
            }
        },
        "apiKey": {
            "apiKeySecurityScheme": {
                "location": "header",
                "name": "X-API-Key",
                "description": "Header key"
            }
        },
        "oidc": {
            "openIdConnectSecurityScheme": {
                "openIdConnectUrl": "https://issuer.example.com/.well-known/openid-configuration"
            }
        },
        "mtls": {
            "mtlsSecurityScheme": {
                "description": "Client cert"
            }
        },
        "oauth": {
            "oauth2SecurityScheme": {
                "flows": {
                    "authorizationCode": {
                        "authorizationUrl": "https://auth.example.com/authorize",
                        "tokenUrl": "https://auth.example.com/token",
                        "refreshUrl": "https://auth.example.com/refresh",
                        "scopes": {"read": "Read access"},
                        "pkceRequired": true
                    }
                }
            }
        }
    }))
    .expect("valid security schemes");

    let security_requirements: Vec<SecurityRequirement> = serde_json::from_value(json!([
        {"schemes": {"bearer": {"list": ["read"]}}}
    ]))
    .expect("valid security requirements");

    let mut card = AgentCard::new(
        "Compat Agent",
        "1.2.3",
        AgentInterface::jsonrpc("https://agent.example.com/rpc"),
    )
    .with_interface(AgentInterface::rest("https://agent.example.com"))
    .with_interface(AgentInterface::grpc("https://agent.example.com:50051"))
    .with_description("Multi-version agent")
    .with_provider(AgentProvider::new("Example Org", "https://example.com"))
    .with_input_modes(["text/plain", "application/json"])
    .with_output_modes(["text/plain"])
    .with_skill(
        AgentSkill::new("echo", "Echo", "Echoes messages")
            .with_tags(["echo"])
            .with_examples(["hello"]),
    )
    .with_capabilities(
        AgentCapabilities::none()
            .with_streaming(true)
            .with_push_notifications(true)
            .with_extended_agent_card(true)
            .with_extensions(vec![AgentExtension::new("urn:a2a:ext:test")]),
    );
    card.documentation_url = Some("https://agent.example.com/docs".to_owned());
    card.icon_url = Some("https://agent.example.com/icon.png".to_owned());
    card.security_schemes = Some(schemes);
    card.security_requirements = Some(security_requirements);
    card
}

fn rich_message() -> Message {
    let mut raw_part = Part::raw("hello");
    raw_part.filename = Some("hello.txt".to_owned());
    raw_part.media_type = Some("text/plain".to_owned());

    let mut url_part = Part::url("https://example.com/report.pdf");
    url_part.filename = Some("report.pdf".to_owned());
    url_part.media_type = Some("application/pdf".to_owned());

    Message::new(
        MessageId::new("msg-1"),
        MessageRole::User,
        vec![
            Part::text("hello world"),
            raw_part,
            url_part,
            Part::data(json!({"count": 42})),
        ],
    )
    .with_task_id(TaskId::new("task-1"))
    .with_context_id(ContextId::new("ctx-1"))
    .with_reference_task_ids(vec![TaskId::new("ref-1")])
    .with_extensions(vec!["urn:a2a:ext:test".to_owned()])
    .with_metadata(json!({"trace": "abc"}))
}

#[test]
fn protocol_version_ordering_and_classification() {
    assert!(ProtocolVersion::V0_1 < ProtocolVersion::V0_2);
    assert!(ProtocolVersion::V0_2 < ProtocolVersion::V0_3);
    assert!(ProtocolVersion::V0_3 < ProtocolVersion::V1_0);
    assert!(ProtocolVersion::V1_0 < ProtocolVersion::V1_1);

    for (raw, expected, is_v0) in [
        ("0.1", ProtocolVersion::V0_1, true),
        ("0.1.0", ProtocolVersion::V0_1, true),
        ("0.2", ProtocolVersion::V0_2, true),
        ("0.2.6", ProtocolVersion::V0_2, true),
        ("0.3", ProtocolVersion::V0_3, true),
        ("0.3.0", ProtocolVersion::V0_3, true),
        ("1.0", ProtocolVersion::V1_0, false),
        ("1.0.1", ProtocolVersion::V1_0, false),
        ("1.1", ProtocolVersion::V1_1, false),
    ] {
        let parsed = ProtocolVersion::parse(raw).expect(raw);
        assert_eq!(parsed, expected);
        assert_eq!(parsed.is_v0(), is_v0);
    }
}

#[test]
fn v0_final_state_covers_all_nine_states() {
    assert!(!is_v0_final_state(TaskState::Unspecified));
    assert!(!is_v0_final_state(TaskState::Submitted));
    assert!(!is_v0_final_state(TaskState::Working));
    assert!(is_v0_final_state(TaskState::Completed));
    assert!(is_v0_final_state(TaskState::Failed));
    assert!(is_v0_final_state(TaskState::Canceled));
    assert!(is_v0_final_state(TaskState::Rejected));
    assert!(is_v0_final_state(TaskState::InputRequired));
    assert!(is_v0_final_state(TaskState::AuthRequired));
}

#[test]
fn v03_jsonrpc_message_task_stream_and_push_roundtrips() {
    let msg = rich_message();
    let v03_msg = v03::message_to_v03_json(&msg);
    assert_eq!(v03_msg["kind"], "message");
    assert_eq!(v03_msg["role"], "user");
    assert_eq!(v03_msg["parts"][0]["kind"], "text");
    assert_eq!(v03_msg["parts"][1]["kind"], "file");
    assert_eq!(v03_msg["parts"][1]["file"]["bytes"], "aGVsbG8=");
    assert_eq!(v03_msg["parts"][1]["file"]["mimeType"], "text/plain");
    assert_eq!(v03_msg["parts"][1]["file"]["name"], "hello.txt");
    assert_eq!(v03_msg["parts"][2]["kind"], "file");
    assert_eq!(
        v03_msg["parts"][2]["file"]["uri"],
        "https://example.com/report.pdf"
    );
    assert_eq!(v03_msg["parts"][3]["kind"], "data");
    assert_eq!(v03_msg["parts"][3]["data"], json!({"count": 42}));

    let decoded_msg = v03::message_from_v03_json(&v03_msg).expect("decode message");
    assert_eq!(decoded_msg.id, msg.id);
    assert_eq!(decoded_msg.role, MessageRole::User);
    assert_eq!(decoded_msg.parts.len(), 4);
    assert_eq!(decoded_msg.reference_task_ids, msg.reference_task_ids);

    // Non-object DataPart must wrap into an object for v0.3 schema compliance.
    let scalar_data = v03::part_to_v03_json(&Part::data(json!([1, 2, 3])));
    assert!(scalar_data["data"].is_object());
    assert_eq!(scalar_data["data"]["value"], json!([1, 2, 3]));

    // Task + SendMessageResponse (unwrapped in v0.3 JSON-RPC).
    let mut task = Task::new(
        TaskId::new("t-1"),
        ContextId::new("c-1"),
        TaskStatus::with_timestamp(TaskState::InputRequired),
    );
    task.artifacts = Some(vec![Artifact::new(
        ArtifactId::new("a-1"),
        vec![Part::text("out")],
    )]);
    task.history = Some(vec![msg.clone()]);

    let resp_val = v03::send_response_to_v03_json(&SendMessageResponse::Task(task.clone()));
    assert_eq!(resp_val["kind"], "task");
    assert_eq!(resp_val["status"]["state"], "input-required");
    let decoded_resp = v03::send_response_from_v03_json(&resp_val).expect("decode send resp");
    match decoded_resp {
        SendMessageResponse::Task(t) => {
            assert_eq!(t.id.0, "t-1");
            assert_eq!(t.status.state, TaskState::InputRequired);
        }
        other => panic!("expected Task, got {other:?}"),
    }

    // StreamResponse status-update includes required `final` boolean.
    let working_ev = StreamResponse::StatusUpdate(TaskStatusUpdateEvent::new(
        TaskId::new("t-1"),
        ContextId::new("c-1"),
        TaskStatus::new(TaskState::Working),
    ));
    let working_json = v03::stream_response_to_v03_json(&working_ev);
    assert_eq!(working_json["kind"], "status-update");
    assert_eq!(working_json["final"], false);

    let done_ev = StreamResponse::StatusUpdate(TaskStatusUpdateEvent::new(
        TaskId::new("t-1"),
        ContextId::new("c-1"),
        TaskStatus::new(TaskState::Completed),
    ));
    let done_json = v03::stream_response_to_v03_json(&done_ev);
    assert_eq!(done_json["kind"], "status-update");
    assert_eq!(done_json["final"], true);

    let decoded_ev = v03::stream_response_from_v03_json(&done_json).expect("decode stream event");
    assert!(matches!(
        decoded_ev,
        StreamResponse::StatusUpdate(ev) if ev.status.state == TaskState::Completed
    ));

    // Blocking <-> returnImmediately inversion.
    let mut cfg = SendMessageConfiguration::default();
    cfg.return_immediately = Some(true);
    let send_params = MessageSendParams::new(msg).with_configuration(cfg);
    let v03_send = v03::send_params_to_v03_json(&send_params);
    assert_eq!(v03_send["configuration"]["blocking"], false);
    let back = v03::send_params_from_v03_json(&v03_send).expect("decode send params");
    assert_eq!(
        back.configuration
            .as_ref()
            .and_then(|c| c.return_immediately),
        Some(true)
    );

    // Push config nested shape + AuthenticationInfo schemes <-> scheme.
    let mut push = TaskPushNotificationConfig::new("t-1", "https://hook.example.com/a2a");
    push.id = Some("cfg-1".to_owned());
    push.token = Some("tok-1".to_owned());
    let mut auth = AuthenticationInfo::new("Bearer");
    auth.credentials = Some("secret".to_owned());
    push.authentication = Some(auth);
    let v03_push = v03::push_config_to_v03_json(&push);
    assert_eq!(v03_push["taskId"], "t-1");
    assert_eq!(
        v03_push["pushNotificationConfig"]["authentication"]["schemes"],
        json!(["Bearer"])
    );
    let back_push = v03::push_config_from_v03_json(&v03_push).expect("decode push");
    assert_eq!(back_push.task_id.as_deref(), Some("t-1"));
    assert_eq!(back_push.id.as_deref(), Some("cfg-1"));
    assert_eq!(
        back_push.authentication.as_ref().map(|a| a.scheme.as_str()),
        Some("Bearer")
    );

    // High-level JSON-RPC encode/decode helpers.
    let (m, p) = v03::encode_jsonrpc_request(
        "DeleteTaskPushNotificationConfig",
        &json!({"taskId": "t-1", "id": "cfg-1"}),
    )
    .expect("encode delete push");
    assert_eq!(m, "tasks/pushNotificationConfig/delete");
    assert_eq!(p["id"], "t-1");
    assert_eq!(p["pushNotificationConfigId"], "cfg-1");

    let list_decoded =
        v03::decode_jsonrpc_response("ListTaskPushNotificationConfigs", &json!([v03_push]))
            .expect("decode list push");
    assert_eq!(list_decoded["configs"].as_array().map(Vec::len), Some(1));
}

#[test]
fn v03_agent_card_strict_dual_and_parse_roundtrip() {
    let card = rich_card();
    let strict = agent_card_to_v03_json(&card);
    assert_eq!(strict["protocolVersion"], "0.3.0");
    assert_eq!(strict["url"], "https://agent.example.com/rpc");
    assert_eq!(strict["preferredTransport"], "JSONRPC");
    assert_eq!(strict["supportsAuthenticatedExtendedCard"], true);
    assert_eq!(strict["securitySchemes"]["bearer"]["type"], "http");
    assert_eq!(strict["securitySchemes"]["apiKey"]["type"], "apiKey");
    assert_eq!(strict["securitySchemes"]["apiKey"]["in"], "header");
    assert_eq!(strict["securitySchemes"]["oidc"]["type"], "openIdConnect");
    assert_eq!(strict["securitySchemes"]["mtls"]["type"], "mutualTLS");
    assert_eq!(strict["securitySchemes"]["oauth"]["type"], "oauth2");
    assert_eq!(strict["security"], json!([{"bearer": ["read"]}]));

    // Dual-version card keeps v1.0 fields + v0.3 top-level fields.
    let dual_v1 = agent_card_to_dual_json(&card, DualCardSecurityFormat::V1);
    assert_eq!(dual_v1["protocolVersion"], "0.3.0");
    assert!(dual_v1["supportedInterfaces"].is_array());
    assert_eq!(dual_v1["url"], "https://agent.example.com/rpc");
    // Deserializes directly into canonical v1.0 AgentCard.
    let as_v1: AgentCard = serde_json::from_value(dual_v1).expect("dual v1 deserializes");
    assert_eq!(as_v1.name, card.name);

    let dual_v03 = agent_card_to_dual_json(&card, DualCardSecurityFormat::V03);
    assert_eq!(dual_v03["securitySchemes"]["bearer"]["type"], "http");
    let as_v1_from_v03_sec: AgentCard =
        serde_json::from_value(dual_v03).expect("dual v03 security deserializes into v1 AgentCard");
    assert_eq!(as_v1_from_v03_sec.name, card.name);

    let parsed = agent_card_from_v03_json(&strict).expect("parse strict v0.3 card");
    assert_eq!(parsed.name, card.name);
    assert_eq!(parsed.supported_interfaces.len(), 3);
    assert_eq!(parsed.capabilities.extended_agent_card, Some(true));
}

#[test]
fn v03_rest_protojson_roundtrips() {
    let msg = rich_message();
    let params = MessageSendParams::new(msg);
    let rest_req = rest::send_params_to_rest_json(&params);
    assert!(rest_req["message"]["content"].is_array());
    assert_eq!(rest_req["message"]["role"], "ROLE_USER");
    assert_eq!(
        rest_req["configuration"]["blocking"], true,
        "default v1.0 SendMessageParams (blocking) must emit configuration.blocking=true on proto3 REST"
    );

    let decoded_params = rest::send_params_from_rest_json(&rest_req).expect("decode rest params");
    let decoded_msg = decoded_params.message.as_ref().expect("message");
    assert_eq!(decoded_msg.id.0, "msg-1");
    assert_eq!(decoded_msg.parts.len(), 4);
    assert_eq!(
        decoded_params
            .configuration
            .as_ref()
            .and_then(|c| c.return_immediately),
        Some(false)
    );

    let non_blocking_req = rest::send_params_to_rest_json(
        &MessageSendParams::new(rich_message())
            .with_configuration(SendMessageConfiguration::new().with_return_immediately(true)),
    );
    assert_eq!(non_blocking_req["configuration"]["blocking"], false);

    let mut push = TaskPushNotificationConfig::new("task-9", "https://hook.example.com");
    push.id = Some("cfg-9".to_owned());
    let rest_push_obj = rest::push_config_to_rest_json(&push);
    assert_eq!(
        rest_push_obj["pushNotificationConfig"]["url"], "https://hook.example.com",
        "REST ProtoJSON must emit canonical lowerCamelCase pushNotificationConfig"
    );
    assert!(rest_push_obj.get("push_notification_config").is_none());
    let rest_push_req = rest::create_push_config_to_rest_json(&push);
    assert_eq!(rest_push_req["parent"], "tasks/task-9");
    assert_eq!(rest_push_req["config_id"], "cfg-9");
    let parsed_push =
        rest::push_config_from_rest_json(&rest_push_req, Some("task-9")).expect("parse rest push");
    assert_eq!(parsed_push.task_id.as_deref(), Some("task-9"));
    assert_eq!(parsed_push.id.as_deref(), Some("cfg-9"));
    assert_eq!(parsed_push.url, "https://hook.example.com");
    // Decoder must still accept legacy snake_case push_notification_config inputs.
    let snake_push = json!({
        "name": "tasks/task-9/pushNotificationConfigs/cfg-snake",
        "push_notification_config": { "id": "cfg-snake", "url": "https://hook.example.com/snake" }
    });
    let parsed_snake =
        rest::push_config_from_rest_json(&snake_push, Some("task-9")).expect("parse snake push");
    assert_eq!(parsed_snake.id.as_deref(), Some("cfg-snake"));
    assert_eq!(parsed_snake.url, "https://hook.example.com/snake");

    let list_json =
        rest::list_push_response_to_rest_json(&ListPushConfigsResponse::new(vec![push]));
    assert_eq!(list_json["configs"].as_array().map(Vec::len), Some(1));
    assert_eq!(
        list_json["configs"][0]["pushNotificationConfig"]["url"],
        "https://hook.example.com"
    );

    // StreamResponse REST frame.
    let artifact_ev = StreamResponse::ArtifactUpdate(TaskArtifactUpdateEvent::new(
        TaskId::new("t-1"),
        ContextId::new("c-1"),
        Artifact::new(ArtifactId::new("a-1"), vec![Part::text("chunk")]),
    ));
    let rest_ev = rest::stream_response_to_rest_json(&artifact_ev);
    assert!(rest_ev["artifactUpdate"].is_object());
    let back_ev = rest::stream_response_from_rest_json(&rest_ev).expect("parse rest stream ev");
    assert!(matches!(back_ev, StreamResponse::ArtifactUpdate(_)));
}

#[cfg(feature = "proto")]
#[test]
fn v03_protobuf_roundtrips() {
    use a2a_protocol_types::compat::v03::proto as v03p;

    let msg = rich_message();
    let proto_msg = v03p::Message::try_from(msg.clone()).expect("to v03 proto message");
    assert_eq!(proto_msg.content.len(), 4);
    let back_msg = Message::try_from(proto_msg).expect("from v03 proto message");
    assert_eq!(back_msg.id, msg.id);
    assert_eq!(back_msg.parts.len(), 4);

    let send_params = MessageSendParams::new(msg);
    let proto_req = v03p::SendMessageRequest::try_from(send_params).expect("to v03 send req");
    assert_eq!(
        proto_req.configuration.as_ref().map(|c| c.blocking),
        Some(true),
        "default v1.0 SendMessageParams must set proto3 configuration.blocking=true"
    );
    let back_req = MessageSendParams::try_from(proto_req).expect("from v03 send req");
    assert_eq!(back_req.message.as_ref().expect("message").id.0, "msg-1");
    assert_eq!(
        back_req
            .configuration
            .as_ref()
            .and_then(|c| c.return_immediately),
        Some(false)
    );

    // Task resource name parsing.
    let get_req = v03p::GetTaskRequest {
        name: "tasks/task-42".to_owned(),
        history_length: 5,
    };
    let query = TaskQueryParams::try_from(get_req).expect("parse get task req");
    assert_eq!(query.id, "task-42");
    assert_eq!(query.history_length, Some(5));

    let cancel = CancelTaskParams::try_from(v03p::CancelTaskRequest {
        name: "tasks/task-42".to_owned(),
    })
    .expect("parse cancel");
    assert_eq!(cancel.id, "task-42");

    let sub = TaskIdParams::try_from(v03p::TaskSubscriptionRequest {
        name: "tasks/task-42".to_owned(),
    })
    .expect("parse sub");
    assert_eq!(sub.id, "task-42");

    let del = DeletePushConfigParams::try_from(v03p::DeleteTaskPushNotificationConfigRequest {
        name: "tasks/task-42/pushNotificationConfigs/cfg-7".to_owned(),
    })
    .expect("parse del");
    assert_eq!(del.task_id, "task-42");
    assert_eq!(del.id, "cfg-7");

    let get_push = GetPushConfigParams::try_from(v03p::GetTaskPushNotificationConfigRequest {
        name: "tasks/task-42/pushNotificationConfigs/cfg-7".to_owned(),
    })
    .expect("parse get push");
    assert_eq!(get_push.task_id, "task-42");
    assert_eq!(get_push.id, "cfg-7");

    let list_push = ListPushConfigsParams::try_from(v03p::ListTaskPushNotificationConfigRequest {
        parent: "tasks/task-42".to_owned(),
        page_size: 10,
        page_token: String::new(),
    })
    .expect("parse list push");
    assert_eq!(list_push.task_id, "task-42");

    // AgentCard roundtrip through v0.3 protobuf.
    let card = rich_card();
    let proto_card = v03p::AgentCard::try_from(card.clone()).expect("to v03 proto card");
    assert_eq!(proto_card.protocol_version, "0.3.0");
    let back_card = AgentCard::try_from(proto_card).expect("from v03 proto card");
    assert_eq!(back_card.name, card.name);
    assert_eq!(back_card.supported_interfaces.len(), 3);
}

#[test]
fn v02_and_v01_client_shims_and_edge_cases() {
    // v0.2 shim rewrites method & message shape.
    let (m02, p02) = v02::encode_jsonrpc_request(
        "SendMessage",
        &json!({
            "message": {
                "messageId": "m-1",
                "role": "ROLE_USER",
                "parts": [{"text": "hi"}]
            }
        }),
    )
    .expect("v02 encode");
    assert_eq!(m02, "message/send");
    assert_eq!(p02["message"]["role"], "user");
    assert_eq!(p02["message"]["parts"][0]["kind"], "text");

    // v0.1 shim maps SendMessage -> tasks/send with `id`, `sessionId`, `Part.type`.
    let (m01, p01) = v01::encode_jsonrpc_request(
        "SendMessage",
        &json!({
            "message": {
                "messageId": "m-1",
                "taskId": "task-v01",
                "contextId": "sess-v01",
                "role": "ROLE_USER",
                "parts": [{"text": "hello v0.1"}]
            },
            "configuration": {
                "acceptedOutputModes": ["text/plain"],
                "historyLength": 3
            }
        }),
    )
    .expect("v01 encode");
    assert_eq!(m01, "tasks/send");
    assert_eq!(p01["id"], "task-v01");
    assert_eq!(p01["sessionId"], "sess-v01");
    assert_eq!(p01["message"]["parts"][0]["type"], "text");
    assert_eq!(p01["historyLength"], 3);

    // v0.1 response Task with `sessionId` and `Part.type` decodes to canonical v1.0.
    let v01_task = json!({
        "id": "task-v01",
        "sessionId": "sess-v01",
        "status": {
            "state": "completed",
            "message": {
                "role": "agent",
                "parts": [{"type": "text", "text": "done"}]
            }
        },
        "artifacts": [{
            "name": "result",
            "parts": [{"type": "data", "data": {"ok": true}}]
        }]
    });
    let decoded_v01 = v01::decode_jsonrpc_response("SendMessage", &v01_task).expect("decode v01");
    let resp: SendMessageResponse =
        serde_json::from_value(decoded_v01).expect("canonical SendMessageResponse");
    match resp {
        SendMessageResponse::Task(t) => {
            assert_eq!(t.id.0, "task-v01");
            assert_eq!(t.context_id.0, "sess-v01");
            assert_eq!(t.status.state, TaskState::Completed);
            let artifact = &t.artifacts.as_ref().expect("artifacts")[0];
            assert!(matches!(artifact.parts[0].content, PartContent::Data(_)));
        }
        other => panic!("expected Task, got {other:?}"),
    }

    // v0.1 AgentCard with `authentication` and missing `description`/`protocolVersion`.
    let v01_card = json!({
        "name": "Legacy 0.1 Agent",
        "url": "https://v01.example.com/a2a",
        "version": "0.1.0",
        "capabilities": {"streaming": true},
        "authentication": {"schemes": ["Bearer"]},
        "defaultInputModes": ["text/plain"],
        "defaultOutputModes": ["text/plain"],
        "skills": [{"id": "s1", "name": "Skill 1", "description": "Does things"}]
    });
    let upgraded = v01::agent_card_from_v01_json(&v01_card).expect("upgrade v01 card");
    assert_eq!(upgraded.name, "Legacy 0.1 Agent");
    assert_eq!(upgraded.supported_interfaces[0].protocol_version, "0.1");
    assert!(upgraded.security_schemes.is_some());

    // Malformed inputs fail cleanly (never panic).
    assert!(v03::task_state_from_v03("not-a-state").is_none());
    assert!(v03::role_from_v03("invalid").is_none());
    assert!(v03::part_from_v03_json(&json!({"kind": "unknown"})).is_err());
    assert!(v01::encode_jsonrpc_request("ListTasks", &json!({})).is_err());
    assert!(v01::encode_jsonrpc_request("UnknownMethod", &json!({})).is_err());
}

#[test]
fn upstream_schema_validation_bundle() {
    let card = rich_card();
    let v03_card_strict = agent_card_to_v03_json(&card);
    let v03_card_dual = agent_card_to_dual_json(&card, DualCardSecurityFormat::V03);

    let msg = Message::new(
        MessageId::new("m-schema-1"),
        MessageRole::User,
        vec![
            Part::text("hello schema"),
            Part::raw(b"raw-bytes".to_vec())
                .with_filename("a.bin")
                .with_media_type("application/octet-stream"),
            Part::url("https://example.com/b.pdf")
                .with_filename("b.pdf")
                .with_media_type("application/pdf"),
            Part::data(json!({ "k": "v", "n": 42 })),
        ],
    );
    let mut task = Task::new(
        TaskId::new("t-schema-1"),
        ContextId::new("c-schema-1"),
        TaskStatus::with_timestamp(TaskState::Completed).with_message(Message::new(
            MessageId::new("m-schema-reply"),
            MessageRole::Agent,
            vec![Part::text("done")],
        )),
    );
    task.artifacts = Some(vec![Artifact::new(
        ArtifactId::new("a-schema-1"),
        vec![Part::text("art-text")],
    )]);
    task.history = Some(vec![msg.clone()]);

    let mut push = TaskPushNotificationConfig::new("t-schema-1", "https://hook.example.com/a2a");
    push.id = Some("cfg-schema-1".to_owned());
    push.token = Some("tok-schema".to_owned());
    let mut auth = AuthenticationInfo::new("Bearer");
    auth.credentials = Some("secret".to_owned());
    push.authentication = Some(auth);

    let mut send_cfg = SendMessageConfiguration::default();
    send_cfg.return_immediately = Some(false);
    send_cfg.history_length = Some(5);
    send_cfg.accepted_output_modes = vec!["text/plain".to_owned()];
    let send_params = MessageSendParams::new(msg.clone()).with_configuration(send_cfg);
    let send_params_val = serde_json::to_value(&send_params).expect("send params json");

    let rpc = |id: i32, (method, params): (&str, serde_json::Value)| json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
    let rpc_ok = |id: i32, result: serde_json::Value| json!({ "jsonrpc": "2.0", "id": id, "result": result });

    let status_ev = StreamResponse::StatusUpdate(TaskStatusUpdateEvent::new(
        TaskId::new("t-schema-1"),
        ContextId::new("c-schema-1"),
        TaskStatus::with_timestamp(TaskState::Completed),
    ));
    let artifact_ev = StreamResponse::ArtifactUpdate(
        TaskArtifactUpdateEvent::new(
            TaskId::new("t-schema-1"),
            ContextId::new("c-schema-1"),
            Artifact::new(ArtifactId::new("a-schema-1"), vec![Part::text("chunk")]),
        )
        .with_append(false)
        .with_last_chunk(true),
    );

    let bundle = json!({
        "v03": {
            "AgentCard": v03_card_strict,
            "AgentCardDual": v03_card_dual,
            "Message": v03::message_to_v03_json(&msg),
            "Task": v03::task_to_v03_json(&task),
            "TaskStatusUpdateEvent": v03::stream_response_to_v03_json(&status_ev),
            "TaskArtifactUpdateEvent": v03::stream_response_to_v03_json(&artifact_ev),
            "TaskPushNotificationConfig": v03::push_config_to_v03_json(&push),
            "SendMessageRequest": rpc(1, v03::encode_jsonrpc_request("SendMessage", &send_params_val).unwrap()),
            "SendMessageSuccessResponse": rpc_ok(1, v03::send_response_to_v03_json(&SendMessageResponse::Task(task.clone()))),
            "SendStreamingMessageRequest": rpc(2, v03::encode_jsonrpc_request("SendStreamingMessage", &send_params_val).unwrap()),
            "SendStreamingMessageSuccessResponse": rpc_ok(2, v03::stream_response_to_v03_json(&status_ev)),
            "GetTaskRequest": rpc(3, v03::encode_jsonrpc_request("GetTask", &json!({"id": "t-schema-1", "historyLength": 2})).unwrap()),
            "CancelTaskRequest": rpc(4, v03::encode_jsonrpc_request("CancelTask", &json!({"id": "t-schema-1"})).unwrap()),
            "TaskResubscriptionRequest": rpc(5, v03::encode_jsonrpc_request("SubscribeToTask", &json!({"id": "t-schema-1"})).unwrap()),
            "SetTaskPushNotificationConfigRequest": rpc(6, v03::encode_jsonrpc_request("CreateTaskPushNotificationConfig", &serde_json::to_value(&push).unwrap()).unwrap()),
            "GetTaskPushNotificationConfigRequest": rpc(7, v03::encode_jsonrpc_request("GetTaskPushNotificationConfig", &json!({"taskId": "t-schema-1", "id": "cfg-schema-1"})).unwrap()),
            "ListTaskPushNotificationConfigRequest": rpc(8, v03::encode_jsonrpc_request("ListTaskPushNotificationConfigs", &json!({"taskId": "t-schema-1"})).unwrap()),
            "DeleteTaskPushNotificationConfigRequest": rpc(9, v03::encode_jsonrpc_request("DeleteTaskPushNotificationConfig", &json!({"taskId": "t-schema-1", "id": "cfg-schema-1"})).unwrap()),
            "GetAuthenticatedExtendedCardRequest": rpc(10, v03::encode_jsonrpc_request("GetExtendedAgentCard", &json!({})).unwrap()),
            "GetAuthenticatedExtendedCardSuccessResponse": rpc_ok(10, agent_card_to_v03_json(&card)),
        },
        "v02": {
            "SendMessageRequest": rpc(1, v02::encode_jsonrpc_request("SendMessage", &send_params_val).unwrap()),
            "SendStreamingMessageRequest": rpc(2, v02::encode_jsonrpc_request("SendStreamingMessage", &send_params_val).unwrap()),
            "GetTaskRequest": rpc(3, v02::encode_jsonrpc_request("GetTask", &json!({"id": "t-schema-1", "historyLength": 2})).unwrap()),
            "CancelTaskRequest": rpc(4, v02::encode_jsonrpc_request("CancelTask", &json!({"id": "t-schema-1"})).unwrap()),
            "TaskResubscriptionRequest": rpc(5, v02::encode_jsonrpc_request("SubscribeToTask", &json!({"id": "t-schema-1"})).unwrap()),
            "SetTaskPushNotificationConfigRequest": rpc(6, v02::encode_jsonrpc_request("CreateTaskPushNotificationConfig", &serde_json::to_value(&push).unwrap()).unwrap()),
            "GetTaskPushNotificationConfigRequest": rpc(7, v02::encode_jsonrpc_request("GetTaskPushNotificationConfig", &json!({"taskId": "t-schema-1", "id": "cfg-schema-1"})).unwrap()),
            "ListTaskPushNotificationConfigRequest": rpc(8, v02::encode_jsonrpc_request("ListTaskPushNotificationConfigs", &json!({"taskId": "t-schema-1"})).unwrap()),
            "DeleteTaskPushNotificationConfigRequest": rpc(9, v02::encode_jsonrpc_request("DeleteTaskPushNotificationConfig", &json!({"taskId": "t-schema-1", "id": "cfg-schema-1"})).unwrap()),
        },
        "v01": {
            "Message": v01::message_to_v01_json(&msg),
            "SendTaskRequest": rpc(1, v01::encode_jsonrpc_request("SendMessage", &send_params_val).unwrap()),
            "SendTaskStreamingRequest": rpc(2, v01::encode_jsonrpc_request("SendStreamingMessage", &send_params_val).unwrap()),
            "GetTaskRequest": rpc(3, v01::encode_jsonrpc_request("GetTask", &json!({"id": "t-schema-1", "historyLength": 2})).unwrap()),
            "CancelTaskRequest": rpc(4, v01::encode_jsonrpc_request("CancelTask", &json!({"id": "t-schema-1"})).unwrap()),
            "TaskResubscriptionRequest": rpc(5, v01::encode_jsonrpc_request("SubscribeToTask", &json!({"id": "t-schema-1"})).unwrap()),
            "SetTaskPushNotificationRequest": rpc(6, v01::encode_jsonrpc_request("CreateTaskPushNotificationConfig", &serde_json::to_value(&push).unwrap()).unwrap()),
            "GetTaskPushNotificationRequest": rpc(7, v01::encode_jsonrpc_request("GetTaskPushNotificationConfig", &json!({"taskId": "t-schema-1", "id": "cfg-schema-1"})).unwrap()),
        },
    });

    assert_eq!(bundle["v03"]["AgentCard"]["protocolVersion"], "0.3.0");
    assert_eq!(bundle["v01"]["SendTaskRequest"]["method"], "tasks/send");
    if std::env::var("A2A_DUMP_COMPAT_SAMPLES").as_deref() == Ok("1") {
        println!("A2A_SAMPLES_JSON:{bundle}");
    }
}

#[test]
fn v03_null_siblings_websocket_filtering_and_empty_push_id_regressions() {
    // 1. Explicit JSON `null` sibling fields in oneof wrappers must be skipped,
    //    not treated as malformed present arms.
    let send_with_null_task = json!({
        "task": null,
        "message": {
            "kind": "message",
            "messageId": "m-null-sib",
            "role": "agent",
            "parts": [{"kind": "text", "text": "ok"}]
        }
    });
    assert!(matches!(
        v03::send_response_from_v03_json(&send_with_null_task).expect("v03 send null sibling"),
        SendMessageResponse::Message(_)
    ));

    let stream_with_null_task = json!({
        "task": null,
        "message": null,
        "statusUpdate": {
            "taskId": "t-1",
            "contextId": "c-1",
            "status": { "state": "completed" },
            "final": true
        }
    });
    assert!(matches!(
        v03::stream_response_from_v03_json(&stream_with_null_task)
            .expect("v03 stream null sibling"),
        StreamResponse::StatusUpdate(_)
    ));

    let part_with_null_file = json!({
        "text": null,
        "file": null,
        "data": { "ok": true }
    });
    assert!(matches!(
        v03::part_from_v03_json(&part_with_null_file)
            .expect("v03 part null sibling")
            .content,
        PartContent::Data(_)
    ));

    let rest_send_with_null_task = json!({
        "task": null,
        "message": {
            "message_id": "m-rest-null",
            "role": "ROLE_AGENT",
            "content": [{"text": "hello rest"}]
        }
    });
    assert!(matches!(
        rest::send_response_from_rest_json(&rest_send_with_null_task)
            .expect("rest send null sibling"),
        SendMessageResponse::Message(_)
    ));

    let rest_stream_with_null_task = json!({
        "task": null,
        "message": null,
        "statusUpdate": null,
        "artifactUpdate": {
            "task_id": "t-1",
            "context_id": "c-1",
            "artifact": { "artifact_id": "a-1", "parts": [{"text": "hi"}] }
        }
    });
    assert!(matches!(
        rest::stream_response_from_rest_json(&rest_stream_with_null_task)
            .expect("rest stream null sibling"),
        StreamResponse::ArtifactUpdate(_)
    ));

    let rest_part_null_data = json!({ "text": null, "file": null, "data": null });
    assert!(
        rest::part_from_rest_json(&rest_part_null_data).is_err(),
        "all-null REST Part must be rejected"
    );

    let v01_stream_null_status = json!({
        "id": "t-v01",
        "status": null,
        "artifact": { "index": 0, "parts": [{"type": "text", "text": "chunk"}] }
    });
    assert!(matches!(
        v01::stream_response_from_v01_json(&v01_stream_null_status)
            .expect("v01 stream null status"),
        StreamResponse::ArtifactUpdate(_)
    ));

    // 2. WEBSOCKET interfaces must NEVER leak into v0.3 strict cards, dual
    //    cards, or v0.3 protobuf cards — even when listed first.
    let mut ws_first_card = AgentCard::new(
        "WS First Agent",
        "1.0.0",
        AgentInterface::new("wss://agent.example.com/ws", "WEBSOCKET"),
    )
    .with_description("Has WebSocket first")
    .with_interface(AgentInterface::jsonrpc("https://agent.example.com/rpc"))
    .with_interface(AgentInterface::new(
        "https://agent.example.com/rest",
        "REST",
    ));
    ws_first_card.default_input_modes = vec!["text/plain".into()];
    ws_first_card.default_output_modes = vec!["text/plain".into()];

    let v03_ws_card = agent_card_to_v03_json(&ws_first_card);
    assert_eq!(v03_ws_card["preferredTransport"], "JSONRPC");
    assert_eq!(v03_ws_card["url"], "https://agent.example.com/rpc");
    let dual_ws_card = agent_card_to_dual_json(&ws_first_card, DualCardSecurityFormat::V03);
    assert!(
        !dual_ws_card["supportedInterfaces"]
            .as_array()
            .unwrap()
            .iter()
            .any(|i| i["protocolBinding"] == "WEBSOCKET" && i["protocolVersion"] == "0.3.0"),
        "dual card must not mirror WEBSOCKET with protocolVersion 0.3.0: {dual_ws_card}"
    );

    #[cfg(feature = "proto")]
    {
        use a2a_protocol_types::compat::v03::proto as v03p;
        let proto_ws_card =
            v03p::AgentCard::try_from(ws_first_card).expect("v03 proto card with WS filtered");
        assert_eq!(proto_ws_card.preferred_transport, "JSONRPC");
        assert_eq!(proto_ws_card.url, "https://agent.example.com/rpc");
        assert!(
            proto_ws_card
                .additional_interfaces
                .iter()
                .all(|i| matches!(i.transport.as_str(), "JSONRPC" | "HTTP+JSON" | "GRPC")),
            "proto card must filter WEBSOCKET and normalize REST -> HTTP+JSON: {:?}",
            proto_ws_card.additional_interfaces
        );
    }

    // 3. Empty `config.id = Some("")` must normalize to omitted/default rather
    //    than emitting empty `pushNotificationConfigId` or trailing-slash names.
    let (_, get_push_wire) = v03::encode_jsonrpc_request(
        "GetTaskPushNotificationConfig",
        &json!({ "taskId": "t-1", "id": "" }),
    )
    .expect("encode empty id get push");
    assert!(
        get_push_wire.get("pushNotificationConfigId").is_none(),
        "empty config id must omit pushNotificationConfigId: {get_push_wire}"
    );

    let mut empty_id_push = TaskPushNotificationConfig::new("t-1", "https://hook.example/a2a");
    empty_id_push.id = Some(String::new());
    let rest_create = rest::create_push_config_to_rest_json(&empty_id_push);
    assert_eq!(rest_create["config_id"], "default");
    assert_eq!(
        rest_create["config"]["name"],
        "tasks/t-1/pushNotificationConfigs/default"
    );

    #[cfg(feature = "proto")]
    {
        use a2a_protocol_types::compat::v03::proto as v03p;
        let proto_cfg = v03p::TaskPushNotificationConfig::from(empty_id_push.clone());
        assert_eq!(proto_cfg.name, "tasks/t-1/pushNotificationConfigs/default");
        let proto_create = v03p::CreateTaskPushNotificationConfigRequest::from(empty_id_push);
        assert_eq!(proto_create.config_id, "default");

        let empty_auth_proto = v03p::PushNotificationConfig {
            id: "c1".into(),
            url: "https://hook.example/a2a".into(),
            token: String::new(),
            authentication: Some(v03p::AuthenticationInfo {
                schemes: Vec::new(),
                credentials: String::new(),
            }),
        };
        let parsed =
            TaskPushNotificationConfig::try_from(empty_auth_proto).expect("empty auth -> None");
        assert!(
            parsed.authentication.is_none(),
            "empty proto AuthenticationInfo must map to None, got {:?}",
            parsed.authentication
        );

        let invalid_auth_proto = v03p::PushNotificationConfig {
            id: "c1".into(),
            url: "https://hook.example/a2a".into(),
            token: String::new(),
            authentication: Some(v03p::AuthenticationInfo {
                schemes: Vec::new(),
                credentials: "secret-without-scheme".into(),
            }),
        };
        assert!(
            TaskPushNotificationConfig::try_from(invalid_auth_proto).is_err(),
            "proto AuthenticationInfo with credentials but empty schemes must fail"
        );
    }
}
